//! Two-way sync between local tasks and Jira or GitHub issues. The entry
//! points live here; the work is split across the submodules.

use crate::utils::time;
use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STANDARD};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue, json};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::api_types::{
    SyncReport, SyncReportEntry, SyncReportMeta, SyncResponse, SyncSummary, SyncValidateResponse, TaskCreate, TaskDTO, TaskListFilter, TaskUpdate,
};
use crate::config::manager::ConfigManager;
use crate::config::types::{SyncAuthProfile, SyncFieldMapping, SyncFieldMappingDetail, SyncProvider, SyncRemoteConfig, SyncWhenEmpty};
use crate::config::validation::sync_mapping::validate_sync_mapping;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::reference_service::ReferenceService;
use crate::services::sync_report_service::SyncReportService;
use crate::services::task_service::{CreateFailure, CreateOptions, TaskService, TaskUpdateContext};
use crate::storage::manager::Storage;
use crate::types::{CustomFieldValue, CustomFields, Priority, TaskStatus, TaskType, eq_letters};
use crate::workspace::TasksDirectoryResolver;

mod adf;
mod client;
mod fields;
mod github;
mod jira;
mod journal;
mod mapping;
mod payloads;
mod pull;
mod push;
mod references;
mod remote_fields;
mod report;

use client::*;
use fields::*;
use github::*;
use jira::*;
use journal::*;
use mapping::*;
use payloads::*;
use pull::*;
use push::*;
use references::*;
use remote_fields::*;
use report::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDirection {
    Push,
    Pull,
}

impl SyncDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            SyncDirection::Push => "push",
            SyncDirection::Pull => "pull",
        }
    }
}

pub struct SyncService;

#[cfg(test)]
#[path = "../../../tests/common/sync_retry_cases.rs"]
mod retry_safety_tests;

#[cfg(test)]
#[path = "../../../tests/common/sync_push_characterization.rs"]
mod push_characterization_tests;

#[cfg(test)]
#[path = "../../../tests/common/sync_push_refusals.rs"]
mod push_refusal_tests;

#[cfg(test)]
mod test_support;

#[cfg(test)]
mod provider_tests;

/// Options for a push or pull run, shared by the CLI, REST and MCP entry
/// points.
#[derive(Debug, Clone, Copy, Default)]
pub struct SyncOptions<'a> {
    /// Name of the configured remote to sync with.
    pub remote: &'a str,
    pub project: Option<&'a str>,
    pub dry_run: bool,
    pub auth_profile: Option<&'a str>,
    /// Limit the run to a single task.
    pub task_id: Option<&'a str>,
    /// Override the configured `sync_write_reports` setting.
    pub write_report: Option<bool>,
    /// Return the per-task report entries in the response.
    pub include_report: bool,
    pub client_run_id: Option<&'a str>,
}

impl<'a> From<&'a crate::api_types::SyncRequest> for SyncOptions<'a> {
    fn from(request: &'a crate::api_types::SyncRequest) -> Self {
        Self {
            remote: &request.remote,
            project: request.project.as_deref(),
            dry_run: request.dry_run,
            auth_profile: request.auth_profile.as_deref(),
            task_id: request.task_id.as_deref(),
            write_report: request.write_report,
            include_report: request.include_report.unwrap_or(false),
            client_run_id: request.client_run_id.as_deref(),
        }
    }
}

/// Fixed inputs of a push or pull pass.
#[derive(Clone, Copy)]
struct SyncTarget<'a> {
    resolver: &'a TasksDirectoryResolver,
    remote: &'a SyncRemoteConfig,
    task_id: Option<&'a str>,
    dry_run: bool,
}

/// Where a push or pull pass records its results.
struct SyncSinks<'a> {
    recorder: &'a mut SyncReportRecorder,
    warnings: &'a mut Vec<String>,
    journal: &'a mut SyncJournal,
}

impl SyncService {
    pub fn push(resolver: &TasksDirectoryResolver, options: SyncOptions<'_>) -> LoTaRResult<SyncResponse> {
        Self::run(resolver, SyncDirection::Push, options)
    }

    pub fn pull(resolver: &TasksDirectoryResolver, options: SyncOptions<'_>) -> LoTaRResult<SyncResponse> {
        Self::run(resolver, SyncDirection::Pull, options)
    }

    pub fn validate(
        resolver: &TasksDirectoryResolver,
        project: Option<&str>,
        remote: Option<&str>,
        remote_override: Option<SyncRemoteConfig>,
        auth_profile: Option<&str>,
    ) -> LoTaRResult<SyncValidateResponse> {
        let mgr = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path)
            .map_err(|e| LoTaRError::ValidationError(format!("Failed to load config: {}", e)))?;

        let trimmed_remote = remote.and_then(|value| {
            let trimmed = value.trim();
            if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
        });

        let project_config = || -> LoTaRResult<crate::config::types::ResolvedConfig> {
            match resolve_project_prefix(&mgr, resolver, project, None)?.as_deref() {
                Some(prefix) => {
                    mgr.get_project_config(prefix).map_err(|e| LoTaRError::ValidationError(format!("Failed to load project config '{}': {}", prefix, e)))
                }
                None => Ok(mgr.get_resolved_config().clone()),
            }
        };
        let (remote_label, remote_config, resolved) = if let Some(override_config) = remote_override {
            let label = trimmed_remote.clone().unwrap_or_else(|| "custom".to_string());
            // An unsaved remote for all projects has no one project to check its mapping against.
            let resolved = project.and_then(|_| project_config().ok());
            (label, override_config, resolved)
        } else {
            let name = trimmed_remote.clone().ok_or_else(|| LoTaRError::ValidationError("Sync remote name is required".to_string()))?;
            let resolved = project_config()?;
            let remote_config = resolved.remotes.get(&name).cloned().ok_or_else(|| {
                let available = resolved.remotes.keys().cloned().collect::<Vec<_>>();
                if available.is_empty() {
                    LoTaRError::ValidationError("No remotes are configured".to_string())
                } else {
                    LoTaRError::ValidationError(format!("Unknown sync remote '{}'. Available: {}", name, available.join(", ")))
                }
            })?;
            (name, remote_config, Some(resolved))
        };

        let mapping_issues = resolved.map(|config| validate_sync_mapping(&remote_label, &remote_config, &config).warnings).unwrap_or_default();
        let mut warnings: Vec<String> = mapping_issues.into_iter().map(|issue| format!("{}: {}", issue.field.unwrap_or_default(), issue.message)).collect();
        let info = Vec::new();
        let auth_profile_name = select_auth_profile(auth_profile, &remote_config);
        let profile_name =
            auth_profile_name.as_deref().ok_or_else(|| LoTaRError::ValidationError("Auth profile is required for sync validation".to_string()))?;

        let home_config = ConfigManager::load_home_config().map_err(|e| LoTaRError::ValidationError(format!("Failed to load home config: {}", e)))?;
        let profile = home_config
            .auth_profiles
            .get(profile_name)
            .ok_or_else(|| LoTaRError::ValidationError(format!("Auth profile '{}' not found in home config", profile_name)))?;
        let auth_context = build_auth_context(&remote_config, profile_name, profile, &mut warnings)?;
        let client = SyncClient::new(auth_context);

        match remote_config.provider {
            SyncProvider::Jira => {
                if let Some(project_key) = remote_config.project.as_deref() {
                    let trimmed = project_key.trim();
                    if !trimmed.is_empty() {
                        let _ = jira_fetch_project(&client, trimmed)?;
                    }
                }
                let jql = jira_query_for_remote(&remote_config)?;
                jira_validate_query(&client, &jql)?;
            }
            SyncProvider::Github => {
                let repo = remote_config.repo.as_deref().ok_or_else(|| LoTaRError::ValidationError("GitHub remote must define repo".to_string()))?;
                let new_name = github_new_name(repo, &github_fetch_repo(&client, repo)?);
                if let Some(name) = &new_name {
                    warnings.push(format!(
                        "GitHub repository '{}' is now '{name}'. Sync still works under the old name. If you change `repo` to the new one, change the old name in the tasks' `github` references too, else a pull imports their issues again",
                        repo.trim()
                    ));
                }
                if let Some(filter) = remote_config.filter.as_deref() {
                    let trimmed = filter.trim();
                    if !trimmed.is_empty() {
                        github_validate_search(&client, new_name.as_deref().unwrap_or(repo), trimmed, &mut warnings)?;
                    }
                }
            }
        }

        Ok(SyncValidateResponse {
            status: "ok".to_string(),
            provider: provider_label(&remote_config.provider).to_string(),
            remote: remote_label,
            project: remote_config.project.clone(),
            repo: remote_config.repo.clone(),
            filter: remote_config.filter.clone(),
            checked_at: time::now_rfc3339(),
            warnings,
            info,
        })
    }

    pub fn run(resolver: &TasksDirectoryResolver, direction: SyncDirection, options: SyncOptions<'_>) -> LoTaRResult<SyncResponse> {
        let SyncOptions { remote, project, dry_run, auth_profile, task_id, write_report, include_report, client_run_id } = options;
        let trimmed_remote = remote.trim();
        if trimmed_remote.is_empty() {
            return Err(LoTaRError::ValidationError("Sync remote name is required".to_string()));
        }

        let mgr = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path)
            .map_err(|e| LoTaRError::ValidationError(format!("Failed to load config: {}", e)))?;

        let target = task_id.map(|id| named_task(&resolver.path, id)).transpose()?;
        let project_prefix = resolve_project_prefix(&mgr, resolver, project, target.as_ref())?;
        if let (Some(target), Some(prefix)) = (&target, project_prefix.as_deref())
            && target.project != prefix
        {
            return Err(LoTaRError::ValidationError(format!("Task '{target}' does not belong to project '{prefix}'")));
        }
        let project_prefix = project_prefix.map(|prefix| canonical_sync_project(&resolver.path, &prefix)).transpose()?;
        let canonical_target = target
            .map(|target| {
                if target.locate(&resolver.path).is_empty() {
                    return Err(LoTaRError::TaskNotFound(target.canonical()));
                }
                canonical_sync_task_id(&resolver.path, &target.project, &target.canonical())
            })
            .transpose()?;
        let task_id = canonical_target.as_deref();
        let resolved = if let Some(prefix) = project_prefix.as_deref() {
            mgr.get_project_config(prefix).map_err(|e| LoTaRError::ValidationError(format!("Failed to load project config '{}': {}", prefix, e)))?
        } else {
            mgr.get_resolved_config().clone()
        };

        let remote_config = resolved.remotes.get(trimmed_remote).cloned().ok_or_else(|| {
            let available = resolved.remotes.keys().cloned().collect::<Vec<_>>();
            if available.is_empty() {
                LoTaRError::ValidationError("No remotes are configured".to_string())
            } else {
                LoTaRError::ValidationError(format!("Unknown sync remote '{}'. Available: {}", trimmed_remote, available.join(", ")))
            }
        })?;

        let mut warnings = Vec::new();
        let mut info = Vec::new();
        let auth_profile_name = select_auth_profile(auth_profile, &remote_config);
        let signed_in = (|| {
            let profile_name =
                auth_profile_name.as_deref().ok_or_else(|| LoTaRError::ValidationError("Auth profile is required for sync operations".to_string()))?;
            let home_config = ConfigManager::load_home_config().map_err(|e| LoTaRError::ValidationError(format!("Failed to load home config: {}", e)))?;
            let profile = home_config
                .auth_profiles
                .get(profile_name)
                .ok_or_else(|| LoTaRError::ValidationError(format!("Auth profile '{}' not found in home config", profile_name)))?;
            build_auth_context(&remote_config, profile_name, profile, &mut warnings)
        })();
        let auth_context = match signed_in {
            Ok(auth) => Some(auth),
            // A push can be previewed without credentials, from the local tasks alone (DEV-2091).
            Err(err) if direction == SyncDirection::Push && dry_run => {
                let reason = if let LoTaRError::ValidationError(reason) = err { reason } else { err.to_string() };
                warnings.push(format!("The dry run did not read the remote, so unchanged issues count as updated: {reason}"));
                None
            }
            Err(err) => return Err(err),
        };

        let client = auth_context.map(SyncClient::new);

        let pull_project =
            if direction == SyncDirection::Pull { Some(resolve_pull_project_prefix(project_prefix.clone(), &remote_config, &mut warnings)?) } else { None };

        // A pull of one task creates none.
        if task_id.is_none()
            && let Some(prefix) = &pull_project
        {
            crate::utils::project::check_can_create_in(prefix, project, &resolver.path).map_err(LoTaRError::ValidationError)?;
        }

        let run_project = if direction == SyncDirection::Pull { pull_project.clone() } else { project_prefix.clone() };
        let context = SyncRunContext {
            run_id: make_run_id(client_run_id),
            started_at: time::now_rfc3339(),
            direction,
            provider: provider_label(&remote_config.provider).to_string(),
            remote: trimmed_remote.to_string(),
            project: run_project.clone(),
            dry_run,
        };
        emit_sync_event(
            "sync_started",
            json!({
                "run_id": context.run_id.clone(),
                "direction": context.direction.as_str(),
                "provider": context.provider.clone(),
                "remote": context.remote.clone(),
                "project": context.project.clone(),
                "dry_run": context.dry_run,
                "started_at": context.started_at.clone(),
            }),
        );

        let mut recorder = SyncReportRecorder::new(context);

        let outcome = (|| {
            let mut journal = SyncJournal::open(&resolver.path, dry_run)?;
            if let Some(client) = client.as_ref() {
                let scope = pending_scope(&remote_config, client);
                if direction == SyncDirection::Push && task_id.is_none() {
                    journal.reconcile_for_push(resolver, &scope, run_project.as_deref(), &remote_config)?;
                } else {
                    // A pull that went on would import the unlinked issue as a new task.
                    journal.reconcile(resolver, &scope, run_project.as_deref(), task_id, &remote_config)?;
                }
            } else if !journal.links.is_empty() {
                warnings.push("Pending sync recovery exists; dry-run creation estimates do not reconcile it".into());
            }

            let target = SyncTarget { resolver, remote: &remote_config, task_id, dry_run };
            let sinks = SyncSinks { recorder: &mut recorder, warnings: &mut warnings, journal: &mut journal };
            match direction {
                SyncDirection::Push => perform_push(target, project_prefix.as_deref(), client.as_ref(), sinks),
                SyncDirection::Pull => perform_pull(
                    target,
                    pull_project.as_deref().expect("pull project must be resolved"),
                    project,
                    client.as_ref().expect("sync client required"),
                    sinks,
                ),
            }
        })();

        if let Err(err) = outcome {
            emit_sync_end(
                &resolver.path,
                "sync_failed",
                json!({
                    "run_id": recorder.context.run_id.clone(),
                    "direction": recorder.context.direction.as_str(),
                    "provider": recorder.context.provider.clone(),
                    "remote": recorder.context.remote.clone(),
                    "project": recorder.context.project.clone(),
                    "dry_run": recorder.context.dry_run,
                    "error": err.to_string(),
                    "finished_at": time::now_rfc3339(),
                }),
            );
            return Err(err);
        }

        if dry_run {
            info.push("Dry run: no changes applied".into());
        }

        // Some items failed: the run finished, but not cleanly (DEV-300).
        let report_status = if recorder.summary.failed > 0 { "partial" } else { "ok" };
        let report = recorder.report(report_status, warnings.clone(), info.clone());
        let write_enabled = !dry_run && write_report.unwrap_or(resolved.sync_write_reports);
        let stored_path = match SyncReportService::write_report(&resolver.path, &resolved, &report, write_enabled) {
            Ok(path) => path,
            Err(err) => {
                warnings.push(format!("Failed to write sync report: {}", err));
                None
            }
        };

        let report_meta = recorder.meta(report_status, warnings.clone(), info.clone(), stored_path);
        emit_sync_end(
            &resolver.path,
            "sync_completed",
            json!({
                "run_id": report_meta.id.clone(),
                "project": report_meta.project.clone(),
                "report": report_meta.clone(),
                "finished_at": time::now_rfc3339(),
            }),
        );

        let report_entries = if include_report { recorder.entries.clone() } else { Vec::new() };

        Ok(SyncResponse {
            status: report_status.to_string(),
            direction: direction.as_str().to_string(),
            provider: provider_label(&remote_config.provider).to_string(),
            remote: trimmed_remote.to_string(),
            project: run_project,
            dry_run,
            summary: recorder.summary.clone(),
            warnings,
            info,
            run_id: recorder.context.run_id.clone(),
            report: Some(report_meta),
            report_entries,
        })
    }
}

/// The task `id` names today, in any letter case and after any move. The
/// project of an unknown one is spelled as its folder.
fn named_task(root: &Path, id: &str) -> LoTaRResult<crate::storage::TaskId> {
    let mut task = crate::storage::TaskId::parse(&crate::storage::moves::current_id(root, id)).map_err(|_| LoTaRError::InvalidTaskId(id.trim().to_string()))?;
    if let Some(folder) = crate::utils::project::project_folder(&task.project, root) {
        task.project = folder;
    }
    Ok(task)
}

fn resolve_project_prefix(
    mgr: &ConfigManager,
    resolver: &TasksDirectoryResolver,
    project: Option<&str>,
    task: Option<&crate::storage::TaskId>,
) -> LoTaRResult<Option<String>> {
    if let Some(project) = project {
        let resolved = crate::utils::project::resolve_project_input(project, &resolver.path);
        if resolved.trim().is_empty() {
            return Err(LoTaRError::ValidationError("Project cannot be empty".to_string()));
        }
        return Ok(Some(resolved));
    }

    if let Some(task) = task {
        return Ok(Some(task.project.clone()));
    }

    let default_project = mgr.get_resolved_config().default_project.trim().to_string();
    if default_project.is_empty() { Ok(None) } else { Ok(Some(default_project)) }
}

fn select_auth_profile(provided: Option<&str>, remote: &SyncRemoteConfig) -> Option<String> {
    if let Some(profile) = provided {
        let trimmed = profile.trim();
        if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
    } else if let Some(profile) = remote.auth_profile.as_deref() {
        let trimmed = profile.trim();
        if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
    } else {
        None
    }
}

/// Adds a warning that holds for the whole run unless it is there already.
fn warn_once(warnings: &mut Vec<String>, message: String) {
    if !warnings.contains(&message) {
        warnings.push(message);
    }
}

fn append_failure_warnings(failures: &[String], warnings: &mut Vec<String>) {
    if failures.is_empty() {
        return;
    }
    let limit = 5usize;
    for failure in failures.iter().take(limit) {
        warnings.push(failure.clone());
    }
    if failures.len() > limit {
        warnings.push(format!("{} additional sync errors omitted", failures.len() - limit));
    }
}

fn provider_label(provider: &SyncProvider) -> &'static str {
    match provider {
        SyncProvider::Jira => "jira",
        SyncProvider::Github => "github",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task() -> TaskDTO {
        TaskDTO {
            url: None,
            task_state: None,
            deleted_at: None,
            archived: false,
            moved_from: Vec::new(),
            id: "TEST-1".to_string(),
            title: "Example".to_string(),
            status: TaskStatus::from("Todo"),
            priority: Priority::from("High"),
            task_type: TaskType::from("Feature"),
            reporter: Some("me@example.com".to_string()),
            assignee: Some("dev".to_string()),
            created: "2024-01-01T00:00:00Z".to_string(),
            modified: "2024-01-01T00:00:00Z".to_string(),
            due_date: None,
            effort: None,
            subtitle: None,
            description: Some("Body".to_string()),
            tags: vec!["alpha".to_string()],
            relationships: Default::default(),
            comments: vec![],
            references: vec![],
            acceptance_criteria: vec![],
            sprints: vec![],
            sprint_order: Default::default(),
            releases: Vec::new(),
            history: vec![],
            custom_fields: Default::default(),
            child_progress: None,
        }
    }

    fn sync_workspace() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(".tasks");
        std::fs::create_dir_all(root.join("ABC-OPS")).unwrap();
        std::fs::create_dir_all(root.join("TP")).unwrap();
        std::fs::write(root.join("ABC-OPS").join("12.yml"), "title: nested\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n")
            .unwrap();
        std::fs::write(root.join("TP").join("1.yml"), "title: padded\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n").unwrap();
        (tmp, root)
    }

    #[test]
    fn canonical_sync_task_id_accepts_hyphenated_prefix() {
        let (_tmp, root) = sync_workspace();
        let canonical = canonical_sync_task_id(&root, "ABC-OPS", "ABC-OPS-12").unwrap();
        assert_eq!(canonical, "ABC-OPS-12");
    }

    #[test]
    fn canonical_sync_task_id_collapses_padded_alias() {
        let (_tmp, root) = sync_workspace();
        // Padded spelling resolves to the same file and canonicalizes unpadded.
        let canonical = canonical_sync_task_id(&root, "TP", "TP-001").unwrap();
        assert_eq!(canonical, "TP-1");
    }

    #[test]
    fn canonical_sync_task_id_rejects_wrong_project_for_hyphenated_id() {
        let (_tmp, root) = sync_workspace();
        // First-dash project ('ABC') must no longer satisfy the guard.
        let err = canonical_sync_task_id(&root, "ABC", "ABC-OPS-12").unwrap_err();
        assert!(matches!(err, LoTaRError::InvalidTaskId(_)), "{err}");
    }

    #[test]
    fn canonical_sync_task_id_rejects_sibling_root_task() {
        let tmp = tempfile::tempdir().unwrap();
        // Primary workspace: .tasks with a different project.
        let primary = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(primary.join("DEV")).unwrap();
        // Sibling workspace holding the target task.
        let sibling = tmp.path().join("sibling").join(".tasks");
        std::fs::create_dir_all(sibling.join("ABC-OPS")).unwrap();
        std::fs::write(
            sibling.join("ABC-OPS").join("12.yml"),
            "title: elsewhere\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n",
        )
        .unwrap();

        let err = canonical_sync_task_id(&primary, "ABC-OPS", "ABC-OPS-12").unwrap_err();
        assert!(matches!(err, LoTaRError::InvalidTaskId(_)), "{err}");
    }

    #[test]
    fn canonical_sync_task_id_accepts_plain_primary_root_task() {
        let (_tmp, root) = sync_workspace();
        let canonical = canonical_sync_task_id(&root, "TP", "TP-1").unwrap();
        assert_eq!(canonical, "TP-1");
    }

    #[test]
    fn github_payload_maps_labels_and_state() {
        let mut remote = SyncRemoteConfig {
            provider: SyncProvider::Github,
            project: None,
            repo: Some("org/repo".to_string()),
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        };
        remote.mapping.insert(
            "status".to_string(),
            SyncFieldMapping::Detailed(SyncFieldMappingDetail {
                field: Some("state".to_string()),
                values: std::collections::BTreeMap::from([(String::from("Todo"), String::from("open")), (String::from("Done"), String::from("closed"))]),
                ..Default::default()
            }),
        );
        remote.mapping.insert("tags".to_string(), SyncFieldMapping::Simple("labels".to_string()));

        let payload = build_github_payload(&remote, &sample_task(), SyncOperation::Update, None, &mut LookupCache::default(), &mut Vec::new());
        assert_eq!(payload.state.as_deref(), Some("open"));
        assert_eq!(payload.labels, vec!["alpha".to_string()]);
    }

    #[test]
    fn jira_pull_mapping_extracts_status() {
        let mut remote = SyncRemoteConfig {
            provider: SyncProvider::Jira,
            project: Some("DEMO".to_string()),
            repo: None,
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        };
        remote.mapping.insert("status".to_string(), SyncFieldMapping::Simple("status".to_string()));

        let issue = json!({
            "key": "DEMO-1",
            "fields": {
                "status": {"name": "In Progress"}
            }
        });
        let update = build_task_update_from_issue(SyncProvider::Jira, &remote, &issue, None, None, &mut |_| false, &mut Vec::new());
        assert_eq!(update.status.unwrap().to_string(), "In Progress");
    }
}
