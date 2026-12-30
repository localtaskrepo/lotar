//! What a long-running process keeps in memory of each task (DEV-2441).
//!
//! Descriptions, comments and history make up most of a ticket and grow with
//! every closed one, so they stay on disk: [`TaskRow`] has no field for them,
//! only what lists derive from them. A caller that needs the texts loads the
//! one task with [`TaskRow::load`].

use crate::storage::task::Task;
use crate::types::{CustomFieldValue, CustomFields, Priority, ReferenceEntry, ReferenceKind, TaskComment, TaskRelationships, TaskStatus, TaskType};
use std::path::Path;
use std::sync::Arc;

/// A task without its description, comments and history. Not a [`Task`] with
/// those fields empty: written back, that would delete them. Reads its
/// [`RareFields`] as if they were its own.
#[derive(Debug, Clone)]
pub struct TaskRow {
    /// The file the task was read from.
    pub path: Arc<Path>,
    pub title: String,
    pub status: TaskStatus,
    pub priority: Priority,
    pub task_type: TaskType,
    pub reporter: Option<String>,
    pub assignee: Option<String>,
    pub created: String,
    pub modified: String,
    pub due_date: Option<String>,
    pub effort: Option<String>,
    pub relationships: TaskRelationships,
    pub references: RowReferences,
    pub sprints: Vec<u32>,
    pub tags: Vec<String>,
    pub custom_fields: RowFields,
    /// Comments that are not deleted.
    pub comment_count: u32,
    pub history_count: u32,
    /// The newest question comment no answer points to (DEV-488).
    pub open_question: Option<Box<TaskComment>>,
    /// When the task entered [`Self::status`].
    pub status_since: Option<String>,
    /// The newest of the created, modified, history and comment times.
    pub latest: Option<jiff::Timestamp>,
    /// `None` when the task has none of them.
    rare: Option<Box<RareFields>>,
}

/// What few tasks have, kept apart so the others hold no room for it.
#[derive(Debug, Clone, PartialEq)]
pub struct RareFields {
    pub deleted_at: Option<String>,
    pub acceptance_criteria: Vec<String>,
    pub releases: Vec<u32>,
    pub subtitle: Option<String>,
    pub moved_to: Option<String>,
    pub moved_from: Vec<String>,
}

impl RareFields {
    const NONE: Self = Self { deleted_at: None, acceptance_criteria: Vec::new(), releases: Vec::new(), subtitle: None, moved_to: None, moved_from: Vec::new() };
}

impl std::ops::Deref for TaskRow {
    type Target = RareFields;

    fn deref(&self) -> &RareFields {
        static NONE: RareFields = RareFields::NONE;
        self.rare.as_deref().unwrap_or(&NONE)
    }
}

/// A task's custom fields, in the order of [`CustomFields`], whose tree takes
/// more than 1 KB for a single field.
#[derive(Debug, Clone)]
pub struct RowFields(Box<[(String, CustomFieldValue)]>);

impl RowFields {
    fn of(fields: &CustomFields) -> Self {
        Self(fields.iter().map(|(name, value)| (name.clone(), value.clone())).collect())
    }

    pub fn to_map(&self) -> CustomFields {
        self.0.iter().cloned().collect()
    }
}

impl<'a> IntoIterator for &'a RowFields {
    type Item = (&'a String, &'a CustomFieldValue);
    type IntoIter = std::iter::Map<std::slice::Iter<'a, (String, CustomFieldValue)>, fn(&'a (String, CustomFieldValue)) -> Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().map(|(name, value)| (name, value))
    }
}

/// A task's references. Most are a link and nothing else.
#[derive(Debug, Clone)]
pub struct RowReferences(Box<[RowReference]>);

#[derive(Debug, Clone)]
enum RowReference {
    Link(Box<str>),
    Other(Box<ReferenceEntry>),
}

impl RowReferences {
    fn of(references: &[ReferenceEntry]) -> Self {
        let row = |entry: &ReferenceEntry| match &entry.link {
            Some(link) if *entry == link_only(link) => RowReference::Link(link.as_str().into()),
            _ => RowReference::Other(Box::new(entry.clone())),
        };
        Self(references.iter().map(row).collect())
    }

    pub fn to_vec(&self) -> Vec<ReferenceEntry> {
        let entry = |reference: &RowReference| match reference {
            RowReference::Link(link) => link_only(link),
            RowReference::Other(entry) => (**entry).clone(),
        };
        self.0.iter().map(entry).collect()
    }
}

fn link_only(link: &str) -> ReferenceEntry {
    ReferenceEntry { link: Some(link.to_string()), ..ReferenceEntry::default() }
}

/// The references of a whole task or of a row.
#[derive(Debug, Clone, Copy)]
pub enum References<'a> {
    Whole(&'a [ReferenceEntry]),
    Row(&'a RowReferences),
}

impl<'a> References<'a> {
    /// [`ReferenceEntry::values`] of every reference.
    pub fn values(self) -> impl Iterator<Item = (ReferenceKind, &'a str)> {
        let (whole, row): (&[ReferenceEntry], &[RowReference]) = match self {
            Self::Whole(entries) => (entries, &[]),
            Self::Row(references) => (&[], &references.0),
        };
        let row = row.iter().flat_map(|reference| {
            let (link, entry) = match reference {
                RowReference::Link(link) => (Some((ReferenceKind::Link, &**link)), None),
                RowReference::Other(entry) => (None, Some(&**entry)),
            };
            link.into_iter().chain(entry.into_iter().flat_map(ReferenceEntry::values))
        });
        whole.iter().flat_map(ReferenceEntry::values).chain(row)
    }
}

impl TaskRow {
    /// Copies, as a parsed task's lists have spare room: it kept about 90 MB
    /// for 10,700 tickets (DEV-1423).
    pub fn of(task: &Task, path: Arc<Path>) -> Self {
        use crate::api_types::TaskListRow;
        let rare = RareFields {
            deleted_at: task.deleted_at.clone(),
            acceptance_criteria: task.acceptance_criteria.clone(),
            releases: task.releases.clone(),
            subtitle: task.subtitle.clone(),
            moved_to: task.moved_to.clone(),
            moved_from: task.moved_from.clone(),
        };
        Self {
            path,
            title: task.title.clone(),
            status: task.status.clone(),
            priority: task.priority.clone(),
            task_type: task.task_type.clone(),
            reporter: task.reporter.clone(),
            assignee: task.assignee.clone(),
            created: task.created.clone(),
            modified: task.modified.clone(),
            due_date: task.due_date.clone(),
            effort: task.effort.clone(),
            relationships: task.relationships.clone(),
            references: RowReferences::of(&task.references),
            sprints: task.sprints.clone(),
            tags: task.tags.clone(),
            custom_fields: RowFields::of(&task.custom_fields),
            comment_count: crate::types::live_comments(&task.comments).count() as u32,
            history_count: task.history.len() as u32,
            open_question: TaskListRow::open_question_of(&task.comments).cloned().map(Box::new),
            status_since: TaskListRow::status_since_of(task.status.as_str(), &task.created, &task.history),
            latest: super::task_index::latest_activity(task),
            rare: (rare != RareFields::NONE).then(|| Box::new(rare)),
        }
    }

    /// The whole task, read from its file now: `None` when the file is gone
    /// or no longer parses.
    pub fn load(&self) -> Option<Task> {
        crate::storage::search::StorageSearch::load_once(&self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row holds a ticket's custom fields and references in less room, and
    /// gives them back as the file has them.
    #[test]
    fn a_row_gives_back_the_fields_it_holds_in_less_room() {
        let content = "title: T\nstatus: Done\npriority: High\ntype: Bug\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n\
            custom_fields:\n  b: [1, two]\n  A: x\nreferences:\n- link: https://example.com/1\n- file: notes.md\n  link: https://example.com/2\n\
            - attachment: a.png\n- link: https://example.com/3\n  later: kept\n";
        let mut task: Task = crate::utils::yaml::from_str(content).expect("task");
        let row = TaskRow::of(&task, Path::new("T-1.yml").into());
        assert_eq!(row.custom_fields.to_map(), task.custom_fields);
        assert_eq!(row.references.to_vec(), task.references);
        let values = |references: References<'_>| references.values().map(|(kind, value)| (kind, value.to_string())).collect::<Vec<_>>();
        assert_eq!(values(References::Row(&row.references)), values(References::Whole(&task.references)));
        assert!(row.rare.is_none() && row.moved_to.is_none() && row.acceptance_criteria.is_empty());

        task.moved_to = Some("T-2".to_string());
        assert_eq!(TaskRow::of(&task, Path::new("T-1.yml").into()).moved_to.as_deref(), Some("T-2"));
        assert!(std::mem::size_of::<TaskRow>() <= 624, "a row and its Arc fit a 640-byte block: {}", std::mem::size_of::<TaskRow>());
    }
}
