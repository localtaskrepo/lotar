//! Configuration management system for lotar
//!
//! This module handles all configuration-related functionality including:
//! - Global and project-specific configuration loading
//! - Template management for project initialization
//! - Configuration validation and merging
//! - CLI commands for configuration management
//!
//! The module is organized into:
//! - `types`: Core configuration types and structures
//! - `manager`: Main configuration management coordination
//! - `operations`: CRUD operations for configuration data
//! - `candidate`: one validated candidate per config-set operation (DEV-71)
//! - `fields`: the single catalog of field scopes, aliases and inspect labels (DEV-113)
//! - `lock`: the storage lock around a read and write of a config file (DEV-2258)
//! - `members`: where the members list in use comes from, and where a new name joins it (DEV-2293)
//! - `persistence`: File I/O operations for configuration files
//! - `resolution`: Configuration merging and resolution logic
//! - `validation`: Configuration validation system

pub mod bootstrap;
pub mod branding;
pub mod candidate;
pub mod env_overrides;
pub mod field_kinds;
pub mod fields;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod golden;
pub mod instance;
pub mod lock;
pub mod manager;
pub mod members;
pub mod normalization;
pub mod operations;
pub mod persistence;
pub mod resolution;
pub mod section;
pub mod source_labels;
pub mod types;
pub mod unknown_keys;
pub mod validation;
pub mod write_hook;
pub mod yaml_patch;

// Re-export main types for public API
pub use manager::ConfigManager;
pub use types::*;
