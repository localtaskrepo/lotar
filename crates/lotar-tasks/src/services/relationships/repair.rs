//! Relationship repair: the issues a repair fixes and the planned task edits.

use super::*;

// Apply selected alias substitutions before deduplication, independently of
// request order. Batch repair deliberately keeps its combined normalization.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum RepairAction {
    PaddedAlias { owner: String, field: &'static str, target: String, raw: String },
    DuplicateAssertion { owner: String, field: &'static str, target: String },
    MissingMirror { owner: String, field: &'static str, target: String },
}

impl RepairAction {
    pub(super) fn assertion(&self) -> (&str, &str, &str) {
        match self {
            Self::PaddedAlias { owner, field, target, .. }
            | Self::DuplicateAssertion { owner, field, target }
            | Self::MissingMirror { owner, field, target } => (owner, field, target),
        }
    }

    pub(super) fn apply(&self, rel: &mut TaskRelationships, inventory: &Inventory) {
        let (_, field, target) = self.assertion();
        let scalar = match field {
            "parent" => Some(&mut rel.parent),
            "duplicate_of" => Some(&mut rel.duplicate_of),
            _ => None,
        };
        if let Some(scalar) = scalar {
            match self {
                Self::PaddedAlias { raw, .. } if scalar.as_ref() == Some(raw) => *scalar = Some(target.into()),
                Self::MissingMirror { .. } if scalar.is_none() => *scalar = Some(target.into()),
                _ => {}
            }
            return;
        }
        let values = match field {
            "blocks" => &mut rel.blocks,
            "depends_on" => &mut rel.depends_on,
            "children" => &mut rel.children,
            "related" => &mut rel.related,
            "fixes" => &mut rel.fixes,
            _ => unreachable!(),
        };
        match self {
            Self::PaddedAlias { raw, .. } => {
                for value in values.iter_mut().filter(|value| *value == raw) {
                    *value = target.into();
                }
            }
            Self::DuplicateAssertion { .. } => {
                let mut found = false;
                values.retain(|value| {
                    if inventory.key(value) != target {
                        return true;
                    }
                    let keep = !found;
                    found = true;
                    keep
                });
            }
            Self::MissingMirror { .. } => {
                if !values.iter().any(|value| inventory.key(value) == target) {
                    values.push(target.into());
                }
            }
        }
    }
}

fn repair_plan(storage: &Storage, inventory: &Inventory, project: Option<&str>) -> LoTaRResult<Edits> {
    let assertions = inventory.assertions();
    let one_sided_projects = one_sided_projects(inventory);
    let edges: BTreeSet<_> = assertions.keys().cloned().collect();
    let conflicting = conflicting_edges(&edges);
    let conflicted_tasks: BTreeSet<_> = conflicting.iter().flat_map(|e| [&e.0, &e.1]).collect();
    let mut tasks = BTreeMap::new();
    // Unknown assertions elsewhere could conceal a parent conflict or cycle.
    if inventory.records.keys().any(|id| matches!(inventory.state(id), "ambiguous" | "unreadable")) {
        return Ok(tasks);
    }
    for e in &edges {
        if project.is_some_and(|p| ![&e.0, &e.1].iter().any(|id| TaskId::parse(id).is_ok_and(|id| id.project == p))) {
            continue;
        }
        if inventory.active_local(&storage.root_path, &e.0).is_err()
            || inventory.active_local(&storage.root_path, &e.1).is_err()
            || conflicting.contains(e)
            || conflicted_tasks.contains(&e.0)
            || conflicted_tasks.contains(&e.1)
        {
            continue;
        }
        let skip_missing = one_sided(&one_sided_projects, e);
        for (owner, field, target) in mirrors(e) {
            // DEV-1405: an archived task is read-only, so its side is never repaired.
            if (skip_missing && !assertions[e].iter().any(|p| p.task_id == owner && p.field == field)) || read_only(inventory, &owner) {
                continue;
            }
            let task = edited_task(&mut tasks, inventory, &owner)?;
            repair_assertion(&mut task.relationships, field, &target, inventory);
        }
    }
    retain_changed(&mut tasks, inventory);
    Ok(tasks)
}

pub(super) fn selected_repair_plan(
    storage: &Storage,
    inventory: &Inventory,
    request: &RelationshipRepairRequest,
    resolver: Option<Resolver<'_>>,
    texts: Resolver<'_>,
) -> LoTaRResult<Edits> {
    if request.issue_ids.is_empty() {
        let project = request.project.as_deref();
        let mut tasks = repair_plan(storage, inventory, project)?;
        compact_history(inventory, project, &mut tasks, texts)?;
        return Ok(tasks);
    }
    let (issues, actions) = inspect_actions(inventory, resolver, &in_project(request.project.as_deref()))?;
    let scoped: BTreeSet<_> = scoped_issues(issues, request.project.as_deref()).into_iter().map(|issue| issue.id).collect();
    let mut tasks = BTreeMap::new();
    let mut selected = BTreeSet::new();
    for id in &request.issue_ids {
        if !scoped.contains(id) {
            // Unlooked-up issues of other repos' tickets are never safe.
            if resolver.is_none() {
                return Err(invalid(format!(
                    "Relationship issue '{id}' is unknown, stale, out of scope, or unsafe for automatic repair; refresh diagnostics and preview again"
                )));
            }
            return Err(invalid(format!("Unknown, stale, or out-of-scope relationship issue '{id}'; refresh diagnostics and preview again")));
        }
        let action = actions.get(id).ok_or_else(|| invalid(format!("Relationship issue '{id}' is unsafe for automatic repair")))?;
        selected.insert(action);
    }
    for action in selected {
        let (owner, _, _) = action.assertion();
        inventory.active_local(&storage.root_path, owner)?;
        let task = edited_task(&mut tasks, inventory, owner)?;
        action.apply(&mut task.relationships, inventory);
    }
    retain_changed(&mut tasks, inventory);
    Ok(tasks)
}

fn compact_history(inventory: &Inventory, project: Option<&str>, tasks: &mut Edits, texts: Resolver<'_>) -> LoTaRResult<()> {
    let mut ids = Vec::new();
    let mut sources = Vec::new();
    for (id, records) in &inventory.records {
        let [record] = records.as_slice() else {
            continue;
        };
        let Some(previous) = &record.task else {
            continue;
        };
        let Ok(parsed) = TaskId::parse(id) else {
            continue;
        };
        if record.root != inventory.local_root
            || project.is_some_and(|project| project != parsed.project)
            || previous.deleted_at.is_some()
            || previous.moved_to.is_some()
            || crate::storage::operations::ensure_writable(&record.root.join(&parsed.project), &record.path, id).is_err()
        {
            continue;
        }
        if previous.history_count > 0 {
            ids.push(id);
            sources.push(inventory.source(record)?);
        }
    }
    for (id, history) in ids.into_iter().zip(texts.compacted(&sources)?) {
        if history.is_some() {
            edited_task(tasks, inventory, id)?.history = history;
        }
    }
    Ok(())
}

/// `history` with legacy relationship snapshots compacted and the
/// `comment_added` markers dropped (DEV-1035: the comment carries its own time
/// and author); `None` when nothing changes.
pub(super) fn compacted_history(history: &[TaskChangeLogEntry]) -> Option<Vec<TaskChangeLogEntry>> {
    let mut changed = false;
    let compacted = history
        .iter()
        .filter_map(|entry| {
            let changes: Vec<_> = entry
                .changes
                .iter()
                .filter(|change| change.field != "comment_added")
                .map(|change| crate::services::history_compaction::compact_legacy_change(change).unwrap_or_else(|| change.clone()))
                .collect();
            if changes != entry.changes {
                changed = true;
            }
            (!changes.is_empty() || entry.changes.is_empty()).then(|| TaskChangeLogEntry { changes, ..entry.clone() })
        })
        .collect();
    changed.then_some(compacted)
}

/// The edit of `id` in `tasks`, taken from the inventory on first use.
pub(super) fn edited_task<'a>(tasks: &'a mut Edits, inventory: &Inventory, id: &str) -> LoTaRResult<&'a mut Edit> {
    Ok(match tasks.entry(id.to_string()) {
        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::btree_map::Entry::Vacant(entry) => entry.insert(inventory.active_task(id)?),
    })
}

/// Keeps only tasks whose relationships differ from the stored copy; a task the
/// inventory no longer resolves stays, so staging reports it.
fn retain_changed(tasks: &mut Edits, inventory: &Inventory) {
    tasks.retain(|id, task| inventory.unique(id).and_then(|record| record.task.as_ref()).is_none_or(|previous| previous.relationships != task.relationships));
}

fn repair_issues(inventory: &Inventory, request: &RelationshipRepairRequest) -> LoTaRResult<Vec<RelationshipIssue>> {
    Ok(scoped_issues(inspect(inventory, &in_project(request.project.as_deref()))?, request.project.as_deref())
        .into_iter()
        .filter(|issue| request.issue_ids.is_empty() || request.issue_ids.contains(&issue.id))
        .collect())
}

pub fn repair(storage: &Storage, request: &RelationshipRepairRequest) -> LoTaRResult<RelationshipRepairResponse> {
    validate_scope(storage, request.project.as_deref())?;
    if !request.apply {
        let inventory = snapshot_inventory(storage, request.project.as_deref())?;
        let tasks = selected_repair_plan(storage, &inventory, request, Some(Resolver::Direct), Resolver::Direct)?;
        return Ok(RelationshipRepairResponse {
            applied: false,
            changed_tasks: tasks.into_keys().collect(),
            revision: repair_revision(&inventory, request),
            issues: repair_issues(&inventory, request)?,
        });
    }
    let expected = request.revision.as_deref().ok_or_else(|| invalid("Repair application requires the preview revision"))?;
    let cache = RelationshipCache::warm(storage, &TaskRelationships::default());
    // Planned once without the locks, for the texts the plan and its writes read.
    let plan = |cache: &RelationshipCache| selected_repair_plan(storage, &Inventory::load(storage)?, request, None, Resolver::Cached(cache));
    let planned = plan(&cache).or_else(|_| {
        cache.prepare();
        plan(&cache)
    });
    if let Ok(tasks) = planned {
        cache.read_ahead(storage, tasks.keys().map(String::as_str));
    }
    with_cache(&cache, |cache| {
        let external = external_locks(storage, cache)?;
        let mut txn = MultiFileTransaction::begin_all(&storage.root_path, &[])?;
        validate_scope(storage, request.project.as_deref())?;
        let inventory = external.load(storage)?;
        if expected != repair_revision(&inventory, request) {
            return Err(invalid("Relationship repair preview is stale or has a different scope; preview again"));
        }
        // Other repos' tickets are not looked up under the locks: their
        // issues are never safe to repair (DEV-815).
        let tasks = selected_repair_plan(storage, &inventory, request, None, external.resolver())?;
        let changed_tasks = stage_tasks(&mut txn, storage, &inventory, tasks, external.resolver())?;
        let locks = txn.commit_retaining_locks_checked(|| external.verify(storage))?;
        let scan = external.scan(storage)?;
        drop(locks);
        drop(external);
        let inventory = scan.finish()?;
        emit_counterparts(storage, &changed_tasks);
        Ok(RelationshipRepairResponse {
            applied: true,
            changed_tasks,
            revision: repair_revision(&inventory, request),
            issues: repair_issues(&inventory, request)?,
        })
    })
}

pub(super) fn repair_revision(inventory: &Inventory, request: &RelationshipRepairRequest) -> String {
    let ids: BTreeSet<_> = request.issue_ids.iter().collect();
    let scope = serde_json::to_string(&(&request.project, ids)).expect("strings always serialize to JSON");
    blake3::hash(format!("{}:{scope}", inventory.revision).as_bytes()).to_hex().to_string()
}
