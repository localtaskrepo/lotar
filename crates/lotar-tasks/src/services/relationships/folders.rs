//! The inventories of several tasks folders read as one: what a check or
//! graph without a project covers on a hub (DEV-2314). One folder answers
//! exactly as its inventory does.

use super::*;

pub(super) struct Folders {
    pub(super) inventories: Vec<Inventory>,
    /// Project prefix -> the folder whose own project it is.
    owners: BTreeMap<String, usize>,
}

impl Folders {
    pub(super) fn load(roots: &[PathBuf], project: Option<&str>) -> LoTaRResult<Self> {
        let mut folders = Self { inventories: Vec::with_capacity(roots.len()), owners: BTreeMap::new() };
        for (index, root) in roots.iter().enumerate() {
            let inventory = named(roots, index, snapshot_inventory(&Storage { root_path: root.clone() }, project))?;
            for prefix in inventory.sources.get(&inventory.local_root).into_iter().flatten() {
                folders.owners.entry(prefix.clone()).or_insert(index);
            }
            folders.inventories.push(inventory);
        }
        Ok(folders)
    }

    /// The folder that answers for a task: the one its project belongs to. A
    /// folder nested next to another one is a source of that one's inventory
    /// too, and there read-only. For other tasks the first folder that reads them.
    pub(super) fn home(&self, id: &str) -> usize {
        if self.inventories.len() == 1 {
            return 0;
        }
        TaskId::parse(id)
            .ok()
            .and_then(|parsed| self.owners.get(&parsed.project).copied())
            .or_else(|| self.inventories.iter().position(|inventory| inventory.records.contains_key(id)))
            .unwrap_or(0)
    }

    fn inventory(&self, id: &str) -> &Inventory {
        &self.inventories[self.home(id)]
    }

    pub(super) fn state(&self, id: &str) -> &'static str {
        self.inventory(id).state(id)
    }

    pub(super) fn unique(&self, id: &str) -> Option<&Record> {
        self.inventory(id).unique(id)
    }

    pub(super) fn is_external(&self, record: &Record) -> bool {
        self.inventories.iter().all(|inventory| inventory.local_root != record.root)
    }

    pub(super) fn ids(&self) -> BTreeSet<&String> {
        self.inventories.iter().flat_map(|inventory| inventory.records.keys()).collect()
    }

    /// Every edge, with what each task asserts taken from its [`Self::home`].
    pub(super) fn assertions(&self) -> BTreeMap<Edge, Vec<RelationshipProvenance>> {
        let mut edges: BTreeMap<Edge, Vec<RelationshipProvenance>> = BTreeMap::new();
        for (index, inventory) in self.inventories.iter().enumerate() {
            for (edge, mut provenance) in inventory.assertions() {
                provenance.retain(|asserted| self.home(&asserted.task_id) == index);
                if !provenance.is_empty() {
                    edges.entry(edge).or_default().extend(provenance);
                }
            }
        }
        edges
    }

    /// Every folder's issues. One that two folders see is listed once, as the
    /// folder that can repair it reports it.
    pub(super) fn issues(&self, in_scope: &dyn Fn(&str) -> bool) -> LoTaRResult<Vec<RelationshipIssue>> {
        let mut issues: Vec<RelationshipIssue> = Vec::new();
        for (index, inventory) in self.inventories.iter().enumerate() {
            let seen: BTreeMap<String, usize> = issues.iter().enumerate().map(|(position, issue)| (issue.id.clone(), position)).collect();
            let roots: Vec<_> = self.inventories.iter().map(|inventory| inventory.local_root.clone()).collect();
            for found in named(&roots, index, inspect(inventory, in_scope))? {
                match seen.get(&found.id) {
                    None => issues.push(found),
                    Some(&position) if found.repairable => issues[position] = found,
                    Some(_) => {}
                }
            }
        }
        Ok(issues)
    }

    /// Whether every task file of every folder is read and has its own ID.
    pub(super) fn fully_known(&self) -> bool {
        self.inventories.iter().all(|inventory| !inventory.records.keys().any(|id| matches!(inventory.state(id), "ambiguous" | "unreadable")))
    }

    /// Changes when any folder's revision does.
    pub(super) fn revision(&self) -> String {
        if let [inventory] = self.inventories.as_slice() {
            return inventory.revision.clone();
        }
        let mut hash = blake3::Hasher::new();
        for inventory in &self.inventories {
            hash.update(inventory.revision.as_bytes());
        }
        hash.finalize().to_hex().to_string()
    }
}

/// `result`, its error naming the folder it is about when there are several.
pub(super) fn named<T>(roots: &[PathBuf], index: usize, result: LoTaRResult<T>) -> LoTaRResult<T> {
    use crate::storage::safety::PendingJournalRefusal;
    use std::io::Error;
    if roots.len() == 1 {
        return result;
    }
    result.map_err(|error| {
        let folder = roots[index].display();
        match error {
            LoTaRError::ValidationError(message) => invalid(format!("{folder}: {message}")),
            // The kind and the journal marker say how the error is answered.
            LoTaRError::IoError(error) if error.get_ref().is_some_and(|inner| inner.is::<PendingJournalRefusal>()) => {
                LoTaRError::IoError(Error::new(error.kind(), PendingJournalRefusal(format!("{folder}: {error}"))))
            }
            LoTaRError::IoError(error) => LoTaRError::IoError(Error::new(error.kind(), format!("{folder}: {error}"))),
            LoTaRError::SerializationError(message) => LoTaRError::SerializationError(format!("{folder}: {message}")),
            LoTaRError::IndexError(message) => LoTaRError::IndexError(format!("{folder}: {message}")),
            other => LoTaRError::IndexError(format!("{folder}: {other}")),
        }
    })
}
