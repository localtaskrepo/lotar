use crate::config::validation::errors::{ValidationError, ValidationResult};
use std::collections::BTreeSet;
use std::path::Path;

pub struct PrefixConflictDetector {
    /// Sorted, so several conflicts are always listed in the same order.
    existing_prefixes: BTreeSet<String>,
}

impl PrefixConflictDetector {
    /// Collects the project folder names: a project's folder is its prefix.
    pub fn new(tasks_dir: &Path) -> Result<Self, String> {
        let existing_prefixes = crate::utils::filesystem::list_visible_subdirs(tasks_dir).into_iter().map(|(dir_name, _)| dir_name.to_uppercase()).collect();

        Ok(Self { existing_prefixes })
    }

    pub fn check_conflicts(&self, new_prefix: &str) -> ValidationResult {
        self.check_conflicts_excluding(new_prefix, None)
    }

    /// Like [`check_conflicts`] but ignores an existing prefix when building the
    /// conflict set. Used when validating an already-persisted project where the
    /// prefix is expected to match its own directory.
    pub fn check_conflicts_excluding(&self, new_prefix: &str, self_prefix: Option<&str>) -> ValidationResult {
        let mut result = ValidationResult::new();
        let new_prefix_upper = new_prefix.to_uppercase();
        let self_upper = self_prefix.map(|s| s.to_uppercase());

        // Exact match check
        if self.existing_prefixes.contains(&new_prefix_upper) && self_upper.as_deref() != Some(new_prefix_upper.as_str()) {
            result.add_error(
                ValidationError::error(Some("default_project".to_string()), format!("Project prefix '{}' already exists", new_prefix))
                    .with_fix("Choose a different prefix or use --force to override".to_string()),
            );
            return result;
        }

        // Substring conflict check
        for existing in &self.existing_prefixes {
            if self_upper.as_deref() == Some(existing.as_str()) {
                continue;
            }
            if existing.contains(&new_prefix_upper) || new_prefix_upper.contains(existing) {
                result.add_error(
                    ValidationError::warning(
                        Some("default_project".to_string()),
                        format!("Project prefix '{}' conflicts with existing prefix '{}'", new_prefix, existing),
                    )
                    .with_fix("Consider using a more distinct prefix to avoid confusion".to_string()),
                );
            }
        }

        // Similar prefix warning (edit distance)
        for existing in &self.existing_prefixes {
            if self_upper.as_deref() == Some(existing.as_str()) {
                continue;
            }
            if self.are_similar(&new_prefix_upper, existing) {
                result.add_error(
                    ValidationError::warning(
                        Some("default_project".to_string()),
                        format!("Project prefix '{}' is very similar to existing prefix '{}'", new_prefix, existing),
                    )
                    .with_fix("Consider using a more distinct prefix".to_string()),
                );
            }
        }

        result
    }

    fn are_similar(&self, a: &str, b: &str) -> bool {
        if a.len() != b.len() {
            return false;
        }

        let diff_count = a.chars().zip(b.chars()).filter(|(c1, c2)| c1 != c2).count();
        diff_count == 1 && a.len() >= 3 // Only flag as similar if they differ by exactly 1 char and are 3+ chars
    }
}
