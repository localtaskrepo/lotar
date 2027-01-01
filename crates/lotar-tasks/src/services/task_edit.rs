//! Changes to part of a stored task: text and checkboxes of its description,
//! single tags, custom fields and releases, and an owner while nobody has it.
//! They are made on the task as it is stored when the update is written, so
//! edits at the same time all stay (DEV-1553, DEV-2255, DEV-2257, DEV-2260).

use super::description_edit::DescriptionEdit;
use super::release_service::ReleaseService;
use crate::api_types::{TaskDTO, TaskUpdate};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::storage::task::Task;
use crate::types::{CustomFieldValue, CustomFields, TaskStatus, eq_letters};
use std::path::Path;

/// Changes to make on a task as it is stored when they are applied.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskEdit {
    pub description: DescriptionEdit,
    /// Added unless the task holds them.
    pub add_tags: Vec<String>,
    /// Removed after the tags are added, whatever their case; an added tag
    /// goes only when its own spelling is named (DEV-2352). A comma list
    /// removes the tag saved as typed, `a,b`, else each of its parts
    /// (DEV-1790).
    pub remove_tags: Vec<String>,
    /// Custom fields to set, or with `None` to drop; each replaces the
    /// field's other spellings.
    pub fields: Vec<(String, Option<CustomFieldValue>)>,
    /// Taken off before `add_releases` are added.
    pub remove_releases: Vec<u32>,
    pub add_releases: Vec<u32>,
    pub first_owner: Option<FirstOwner>,
}

/// Who gets a task that leaves `from`, when nobody has it by then and the
/// patch names no assignee.
#[derive(Debug, Clone, PartialEq)]
pub struct FirstOwner {
    pub from: TaskStatus,
    pub assignee: String,
}

/// The values of a stored task an edit is made on.
pub struct Stored<'a> {
    pub description: Option<&'a str>,
    pub tags: &'a [String],
    pub fields: &'a CustomFields,
    pub status: &'a TaskStatus,
    pub assignee: Option<&'a str>,
}

impl<'a> From<&'a Task> for Stored<'a> {
    fn from(task: &'a Task) -> Self {
        Self {
            description: task.description.as_deref(),
            tags: &task.tags,
            fields: &task.custom_fields,
            status: &task.status,
            assignee: task.assignee.as_deref(),
        }
    }
}

impl<'a> From<&'a TaskDTO> for Stored<'a> {
    fn from(task: &'a TaskDTO) -> Self {
        Self {
            description: task.description.as_deref(),
            tags: &task.tags,
            fields: &task.custom_fields,
            status: &task.status,
            assignee: task.assignee.as_deref(),
        }
    }
}

impl From<DescriptionEdit> for TaskEdit {
    fn from(description: DescriptionEdit) -> Self {
        Self { description, ..Self::default() }
    }
}

impl TaskEdit {
    pub fn is_empty(&self) -> bool {
        self.description.is_empty()
            && self.add_tags.is_empty()
            && self.remove_tags.is_empty()
            && self.fields.is_empty()
            && self.remove_releases.is_empty()
            && self.add_releases.is_empty()
            && self.first_owner.is_none()
    }

    /// Add the tag changes that turn `before` into `after`. A tag that stays
    /// while another spelling of it goes counts as added, which keeps it.
    pub fn change_tags(&mut self, before: &[String], after: &[String]) {
        let gone: Vec<&String> = before.iter().filter(|tag| !after.contains(tag)).collect();
        let respelled = |tag: &str| gone.iter().any(|gone| eq_letters(gone.trim(), tag.trim()));
        self.add_tags.extend(after.iter().filter(|tag| !before.contains(tag) || respelled(tag)).cloned());
        self.remove_tags.extend(gone.into_iter().cloned());
    }

    /// Add the custom field changes that turn `before` into `after`.
    pub fn change_fields(&mut self, before: &CustomFields, after: &CustomFields) {
        self.fields.extend(before.keys().filter(|name| !after.contains_key(*name)).map(|name| (name.clone(), None)));
        self.fields.extend(after.iter().filter(|(name, value)| before.get(*name) != Some(value)).map(|(name, value)| (name.clone(), Some(value.clone()))));
    }

    /// Add the release changes that turn `before` into `after`.
    pub fn change_releases(&mut self, before: &[u32], after: &[u32]) {
        self.remove_releases.extend(before.iter().filter(|id| !after.contains(id)));
        self.add_releases.extend(after.iter().filter(|id| !before.contains(id)));
    }

    /// Put the edited releases of a task that holds `stored` into `patch`.
    /// Releases the patch sets itself are edited instead of the task's.
    pub fn compose_releases(&self, tasks_root: &Path, stored: &[u32], patch: &mut TaskUpdate) {
        if self.remove_releases.is_empty() && self.add_releases.is_empty() {
            return;
        }
        let mut edited = patch.releases.take().unwrap_or_else(|| stored.to_vec());
        for (ids, add) in [(&self.remove_releases, false), (&self.add_releases, true)] {
            for id in ids {
                edited = ReleaseService::with_release(tasks_root, &edited, *id, add);
            }
        }
        patch.releases = Some(edited);
    }

    /// Put the edited values of the `stored` task into `patch`. Tags and
    /// fields the patch sets itself are edited instead of the task's; a
    /// description it sets is refused.
    pub fn compose(&self, stored: &Stored<'_>, patch: &mut TaskUpdate) -> LoTaRResult<()> {
        if !self.description.is_empty() {
            if patch.description.is_some() {
                return Err(LoTaRError::ValidationError("A new description can't be combined with an append, check or uncheck".into()));
            }
            patch.description = Some(self.description.apply(stored.description)?);
        }
        if !self.add_tags.is_empty() || !self.remove_tags.is_empty() {
            let mut edited = patch.tags.take().unwrap_or_else(|| stored.tags.to_vec());
            self.edit_tags(&mut edited);
            patch.tags = Some(edited);
        }
        if !self.fields.is_empty() {
            let mut edited = patch.custom_fields.take().unwrap_or_else(|| stored.fields.clone());
            for (name, value) in &self.fields {
                edited.retain(|existing, _| !eq_letters(existing.trim(), name.trim()));
                if let Some(value) = value {
                    edited.insert(name.clone(), value.clone());
                }
            }
            patch.custom_fields = Some(edited);
        }
        if let Some(owner) = &self.first_owner
            && patch.assignee.is_none()
            && stored.assignee.is_none()
            && *stored.status == owner.from
        {
            patch.assignee = Some(owner.assignee.clone());
        }
        Ok(())
    }

    fn edit_tags(&self, tags: &mut Vec<String>) {
        for tag in &self.add_tags {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
        let mut gone: Vec<&str> = Vec::new();
        for value in &self.remove_tags {
            let whole = value.trim();
            if tags.iter().any(|tag| eq_letters(tag.trim(), whole)) {
                gone.push(whole);
            } else {
                gone.extend(crate::utils::tags::split_tag_list(whole));
            }
        }
        tags.retain(|tag| {
            let added = self.add_tags.contains(tag) && !gone.contains(&tag.trim());
            added || !gone.iter().any(|gone| eq_letters(gone, tag.trim()))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::custom_value_string;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    fn fields(values: &[(&str, &str)]) -> CustomFields {
        values.iter().map(|(name, value)| ((*name).to_string(), custom_value_string(*value))).collect()
    }

    fn composed(edit: &TaskEdit, tags: &[&str], stored: &[(&str, &str)]) -> TaskUpdate {
        let mut patch = TaskUpdate::default();
        edit.compose(&(&task(tags, stored)).into(), &mut patch).unwrap();
        patch
    }

    fn task(tags: &[&str], stored: &[(&str, &str)]) -> Task {
        Task { tags: strings(tags), custom_fields: fields(stored), ..Task::default() }
    }

    #[test]
    fn an_empty_edit_sets_nothing() {
        let patch = composed(&TaskEdit::default(), &["a"], &[("x", "1")]);
        assert!(patch.tags.is_none() && patch.custom_fields.is_none() && patch.description.is_none());
    }

    #[test]
    fn removing_ignores_case_and_splits_a_comma_list_no_tag_is_saved_as() {
        let edit = TaskEdit { remove_tags: strings(&["A,b"]), ..TaskEdit::default() };
        assert_eq!(composed(&edit, &["a", "B", "c"], &[]).tags, Some(strings(&["c"])));
        assert_eq!(composed(&edit, &["a", "a,b"], &[]).tags, Some(strings(&["a"])));
    }

    #[test]
    fn an_added_tag_stays_when_another_spelling_of_it_is_removed() {
        let edited = |add: &[&str], remove: &[&str], stored: &[&str]| {
            let edit = TaskEdit { add_tags: strings(add), remove_tags: strings(remove), ..TaskEdit::default() };
            composed(&edit, stored, &[]).tags.unwrap()
        };
        assert_eq!(edited(&["Bug"], &["bug"], &["bug", "keep"]), ["keep", "Bug"]);
        assert_eq!(edited(&["Bug"], &["bug"], &["Bug", "bug", "BUG"]), ["Bug"]);
        assert_eq!(edited(&["bug"], &["bug"], &["bug", "Bug", "keep"]), ["keep"]);
        assert_eq!(edited(&["Bug"], &["bug", "Bug"], &["bug"]), strings(&[]));
        assert_eq!(edited(&["UI", "api"], &["ui,api"], &["ui"]), ["UI"]);
    }

    #[test]
    fn a_difference_that_drops_one_spelling_keeps_the_other() {
        let mut edit = TaskEdit::default();
        edit.change_tags(&strings(&["bug", "Bug"]), &strings(&["Bug"]));
        assert_eq!(composed(&edit, &["bug", "Bug", "late"], &[]).tags, Some(strings(&["Bug", "late"])));
    }

    #[test]
    fn letter_case_is_ignored_for_non_english_letters_and_accents_count() {
        let mut edit = TaskEdit::default();
        edit.change_tags(&strings(&["übung", "Übung"]), &strings(&["Übung"]));
        assert_eq!(composed(&edit, &["übung", "Übung", "ubung"], &[]).tags, Some(strings(&["Übung", "ubung"])));
        let edit = TaskEdit { fields: vec![("übung".into(), Some(custom_value_string("b")))], ..TaskEdit::default() };
        assert_eq!(composed(&edit, &[], &[("Übung", "a"), ("ubung", "c")]).custom_fields, Some(fields(&[("übung", "b"), ("ubung", "c")])));
    }

    #[test]
    fn a_field_replaces_its_other_spellings() {
        let edit = TaskEdit { fields: vec![("Team".into(), Some(custom_value_string("b"))), ("gone".into(), None)], ..TaskEdit::default() };
        assert_eq!(composed(&edit, &[], &[("team", "a"), ("Gone", "x"), ("kept", "y")]).custom_fields, Some(fields(&[("Team", "b"), ("kept", "y")])));
    }

    #[test]
    fn a_difference_applies_to_what_is_stored_by_then() {
        let mut edit = TaskEdit::default();
        edit.change_tags(&strings(&["old", "same"]), &strings(&["same", "new"]));
        edit.change_fields(&fields(&[("a", "1"), ("b", "1")]), &fields(&[("b", "2")]));
        let patch = composed(&edit, &["old", "same", "late"], &[("a", "1"), ("b", "1"), ("late", "3")]);
        assert_eq!(patch.tags, Some(strings(&["same", "late", "new"])));
        assert_eq!(patch.custom_fields, Some(fields(&[("b", "2"), ("late", "3")])));
    }

    #[test]
    fn a_list_the_patch_sets_is_edited_instead_of_the_stored_one() {
        let edit = TaskEdit { add_tags: strings(&["new"]), ..TaskEdit::default() };
        let mut patch = TaskUpdate { tags: Some(strings(&["set"])), ..TaskUpdate::default() };
        edit.compose(&(&task(&["stored"], &[])).into(), &mut patch).unwrap();
        assert_eq!(patch.tags, Some(strings(&["set", "new"])));
    }

    #[test]
    fn the_first_owner_gets_only_a_task_nobody_has_in_the_status_it_leaves() {
        let edit = TaskEdit { first_owner: Some(FirstOwner { from: "Todo".into(), assignee: "ann".into() }), ..TaskEdit::default() };
        assert!(!edit.is_empty());
        let assignee = |status: &str, stored: Option<&str>, named: Option<&str>| {
            let task = Task { status: status.into(), assignee: stored.map(Into::into), ..Task::default() };
            let mut patch = TaskUpdate { assignee: named.map(Into::into), ..TaskUpdate::default() };
            edit.compose(&(&task).into(), &mut patch).unwrap();
            patch.assignee
        };
        assert_eq!(assignee("Todo", None, None).as_deref(), Some("ann"));
        assert_eq!(assignee("Todo", Some("bob"), None), None);
        assert_eq!(assignee("Done", None, None), None);
        assert_eq!(assignee("Todo", None, Some("carol")).as_deref(), Some("carol"));
        assert_eq!(assignee("Todo", None, Some("")).as_deref(), Some(""), "cleared on purpose");
    }

    #[test]
    fn a_move_changes_only_its_own_releases_and_drops_ones_that_are_gone() {
        let root = tempfile::tempdir().unwrap();
        for version in ["1.1.0", "1.2.0", "1.3.0"] {
            ReleaseService::create(root.path(), crate::storage::release::Release { version: version.into(), ..Default::default() }).unwrap();
        }
        let moved = |from: u32, to: u32| {
            let edit = TaskEdit { remove_releases: vec![from], add_releases: vec![to], ..TaskEdit::default() };
            let mut patch = TaskUpdate::default();
            edit.compose_releases(root.path(), &[1, 3, 9], &mut patch);
            patch.releases
        };
        assert_eq!(moved(1, 2), Some(vec![2, 3]));
        // From a release to itself: it stays.
        assert_eq!(moved(1, 1), Some(vec![1, 3]));
    }
}
