//! Task IDs mentioned in text, linked as relationships (DEV-7).

use super::*;

/// Task IDs written in `text` (DEV-7): `DEV-12`, `ABC-OPS-3`. Words glued to
/// more ID characters (`DEV-12a`, `x-DEV-12`), tasks in another repo
/// (`lotar:DEV-12`) and text inside inline code or fenced code blocks do not
/// count.
pub fn mentioned_ids(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        // Drop inline code spans (`...`).
        let mut prose = String::with_capacity(line.len());
        for (index, part) in line.split('`').enumerate() {
            if index % 2 == 0 {
                prose.push_str(part);
            }
            prose.push(' ');
        }
        let is_id_char = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        for word in prose.split(|c: char| !is_id_char(c)) {
            // `lotar:DEV-12` names a task in another repo (DEV-386).
            let before = &prose[..word.as_ptr() as usize - prose.as_ptr() as usize];
            if before.strip_suffix(':').and_then(|rest| rest.chars().next_back()).is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
                continue;
            }
            let word = word.trim_end_matches(['-', '_']);
            let Some((prefix, number)) = word.rsplit_once('-') else {
                continue;
            };
            if prefix.is_empty()
                || number.is_empty()
                || !number.chars().all(|c| c.is_ascii_digit())
                || !prefix.chars().next().is_some_and(|c| c.is_alphanumeric())
            {
                continue;
            }
            if TaskId::parse(word).is_ok() {
                found.insert(word.to_string());
            }
        }
    }
    found
}

/// DEV-7: link task `id` as `related` to tasks first mentioned in `text`
/// (mentions already in `previous` were handled when they were written).
/// Mentions of unknown, deleted or moved-away IDs, the task itself, and tasks
/// already linked to it in any way are skipped. Links are only ever added.
/// Respects `auto.link_mentions` and, for the other side,
/// `auto.reciprocal_relationships`. Returns whether anything changed.
pub(crate) fn link_mentions(storage: &Storage, id: &str, text: &str, previous: &str) -> LoTaRResult<bool> {
    let mut mentioned = mentioned_ids(text);
    if mentioned.is_empty() {
        return Ok(false);
    }
    for old in mentioned_ids(previous) {
        mentioned.remove(&old);
    }
    // In prose only the exact ID is a mention: `step-2` is no ticket of STEP.
    mentioned.retain(|word| TaskId::parse(word).is_ok_and(|id| id.as_stored(&storage.root_path).is_none()));
    if mentioned.is_empty() {
        return Ok(false);
    }
    let Ok(parsed) = TaskId::parse(id) else {
        return Ok(false);
    };
    let enabled =
        crate::config::resolution::config_for_project(&storage.root_path, Some(&parsed.project)).map(|config| config.auto_link_mentions).unwrap_or(true);
    if !enabled {
        return Ok(false);
    }

    // A clone has only the projects git tracks, not local scenario projects
    // (ignored or never added): a tracked project's task links none of them,
    // or its clone reports missing links (DEV-970). Untracked tasks link each
    // other. Ask git now: it must not run under the task locks (DEV-815).
    let tracked_projects = tracked_projects(&storage.root_path, &parsed.project, &mentioned);

    let cache = RelationshipCache::warm(storage, &TaskRelationships::default());
    cache.read_ahead(storage, std::iter::once(id).chain(mentioned.iter().map(String::as_str)));
    with_cache(&cache, |cache| {
        let external = external_locks(storage, cache)?;
        let mut txn = begin_related(&storage.root_path, &parsed.project, &std::iter::once(id).chain(mentioned.iter().map(String::as_str)))?;
        let inventory = external.load(storage)?;
        let source = inventory.active_local(&storage.root_path, id)?;
        let before: BTreeSet<_> = inventory.assertions().keys().cloned().collect();
        let linked = |other: &str| before.iter().any(|e| (e.0 == source && e.1 == other) || (e.1 == source && e.0 == other));
        let only_owner = (!reciprocal_links(&storage.root_path, &source)).then_some(source.as_str());
        let project = |id: &str| TaskId::parse(id).map(|parsed| parsed.project).ok();
        // Tasks of one project share its state; a target whose project git was
        // not asked about (an ID that moved projects) is skipped.
        let same_tracking = |target: &str| match (project(&source), project(target)) {
            (Some(a), Some(b)) if a == b => true,
            (Some(a), Some(b)) => matches!((tracked_projects.get(&a), tracked_projects.get(&b)), (Some(x), Some(y)) if x == y),
            _ => false,
        };
        let mut additions = Vec::new();
        for raw in &mentioned {
            let Ok(target) = inventory.active_local(&storage.root_path, raw) else {
                continue;
            };
            if target == source || linked(&target) {
                continue;
            }
            if !same_tracking(&target) {
                continue;
            }
            // An archived task is read-only; link it only when its side is not
            // written.
            if only_owner.is_none()
                && let Some(record) = inventory.unique(&target)
                && let Ok(target_id) = TaskId::parse(&target)
                && crate::storage::operations::ensure_writable(&record.root.join(&target_id.project), &record.path, &target).is_err()
            {
                continue;
            }
            let e = field_edge(source.clone(), target, RelationshipField::Related);
            if !additions.contains(&e) {
                additions.push(e);
            }
        }
        if additions.is_empty() {
            return Ok(false);
        }
        let mut after = before.clone();
        after.extend(additions.iter().cloned());
        validate_additions(&inventory, &storage.root_path, &before, &after, &source)?;
        let mut tasks = BTreeMap::new();
        for e in &additions {
            apply_edge(&inventory, &storage.root_path, &mut tasks, e, Some(source.as_str()))?;
        }
        let changed = stage_tasks(&mut txn, storage, &inventory, tasks, external.resolver())?;
        let locks = txn.commit_retaining_locks_checked(|| external.verify(storage))?;
        drop(locks);
        drop(external);
        emit_counterparts(storage, &changed);
        Ok(!changed.is_empty())
    })
}

/// Whether git tracks each of `source`'s and the `mentioned` tasks' projects
/// under `root`. Empty when every mention is in `source`'s own project.
fn tracked_projects(root: &Path, source: &str, mentioned: &BTreeSet<String>) -> BTreeMap<String, bool> {
    let mut projects: BTreeSet<String> = mentioned.iter().filter_map(|raw| TaskId::parse(raw).ok()).map(|parsed| parsed.project).collect();
    if projects.iter().all(|project| project == source) {
        return BTreeMap::new();
    }
    projects.insert(source.to_string());
    let root = canonical_root(root);
    projects.into_iter().map(|project| (project.clone(), git_tracks(&root, &root.join(&project)))).collect()
}

/// Whether git tracks any file in the project directory `dir`, checked in
/// `root`'s repository. Outside a repository, or without git, every project
/// counts as tracked.
fn git_tracks(root: &Path, dir: &Path) -> bool {
    match crate::utils::git::git_command(root).args(["ls-files", "--"]).arg(dir).output() {
        Ok(output) if output.status.success() => !output.stdout.is_empty(),
        _ => true,
    }
}
