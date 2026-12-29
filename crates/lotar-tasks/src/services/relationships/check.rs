//! Relationship checks: the issues of an inventory, local and across repositories.

use super::*;

/// The issues; other repos' tickets are looked up only for tasks `in_scope`,
/// whose issues the caller keeps (DEV-1373).
pub(super) fn inspect(inventory: &Inventory, in_scope: &dyn Fn(&str) -> bool) -> LoTaRResult<Vec<RelationshipIssue>> {
    inspect_actions(inventory, Some(Resolver::Direct), in_scope).map(|(issues, _)| issues)
}

/// Whether task `id` is in `project`, or any project without one.
pub(super) fn in_project(project: Option<&str>) -> impl Fn(&str) -> bool + '_ {
    move |id| project.is_none_or(|p| TaskId::parse(id).is_ok_and(|id| id.project == p))
}

type Inspection = (Vec<RelationshipIssue>, BTreeMap<String, RepairAction>);

/// The issues and the repairs of the safe ones. Without a `resolver`, other
/// repos' tickets are not looked up: their issues (never safe) are left out,
/// as are those of tasks not `in_scope`.
pub(super) fn inspect_actions(inventory: &Inventory, resolver: Option<Resolver<'_>>, in_scope: &dyn Fn(&str) -> bool) -> LoTaRResult<Inspection> {
    let assertions = inventory.assertions();
    let one_sided_projects = one_sided_projects(inventory);
    let edges: BTreeSet<Edge> = assertions.keys().cloned().collect();
    let conflicting = conflicting_edges(&edges);
    let conflicted_tasks: BTreeSet<_> = conflicting.iter().flat_map(|e| [&e.0, &e.1]).collect();
    let mut parent_counts = BTreeMap::new();
    for e in edges.iter().filter(|e| e.2 == RelationshipKind::Hierarchy) {
        *parent_counts.entry(&e.1).or_insert(0usize) += 1;
    }
    let mut issues = Vec::new();
    let mut actions = BTreeMap::new();
    let fully_known = inventory.records.keys().all(|id| !matches!(inventory.state(id), "ambiguous" | "unreadable"));
    for id in inventory.records.keys() {
        let state = inventory.state(id);
        if state == "ambiguous" || state == "unreadable" {
            issues.push(issue(state, vec![id.clone()], false, format!("Task '{id}' is {state}")));
        }
    }
    issues.extend(cross_repo_issues(inventory, resolver, in_scope)?);
    for (e, provenance) in &assertions {
        let tasks = vec![e.0.clone(), e.1.clone()];
        let valid = inventory.state(&e.0) == "active" && inventory.state(&e.1) == "active";
        // Soft delete keeps a ticket's links so restore brings them back
        // (DEV-971): they are warnings, not errors, until then.
        let tombstoned = !valid && [&e.0, &e.1].iter().all(|id| matches!(inventory.state(id), "active" | "deleted"));
        let finding = |code: &str, repairable: bool, message: String| {
            let mut finding = issue(code, tasks.clone(), repairable, message);
            if tombstoned {
                finding.severity = "warning".into();
            }
            finding
        };
        for id in [&e.0, &e.1] {
            let state = inventory.state(id);
            if state != "active" {
                issues.push(finding(state, false, format!("Relationship endpoint '{id}' is {state}")));
            }
        }
        let conflict = conflicting.contains(e);
        if conflict {
            let code = if e.0 == e.1 {
                "self_link"
            } else if e.2 == RelationshipKind::Hierarchy && parent_counts[&e.1] > 1 {
                "parent_conflict"
            } else {
                "cycle"
            };
            issues.push(issue(code, tasks.clone(), false, format!("Conflicting {:?} relationship {} -> {}", e.2, e.0, e.1)));
        }
        let local_pair =
            inventory.unique(&e.0).zip(inventory.unique(&e.1)).is_some_and(|(a, b)| a.root == inventory.local_root && b.root == inventory.local_root);
        let safe = valid && !conflict && local_pair && fully_known && !conflicted_tasks.contains(&e.0) && !conflicted_tasks.contains(&e.1);
        for (owner, field, target) in mirrors(e) {
            let found: Vec<_> = provenance.iter().filter(|p| p.task_id == owner && p.field == field).collect();
            // Links to an archived task are written on the active side only
            // (DEV-1405).
            if found.is_empty() && !one_sided(&one_sided_projects, e) && !read_only(inventory, &owner) {
                let diagnostic = finding("missing_mirror", safe, format!("Missing {owner}.{field} = {target}"));
                if safe {
                    actions.insert(diagnostic.id.clone(), RepairAction::MissingMirror { owner: owner.clone(), field, target: target.clone() });
                }
                issues.push(diagnostic);
            }
            if found.len() > 1 {
                let diagnostic = finding("duplicate_assertion", safe, format!("Duplicate {owner}.{field} = {target}"));
                if safe {
                    actions.insert(diagnostic.id.clone(), RepairAction::DuplicateAssertion { owner: owner.clone(), field, target: target.clone() });
                }
                issues.push(diagnostic);
            }
            for p in found {
                // Only padded spellings: an old ID of a moved task is a valid
                // reference that resolves at run time (DEV-183).
                let padded = TaskId::parse(&p.value).is_ok_and(|id| id.canonical() == target);
                if p.value != target && padded && inventory.unique(&p.value).is_some() {
                    let diagnostic = finding("padded_alias", safe, format!("Canonicalize {owner}.{field}: {} -> {target}", p.value));
                    if safe {
                        actions.insert(
                            diagnostic.id.clone(),
                            RepairAction::PaddedAlias { owner: owner.clone(), field, target: target.clone(), raw: p.value.clone() },
                        );
                    }
                    issues.push(diagnostic);
                }
            }
        }
    }
    Ok((issues, actions))
}

/// Every relationship field with its values.
pub(super) fn field_values(rel: &TaskRelationships) -> [(&'static str, Vec<&String>); 7] {
    [
        ("depends_on", rel.depends_on.iter().collect()),
        ("related", rel.related.iter().collect()),
        ("blocks", rel.blocks.iter().collect()),
        ("children", rel.children.iter().collect()),
        ("fixes", rel.fixes.iter().collect()),
        ("parent", rel.parent.iter().collect()),
        ("duplicate_of", rel.duplicate_of.iter().collect()),
    ]
}

/// Warnings for cross-repo references (DEV-386) that do not resolve now or
/// sit in a field that cannot hold them. The other repo may only be
/// unavailable for a while, so they never fail a check. Only tasks `in_scope`
/// are looked at, and each ticket is looked up once: a workspace holds
/// thousands of such references, and looking each up for every graph took the
/// Dependencies page 28 s on standards (DEV-1373).
fn cross_repo_issues(inventory: &Inventory, resolver: Option<Resolver<'_>>, in_scope: &dyn Fn(&str) -> bool) -> LoTaRResult<Vec<RelationshipIssue>> {
    let Some(resolver) = resolver else {
        return Ok(Vec::new());
    };
    let mut issues = Vec::new();
    let mut resolved = BTreeMap::new();
    let mut tasks_dirs = BTreeMap::new();
    for (id, records) in inventory.records.iter().filter(|(id, _)| in_scope(id)) {
        let [Record { root, task: Some(task), .. }] = records.as_slice() else {
            continue;
        };
        for (field, values) in field_values(&task.relationships) {
            for reference in values.into_iter().filter_map(|raw| crate::services::external_tasks::canonical(raw)) {
                let problem = if CROSS_REPO_FIELDS.contains(&field) {
                    let result = match resolver {
                        Resolver::Direct => resolve_once(&mut tasks_dirs, &mut resolved, root, &reference),
                        Resolver::Cached(_) => resolver.resolve(root, &reference)?,
                    };
                    result.err().map(|reason| ("external_unresolved", format!("{id}.{field} = {reference} is unresolved: {reason}")))
                } else {
                    Some(("external_field", format!("{id}.{field} = {reference}: a task in another repo can only be in {CROSS_REPO_FIELD_NAMES}")))
                };
                if let Some((code, message)) = problem {
                    let mut finding = issue(code, vec![id.clone()], false, message);
                    finding.severity = "warning".into();
                    issues.push(finding);
                }
            }
        }
    }
    Ok(issues)
}

/// [`crate::services::external_tasks::resolve`] of `reference` from tasks
/// `root`, each repo binding read once per root and each ticket once per
/// tasks folder it lives in: sibling roots sharing a repo share its reads,
/// roots that point the same name elsewhere do not (DEV-1373).
fn resolve_once(
    tasks_dirs: &mut BTreeMap<(PathBuf, String), Result<PathBuf, String>>,
    resolved: &mut BTreeMap<(PathBuf, String), Result<(), String>>,
    root: &Path,
    reference: &str,
) -> Result<(), String> {
    let (repo, _) = crate::services::external_tasks::parse(reference).ok_or_else(|| format!("'{reference}' is not a repo:ID reference"))?;
    let dir = tasks_dirs
        .entry((root.to_path_buf(), repo.clone()))
        .or_insert_with(|| crate::services::external_tasks::tasks_dir(root, &repo).map(|dir| canonical_root(&dir)))
        .clone()?;
    // The reason names the repo, so its name is part of the key.
    resolved
        .entry((dir.clone(), reference.to_string()))
        .or_insert_with(|| crate::services::external_tasks::resolve_with(reference, |_| Ok(dir)).map(|_| ()))
        .clone()
}

pub fn check(storage: &Storage, project: Option<&str>) -> LoTaRResult<RelationshipCheckResponse> {
    check_folders(std::slice::from_ref(&storage.root_path), project)
}

/// [`check`] over every project of several tasks folders: all their issues,
/// complete only when each folder's check is. A folder that can't be read
/// fails the check, by name (DEV-2314).
pub fn check_in_folders(roots: &[PathBuf]) -> LoTaRResult<RelationshipCheckResponse> {
    check_folders(roots, None)
}

fn check_folders(roots: &[PathBuf], project: Option<&str>) -> LoTaRResult<RelationshipCheckResponse> {
    let folders = Folders::load(roots, project)?;
    let issues = scoped_issues(folders.issues(&in_project(project))?, project);
    let complete = folders.fully_known() && !issues.iter().any(|i| i.code == "missing");
    Ok(RelationshipCheckResponse { issues, revision: folders.revision(), complete })
}

/// A coherent inventory: its task files read and hashed under the snapshot
/// locks, parsed once they are released. What readers do with it (resolving
/// other repos' tickets, reading configuration) needs no lock either; under
/// them it once kept CLI and web UI writes waiting for seconds (DEV-815).
pub(super) fn snapshot_inventory(storage: &Storage, project: Option<&str>) -> LoTaRResult<Inventory> {
    let snapshot = snapshot_locks(storage)?;
    validate_scope(storage, project)?;
    let scan = snapshot.scan(storage)?;
    drop(snapshot);
    scan.finish()
}

/// The prefix of the project a request's `project` names, here or in a
/// workspace nested next to this one: by its prefix, else by its name. The
/// exact spelling of a prefix wins over another letter case (DEV-2166). A name
/// without a project stays as typed, for the check, graph or repair to refuse.
pub fn named_scope(storage: &Storage, project: Option<String>) -> Option<String> {
    project.map(|typed| {
        let name = typed.trim();
        let prefixes = crate::utils::project::workspace_prefixes(&storage.root_path);
        let lower = name.to_lowercase();
        let prefix = prefixes.iter().find(|prefix| *prefix == name).or_else(|| prefixes.iter().find(|prefix| prefix.to_lowercase() == lower));
        prefix.cloned().or_else(|| crate::utils::project::find_project_here_or_nested(name, &storage.root_path)).unwrap_or(typed)
    })
}

pub(super) fn validate_scope(storage: &Storage, project: Option<&str>) -> LoTaRResult<()> {
    let Some(project) = project else {
        return Ok(());
    };
    crate::storage::safety::validate_project_prefix(project).map_err(invalid)?;
    for root in roots(storage)? {
        if MultiFileTransaction::project_prefixes(&root)?.iter().any(|prefix| prefix == project) {
            return Ok(());
        }
    }
    Err(invalid(format!("Relationship project scope '{project}' does not exist")))
}

pub(super) fn scoped_issues(issues: Vec<RelationshipIssue>, project: Option<&str>) -> Vec<RelationshipIssue> {
    issues.into_iter().filter(|i| project.is_none_or(|p| i.tasks.iter().any(|id| TaskId::parse(id).is_ok_and(|id| id.project == p)))).collect()
}
