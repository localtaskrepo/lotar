pub mod binary_watch;
pub mod codeowners;
pub mod config;
pub mod custom_fields;
pub mod effort;
pub mod fields;
pub mod file_version;
pub mod filesystem;
pub mod fuzzy_match;
pub mod git;
pub mod identity;
pub mod identity_detectors;
pub mod member;
pub mod pagination;
pub mod paths;
pub mod project;
pub mod scan;
pub mod search_syntax;
pub mod step_watch;
pub mod tags;
pub mod task_intel;
pub mod text_search;
pub mod time;
pub mod version;
pub mod workspace_labels;
pub mod yaml;

// Back-compat re-exports used across the codebase
pub use project::{generate_project_prefix, generate_unique_project_prefix, resolve_project_input, validate_explicit_prefix};
