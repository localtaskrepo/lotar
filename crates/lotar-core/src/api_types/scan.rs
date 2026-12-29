//! Source scan payloads.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanTarget {
    pub file: String,
    pub line: usize,
    /// A [`ScanEntry::comment`]; without it, every comment on the line.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub comment: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ScanRequest {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub include: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub exclude: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub strip_attributes: Option<bool>,
    #[serde(default)]
    pub reanchor: bool,
    #[serde(default)]
    pub modified_only: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub targets: Vec<ScanTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScanSummary {
    pub created: usize,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanEntry {
    pub status: String,
    pub action: String,
    pub file: String,
    pub line: usize,
    /// Which comment on the line this is, counting from 1.
    pub comment: usize,
    pub title: String,
    pub annotation: String,
    pub code_reference: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub existing_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub original_line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub updated_line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub message: Option<String>,
}

/// A file the scan read only in part: a TODO in the rest may be missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanPartialFile {
    pub file: String,
    /// Where reading stopped, one line number per unread part.
    pub lines: Vec<usize>,
}

/// A supported file the scan could not read: its TODOs are missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanUnreadFile {
    pub file: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResponse {
    pub status: String,
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    pub summary: ScanSummary,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub partial_files: Vec<ScanPartialFile>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub unread_files: Vec<ScanUnreadFile>,
    pub entries: Vec<ScanEntry>,
}
