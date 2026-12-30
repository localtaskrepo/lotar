//! The inventory: every task file read once, indexed, and the relationship edges it asserts.

use super::*;

pub(super) struct Inventory {
    pub(super) records: BTreeMap<String, Vec<Record>>,
    /// Move stubs (DEV-183): old ID -> the ID its task moved to.
    pub(super) moved: BTreeMap<String, String>,
    pub(super) revision: String,
    pub(super) local_root: PathBuf,
    pub(super) sources: BTreeMap<PathBuf, Vec<String>>,
    pub(super) parsed: Parsed,
}

/// An inventory whose task files are read and hashed but not all parsed:
/// [`Scan::finish`] parses the rest once the storage locks are released.
pub(super) struct Scan {
    pub(super) inventory: Inventory,
    /// Task files not in the cache: canonical ID, index in its records, bytes.
    pub(super) unparsed: Vec<(String, usize, Vec<u8>)>,
}

impl Scan {
    pub(super) fn finish(mut self) -> LoTaRResult<Inventory> {
        let paths: Vec<PathBuf> = self.unparsed.iter().map(|(id, index, _)| self.inventory.records[id][*index].path.clone()).collect();
        let files: Vec<(&Path, &[u8])> = paths.iter().map(PathBuf::as_path).zip(self.unparsed.iter().map(|(_, _, bytes)| bytes.as_slice())).collect();
        let tasks = parse_tasks(&files);
        drop(files);
        for ((id, index, bytes), task) in self.unparsed.into_iter().zip(tasks) {
            if let Some(record) = self.inventory.records.get_mut(&id).and_then(|records| records.get_mut(index)) {
                self.inventory.parsed.insert(record.path.clone(), (blake3::hash(&bytes), task.clone()));
                record.task = task;
            }
        }
        self.inventory.index()?;
        Ok(self.inventory)
    }
}

impl Inventory {
    pub(super) fn load(storage: &Storage) -> LoTaRResult<Self> {
        Self::scan(storage, &Parsed::new())?.finish()
    }

    /// Read and hash every task file; parse none: those `reuse` holds with
    /// the same hash come from there, the others are left to [`Scan::finish`].
    pub(super) fn scan(storage: &Storage, reuse: &Parsed) -> LoTaRResult<Scan> {
        #[cfg(test)]
        run_hook(&INVENTORY_SCAN);
        let mut parsed_files = Parsed::new();
        let mut unparsed = Vec::new();
        let mut records: BTreeMap<String, Vec<Record>> = BTreeMap::new();
        let mut hash = blake3::Hasher::new();
        let mut count = 0;
        let mut sources = BTreeMap::new();
        for root in roots(storage)? {
            hash.update(root.as_os_str().as_encoded_bytes());
            let mut paths = Vec::new();
            let projects = MultiFileTransaction::project_prefixes(&root)?;
            sources.insert(root.clone(), projects.clone());
            for project in projects {
                let directory = root.join(&project);
                let unavailable = |error: std::io::Error| {
                    invalid(format!("Relationship snapshot unavailable: cannot enumerate task directory {}: {error}", directory.display()))
                };
                fs::read_dir(&directory).map_err(unavailable)?;
                // Archived tasks included: links to them must still resolve (DEV-4).
                for file in crate::storage::layout::task_files(&directory, crate::storage::layout::ArchiveFilter::All) {
                    paths.push((project.clone(), file.path));
                }
                let config = crate::utils::paths::project_config_path(&root, &project);
                hash_file(&mut hash, &config)?;
            }
            hash_file(&mut hash, &crate::utils::paths::global_config_path(&root))?;
            paths.sort();
            for (project, path) in paths {
                count += 1;
                if count > 10_000 {
                    return Err(invalid("Relationship inventory exceeds 10000 files; snapshot unavailable"));
                }
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
                let raw = format!("{project}-{stem}");
                let Ok(parsed) = TaskId::parse(&raw) else {
                    // Configuration and other non-task YAML files are not task identities.
                    continue;
                };
                hash.update(path.as_os_str().as_encoded_bytes());
                let task = if fs::symlink_metadata(&path)
                    .map_err(|error| invalid(format!("Relationship snapshot unavailable: cannot inspect task source {}: {error}", path.display())))?
                    .is_symlink()
                {
                    hash.update(b"symlink");
                    None
                } else {
                    match fs::read(&path) {
                        Ok(bytes) => {
                            hash.update(&bytes);
                            let digest = blake3::hash(&bytes);
                            // The process's parse cache before a parse: each
                            // graph request held every file's text until it
                            // parsed it again (DEV-1387).
                            let known = reuse
                                .get(&path)
                                .filter(|(known, _)| *known == digest)
                                .map(|(_, task)| task.clone())
                                .or_else(|| crate::storage::search::StorageSearch::cached_shared_task(&path, digest).map(Some));
                            match known {
                                Some(task) => {
                                    parsed_files.insert(path.clone(), (digest, task.clone()));
                                    task
                                }
                                None => {
                                    let id = parsed.canonical();
                                    let index = records.get(&id).map_or(0, Vec::len);
                                    unparsed.push((id, index, bytes));
                                    None
                                }
                            }
                        }
                        Err(error) => {
                            hash.update(error.to_string().as_bytes());
                            None
                        }
                    }
                };
                records.entry(parsed.canonical()).or_default().push(Record { root: root.clone(), path, task });
            }
        }
        let inventory = Self {
            records,
            moved: BTreeMap::new(),
            revision: hash.finalize().to_hex().to_string(),
            local_root: canonical_root(&storage.root_path),
            sources,
            parsed: parsed_files,
        };
        Ok(Scan { inventory, unparsed })
    }

    /// Check the inventory's size and find its move stubs, once every task
    /// file is parsed.
    pub(super) fn index(&mut self) -> LoTaRResult<()> {
        let assertion_count: usize = self
            .records
            .values()
            .flatten()
            .filter_map(|record| record.task.as_ref())
            .map(|task| {
                let rel = &task.relationships;
                rel.depends_on.len()
                    + rel.blocks.len()
                    + rel.children.len()
                    + rel.related.len()
                    + rel.fixes.len()
                    + usize::from(rel.parent.is_some())
                    + usize::from(rel.duplicate_of.is_some())
            })
            .sum();
        if assertion_count > 50_000 {
            return Err(invalid("Relationship inventory exceeds 50000 assertions; snapshot unavailable"));
        }
        self.moved = self
            .records
            .iter()
            .filter_map(|(id, list)| {
                let [record] = list.as_slice() else {
                    return None;
                };
                let target = record.task.as_ref()?.moved_to.as_deref()?;
                Some((id.clone(), TaskId::parse(target.trim()).ok()?.canonical()))
            })
            .collect();
        Ok(())
    }

    /// The current ID of a canonical ID: old IDs of moved tasks follow their
    /// stubs (DEV-183), so every relationship naming an old ID means the task
    /// it became. Loops and overlong chains stop where they are. The project
    /// may be in any letter case.
    pub(super) fn current(&self, canonical: String) -> String {
        let mut id = self.as_stored(canonical);
        for _ in 0..crate::storage::moves::MAX_MOVE_HOPS {
            match self.moved.get(&id) {
                Some(next) if next != &id => id = self.as_stored(next.clone()),
                _ => break,
            }
        }
        id
    }

    /// [`TaskId::as_stored`] from the files read, else the ID as it is.
    fn as_stored(&self, id: String) -> String {
        if self.records.contains_key(&id) {
            return id;
        }
        let Ok(typed) = TaskId::parse(&id) else {
            return id;
        };
        let projects: BTreeSet<&String> = self.sources.values().flatten().collect();
        if projects.contains(&typed.project) {
            return id;
        }
        let mut stored = projects
            .into_iter()
            .map(|project| TaskId { project: project.clone(), number: typed.number })
            .filter(|other| other.same_in_any_case(&typed))
            .map(|other| other.canonical())
            .filter(|other| self.records.contains_key(other));
        match (stored.next(), stored.next()) {
            (Some(only), None) => only,
            _ => id,
        }
    }

    pub(super) fn unique(&self, id: &str) -> Option<&Record> {
        let parsed = TaskId::parse(id).ok()?;
        let records = self.records.get(&self.current(parsed.canonical()))?;
        (records.len() == 1).then(|| &records[0])
    }

    pub(super) fn key(&self, raw: &str) -> String {
        match TaskId::parse(raw) {
            Ok(parsed) if self.unique(raw).is_some() => self.current(parsed.canonical()),
            _ => raw.to_string(),
        }
    }

    pub(super) fn state(&self, id: &str) -> &'static str {
        let Ok(parsed) = TaskId::parse(id) else {
            return "missing";
        };
        match self.records.get(&self.current(parsed.canonical())) {
            None => "missing",
            Some(records) if records.len() != 1 => "ambiguous",
            Some(records) => match &records[0].task {
                None => "unreadable",
                Some(task) if task.deleted_at.is_some() => "deleted",
                Some(_) => "active",
            },
        }
    }

    pub(super) fn active_local(&self, root: &Path, raw: &str) -> LoTaRResult<String> {
        let id = self.current(TaskId::parse(raw).map_err(|e| invalid(format!("Invalid relationship task '{raw}': {e}")))?.canonical());
        let state = self.state(&id);
        let record = match self.unique(&id) {
            Some(record) if state == "active" => record,
            _ if state == "missing" => {
                return Err(invalid(format!(
                    "Relationship task '{raw}' is missing; name a ticket in another repo as <repo>:<ID>, with <repo> from the repos setting"
                )));
            }
            _ => {
                return Err(invalid(format!("Relationship task '{raw}' is {state}")));
            }
        };
        if record.root != canonical_root(root) {
            return Err(invalid(format!("Cross-root relationship writes are not supported for '{raw}'; external context is read-only")));
        }
        Ok(id)
    }

    /// The links of an active task to edit; callers check it with `active_local` first.
    pub(super) fn active_task(&self, id: &str) -> LoTaRResult<Edit> {
        let task = self.unique(id).and_then(|record| record.task.as_ref()).ok_or_else(|| invalid(format!("Relationship task '{id}' is {}", self.state(id))))?;
        Ok(Edit { relationships: task.relationships.clone(), history: None })
    }

    /// The file of `record` and the digest of the content its row is from.
    pub(super) fn source(&self, record: &Record) -> LoTaRResult<TaskSource> {
        let (digest, _) = self.parsed.get(&record.path).ok_or_else(|| invalid(format!("Relationship snapshot holds no parse of {}", record.path.display())))?;
        Ok((record.path.clone(), *digest))
    }

    pub(super) fn assertions(&self) -> BTreeMap<Edge, Vec<RelationshipProvenance>> {
        let mut edges: BTreeMap<Edge, Vec<RelationshipProvenance>> = BTreeMap::new();
        for (id, records) in &self.records {
            if records.len() != 1 {
                continue;
            }
            if let Some(task) = &records[0].task {
                for (edge, field, raw) in assertions(id, &task.relationships, self) {
                    edges.entry(edge).or_default().push(RelationshipProvenance { task_id: id.clone(), field: field.into(), value: raw });
                }
            }
        }
        edges
    }
}

fn hash_file(hash: &mut blake3::Hasher, path: &Path) -> LoTaRResult<()> {
    hash.update(path.as_os_str().as_encoded_bytes());
    match fs::read(path) {
        Ok(bytes) => {
            hash.update(&bytes);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            hash.update(b"absent");
        }
        Err(e) => {
            return Err(invalid(format!("Relationship snapshot unavailable: cannot read configuration source {}: {e}", path.display())));
        }
    }
    Ok(())
}

pub(super) fn edge(source: String, target: String, kind: RelationshipKind) -> Edge {
    if kind == RelationshipKind::Related && source > target { (target, source, kind) } else { (source, target, kind) }
}

pub(super) fn field_edge(source: String, target: String, field: RelationshipField) -> Edge {
    match field {
        RelationshipField::DependsOn => edge(target, source, RelationshipKind::Dependency),
        RelationshipField::Blocks => edge(source, target, RelationshipKind::Dependency),
        RelationshipField::Parent => edge(target, source, RelationshipKind::Hierarchy),
        RelationshipField::Children => edge(source, target, RelationshipKind::Hierarchy),
        RelationshipField::Related => edge(source, target, RelationshipKind::Related),
        RelationshipField::Fixes => edge(source, target, RelationshipKind::Fixes),
        RelationshipField::DuplicateOf => edge(source, target, RelationshipKind::Duplicate),
    }
}

pub(super) fn assertions(id: &str, rel: &TaskRelationships, inventory: &Inventory) -> Vec<(Edge, &'static str, String)> {
    let mut out = Vec::new();
    for (field, values, kind, reverse) in [
        ("depends_on", &rel.depends_on, RelationshipKind::Dependency, true),
        ("blocks", &rel.blocks, RelationshipKind::Dependency, false),
        ("related", &rel.related, RelationshipKind::Related, false),
        ("children", &rel.children, RelationshipKind::Hierarchy, false),
        ("fixes", &rel.fixes, RelationshipKind::Fixes, false),
    ] {
        // Cross-repo references are outside the local graph (DEV-386).
        for raw in values.iter().filter(|raw| crate::services::external_tasks::parse(raw).is_none()) {
            let target = inventory.key(raw);
            let (source, target) = if reverse { (target, id.to_string()) } else { (id.to_string(), target) };
            out.push((edge(source, target, kind), field, raw.clone()));
        }
    }
    for (field, raw, kind, reverse) in
        [("parent", &rel.parent, RelationshipKind::Hierarchy, true), ("duplicate_of", &rel.duplicate_of, RelationshipKind::Duplicate, false)]
    {
        if let Some(raw) = raw.as_ref().filter(|raw| crate::services::external_tasks::parse(raw).is_none()) {
            let target = inventory.key(raw);
            let (source, target) = if reverse { (target, id.to_string()) } else { (id.to_string(), target) };
            out.push((edge(source, target, kind), field, raw.clone()));
        }
    }
    out
}

pub(super) fn issue(code: &str, tasks: Vec<String>, repairable: bool, message: String) -> RelationshipIssue {
    let mut identity_tasks = tasks.clone();
    identity_tasks.sort();
    identity_tasks.dedup();
    let identity = serde_json::to_vec(&(code, identity_tasks, &message)).expect("strings always serialize to JSON");
    RelationshipIssue {
        id: blake3::hash(&identity).to_hex().to_string(),
        code: code.into(),
        severity: if repairable { "warning" } else { "error" }.into(),
        message,
        tasks,
        repairable,
    }
}

/// Iterative strongly-connected components keep checks bounded by graph size,
/// rather than doing a graph traversal for every assertion or recursing on
/// user-controlled chain depth. Each directional category is independent.
pub(super) fn conflicting_edges(edges: &BTreeSet<Edge>) -> BTreeSet<Edge> {
    let mut bad: BTreeSet<_> = edges.iter().filter(|e| e.0 == e.1).cloned().collect();
    for kind in [RelationshipKind::Dependency, RelationshipKind::Hierarchy, RelationshipKind::Duplicate] {
        let mut forward: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut reverse: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (source, target, _) in edges.iter().filter(|e| e.2 == kind) {
            forward.entry(source).or_default().push(target);
            forward.entry(target).or_default();
            reverse.entry(target).or_default().push(source);
        }
        let mut visited = BTreeSet::new();
        let mut order = Vec::new();
        for start in forward.keys() {
            let mut stack = vec![(*start, false)];
            while let Some((id, exiting)) = stack.pop() {
                if exiting {
                    order.push(id);
                    continue;
                }
                if !visited.insert(id) {
                    continue;
                }
                stack.push((id, true));
                for next in &forward[id] {
                    if !visited.contains(next) {
                        stack.push((next, false));
                    }
                }
            }
        }
        let mut component = BTreeMap::new();
        for (index, start) in order.into_iter().rev().enumerate() {
            if component.contains_key(start) {
                continue;
            }
            let mut stack = vec![start];
            while let Some(id) = stack.pop() {
                if component.contains_key(id) {
                    continue;
                }
                component.insert(id, index);
                if let Some(previous) = reverse.get(id) {
                    stack.extend(previous);
                }
            }
        }
        for e in edges.iter().filter(|e| e.2 == kind) {
            if component.get(e.0.as_str()) == component.get(e.1.as_str()) {
                bad.insert(e.clone());
            }
        }
        if matches!(kind, RelationshipKind::Hierarchy | RelationshipKind::Duplicate) {
            let mut counts = BTreeMap::new();
            for e in edges.iter().filter(|e| e.2 == kind) {
                *counts.entry(if kind == RelationshipKind::Hierarchy { &e.1 } else { &e.0 }).or_insert(0usize) += 1;
            }
            for e in edges.iter().filter(|e| e.2 == kind) {
                if counts[if kind == RelationshipKind::Hierarchy { &e.1 } else { &e.0 }] > 1 {
                    bad.insert(e.clone());
                }
            }
        }
    }
    bad
}

/// DEV-16: whether links added to this task are also written to the other
/// task (`auto.reciprocal_relationships`, on by default).
pub(super) fn reciprocal_links(root: &Path, task_id: &str) -> bool {
    let Ok(id) = TaskId::parse(task_id) else {
        return true;
    };
    crate::config::resolution::config_for_project(root, Some(&id.project)).map(|config| config.auto_reciprocal_relationships).unwrap_or(true)
}

/// Projects whose tasks do not get the other side of links written; their
/// one-sided links are expected, not missing mirrors.
pub(super) fn one_sided_projects(inventory: &Inventory) -> BTreeSet<String> {
    let mut seen = BTreeMap::<String, bool>::new();
    for (id, records) in &inventory.records {
        let Ok(parsed) = TaskId::parse(id) else {
            continue;
        };
        if seen.contains_key(&parsed.project) {
            continue;
        }
        let root = records.first().map(|record| record.root.clone()).unwrap_or_else(|| inventory.local_root.clone());
        let on = crate::config::resolution::config_for_project(&root, Some(&parsed.project)).map(|config| config.auto_reciprocal_relationships).unwrap_or(true);
        seen.insert(parsed.project, on);
    }
    seen.into_iter().filter(|(_, on)| !on).map(|(project, _)| project).collect()
}

pub(super) fn one_sided(projects: &BTreeSet<String>, e: &Edge) -> bool {
    !projects.is_empty() && [&e.0, &e.1].iter().any(|id| TaskId::parse(id).is_ok_and(|id| projects.contains(&id.project)))
}

pub(super) fn mirrors(e: &Edge) -> Vec<(String, &'static str, String)> {
    let (source, target, kind) = e;
    match kind {
        RelationshipKind::Dependency => vec![(source.clone(), "blocks", target.clone()), (target.clone(), "depends_on", source.clone())],
        RelationshipKind::Hierarchy => vec![(source.clone(), "children", target.clone()), (target.clone(), "parent", source.clone())],
        RelationshipKind::Related => vec![(source.clone(), "related", target.clone()), (target.clone(), "related", source.clone())],
        RelationshipKind::Fixes => vec![(source.clone(), "fixes", target.clone())],
        RelationshipKind::Duplicate => vec![(source.clone(), "duplicate_of", target.clone())],
    }
}
