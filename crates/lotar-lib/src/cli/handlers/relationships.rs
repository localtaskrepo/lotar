use crate::cli::args::task::{AddRelationshipArgs, RelationshipKind, split_ids};
use crate::cli::handlers::CommandHandler;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::elsewhere::ReadTarget;
use crate::cli::handlers::task::mutation::{LoadedTask, load_task};
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::storage::identity::{NumberScope, is_bare_number};
use crate::types::TaskRelationships;
use crate::workspace::TasksDirectoryResolver;
use serde_json::{Map as JsonMap, Value as JsonValue};

pub fn execute_action(
    action: crate::cli::args::task::TaskRelationshipsAction,
    project: Option<&str>,
    resolver: &TasksDirectoryResolver,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    use crate::api_types::{
        RelationshipAddRequest, RelationshipGraphRequest, RelationshipLink, RelationshipMutationRequest, RelationshipOperation, RelationshipRepairRequest,
    };
    use crate::cli::args::task::TaskRelationshipsAction as Action;
    use crate::services::relationships;

    let storage = crate::storage::manager::Storage::try_open(&resolver.path).ok_or("Relationship snapshot unavailable: tasks directory does not exist")?;
    let project = project.map(|value| crate::utils::project::resolve_project_input(value, &resolver.path));
    let action = match action {
        Action::Add { id, targets, kind, expected_current, links } => {
            Action::Add { id, targets: split_ids(&targets), kind, expected_current, links: links.split_lists() }
        }
        other => other,
    };
    match action {
        Action::Check => {
            let report = relationships::check(&storage, project.as_deref())?;
            let blocking = !report.complete || report.issues.iter().any(|i| i.severity == "error");
            render_report(renderer, &report)?;
            if blocking {
                return Err("Relationship check found blocking findings or incomplete data".into());
            }
        }
        Action::Graph { root, depth, max_nodes, relationship_kinds, include_isolated, filter } => {
            let root = root.map(|id| resolve_id(&id, project.as_deref(), resolver)).transpose()?;
            let report = relationships::graph(
                &storage,
                &RelationshipGraphRequest {
                    project,
                    task_id: root,
                    depth: Some(depth),
                    max_nodes: Some(max_nodes),
                    // The shared task query in the web search syntax (DEV-236).
                    filters: if filter.is_empty() { Default::default() } else { [("query".to_string(), filter.join(" "))].into() },
                    relationship_kinds: if relationship_kinds.is_empty() {
                        None
                    } else {
                        Some(
                            relationship_kinds
                                .into_iter()
                                .map(|kind| serde_json::from_value(JsonValue::String(kind)).map_err(|e| e.to_string()))
                                .collect::<Result<_, _>>()?,
                        )
                    },
                    include_isolated,
                },
            )?;
            let incomplete =
                !report.complete || report.truncated || report.nodes.iter().any(|node| matches!(node.state.as_str(), "missing" | "unreadable" | "ambiguous"));
            render_report(renderer, &report)?;
            if incomplete {
                return Err("Relationship graph is incomplete or truncated".into());
            }
        }
        Action::Repair { apply, dry_run: _, expected_revision, issue_ids } => {
            let request = RelationshipRepairRequest { project, apply, revision: expected_revision, issue_ids };
            let report = repair(&storage, &request, &|note| renderer.log_info(note))?;
            render_report(renderer, &report)?;
        }
        Action::Add { targets, kind, links, .. } if link_count(&[], &links) > 0 && (kind.is_some() || !targets.is_empty()) => {
            return Err("Name the links either as <TARGET>... --kind <KIND> or with link flags such as --blocks <ID>, not both".into());
        }
        Action::Add { id, targets, kind, expected_current, links } if link_count(&targets, &links) > 1 => {
            if expected_current.is_some() {
                return Err("--expected-current works with a single link; replace a parent or duplicate in a call of its own".into());
            }
            let source = resolve_id(&id, project.as_deref(), resolver)?;
            let source_project = crate::storage::TaskId::parse(&source).map_err(|e| e.to_string())?.project;
            let scope = project.as_deref().map_or(NumberScope::Prefer(&source_project), NumberScope::Only);
            let links = requested_links(targets, kind, links)
                .into_iter()
                .map(|(kind, raw)| {
                    let target = match resolve_target(&raw, scope, resolver) {
                        // An ID that is none goes on as given: the refusal names it with the others.
                        Err(_) if !is_bare_number(&raw) => raw,
                        found => found?,
                    };
                    Ok(RelationshipLink { kind: relationship_field(kind), target })
                })
                .collect::<LoTaRResult<_>>()?;
            let report = add_links(&storage, &RelationshipAddRequest { source: source.clone(), links }, &|note| renderer.log_info(note))?;
            render_added(renderer, &source, &report);
        }
        action => {
            let (id, target, kind, operation, from_kind, expected) = match action {
                Action::Add { id, targets, kind, expected_current, links } => {
                    let (kind, target) = requested_links(targets, kind, links).pop().ok_or("Name a task to link: <TARGET>... --kind <KIND>")?;
                    (id, target, kind, RelationshipOperation::Add, None, expected_current)
                }
                Action::Remove { id, target, kind } => (id, target, kind, RelationshipOperation::Remove, None, None),
                Action::Move { id, target, from, to, expected_current } => (id, target, to, RelationshipOperation::ChangeKind, Some(from), expected_current),
                _ => unreachable!(),
            };
            let source = resolve_id(&id, project.as_deref(), resolver)?;
            let source_project = crate::storage::TaskId::parse(&source).map_err(|e| e.to_string())?.project;
            let scope = project.as_deref().map_or(NumberScope::Prefer(&source_project), NumberScope::Only);
            let target = resolve_target(&target, scope, resolver)?;
            // A parent in another repo (DEV-1063) is named as repo:ID here too.
            let expected_current = expected.map(|id| resolve_target(&id, scope, resolver)).transpose()?;
            let report = mutate(
                &storage,
                &RelationshipMutationRequest {
                    source,
                    target,
                    kind: relationship_field(kind),
                    operation,
                    from_kind: from_kind.map(relationship_field),
                    expected_current,
                },
                &|note| renderer.log_info(note),
            )?;
            render_report(renderer, &report)?;
        }
    }
    Ok(())
}

fn link_count(targets: &[String], links: &AddRelationshipArgs) -> usize {
    let AddRelationshipArgs { depends_on, blocks, related, parent, fixes, duplicate_of } = links;
    targets.len() + depends_on.len() + blocks.len() + related.len() + fixes.len() + usize::from(parent.is_some()) + usize::from(duplicate_of.is_some())
}

/// The links `relationships add` names, as given: `targets` of one `kind`,
/// or the link flags.
fn requested_links(targets: Vec<String>, kind: Option<RelationshipKind>, links: AddRelationshipArgs) -> Vec<(RelationshipKind, String)> {
    let AddRelationshipArgs { depends_on, blocks, related, parent, fixes, duplicate_of } = links;
    let flags = [
        (RelationshipKind::DependsOn, depends_on),
        (RelationshipKind::Blocks, blocks),
        (RelationshipKind::Related, related),
        (RelationshipKind::Parent, parent.into_iter().collect()),
        (RelationshipKind::Fixes, fixes),
        (RelationshipKind::DuplicateOf, duplicate_of.into_iter().collect()),
    ];
    kind.map(|kind| (kind, targets)).into_iter().chain(flags).flat_map(|(kind, ids)| ids.into_iter().map(move |id| (kind, id))).collect()
}

/// [`crate::services::relationships::add_links`], through the running
/// instance when one serves the folder.
fn add_links(
    storage: &crate::storage::manager::Storage,
    request: &crate::api_types::RelationshipAddRequest,
    note: &dyn Fn(&str),
) -> LoTaRResult<crate::api_types::RelationshipAddResponse> {
    let body = serde_json::to_value(request).map_err(|e| crate::errors::LoTaRError::SerializationError(e.to_string()))?;
    let project = crate::services::instance_writes::project_of(&storage.root_path, &request.source);
    crate::services::instance_writes::forward(&storage.root_path, project.as_deref(), note, "/api/relationships/add", &body, || {
        crate::services::relationships::add_links(storage, request)
    })
}

/// One line per link.
fn render_added(renderer: &OutputRenderer, source: &str, report: &crate::api_types::RelationshipAddResponse) {
    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(report);
        return;
    }
    for link in &report.links {
        let outcome = if link.added { "added" } else { "exists already" };
        renderer.emit_raw_stdout(format_args!("{source} {} {}: {outcome}", link.kind.name().replace('_', "-"), link.target));
    }
}

/// [`crate::services::relationships::mutate`], through the running instance
/// when one serves the folder (DEV-1171).
pub(crate) fn mutate(
    storage: &crate::storage::manager::Storage,
    request: &crate::api_types::RelationshipMutationRequest,
    note: &dyn Fn(&str),
) -> crate::errors::LoTaRResult<crate::api_types::RelationshipMutationResponse> {
    let body = serde_json::to_value(request).map_err(|e| crate::errors::LoTaRError::SerializationError(e.to_string()))?;
    let project = crate::services::instance_writes::project_of(&storage.root_path, &request.source);
    crate::services::instance_writes::forward(&storage.root_path, project.as_deref(), note, "/api/relationships/mutate", &body, || {
        crate::services::relationships::mutate(storage, request)
    })
}

/// [`crate::services::relationships::repair`]; one that applies its repairs
/// goes through the running instance when one serves the folder (DEV-1171).
/// A hub routes a write by its project, else to its own folder: an unscoped
/// repair names this folder in `?folder=`, its body still unscoped (DEV-1425).
pub(crate) fn repair(
    storage: &crate::storage::manager::Storage,
    request: &crate::api_types::RelationshipRepairRequest,
    note: &dyn Fn(&str),
) -> crate::errors::LoTaRResult<crate::api_types::RelationshipRepairResponse> {
    if !request.apply {
        return crate::services::relationships::repair(storage, request);
    }
    let body = serde_json::to_value(request).map_err(|e| crate::errors::LoTaRError::SerializationError(e.to_string()))?;
    let path = match request.project {
        Some(_) => "/api/relationships/repair".to_string(),
        None => crate::services::instance_writes::with_folder("/api/relationships/repair", &storage.root_path),
    };
    crate::services::instance_writes::forward(&storage.root_path, request.project.as_deref(), note, &path, &body, || {
        crate::services::relationships::repair(storage, request)
    })
}

/// The links `lotar add` stores with a new task, its IDs resolved as
/// `relationships add` resolves them (DEV-494).
pub(crate) fn new_task_relationships(args: AddRelationshipArgs, scope: NumberScope, resolver: &TasksDirectoryResolver) -> LoTaRResult<TaskRelationships> {
    let args = args.split_lists();
    let one = |raw: String| resolve_target(&raw, scope, resolver);
    let list = |values: Vec<String>| -> LoTaRResult<Vec<String>> {
        let mut ids = Vec::new();
        for raw in values {
            let id = resolve_target(&raw, scope, resolver)?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    };
    Ok(TaskRelationships {
        depends_on: list(args.depends_on)?,
        blocks: list(args.blocks)?,
        related: list(args.related)?,
        parent: args.parent.map(one).transpose()?,
        fixes: list(args.fixes)?,
        duplicate_of: args.duplicate_of.map(one).transpose()?,
        ..TaskRelationships::default()
    })
}

/// Each kind with links and its IDs, for the `add --dry-run` preview.
pub(crate) fn describe(relationships: &TaskRelationships) -> Vec<(&'static str, String)> {
    let single = |value: &Option<String>| value.iter().cloned().collect::<Vec<_>>();
    [
        ("depends-on", relationships.depends_on.clone()),
        ("blocks", relationships.blocks.clone()),
        ("related", relationships.related.clone()),
        ("parent", single(&relationships.parent)),
        ("fixes", relationships.fixes.clone()),
        ("duplicate-of", single(&relationships.duplicate_of)),
    ]
    .into_iter()
    .filter(|(_, ids)| !ids.is_empty())
    .map(|(kind, ids)| (kind, ids.join(", ")))
    .collect()
}

/// `repo:ID` names a task in another repo (DEV-386), anything else one here.
fn resolve_target(raw: &str, scope: NumberScope, resolver: &TasksDirectoryResolver) -> LoTaRResult<String> {
    match crate::services::external_tasks::canonical(raw) {
        Some(reference) => Ok(reference),
        None => {
            let projects = crate::cli::project::ProjectResolver::new(resolver)?;
            projects.validate_task_id_format(raw)?;
            canonical_id(&projects.full_task_id_in(raw, scope)?)
        }
    }
}

fn resolve_id(raw: &str, project: Option<&str>, resolver: &TasksDirectoryResolver) -> LoTaRResult<String> {
    let mut projects = crate::cli::project::ProjectResolver::new(resolver)?;
    projects.validate_task_id_format(raw)?;
    canonical_id(&projects.get_full_task_id(raw, project)?)
}

fn canonical_id(full: &str) -> LoTaRResult<String> {
    crate::storage::TaskId::parse(full).map(|id| id.canonical()).map_err(|e| e.to_string().into())
}

fn relationship_field(kind: RelationshipKind) -> crate::api_types::RelationshipField {
    use crate::api_types::RelationshipField as Api;
    use crate::cli::args::task::RelationshipKind as Cli;
    match kind {
        Cli::DependsOn => Api::DependsOn,
        Cli::Blocks => Api::Blocks,
        Cli::Related => Api::Related,
        Cli::Fixes => Api::Fixes,
        Cli::Parent => Api::Parent,
        Cli::Children => Api::Children,
        Cli::DuplicateOf => Api::DuplicateOf,
    }
}

fn render_report(renderer: &OutputRenderer, report: &impl serde::Serialize) -> LoTaRResult<()> {
    match renderer.format {
        OutputFormat::Json => renderer.emit_json(report),
        OutputFormat::Text => {
            let report = serde_json::to_value(report).map_err(|e| e.to_string())?;
            for key in ["revision", "complete", "truncated", "applied", "changed"] {
                if let Some(value) = report.get(key) {
                    let text = value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string());
                    renderer.emit_raw_stdout(format_args!("{key}: {text}"));
                }
            }
            for key in ["changed_tasks", "nodes", "edges", "issues"] {
                if let Some(entries) = report.get(key).and_then(JsonValue::as_array) {
                    renderer.emit_raw_stdout(format_args!("{key}: {}", entries.len()));
                    for entry in entries {
                        let text = if key == "issues" {
                            format!(
                                "{} [{}]: {}",
                                entry["severity"].as_str().unwrap_or_default(),
                                entry["code"].as_str().unwrap_or_default(),
                                entry["message"].as_str().unwrap_or_default()
                            )
                        } else if key == "edges" {
                            format!(
                                "{} --{}--> {}",
                                entry["source"].as_str().unwrap_or_default(),
                                entry["kind"].as_str().unwrap_or_default(),
                                entry["target"].as_str().unwrap_or_default()
                            )
                        } else if key == "nodes" {
                            format!(
                                "{} [{}] {}",
                                entry["id"].as_str().unwrap_or_default(),
                                entry["state"].as_str().unwrap_or_default(),
                                entry["title"].as_str().unwrap_or_default()
                            )
                        } else {
                            entry.as_str().unwrap_or_default().to_string()
                        };
                        renderer.emit_raw_stdout(format_args!("  {text}"));
                    }
                }
            }
        }
    }
    Ok(())
}

pub struct RelationshipsHandler;

pub struct RelationshipsArgs {
    pub task_id: String,
    pub kinds: Vec<RelationshipKind>,
    pub explicit_project: Option<String>,
}

impl CommandHandler for RelationshipsHandler {
    type Args = RelationshipsArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let project_hint = args.explicit_project.as_deref().or(project);

        let target = ReadTarget::find(&args.task_id, resolver)?;
        let mut ctx = TaskCommandContext::new_read_only(&target.resolver, project_hint, Some(&target.id))?;
        let LoadedTask { full_id, project_prefix, mut task } = load_task(&mut ctx, &target.id, project_hint).map_err(|e| target.explain(e.to_string()))?;
        target.announce(renderer);

        // Links to moved tasks show their current IDs, as `lotar show` does.
        let moves = crate::storage::moves::MoveResolver::new(&target.resolver.path);
        crate::storage::moves::current_relationships(&moves, &mut task.relationships);
        let filtered = filter_relationships(&task.relationships, &args.kinds);
        render_relationships(renderer, &target.resolver.path, &full_id, &project_prefix, &args.kinds, &filtered);
        Ok(())
    }
}

fn should_include(kinds: &[RelationshipKind], candidate: RelationshipKind) -> bool {
    kinds.is_empty() || kinds.contains(&candidate)
}

fn filter_relationships(relationships: &TaskRelationships, kinds: &[RelationshipKind]) -> TaskRelationships {
    let mut filtered = relationships.clone();

    if !should_include(kinds, RelationshipKind::DependsOn) {
        filtered.depends_on.clear();
    }
    if !should_include(kinds, RelationshipKind::Blocks) {
        filtered.blocks.clear();
    }
    if !should_include(kinds, RelationshipKind::Related) {
        filtered.related.clear();
    }
    if !should_include(kinds, RelationshipKind::Parent) {
        filtered.parent = None;
    }
    if !should_include(kinds, RelationshipKind::Children) {
        filtered.children.clear();
    }
    if !should_include(kinds, RelationshipKind::Fixes) {
        filtered.fixes.clear();
    }
    if !should_include(kinds, RelationshipKind::DuplicateOf) {
        filtered.duplicate_of = None;
    }

    filtered.depends_on.sort();
    filtered.blocks.sort();
    filtered.related.sort();
    filtered.children.sort();
    filtered.fixes.sort();

    filtered
}

enum RelationshipValue {
    Single(String),
    Many(Vec<String>),
}

fn collect_entries(source: &TaskRelationships) -> Vec<(RelationshipKind, RelationshipValue)> {
    let mut entries = Vec::new();
    const ORDER: &[RelationshipKind] = &[
        RelationshipKind::Parent,
        RelationshipKind::Children,
        RelationshipKind::DependsOn,
        RelationshipKind::Blocks,
        RelationshipKind::Related,
        RelationshipKind::Fixes,
        RelationshipKind::DuplicateOf,
    ];

    for kind in ORDER {
        match kind {
            RelationshipKind::Parent => {
                if let Some(value) = &source.parent {
                    entries.push((RelationshipKind::Parent, RelationshipValue::Single(value.clone())));
                }
            }
            RelationshipKind::Children => {
                if !source.children.is_empty() {
                    entries.push((RelationshipKind::Children, RelationshipValue::Many(source.children.clone())));
                }
            }
            RelationshipKind::DependsOn => {
                if !source.depends_on.is_empty() {
                    entries.push((RelationshipKind::DependsOn, RelationshipValue::Many(source.depends_on.clone())));
                }
            }
            RelationshipKind::Blocks => {
                if !source.blocks.is_empty() {
                    entries.push((RelationshipKind::Blocks, RelationshipValue::Many(source.blocks.clone())));
                }
            }
            RelationshipKind::Related => {
                if !source.related.is_empty() {
                    entries.push((RelationshipKind::Related, RelationshipValue::Many(source.related.clone())));
                }
            }
            RelationshipKind::Fixes => {
                if !source.fixes.is_empty() {
                    entries.push((RelationshipKind::Fixes, RelationshipValue::Many(source.fixes.clone())));
                }
            }
            RelationshipKind::DuplicateOf => {
                if let Some(value) = &source.duplicate_of {
                    entries.push((RelationshipKind::DuplicateOf, RelationshipValue::Single(value.clone())));
                }
            }
        }
    }

    entries
}

fn render_relationships(
    renderer: &OutputRenderer,
    tasks_root: &std::path::Path,
    task_id: &str,
    project: &str,
    kinds: &[RelationshipKind],
    relationships: &TaskRelationships,
) {
    let entries = collect_entries(relationships);

    let message = if entries.is_empty() {
        if kinds.is_empty() {
            format!("Task {} has no relationships recorded", task_id)
        } else {
            let requested = kinds.iter().map(|kind| kind.as_kebab()).collect::<Vec<_>>().join(", ");
            format!("Task {} has no relationships matching {}", task_id, requested)
        }
    } else {
        format!("Task {} relationships", task_id)
    };

    match renderer.format {
        OutputFormat::Json => {
            let mut root = JsonMap::new();
            root.insert("status".to_string(), JsonValue::String("success".to_string()));
            root.insert("message".to_string(), JsonValue::String(message));
            root.insert("task_id".to_string(), JsonValue::String(task_id.to_string()));
            if !project.trim().is_empty() {
                root.insert("project".to_string(), JsonValue::String(project.to_string()));
            }
            if !kinds.is_empty() {
                let kinds_values = kinds.iter().map(|kind| JsonValue::String(kind.as_kebab().to_string())).collect();
                let mut filters = JsonMap::new();
                filters.insert("kinds".to_string(), JsonValue::Array(kinds_values));
                root.insert("filters".to_string(), JsonValue::Object(filters));
            }

            let mut rel_map = JsonMap::new();
            for (kind, value) in entries {
                match value {
                    RelationshipValue::Single(val) => {
                        rel_map.insert(kind.as_snake().to_string(), JsonValue::String(val));
                    }
                    RelationshipValue::Many(list) => {
                        rel_map.insert(kind.as_snake().to_string(), JsonValue::Array(list.into_iter().map(JsonValue::String).collect::<Vec<_>>()));
                    }
                }
            }
            root.insert("relationships".to_string(), JsonValue::Object(rel_map));
            // Tasks in other repos (DEV-386), resolved now.
            let mut cross_repo = JsonMap::new();
            for raw in relationships.depends_on.iter().chain(&relationships.related).chain(&relationships.children).chain(&relationships.parent) {
                let Some(reference) = crate::services::external_tasks::canonical(raw) else {
                    continue;
                };
                let entry = match crate::services::external_tasks::resolve(tasks_root, &reference) {
                    Ok(task) => serde_json::json!({ "title": task.title, "status": task.status, "done": task.done, "url": task.url }),
                    Err(reason) => serde_json::json!({ "unresolved": reason }),
                };
                cross_repo.insert(reference, entry);
            }
            if !cross_repo.is_empty() {
                root.insert("cross_repo".to_string(), JsonValue::Object(cross_repo));
            }

            let payload = JsonValue::Object(root);
            renderer.emit_json(&payload);
        }
        OutputFormat::Text => {
            if entries.is_empty() {
                renderer.emit_success(&message);
                return;
            }
            renderer.emit_success(&message);
            for (kind, value) in entries {
                match value {
                    RelationshipValue::Single(val) => {
                        renderer.emit_raw_stdout(format_args!("  {}: {}", kind.as_kebab(), crate::services::external_tasks::describe(tasks_root, &val)));
                    }
                    RelationshipValue::Many(list) => {
                        renderer.emit_raw_stdout(format_args!("  {}:", kind.as_kebab()));
                        for item in list {
                            renderer.emit_raw_stdout(format_args!("    - {}", crate::services::external_tasks::describe(tasks_root, &item)));
                        }
                    }
                }
            }
        }
    }
}
