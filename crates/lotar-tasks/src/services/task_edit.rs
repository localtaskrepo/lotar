//! Changes to part of a stored task: text and checkboxes of its description,
//! single tags and custom fields. They are made on the task as it is stored
//! when the update is written, so edits at the same time all stay (DEV-1553,
//! DEV-2255).

use super::description_edit::DescriptionEdit;
use crate::api_types::TaskUpdate;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::types::{CustomFieldValue, CustomFields};

/// Changes to make on a task as it is stored when they are applied.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskEdit {
    pub description: DescriptionEdit,
    /// Added unless the task holds them.
    pub add_tags: Vec<String>,
    /// Removed after the tags are added, whatever their case. A comma list
    /// removes the tag saved as typed, `a,b`, else each of its parts
    /// (DEV-1790).
    pub remove_tags: Vec<String>,
    /// Custom fields to set, or with `None` to drop; each replaces the
    /// field's other spellings.
    pub fields: Vec<(String, Option<CustomFieldValue>)>,
}

impl From<DescriptionEdit> for TaskEdit {
    fn from(description: DescriptionEdit) -> Self {
        Self { description, ..Self::default() }
    }
}

impl TaskEdit {
    pub fn is_empty(&self) -> bool {
        self.description.is_empty() && self.add_tags.is_empty() && self.remove_tags.is_empty() && self.fields.is_empty()
    }

    /// Add the tag changes that turn `before` into `after`.
    pub fn change_tags(&mut self, before: &[String], after: &[String]) {
        self.add_tags.extend(after.iter().filter(|tag| !before.contains(tag)).cloned());
        self.remove_tags.extend(before.iter().filter(|tag| !after.contains(tag)).cloned());
    }

    /// Add the custom field changes that turn `before` into `after`.
    pub fn change_fields(&mut self, before: &CustomFields, after: &CustomFields) {
        self.fields.extend(before.keys().filter(|name| !after.contains_key(*name)).map(|name| (name.clone(), None)));
        self.fields.extend(after.iter().filter(|(name, value)| before.get(*name) != Some(value)).map(|(name, value)| (name.clone(), Some(value.clone()))));
    }

    /// Put the edited values of a task that holds `description`, `tags` and
    /// `fields` into `patch`. Tags and fields the patch sets itself are
    /// edited instead of the task's; a description it sets is refused.
    pub fn compose(&self, description: Option<&str>, tags: &[String], fields: &CustomFields, patch: &mut TaskUpdate) -> LoTaRResult<()> {
        if !self.description.is_empty() {
            if patch.description.is_some() {
                return Err(LoTaRError::ValidationError("A new description can't be combined with an append, check or uncheck".into()));
            }
            patch.description = Some(self.description.apply(description)?);
        }
        if !self.add_tags.is_empty() || !self.remove_tags.is_empty() {
            let mut edited = patch.tags.take().unwrap_or_else(|| tags.to_vec());
            self.edit_tags(&mut edited);
            patch.tags = Some(edited);
        }
        if !self.fields.is_empty() {
            let mut edited = patch.custom_fields.take().unwrap_or_else(|| fields.clone());
            for (name, value) in &self.fields {
                edited.retain(|existing, _| !existing.trim().eq_ignore_ascii_case(name.trim()));
                if let Some(value) = value {
                    edited.insert(name.clone(), value.clone());
                }
            }
            patch.custom_fields = Some(edited);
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
            if tags.iter().any(|tag| tag.trim().eq_ignore_ascii_case(whole)) {
                gone.push(whole);
            } else {
                gone.extend(crate::utils::tags::split_tag_list(whole));
            }
        }
        tags.retain(|tag| !gone.iter().any(|gone| gone.eq_ignore_ascii_case(tag.trim())));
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
        edit.compose(None, &strings(tags), &fields(stored), &mut patch).unwrap();
        patch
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
        edit.compose(None, &strings(&["stored"]), &CustomFields::default(), &mut patch).unwrap();
        assert_eq!(patch.tags, Some(strings(&["set", "new"])));
    }
}
