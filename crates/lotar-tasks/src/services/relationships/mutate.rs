//! Relationship edits: one task's links changed, mirrored and validated.

use super::*;

fn change_assertion(rel: &mut TaskRelationships, field: &str, target: &str, add: bool, inventory: &Inventory) {
    let scalar = match field {
        "parent" => Some(&mut rel.parent),
        "duplicate_of" => Some(&mut rel.duplicate_of),
        _ => None,
    };
    if let Some(scalar) = scalar {
        if add {
            *scalar = Some(target.into());
        } else if scalar.as_deref().is_some_and(|raw| inventory.key(raw) == target) {
            *scalar = None;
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
    if add {
        if !values.iter().any(|raw| inventory.key(raw) == target) {
            values.push(target.into());
        }
    } else {
        values.retain(|raw| inventory.key(raw) != target);
    }
}

pub(super) fn repair_assertion(rel: &mut TaskRelationships, field: &str, target: &str, inventory: &Inventory) {
    match field {
        "parent" => {
            rel.parent = Some(target.into());
            return;
        }
        "duplicate_of" => {
            rel.duplicate_of = Some(target.into());
            return;
        }
        _ => {}
    }
    let values = match field {
        "blocks" => &mut rel.blocks,
        "depends_on" => &mut rel.depends_on,
        "children" => &mut rel.children,
        "related" => &mut rel.related,
        "fixes" => &mut rel.fixes,
        _ => unreachable!(),
    };
    let mut found = false;
    values.retain_mut(|raw| {
        if inventory.key(raw) != target {
            return true;
        }
        if found {
            return false;
        }
        found = true;
        *raw = target.into();
        true
    });
    if !found {
        values.push(target.into());
    }
}

/// Whether `id` is archived and no force guard is open (DEV-4).
pub(super) fn read_only(inventory: &Inventory, id: &str) -> bool {
    inventory.unique(id).is_some_and(|record| {
        TaskId::parse(id).is_ok_and(|parsed| crate::storage::operations::ensure_writable(&record.root.join(&parsed.project), &record.path, id).is_err())
    })
}

/// Write `e` to the tasks that list it: added when `focus` names the task
/// being edited, removed when it is `None`.
pub(super) fn apply_edge(inventory: &Inventory, root: &Path, tasks: &mut Edits, e: &Edge, focus: Option<&str>) -> LoTaRResult<()> {
    let add = focus.is_some();
    let mut sides = mirrors(e);
    if let Some(focus) = focus
        && sides.iter().any(|(side, _, _)| side == focus)
    {
        // DEV-16: with reciprocal links off, an added link is written only to
        // the task being edited. Removing still clears both sides, because a
        // link stays in place while either task lists it.
        if !reciprocal_links(root, focus) {
            sides.retain(|(side, _, _)| side == focus);
        }
        // DEV-1405: an archived task is read-only, so the other side of a
        // link to it is not written; the edited task's side holds the link.
        sides.retain(|(side, _, _)| side == focus || !read_only(inventory, side));
    }
    for (owner, field, target) in sides {
        // Missing/corrupt targets can be detached from the surviving task,
        // but are never guessed, rewritten, or resurrected.
        if !add {
            let Some(record) = inventory.unique(&owner) else {
                if inventory.state(&owner) == "ambiguous" {
                    return Err(invalid(format!("Cannot completely remove relationship from ambiguous task '{owner}'")));
                }
                continue;
            };
            let Some(task) = &record.task else {
                continue;
            };
            if !assertions(&owner, &task.relationships, inventory).iter().any(|(old, old_field, _)| old == e && *old_field == field) {
                continue;
            }
            if task.deleted_at.is_some() {
                return Err(invalid(format!("Cannot completely remove relationship asserted by deleted task '{owner}'; restore it first")));
            }
        }
        inventory.active_local(root, &owner)?;
        let task = edited_task(tasks, inventory, &owner)?;
        change_assertion(&mut task.relationships, field, &target, add, inventory);
    }
    Ok(())
}

/// Refuse links that can't be added. `focus` is the task being edited: the
/// error names a link as that task lists it.
pub(super) fn validate_additions(inventory: &Inventory, root: &Path, before: &BTreeSet<Edge>, after: &BTreeSet<Edge>, focus: &str) -> LoTaRResult<()> {
    let conflicting = conflicting_edges(after);
    for e in after.difference(before) {
        inventory.active_local(root, &e.0)?;
        inventory.active_local(root, &e.1)?;
        if conflicting.contains(e) {
            return Err(invalid(conflict(e, after, focus)));
        }
    }
    // Unknown local tasks could conceal a cycle or a second parent. Removal
    // and unrelated metadata edits remain possible despite legacy corruption.
    if after.difference(before).next().is_some() && inventory.records.keys().any(|id| matches!(inventory.state(id), "ambiguous" | "unreadable")) {
        return Err(invalid("Relationship additions require a complete, unambiguous task inventory"));
    }
    Ok(())
}

const SELF_LINK: &str = "links the task to itself";
const CYCLE: &str = "creates a cycle";

/// Why the conflicting link `e` is refused, seen from the task `focus`.
fn conflict(e: &Edge, edges: &BTreeSet<Edge>, focus: &str) -> String {
    let (id, _) = holder(e);
    if e.0 != e.1
        && let Some(other) = edges.iter().find(|other| *other != e && same_slot(other, e))
    {
        return has_already(id, e.2, holder(other).1);
    }
    let (kind, target) = match e.2 {
        RelationshipKind::Dependency if e.1 == focus => ("depends-on", &e.0),
        RelationshipKind::Dependency => ("blocks", &e.1),
        RelationshipKind::Hierarchy if e.1 == focus => ("parent", &e.0),
        RelationshipKind::Hierarchy => ("children", &e.1),
        RelationshipKind::Related => ("related", &e.1),
        RelationshipKind::Fixes => ("fixes", &e.1),
        RelationshipKind::Duplicate => ("duplicate-of", &e.1),
    };
    let source = if target == &e.0 { &e.1 } else { &e.0 };
    format!("{source} {kind} {target} {}", if e.0 == e.1 { SELF_LINK } else { CYCLE })
}

/// For a parent or duplicate link, the task that can have only one of them
/// and the one it has.
fn holder(e: &Edge) -> (&str, &str) {
    if e.2 == RelationshipKind::Hierarchy { (&e.1, &e.0) } else { (&e.0, &e.1) }
}

/// Whether both links are the one parent, or the one duplicate, of a task.
fn same_slot(a: &Edge, b: &Edge) -> bool {
    a.2 == b.2 && matches!(a.2, RelationshipKind::Hierarchy | RelationshipKind::Duplicate) && holder(a).0 == holder(b).0
}

/// Stage reciprocal differences in an existing task transaction. The primary
/// task is staged by its caller, preserving its ordinary history/automation.
/// Returns counterpart IDs whose events must be emitted after commit.
pub(crate) fn stage_task_change(
    txn: &mut MultiFileTransaction,
    storage: &Storage,
    id: &str,
    previous: &TaskRelationships,
    candidate: &TaskRelationships,
    external: Option<&ExternalSnapshot>,
) -> LoTaRResult<Vec<String>> {
    if previous == candidate {
        return Ok(Vec::new());
    }
    let (inventory, old, new) = plan_task_change(storage, id, previous, candidate, external)?;
    let mut tasks = BTreeMap::new();
    for e in old.difference(&new) {
        apply_edge(&inventory, &storage.root_path, &mut tasks, e, None)?;
    }
    for e in new.difference(&old) {
        apply_edge(&inventory, &storage.root_path, &mut tasks, e, Some(id))?;
    }
    tasks.remove(id);
    stage_tasks(txn, storage, &inventory, tasks, external.map_or(Resolver::Direct, ExternalSnapshot::resolver))
}

/// Check a new task's links the way creating it does, without writing:
/// `lotar add --dry-run` fails where `lotar add` would (DEV-494).
pub fn check_new_task(storage: &Storage, id: &str, candidate: &TaskRelationships) -> LoTaRResult<()> {
    plan_task_change(storage, id, &TaskRelationships::default(), candidate, None).map(|_| ())
}

/// The inventory and the old and new edges of a task's relationship
/// change, after checking the additions.
type EdgePlan = (Inventory, BTreeSet<Edge>, BTreeSet<Edge>);

fn plan_task_change(
    storage: &Storage,
    id: &str,
    previous: &TaskRelationships,
    candidate: &TaskRelationships,
    external: Option<&ExternalSnapshot>,
) -> LoTaRResult<EdgePlan> {
    let resolver = external.map_or(Resolver::Direct, ExternalSnapshot::resolver);
    validate_cross_repo(&storage.root_path, previous, candidate, resolver)?;
    let mut inventory = if let Some(external) = external { external.load(storage)? } else { Inventory::load(storage)? };
    // A newly allocated task does not exist physically until the transaction
    // commits; include only its identity in the candidate graph.
    if !inventory.records.contains_key(id) {
        let parsed = TaskId::parse(id).map_err(|e| invalid(e.to_string()))?;
        let path = storage.root_path.join(&parsed.project).join(format!("{}.yml", parsed.number));
        let task = Some(Arc::new(TaskRow::of(&Task::default(), Arc::from(path.as_path()))));
        inventory.records.insert(id.into(), vec![Record { root: canonical_root(&storage.root_path), path, task }]);
    }
    let before: BTreeSet<_> = inventory.assertions().keys().cloned().collect();
    let old: BTreeSet<_> = assertions(id, previous, &inventory).into_iter().map(|a| a.0).collect();
    let new: BTreeSet<_> = assertions(id, candidate, &inventory).into_iter().map(|a| a.0).collect();
    let mut after = before.clone();
    for e in old.difference(&new) {
        after.remove(e);
    }
    after.extend(new.iter().cloned());
    validate_additions(&inventory, &storage.root_path, &before, &after, id)?;
    Ok((inventory, old, new))
}

/// The fields that may name a task in another repo: `depends_on` and
/// `related` (DEV-386), `parent` and `children` for epics across repos
/// (DEV-1063).
pub(super) const CROSS_REPO_FIELDS: [&str; 4] = ["depends_on", "related", "parent", "children"];

pub(super) const CROSS_REPO_FIELD_NAMES: &str = "depends_on, related, parent or children";

/// Cross-repo references (DEV-386) go only in [`CROSS_REPO_FIELDS`],
/// and a new one must name a task that resolves. Existing ones stay as
/// they are, resolved or not, so they never block unrelated edits. Under
/// the storage locks they come from what was resolved before (DEV-815).
fn validate_cross_repo(local_root: &Path, previous: &TaskRelationships, candidate: &TaskRelationships, resolver: Resolver<'_>) -> LoTaRResult<()> {
    let external = |values: Vec<&String>| values.into_iter().filter_map(|raw| crate::services::external_tasks::canonical(raw)).collect::<BTreeSet<_>>();
    // Every reference the cache misses is recorded before the write tries
    // again, so it needs one more attempt, not one per reference.
    let mut missed = None;
    for ((field, old), (_, new)) in field_values(previous).into_iter().zip(field_values(candidate)) {
        let old = external(old);
        for reference in external(new).difference(&old) {
            if !CROSS_REPO_FIELDS.contains(&field) {
                return Err(invalid(format!("Task '{reference}' in another repo can only be in {CROSS_REPO_FIELD_NAMES}, not {field}")));
            }
            match resolver.resolve(local_root, reference) {
                Ok(found) => found.map_err(|reason| invalid(format!("Cross-repo task '{reference}' is unresolved: {reason}")))?,
                Err(error) => missed = Some(error),
            }
        }
    }
    missed.map_or(Ok(()), Err)
}

/// Add, remove or move a reference to a task in another repo (DEV-386):
/// only the source task changes; the other repo is never written.
fn mutate_cross_repo(storage: &Storage, request: &RelationshipMutationRequest, reference: &str) -> LoTaRResult<RelationshipMutationResponse> {
    let field_name = |field: RelationshipField| match field {
        RelationshipField::DependsOn => Ok("depends_on"),
        RelationshipField::Related => Ok("related"),
        RelationshipField::Parent => Ok("parent"),
        RelationshipField::Children => Ok("children"),
        _ => Err(invalid(format!("Task '{reference}' in another repo can only be in {CROSS_REPO_FIELD_NAMES}"))),
    };
    let field = field_name(request.kind)?;
    let from = match (request.operation, request.from_kind) {
        (RelationshipOperation::ChangeKind, Some(from)) if from == request.kind => return Err(invalid("change_kind requires a different kind")),
        (RelationshipOperation::ChangeKind, Some(from)) => Some(field_name(from)?),
        (RelationshipOperation::ChangeKind, None) => return Err(invalid("change_kind requires from_kind")),
        (_, Some(_)) => return Err(invalid("from_kind is only valid for change_kind")),
        (_, None) => None,
    };
    if request.expected_current.is_some() && field != "parent" {
        return Err(invalid("expected_current is only valid for parent, children, or duplicate_of"));
    }
    if request.operation != RelationshipOperation::Remove {
        crate::services::external_tasks::resolve(&storage.root_path, reference)
            .map_err(|reason| invalid(format!("Cross-repo task '{reference}' is unresolved: {reason}")))?;
    }
    let cache = RelationshipCache::warm(storage, &TaskRelationships::default());
    cache.read_ahead(storage, [request.source.as_str()]);
    with_cache(&cache, |cache| {
        let external = external_locks(storage, cache)?;
        let txn = MultiFileTransaction::begin_all(&storage.root_path, &[])?;
        let inventory = external.load(storage)?;
        let source = inventory.active_local(&storage.root_path, &request.source)?;
        let mut tasks = BTreeMap::new();
        let same = |raw: &String| crate::services::external_tasks::canonical(raw).as_deref() == Some(reference);
        if field == "parent" && request.operation != RelationshipOperation::Remove {
            let current = inventory.active_task(&source)?.relationships.parent.filter(|current| !same(current));
            if let Some(current) = current {
                let local = crate::services::external_tasks::canonical(&current).is_none();
                let current_key = crate::services::external_tasks::canonical(&current).unwrap_or_else(|| inventory.key(&current));
                let expected =
                    request.expected_current.as_deref().map(|raw| crate::services::external_tasks::canonical(raw).unwrap_or_else(|| inventory.key(raw)));
                match expected {
                    None => return Err(invalid(has_already(&source, RelationshipKind::Hierarchy, &current_key))),
                    Some(expected) if expected != current_key => {
                        return Err(invalid(not_current(&source, RelationshipKind::Hierarchy, &expected, Some(&current_key))));
                    }
                    Some(_) => {}
                }
                // A parent in this repo also loses the child from its
                // `children`, as when one local parent replaces another.
                if local {
                    apply_edge(&inventory, &storage.root_path, &mut tasks, &field_edge(source.clone(), current_key, RelationshipField::Parent), None)?;
                }
            }
        }
        let task = edited_task(&mut tasks, &inventory, &source)?;
        if let Some(from) = from
            && !cross_repo_remove(&mut task.relationships, from, &same)
        {
            return Err(invalid("The relationship to change no longer exists"));
        }
        if request.operation == RelationshipOperation::Remove {
            cross_repo_remove(&mut task.relationships, field, &same);
        } else if field == "parent" {
            task.relationships.parent = Some(reference.to_string());
        } else {
            let list = cross_repo_values(&mut task.relationships, field);
            if !list.iter().any(same) {
                list.push(reference.to_string());
            }
        }
        commit_edit(txn, external, storage, &inventory, tasks)
    })
}

fn cross_repo_values<'a>(rel: &'a mut TaskRelationships, field: &str) -> &'a mut Vec<String> {
    match field {
        "depends_on" => &mut rel.depends_on,
        "children" => &mut rel.children,
        _ => &mut rel.related,
    }
}

/// Drop the cross-repo reference `same` matches from `field`; whether it was there.
fn cross_repo_remove(rel: &mut TaskRelationships, field: &str, same: &dyn Fn(&String) -> bool) -> bool {
    if field == "parent" {
        let found = rel.parent.as_ref().is_some_and(same);
        if found {
            rel.parent = None;
        }
        return found;
    }
    let list = cross_repo_values(rel, field);
    let before = list.len();
    list.retain(|raw| !same(raw));
    list.len() != before
}

pub(super) fn stage_tasks(
    txn: &mut MultiFileTransaction,
    storage: &Storage,
    inventory: &Inventory,
    tasks: Edits,
    texts: Resolver<'_>,
) -> LoTaRResult<Vec<String>> {
    txn.ensure_no_unexpected_projects()?;
    let mut changed = Vec::new();
    let mut staged = Vec::new();
    for (id, edit) in tasks {
        let record = inventory.unique(&id).ok_or_else(|| invalid(format!("Ambiguous task '{id}'")))?;
        let previous = record.task.as_ref().ok_or_else(|| invalid(format!("Relationship task '{id}' is unreadable")))?;
        let relationships_changed = previous.relationships != edit.relationships;
        if !relationships_changed && edit.history.is_none() {
            continue;
        }
        let parsed = TaskId::parse(&id).map_err(|e| invalid(format!("Invalid relationship task '{id}': {e}")))?;
        txn.ensure_covers(std::slice::from_ref(&parsed.project))?;
        // Reciprocal links write both tasks; an archived one stays read-only.
        crate::storage::operations::ensure_writable(&record.root.join(&parsed.project), &record.path, &id)?;
        staged.push((id, parsed, record, previous, edit, relationships_changed));
    }
    let sources = staged.iter().map(|(_, _, record, ..)| inventory.source(record)).collect::<LoTaRResult<Vec<_>>>()?;
    for ((id, parsed, record, previous, edit, relationships_changed), mut task) in staged.into_iter().zip(texts.whole(&sources)?) {
        let before = task.clone();
        if let Some(history) = edit.history {
            task.history = history;
        }
        if relationships_changed {
            task.relationships = edit.relationships;
            task.modified = time::now_rfc3339();
            if let Some(change) = crate::services::relationship_history::change(&previous.relationships, &task.relationships) {
                task.history.push(TaskChangeLogEntry {
                    extra: Default::default(),
                    at: task.modified.clone(),
                    actor: crate::utils::identity::resolve_current_user_for_project(Some(&storage.root_path), Some(&parsed.project)),
                    changes: vec![change],
                });
            }
        }
        crate::utils::job_identity::check_change(&storage.root_path, &id, &before, &task).map_err(LoTaRError::ValidationError)?;
        let relative = record.path.strip_prefix(canonical_root(&storage.root_path)).map_err(|_| invalid("Cross-root relationship staging refused"))?;
        txn.stage(&storage.root_path.join(relative), serde_yaml_ng::to_string(&task)?)?;
        changed.push(id);
    }
    Ok(changed)
}

/// Counterparts are API events only: reciprocal maintenance must not recurse
/// through automation (and events must never be sent before commit).
pub(crate) fn emit_counterparts(storage: &Storage, ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let Ok(inventory) = Inventory::load(storage) else {
        return;
    };
    let sprint_lookup = crate::services::task_service::TaskService::load_sprint_lookup(storage);
    for id in ids {
        if let Some(record) = inventory.unique(id)
            && let Some(mut task) = record.task.as_ref().and_then(|row| row.load())
            && let Ok(TaskId { project, .. }) = TaskId::parse(id)
        {
            let config = crate::services::task_service::TaskService::resolve_config_for_project(&record.root, &project);
            crate::services::task_service::TaskService::ensure_task_defaults(&mut task, &config, false);
            let dto = crate::services::task_service::TaskService::to_dto(id, task, Some(&sprint_lookup), &config, Timestamp::now());
            let dto = crate::services::task_service::TaskService::with_current_links(storage, dto);
            let actor = crate::utils::identity::resolve_current_user_for_project(Some(&storage.root_path), Some(&project));
            crate::api_events::emit_task_updated(&dto, actor.as_deref());
        }
    }
}

/// Write the edited `tasks`, release the locks and emit their events.
fn commit_edit(
    mut txn: MultiFileTransaction,
    external: ExternalSnapshot,
    storage: &Storage,
    inventory: &Inventory,
    tasks: Edits,
) -> LoTaRResult<RelationshipMutationResponse> {
    let changed_tasks = stage_tasks(&mut txn, storage, inventory, tasks, external.resolver())?;
    let changed = !changed_tasks.is_empty();
    let locks = txn.commit_retaining_locks_checked(|| external.verify(storage))?;
    let revision = external.scan(storage)?.inventory.revision;
    drop(locks);
    drop(external);
    emit_counterparts(storage, &changed_tasks);
    Ok(RelationshipMutationResponse { changed, changed_tasks, revision })
}

/// Whether a removal names a link its task stores as that bare ID. It is
/// removed as stored, also when the ID could name another repo's ticket
/// (DEV-2306).
fn removes_bare_id(storage: &Storage, request: &RelationshipMutationRequest) -> bool {
    request.operation == RelationshipOperation::Remove
        && TaskId::parse(&request.source)
            .ok()
            .and_then(|id| storage.get(&id.canonical(), &id.project))
            .is_some_and(|task| field_values(&task.relationships).iter().any(|(field, ids)| *field == request.kind.name() && ids.contains(&&request.target)))
}

pub fn mutate(storage: &Storage, request: &RelationshipMutationRequest) -> LoTaRResult<RelationshipMutationResponse> {
    let cross_repo = crate::services::external_tasks::canonical(&request.target)
        .or_else(|| crate::services::external_tasks::qualify(&storage.root_path, &request.target).filter(|_| !removes_bare_id(storage, request)));
    if let Some(reference) = cross_repo {
        return mutate_cross_repo(storage, request, &reference);
    }
    let cache = RelationshipCache::warm(storage, &TaskRelationships::default());
    cache.read_ahead(storage, [request.source.as_str(), request.target.as_str()]);
    with_cache(&cache, |cache| {
        let external = external_locks(storage, cache)?;
        let txn = MultiFileTransaction::begin_all(&storage.root_path, &[])?;
        let inventory = external.load(storage)?;
        let source = if request.operation == RelationshipOperation::Remove {
            inventory.key(&request.source)
        } else {
            inventory.active_local(&storage.root_path, &request.source)?
        };
        let target = if request.operation == RelationshipOperation::Remove {
            inventory.key(&request.target)
        } else {
            inventory.active_local(&storage.root_path, &request.target)?
        };
        let request_source = source.clone();
        let e = field_edge(source.clone(), target.clone(), request.kind);
        let before: BTreeSet<_> = inventory.assertions().keys().cloned().collect();
        let mut after = before.clone();
        let mut removals = Vec::new();
        if request.operation == RelationshipOperation::ChangeKind {
            let from = request.from_kind.ok_or_else(|| invalid("change_kind requires from_kind"))?;
            if from == request.kind {
                return Err(invalid("change_kind requires a different kind"));
            }
            let old = field_edge(source, target, from);
            if !after.remove(&old) {
                return Err(invalid("The relationship to change no longer exists"));
            }
            removals.push(old);
        } else if request.from_kind.is_some() {
            return Err(invalid("from_kind is only valid for change_kind"));
        }
        if request.operation == RelationshipOperation::Remove {
            if after.remove(&e) {
                removals.push(e.clone());
            } else {
                // Only a stored link lets us detach a missing task.
                inventory.active_local(&storage.root_path, &request.source)?;
                inventory.active_local(&storage.root_path, &request.target)?;
            }
        } else {
            // Before the hint to replace a parent, which would not help here.
            if e.0 == e.1 && !before.contains(&e) {
                return Err(invalid(format!("{request_source} {} {request_source} {SELF_LINK}", request.kind.name().replace('_', "-"))));
            }
            // The graph leaves out a parent in another repo (DEV-1063), so
            // it would be overwritten unseen: it is removed first instead.
            if e.2 == RelationshipKind::Hierarchy
                && let Some(external) = external_parent(&inventory, &e.1)
            {
                return Err(invalid(external_first(&e.1, &external)));
            }
            if matches!(e.2, RelationshipKind::Hierarchy | RelationshipKind::Duplicate) {
                let current: Vec<_> = after.iter().filter(|other| same_slot(other, &e)).cloned().collect();
                let id = holder(&e).0;
                if current.len() > 1 {
                    let several = if e.2 == RelationshipKind::Hierarchy { "has several parents" } else { "is a duplicate of several tasks" };
                    let others = current.iter().map(|old| holder(old).1).collect::<Vec<_>>().join(", ");
                    return Err(invalid(format!("{id} {several} ({others}); remove the wrong ones first")));
                }
                let expected = request.expected_current.as_deref().map(|p| inventory.key(p));
                let current_target = current.first().map(|old| holder(old).1);
                if let Some(expected) = &expected
                    && Some(expected.as_str()) != current_target
                {
                    return Err(invalid(not_current(id, e.2, expected, current_target)));
                }
                if let Some(old) = current.first()
                    && *old != e
                {
                    if expected.is_none() {
                        return Err(invalid(has_already(id, e.2, holder(old).1)));
                    }
                    for old in current {
                        after.remove(&old);
                        removals.push(old);
                    }
                }
            } else if request.expected_current.is_some() {
                return Err(invalid("expected_current is only valid for parent, children, or duplicate_of"));
            }
            after.insert(e.clone());
        }
        validate_additions(&inventory, &storage.root_path, &before, &after, &request_source)?;
        let mut tasks = BTreeMap::new();
        for old in removals {
            apply_edge(&inventory, &storage.root_path, &mut tasks, &old, None)?;
        }
        if request.operation != RelationshipOperation::Remove && !before.contains(&e) {
            apply_edge(&inventory, &storage.root_path, &mut tasks, &e, Some(request_source.as_str()))?;
        }
        commit_edit(txn, external, storage, &inventory, tasks)
    })
}

/// Add several links to one task in one write (DEV-1597). When any is
/// refused none is stored, and the error names each refused one; a link
/// that exists already is reported and stops nothing.
pub fn add_links(storage: &Storage, request: &RelationshipAddRequest) -> LoTaRResult<RelationshipAddResponse> {
    use crate::services::external_tasks;

    // Other repos are read before the storage locks: `Some` for a link to
    // one, with why it is refused, if it is.
    let mut wanted: Vec<(RelationshipLink, Option<Result<(), String>>)> = Vec::new();
    for link in &request.links {
        let reference = external_tasks::canonical(&link.target).or_else(|| external_tasks::qualify(&storage.root_path, &link.target));
        let foreign = reference.is_some();
        let link = RelationshipLink { kind: link.kind, target: reference.unwrap_or_else(|| link.target.clone()) };
        if wanted.iter().any(|(other, _)| *other == link) {
            continue;
        }
        let checked = foreign.then(|| {
            if !CROSS_REPO_FIELDS.contains(&link.kind.name()) {
                return Err(format!("a task in another repo can only be in {CROSS_REPO_FIELD_NAMES}"));
            }
            external_tasks::resolve(&storage.root_path, &link.target).map(|_| ()).map_err(|reason| format!("cross-repo task is unresolved: {reason}"))
        });
        wanted.push((link, checked));
    }
    if wanted.is_empty() {
        return Err(invalid("No links to add"));
    }
    let cache = RelationshipCache::warm(storage, &TaskRelationships::default());
    cache.read_ahead(storage, std::iter::once(request.source.as_str()).chain(wanted.iter().map(|(link, _)| link.target.as_str())));
    with_cache(&cache, |cache| {
        let external = external_locks(storage, cache)?;
        let txn = MultiFileTransaction::begin_all(&storage.root_path, &[])?;
        let inventory = external.load(storage)?;
        let source = inventory.active_local(&storage.root_path, &request.source)?;
        let before: BTreeSet<_> = inventory.assertions().keys().cloned().collect();
        let mut after = before.clone();
        let mut tasks = BTreeMap::new();
        let mut links: Vec<RelationshipLinkResult> = Vec::new();
        let mut added: Vec<(Edge, RelationshipLink)> = Vec::new();
        let mut refused: Vec<(RelationshipLink, String)> = Vec::new();
        for (link, foreign) in &wanted {
            let outcome = match foreign {
                Some(Err(reason)) => Err(reason.clone()),
                Some(Ok(())) => {
                    let task = edited_task(&mut tasks, &inventory, &source)?;
                    add_cross_repo(task, &source, link, &after, &before, &inventory).map(|added| (link.target.clone(), added))
                }
                None => match inventory.active_local(&storage.root_path, &link.target) {
                    Err(LoTaRError::ValidationError(reason)) => Err(reason),
                    Err(error) => return Err(error),
                    Ok(target) => {
                        let e = field_edge(source.clone(), target.clone(), link.kind);
                        if before.contains(&e) {
                            Ok((target, false))
                        } else if after.contains(&e) {
                            // An old and a new ID of one moved task.
                            continue;
                        } else if e.0 == e.1 {
                            Err(SELF_LINK.into())
                        } else if let Some(reason) = occupied(&e, &after, &before, &inventory, &tasks) {
                            Err(reason)
                        } else {
                            after.insert(e.clone());
                            added.push((e, link.clone()));
                            Ok((target, true))
                        }
                    }
                },
            };
            match outcome {
                Ok((target, added)) => links.push(RelationshipLinkResult { kind: link.kind, target, added }),
                Err(reason) => refused.push((link.clone(), reason)),
            }
        }
        let conflicting = conflicting_edges(&after);
        refused.extend(added.iter().filter(|(e, _)| conflicting.contains(e)).map(|(_, link)| (link.clone(), CYCLE.to_string())));
        if !refused.is_empty() {
            let lines: String = refused.iter().map(|(link, reason)| format!("\n- {} {}: {reason}", link.kind.name(), link.target)).collect();
            return Err(invalid(format!("No link was added to {source}; refused {} of {}:{lines}", refused.len(), wanted.len())));
        }
        validate_additions(&inventory, &storage.root_path, &before, &after, &source)?;
        for (e, _) in &added {
            apply_edge(&inventory, &storage.root_path, &mut tasks, e, Some(&source))?;
        }
        let RelationshipMutationResponse { changed, changed_tasks, revision } = commit_edit(txn, external, storage, &inventory, tasks)?;
        Ok(RelationshipAddResponse { changed, changed_tasks, revision, links })
    })
}

/// Add a link to a task in another repo to `task`, the edited `source`:
/// whether it is new, or why it is refused.
fn add_cross_repo(
    task: &mut Edit,
    source: &str,
    link: &RelationshipLink,
    edges: &BTreeSet<Edge>,
    before: &BTreeSet<Edge>,
    inventory: &Inventory,
) -> Result<bool, String> {
    let same = |raw: &String| crate::services::external_tasks::canonical(raw).as_ref() == Some(&link.target);
    if link.kind == RelationshipField::Parent {
        if task.relationships.parent.as_ref().is_some_and(same) {
            return Ok(false);
        }
        if let Some(local) = edges.iter().find(|e| e.2 == RelationshipKind::Hierarchy && e.1 == source) {
            let reason = if before.contains(local) { has_already } else { taken_in_call };
            return Err(reason(source, local.2, &local.0));
        }
        if let Some(current) = task.relationships.parent.as_deref().and_then(crate::services::external_tasks::canonical) {
            let stored = external_parent(inventory, source).is_some();
            let reason = if stored { has_already } else { taken_in_call };
            return Err(reason(source, RelationshipKind::Hierarchy, &current));
        }
        task.relationships.parent = Some(link.target.clone());
        return Ok(true);
    }
    let list = cross_repo_values(&mut task.relationships, link.kind.name());
    let new = !list.iter().any(same);
    if new {
        list.push(link.target.clone());
    }
    Ok(new)
}

/// Why the new parent or duplicate link `e` is refused: its task has
/// another one, stored or added before it in the same request (`tasks`
/// holds a new parent in another repo).
fn occupied(e: &Edge, edges: &BTreeSet<Edge>, before: &BTreeSet<Edge>, inventory: &Inventory, tasks: &Edits) -> Option<String> {
    let id = holder(e).0;
    if let Some(other) = edges.iter().find(|other| same_slot(other, e)) {
        let reason = if before.contains(other) { has_already } else { taken_in_call };
        return Some(reason(id, e.2, holder(other).1));
    }
    if e.2 != RelationshipKind::Hierarchy {
        return None;
    }
    if let Some(external) = external_parent(inventory, id) {
        return Some(external_first(id, &external));
    }
    let added = tasks.get(id)?.relationships.parent.as_deref().and_then(crate::services::external_tasks::canonical)?;
    Some(taken_in_call(id, e.2, &added))
}

/// The stored parent of `id` when it is in another repo.
fn external_parent(inventory: &Inventory, id: &str) -> Option<String> {
    inventory.unique(id)?.task.as_ref()?.relationships.parent.as_deref().and_then(crate::services::external_tasks::canonical)
}

/// `id` has another parent, or is a duplicate of another task: which, and
/// how to replace it.
fn has_already(id: &str, kind: RelationshipKind, current: &str) -> String {
    let has = if kind == RelationshipKind::Hierarchy { "has parent" } else { "is a duplicate of" };
    format!(
        "{id} already {has} {current}; to replace it, set this link in a call of its own with --expected-current {current} (REST and MCP: expected_current)"
    )
}

/// The expected current parent or duplicate of `id` is not the stored one.
fn not_current(id: &str, kind: RelationshipKind, expected: &str, current: Option<&str>) -> String {
    let reason = match current {
        Some(current) => has_already(id, kind, current),
        None if kind == RelationshipKind::Hierarchy => format!("{id} has no parent"),
        None => format!("{id} is not a duplicate of any task"),
    };
    format!("{expected} is not the current one: {reason}")
}

/// A local parent never replaces one in another repo, also not when it is
/// named as the expected one.
fn external_first(id: &str, external: &str) -> String {
    format!("{id} already has parent {external} in another repo; remove it first")
}

/// An earlier link of the same call takes the one place.
fn taken_in_call(id: &str, kind: RelationshipKind, other: &str) -> String {
    if kind == RelationshipKind::Hierarchy {
        format!("this call already gives {id} the parent {other}")
    } else {
        format!("this call already makes {id} a duplicate of {other}")
    }
}
