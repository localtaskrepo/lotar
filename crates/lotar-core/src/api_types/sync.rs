//! Sync payloads and sync reports.

use serde::{Deserialize, Serialize};

use crate::config::types::SyncRemoteConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncRequest {
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auth_profile: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub include_report: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub write_report: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub client_run_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncValidateRequest {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub remote: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auth_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub remote_config: Option<SyncRemoteConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncValidateResponse {
    pub status: String,
    pub provider: String,
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub filter: Option<String>,
    pub checked_at: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncSummary {
    pub created: usize,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReportEntry {
    pub status: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReportMeta {
    pub id: String,
    pub created_at: String,
    pub status: String,
    pub direction: String,
    pub provider: String,
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    pub dry_run: bool,
    pub summary: SyncSummary,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
    pub entries_total: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub stored_path: Option<String>,
    /// On a hub: the served folder that holds it, as `?folder=` takes it (DEV-1575).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub folder: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReport {
    pub id: String,
    pub created_at: String,
    pub status: String,
    pub direction: String,
    pub provider: String,
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    pub dry_run: bool,
    pub summary: SyncSummary,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub entries: Vec<SyncReportEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReportListResponse {
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    /// Always present, including `[]` for scopes without reports.
    pub reports: Vec<SyncReportMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncResponse {
    /// `ok`, or `partial` when some items failed (DEV-300).
    pub status: String,
    pub direction: String,
    pub provider: String,
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    pub dry_run: bool,
    pub summary: SyncSummary,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub report: Option<SyncReportMeta>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub report_entries: Vec<SyncReportEntry>,
}
