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
        let existing_prefixes = crate::utils::store_folders::project_dirs(tasks_dir).into_iter().map(|(dir_name, _)| dir_name.to_uppercase()).collect();

        Ok(Self { existing_prefixes })
    }

    /// Warnings for the existing project `prefix` against the other projects'
    /// prefixes; its own folder is no conflict.
    pub fn check_conflicts(&self, prefix: &str) -> ValidationResult {
        let mut result = ValidationResult::new();
        let prefix_upper = prefix.to_uppercase();

        // Substring conflict check
        for existing in &self.existing_prefixes {
            if *existing == prefix_upper {
                continue;
            }
            if existing.contains(&prefix_upper) || prefix_upper.contains(existing) {
                result.add_error(
                    ValidationError::warning(
                        Some("default_project".to_string()),
                        format!("Project prefix '{}' conflicts with existing prefix '{}'", prefix, existing),
                    )
                    .with_fix("Consider using a more distinct prefix to avoid confusion".to_string()),
                );
            }
        }

        // Similar prefix warning (edit distance)
        for existing in &self.existing_prefixes {
            if *existing == prefix_upper {
                continue;
            }
            if self.are_similar(&prefix_upper, existing) {
                result.add_error(
                    ValidationError::warning(
                        Some("default_project".to_string()),
                        format!("Project prefix '{}' is very similar to existing prefix '{}'", prefix, existing),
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
