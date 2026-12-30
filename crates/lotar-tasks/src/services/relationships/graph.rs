//! The relationship graph and the blocked-dependency lookup.

use super::*;

pub fn graph(storage: &Storage, request: &RelationshipGraphRequest) -> LoTaRResult<RelationshipGraphResponse> {
    graph_in_folders(std::slice::from_ref(&storage.root_path), request)
}

/// [`graph`] over several tasks folders as one: one order and one node limit
/// over all of them. A project in the filters selects the folder that has it;
/// a request for a `project` or `task_id` goes to its folder alone. A folder
/// that can't be read fails the graph, by name (DEV-2314).
pub fn graph_in_folders(roots: &[PathBuf], request: &RelationshipGraphRequest) -> LoTaRResult<RelationshipGraphResponse> {
    if request.depth.is_some_and(|depth| depth > 8) {
        return Err(invalid("Relationship graph depth must be between 0 and 8"));
    }
    if request.max_nodes.is_some_and(|limit| !(1..=500).contains(&limit)) {
        return Err(invalid("Relationship graph max_nodes must be between 1 and 500"));
    }
    if let Some(project) = &request.project {
        crate::storage::safety::validate_project_prefix(project).map_err(invalid)?;
    }
    if let Some(id) = &request.task_id {
        TaskId::parse(id).map_err(|e| invalid(format!("Invalid graph task '{id}': {e}")))?;
    }
    let folders = Folders::load(roots, request.project.as_deref())?;
    let assertions = folders.assertions();
    let projection_edges: Vec<_> =
        assertions.keys().filter(|edge| request.relationship_kinds.as_ref().is_none_or(|kinds| kinds.contains(&edge.2))).cloned().collect();
    let now = Timestamp::now();
    let query = request.filters.clone().into_iter().collect();
    let mut input = crate::services::task_list::TaskQueryInput::from_params(&query).map_err(|e| invalid(e.to_string()))?;
    let filter_project = input.project.take().filter(|project| !project.trim().is_empty());
    if roots.len() > 1 {
        input.asked_from = roots.to_vec();
    }
    let sources = folders
        .inventories
        .iter()
        .enumerate()
        .map(|(index, inventory)| named(roots, index, FolderSource::read(&roots[index], inventory, request.project.as_ref(), filter_project.as_ref())))
        .collect::<LoTaRResult<Vec<_>>>()?;
    // Resolve typed identity against the strict project-scoped inventory, not
    // filtered/title matches: other predicates must not hide numeric ambiguity.
    let exact = (request.relationship_kinds.is_some() || request.include_isolated.is_some())
        .then(|| input.text.as_deref().and_then(|text| typed_task(text.trim(), &folders, &sources)))
        .flatten();
    let query_folders: Vec<_> = sources.iter().map(|source| source.query.clone()).collect();
    let mut leading = None;
    // The locked strict inventory is the sole source of graph membership. In
    // particular, do not call the task-list search (which can omit corrupt IDs).
    let (found, order) = crate::services::task_list::query_in_folders(&input, &query_folders, |index, query| {
        let mut matching = sources[index].matching(index, &folders, query, now);
        // The typed ID's task stays, whether or not the text matches it, and leads.
        if let Some(position) = exact.as_ref().and_then(|exact| matching.iter().position(|(id, _)| id == exact)) {
            leading = Some(matching.remove(position));
        }
        matching
    })
    .map_err(|e| invalid(e.to_string()))?;
    let mut matching: Vec<_> = found.into_iter().map(|found| (found.id, found.task)).collect();
    order.unwrap_or_default().order_results(&mut matching);
    matching.splice(0..0, leading);
    let matches: BTreeSet<_> = matching.iter().map(|(id, _)| id.clone()).collect();
    let exact = exact.filter(|id| matches.contains(id));
    let mut selected: BTreeSet<String> = if let Some(id) = &request.task_id {
        BTreeSet::from([folders.inventories[0].key(id)])
    } else {
        folders.ids().into_iter().filter(|id| request.project.as_deref().is_none_or(|p| TaskId::parse(id).is_ok_and(|id| id.project == p))).cloned().collect()
    };
    let limit = request.max_nodes.unwrap_or(100);
    if request.task_id.is_none() && !request.filters.is_empty() {
        selected = matches.clone();
    }
    let mut truncated = selected.len() > limit;
    selected = if request.task_id.is_none() && !request.filters.is_empty() {
        matching.iter().take(limit).map(|(id, _)| id.clone()).collect()
    } else {
        selected.into_iter().take(limit).collect()
    };
    let depth = request.depth.unwrap_or(if request.task_id.is_some() { 1 } else { 0 });
    // Even project-wide graphs show boundary endpoints rather than dangling IDs.
    let expansion_depth = if request.task_id.is_some() { depth } else { depth.max(1) };
    for _ in 0..expansion_depth {
        let mut additions = BTreeSet::new();
        for e in &projection_edges {
            if selected.contains(&e.0) || selected.contains(&e.1) {
                additions.insert(e.0.clone());
                additions.insert(e.1.clone());
            }
        }
        let before = selected.len();
        for id in additions {
            if selected.contains(&id) {
                continue;
            }
            if selected.len() == limit {
                truncated = true;
                break;
            }
            selected.insert(id);
        }
        if selected.len() == before {
            break;
        }
    }
    if request.relationship_kinds.is_some() || request.include_isolated.is_some() {
        // Match and sort before budgeting. Allocate actual endpoint pairs rather
        // than filling the budget with seeds whose counterparts cannot fit.
        let adjacency = projection_edges.iter().fold(BTreeMap::<String, BTreeSet<String>>::new(), |mut map, e| {
            map.entry(e.0.clone()).or_default().insert(e.1.clone());
            map.entry(e.1.clone()).or_default().insert(e.0.clone());
            map
        });
        let explicit = request.task_id.as_ref().map(|id| folders.inventories[0].key(id));
        let mut seeds: Vec<String> = if let Some(id) = &explicit { vec![id.clone()] } else { matching.iter().map(|(id, _)| id.clone()).collect() };
        // Unknown identities remain visible diagnostics even without metadata.
        if explicit.is_none() && request.filters.is_empty() {
            seeds.extend(
                folders
                    .ids()
                    .into_iter()
                    .filter(|id| {
                        matches!(folders.state(id), "ambiguous" | "unreadable")
                            && request.project.as_ref().is_none_or(|p| TaskId::parse(id).is_ok_and(|id| id.project == *p))
                    })
                    .cloned(),
            );
        }
        seeds.retain(|id| {
            request.include_isolated != Some(false)
                || adjacency.contains_key(id)
                || explicit.as_ref() == Some(id)
                || exact.as_ref() == Some(id)
                || matches!(folders.state(id), "ambiguous" | "unreadable" | "missing")
        });
        let mut eligible: BTreeSet<_> = seeds.iter().cloned().collect();
        let mut frontier = eligible.clone();
        for _ in 0..expansion_depth {
            let next: BTreeSet<_> =
                frontier.iter().flat_map(|id| adjacency.get(id).into_iter().flatten()).filter(|id| !eligible.contains(*id)).cloned().collect();
            eligible.extend(next.iter().cloned());
            frontier = next;
            if frontier.is_empty() {
                break;
            }
        }
        selected.clear();
        if let Some(id) = &explicit {
            selected.insert(id.clone());
        }
        for seed in seeds {
            if selected.len() == limit {
                break;
            }
            let mut queue = std::collections::VecDeque::from([seed]);
            let mut visited = BTreeSet::new();
            while let Some(id) = queue.pop_front() {
                if !visited.insert(id.clone()) || !eligible.contains(&id) {
                    continue;
                }
                let neighbors = adjacency.get(&id);
                if !selected.contains(&id) {
                    let attached = neighbors.is_some_and(|neighbors| neighbors.iter().any(|n| selected.contains(n)));
                    let partner = neighbors.and_then(|neighbors| neighbors.iter().find(|n| eligible.contains(*n)));
                    if attached || partner.is_none() || partner == Some(&id) || exact.as_ref() == Some(&id) {
                        if selected.len() < limit {
                            selected.insert(id.clone());
                        }
                    } else if let Some(partner) = partner.filter(|_| selected.len() + 2 <= limit) {
                        selected.insert(id.clone());
                        selected.insert(partner.clone());
                    }
                }
                if selected.contains(&id) {
                    queue.extend(neighbors.into_iter().flatten().filter(|n| eligible.contains(*n)).cloned());
                }
                if selected.len() == limit {
                    break;
                }
            }
        }
        truncated = eligible.iter().any(|id| !selected.contains(id));
    }
    let mut nodes = Vec::new();
    let node_order: Vec<_> = if request.filters.is_empty() {
        selected.iter().collect()
    } else {
        matching.iter().map(|(id, _)| id).filter(|id| selected.contains(*id)).chain(selected.iter().filter(|id| !matches.contains(*id))).collect()
    };
    for id in node_order {
        let source = &sources[folders.home(id)];
        let record = folders.unique(id);
        let task = record.and_then(|r| r.task.as_ref());
        let project = TaskId::parse(id).map(|id| id.project).unwrap_or_default();
        let (is_done, summary) = match (record, task) {
            (Some(record), Some(task)) => {
                let config = &source.configs[&(record.root.clone(), project.clone())];
                let sprints = source.sprints.get(&record.root).and_then(|lookup| lookup.get(id));
                let view = crate::services::task_service::TaskView::borrowed(task, sprints, config, now);
                (task.deleted_at.is_none() && view.task_state.is_done, Some(graph_task_summary(&view, id)))
            }
            _ => (false, None),
        };
        nodes.push(RelationshipNode {
            id: id.clone(),
            title: task.map(|t| t.title.clone()),
            status: task.map(|t| t.status.to_string()),
            project,
            state: if folders.state(id) == "active" && record.is_some_and(|record| folders.is_external(record)) {
                "external".into()
            } else {
                folders.state(id).into()
            },
            is_done,
            matches_filter: matches.contains(id),
            task: summary,
        });
    }
    let edges = assertions
        .into_iter()
        .filter(|(e, _)| selected.contains(&e.0) && selected.contains(&e.1) && request.relationship_kinds.as_ref().is_none_or(|kinds| kinds.contains(&e.2)))
        .map(|((source, target, kind), provenance)| RelationshipEdge { source, target, kind, provenance })
        .collect();
    let mut issues: Vec<_> = folders.issues(&|id| selected.contains(id))?.into_iter().filter(|i| i.tasks.iter().any(|id| selected.contains(id))).collect();
    for node in &nodes {
        if node.state == "missing" && !issues.iter().any(|issue| issue.tasks.contains(&node.id)) {
            issues.push(issue("missing", vec![node.id.clone()], false, format!("Task '{}' is missing", node.id)));
        }
    }
    let complete = !truncated && folders.fully_known() && !issues.iter().any(|i| i.code == "missing");
    Ok(RelationshipGraphResponse { nodes, edges, issues, revision: folders.revision(), complete, truncated })
}

/// What one folder's tasks are matched and shown with, next to its inventory.
struct FolderSource {
    storage: Storage,
    query: crate::services::task_list::QueryFolder,
    /// By tasks root and project.
    configs: BTreeMap<(PathBuf, String), crate::config::types::ResolvedConfig>,
    sprints: BTreeMap<PathBuf, std::collections::HashMap<String, BTreeMap<u32, u32>>>,
}

impl FolderSource {
    fn read(tasks_dir: &Path, inventory: &Inventory, requested: Option<&String>, filtered: Option<&String>) -> LoTaRResult<Self> {
        let storage = Storage { root_path: tasks_dir.to_path_buf() };
        // The request's project wins over one in the filters, a key or in the
        // search syntax, which counts in every spelling (DEV-2169).
        let project = requested.cloned().or_else(|| named_scope(&storage, filtered.cloned()));
        // Like task-list, cross-project validation uses the selected base config;
        // explicit project validation/identity uses that project's actual root.
        let root = project
            .as_ref()
            .and_then(|project| {
                if inventory.sources.get(&inventory.local_root).is_some_and(|projects| projects.contains(project)) {
                    Some(&inventory.local_root)
                } else {
                    inventory.sources.iter().find(|(_, projects)| projects.contains(project)).map(|(root, _)| root)
                }
            })
            .unwrap_or(&inventory.local_root);
        let config = crate::config::resolution::load_and_merge_configs(Some(root))
            .map_err(|error| invalid(format!("Relationship filter configuration unavailable: {error}")))?;
        let mut configs = BTreeMap::new();
        let mut sprints = BTreeMap::new();
        for (root, projects) in &inventory.sources {
            let root_storage = Storage { root_path: root.clone() };
            sprints.insert(root.clone(), crate::services::task_service::TaskService::sprint_lookup_for_root(&root_storage));
            for project in projects {
                configs.insert(
                    (root.clone(), project.clone()),
                    crate::config::resolution::config_for_project(root, Some(project))
                        .map_err(|error| invalid(format!("Relationship metadata configuration unavailable: {error}")))?,
                );
            }
        }
        Ok(Self { query: crate::services::task_list::QueryFolder { root: root.clone(), config, project }, storage, configs, sprints })
    }

    /// The tasks of folder `index` that `query` selects, unordered. The search
    /// text is matched by the caller, over every folder's tasks.
    fn matching<'a>(
        &self,
        index: usize,
        folders: &'a Folders,
        query: crate::services::task_list::TaskQuery,
        now: Timestamp,
    ) -> Vec<(String, crate::services::task_service::TaskView<&'a TaskRow>)> {
        let inventory = &folders.inventories[index];
        let storage = &self.storage;
        let crate::services::task_list::TaskQuery { filter, field_filters: unknown, options, config, exclude, releases, parents, agent, waiting } = query;
        let storage_filter = crate::storage::TaskFilter {
            status: filter.status.clone(),
            priority: filter.priority.clone(),
            task_type: filter.task_type.clone(),
            project: filter.project.clone(),
            tags: filter.tags.clone(),
            custom_fields: filter.custom_fields.clone(),
            deletion: filter.deletion,
            archived: filter.archived,
            sprints: Vec::new(),
        };
        let mut matching = Vec::new();
        for (id, records) in &inventory.records {
            let [Record { root, task: Some(task), .. }] = records.as_slice() else {
                continue;
            };
            let Ok(TaskId { project, .. }) = TaskId::parse(id) else {
                continue;
            };
            let sprints = self.sprints.get(root).and_then(|lookup| lookup.get(id));
            if folders.home(id) != index
                || filter.project.as_ref().is_some_and(|p| *p != project)
                || !crate::storage::search::StorageSearch::task_matches_filter(task.as_ref(), &storage_filter)
                || (!filter.sprints.is_empty() && !sprints.is_some_and(|orders| orders.keys().any(|s| filter.sprints.contains(s))))
                || releases.as_ref().is_some_and(|releases| !releases.matches(&task.releases))
            {
                continue;
            }
            let view = crate::services::task_service::TaskView::borrowed(task, sprints, &self.configs[&(root.clone(), project)], now);
            matching.push((id.clone(), view));
        }
        crate::services::task_list::apply_field_filters(&mut matching, &unknown, &config);
        crate::services::task_service::TaskService::filter_assignees(&mut matching, &filter);
        parents.apply(storage, &mut matching);
        crate::services::task_list::apply_agent_filter(storage, &mut matching, &agent);
        crate::services::task_list::apply_waiting_filter(&mut matching, waiting);
        crate::services::task_query::apply_smart_filters(&mut matching, &options, now);
        // Excluded filters (`-key:value`, DEV-5) leave tasks out of the matches.
        crate::services::task_list::remove_matching(storage, &exclude, &mut matching, now);
        matching
    }
}

/// The one task whose ID `text` is: whole, without the dash, or a number that
/// only one task has.
fn typed_task(text: &str, folders: &Folders, sources: &[FolderSource]) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let full = TaskId::parse(text).ok();
    let numeric = text.bytes().all(|byte| byte.is_ascii_digit());
    let number = text.parse::<u64>().ok();
    let ids = folders.ids();
    let mut candidates = ids.into_iter().filter(|key| {
        let Ok(id) = TaskId::parse(key) else {
            return false;
        };
        if sources[folders.home(key)].query.project.as_ref().is_some_and(|project| *project != id.project) {
            return false;
        }
        if let Some(full) = &full {
            return *full == id;
        }
        if numeric {
            return number == Some(id.number);
        }
        text.strip_prefix(&id.project)
            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()) && suffix.parse::<u64>().ok() == Some(id.number))
    });
    let only = candidates.next()?;
    (candidates.next().is_none() && folders.unique(only).is_some()).then(|| only.clone())
}

fn graph_task_summary(view: &crate::services::task_service::TaskView<&TaskRow>, id: &str) -> RelationshipTaskSummary {
    RelationshipTaskSummary {
        id: id.to_string(),
        title: view.task.title.clone(),
        status: view.status().clone(),
        priority: view.priority().clone(),
        task_type: view.task_type().clone(),
        task_state: Some(view.task_state.clone()),
        reporter: view.reporter().map(str::to_string),
        assignee: view.assignee().map(str::to_string),
        effort: view.task.effort.clone(),
        tags: view.task.tags.clone(),
        sprints: view.sprints.clone(),
        due_date: view.task.due_date.clone(),
        created: view.task.created.clone(),
        modified: view.modified().to_string(),
        custom_fields: view.task.custom_fields.to_map(),
    }
}

/// Incoming `blocks` is authoritative even before repair. Caller-supplied
/// depends_on is included for freshly projected, not-yet-persisted DTOs.
pub fn blocked_dependencies(storage: &Storage, id: &str, declared: &[String]) -> LoTaRResult<Vec<String>> {
    let graph = DependencyGraph::current(storage)?;
    let inventory = &graph.inventory;
    let key = inventory.key(id);
    let mut dependencies: BTreeSet<_> = declared.iter().map(|d| inventory.key(d)).collect();
    dependencies.extend(graph.incoming.get(&key).into_iter().flatten().cloned());
    let mut blocked = Vec::new();
    for dep in dependencies {
        if crate::services::external_tasks::parse(&dep).is_some() {
            // Unresolved counts as open (DEV-386).
            if !crate::services::external_tasks::resolve(&storage.root_path, &dep).is_ok_and(|task| task.done) {
                blocked.push(dep);
            }
            continue;
        }
        let done = match inventory.unique(&dep) {
            Some(record) if inventory.state(&dep) == "active" => task_is_done(record, &dep)?,
            _ => false,
        };
        if !done {
            blocked.push(dep);
        }
    }
    Ok(blocked)
}

/// A complete inventory and, per task, the tasks that depend on it.
struct DependencyGraph {
    pub(super) root: PathBuf,
    pub(super) writes: u64,
    pub(super) inventory: Inventory,
    incoming: BTreeMap<String, BTreeSet<String>>,
}

thread_local! {
    /// Open: the graph [`blocked_dependencies`] last read on this thread.
    static DEPENDENCY_MEMO: RefCell<Option<Option<Rc<DependencyGraph>>>> = const { RefCell::new(None) };
}

impl DependencyGraph {
    /// The memo's graph while it is open, the root matches and this thread
    /// wrote no task since it was read; else read and keep a fresh one.
    pub(super) fn current(storage: &Storage) -> LoTaRResult<Rc<Self>> {
        let writes = crate::storage::write_log::writes();
        let kept = DEPENDENCY_MEMO.with(|memo| memo.borrow().as_ref().and_then(|graph| graph.clone()));
        if let Some(graph) = kept.filter(|graph| graph.writes == writes && graph.root == storage.root_path) {
            return Ok(graph);
        }
        let inventory = snapshot_inventory(storage, None)?;
        if inventory.records.keys().any(|id| matches!(inventory.state(id), "ambiguous" | "unreadable")) {
            return Err(invalid("Dependency graph is incomplete or ambiguous"));
        }
        let mut incoming: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (source, target, kind) in inventory.assertions().into_keys() {
            if kind == RelationshipKind::Dependency {
                incoming.entry(target).or_default().insert(source);
            }
        }
        let graph = Rc::new(Self { root: storage.root_path.clone(), writes, inventory, incoming });
        DEPENDENCY_MEMO.with(|memo| {
            if let Some(kept) = memo.borrow_mut().as_mut() {
                *kept = Some(Rc::clone(&graph));
            }
        });
        Ok(graph)
    }
}

/// While open, [`blocked_dependencies`] reads the relationship inventory once
/// on this thread, and again only after the thread wrote a task: a manual
/// automation run checked each ticket with prerequisites against a fresh
/// read of every ticket, 22 s on 1100 tickets (DEV-1117). Meant for one
/// command: another process's writes stay unseen until a write here.
pub struct DependencyMemo {
    pub(super) owner: bool,
}

impl DependencyMemo {
    pub fn open() -> Self {
        let owner = DEPENDENCY_MEMO.with(|memo| {
            let mut memo = memo.borrow_mut();
            memo.is_none().then(|| *memo = Some(None)).is_some()
        });
        Self { owner }
    }
}

impl Drop for DependencyMemo {
    fn drop(&mut self) {
        if self.owner {
            DEPENDENCY_MEMO.with(|memo| memo.borrow_mut().take());
        }
    }
}

fn task_is_done(record: &Record, id: &str) -> LoTaRResult<bool> {
    let project = TaskId::parse(id).map_err(|e| invalid(e.to_string()))?.project;
    let config = crate::config::resolution::config_for_project(&record.root, Some(&project))
        .map_err(|e| invalid(format!("Relationship completion policy unavailable for '{id}': {e}")))?;
    let task = record.task.as_ref().ok_or_else(|| invalid(format!("Relationship task '{id}' is unreadable")))?;
    let status = if task.status.is_empty() { config.effective_default_status().unwrap_or_default() } else { task.status.clone() };
    Ok(crate::services::completion::effective_done_statuses(&config).contains(&crate::types::status_key(status.as_str())))
}
