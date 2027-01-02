//! The config field catalog with the agent section's fields: the same names,
//! order, aliases and labels as before they moved out of lotar-core (DEV-1506).

use lotar_core::config::fields::{alias_paths, config_fields, settable_fields};
use std::collections::{BTreeSet, HashMap};

// Literal catalogs as they stood before DEV-113, with the agent section
// registered: lotar-core alone lists its own fields (DEV-1506). The derived views must
// keep accepting and rejecting exactly these names.
const LEGACY_GLOBAL: &[&str] = &[
    "server_port",
    "server_public_url",
    "server_serve",
    "default_project",
    "default_assignee",
    "default_reporter",
    "default_tags",
    "members",
    "strict_members",
    "auto_populate_members",
    "default_priority",
    "default_status",
    "tags",
    "tag_properties",
    "custom_fields",
    "custom_field_properties",
    "ui_custom_fields_from",
    "notifications_waiting_filter",
    "issue_states",
    "issue_done_states",
    "issue_waiting_states",
    "issue_blocked_states",
    "issue_work_states",
    "issue_merging_states",
    "issue_review_states",
    "issue_wont_do_states",
    "issue_types",
    "issue_bug_types",
    "review_states",
    "issue_priorities",
    "auto_set_reporter",
    "auto_reciprocal_relationships",
    "auto_link_mentions",
    "auto_assign_on_status",
    "auto_codeowners_assign",
    "auto_tags_from_path",
    "auto_branch_infer_type",
    "auto_branch_infer_status",
    "auto_branch_infer_priority",
    "auto_identity",
    "auto_identity_git",
    "scan_signal_words",
    "scan_ticket_patterns",
    "scan_enable_ticket_words",
    "scan_enable_mentions",
    "scan_strip_attributes",
    "branch_type_aliases",
    "branch_status_aliases",
    "branch_priority_aliases",
    "attachments_dir",
    "attachments_max_upload_mb",
    "sync_reports_dir",
    "sync_write_reports",
    "agent_context_enabled",
    "agent_context_extension",
    "agent_logs_dir",
    "agent_instructions",
    "agent_instructions_file",
    "agent_worktree_enabled",
    "agent_worktree_dir",
    "agent_worktree_build_root",
    "agent_worktree_branch_prefix",
    "agent_worktree_max_parallel_jobs",
    "agent_worktree_cleanup_on_done",
    "agent_worktree_cleanup_on_failure",
    "agent_worktree_cleanup_on_cancel",
    "agent_worktree_cleanup_delete_branches",
    "agent_worktree_cleanup_ignored_files",
    "agent_worktree_cleanup_paths",
    "agent_worktree_waiting_run",
    "agent_memory_gate_enabled",
    "agent_memory_gate_max_swap_percent",
    "agent_memory_gate_warn_min_free_percent",
    "agent_memory_gate_max_load_per_core",
    "agent_memory_gate_settle_seconds",
    "agent_disk_gate_min_free_gb",
    "agent_disk_gate_idle_hours",
    "agent_disk_gate_clean_below_gb",
    "agent_provider_gate_max_parallel_jobs",
    "agent_provider_gate_max_used_percent",
    "agent_provider_gate_reserve_window_hours",
    "agent_provider_health_failures",
    "agent_provider_health_window",
    "agent_provider_health_hold",
    "agent_planner",
    "remotes",
    "agents",
    "sprints_defaults_capacity_points",
    "sprints_defaults_capacity_hours",
    "sprints_defaults_length",
    "sprints_defaults_overdue_after",
    "sprints_notifications_enabled",
    "web_ui_path",
    "instance",
    "repos",
    "ui_theme",
    "ui_name",
    "ui_logo",
    "ui_logo_dark",
    "ui_icon",
    "ui_theme_file",
];

const LEGACY_PROJECT: &[&str] = &[
    "project_name",
    "review_reviewers",
    "default_assignee",
    "default_reporter",
    "default_tags",
    "members",
    "strict_members",
    "auto_populate_members",
    "default_priority",
    "default_status",
    "issue_states",
    "issue_done_states",
    "issue_waiting_states",
    "issue_blocked_states",
    "issue_work_states",
    "issue_merging_states",
    "issue_review_states",
    "issue_wont_do_states",
    "issue_types",
    "issue_bug_types",
    "review_states",
    "issue_priorities",
    "tags",
    "tag_properties",
    "custom_fields",
    "custom_field_properties",
    "ui_custom_fields_from",
    "notifications_waiting_filter",
    "auto_set_reporter",
    "auto_reciprocal_relationships",
    "auto_link_mentions",
    "auto_assign_on_status",
    "auto_codeowners_assign",
    "auto_tags_from_path",
    "auto_branch_infer_type",
    "auto_branch_infer_status",
    "auto_branch_infer_priority",
    "auto_identity",
    "auto_identity_git",
    "scan_signal_words",
    "scan_ticket_patterns",
    "scan_enable_ticket_words",
    "scan_enable_mentions",
    "scan_strip_attributes",
    "branch_type_aliases",
    "branch_status_aliases",
    "branch_priority_aliases",
    "attachments_dir",
    "attachments_max_upload_mb",
    "sync_reports_dir",
    "sync_write_reports",
    "agent_context_enabled",
    "agent_context_extension",
    "agent_logs_dir",
    "agent_instructions",
    "agent_instructions_file",
    "agent_worktree_enabled",
    "agent_worktree_dir",
    "agent_worktree_build_root",
    "agent_worktree_branch_prefix",
    "agent_worktree_max_parallel_jobs",
    "agent_worktree_cleanup_on_done",
    "agent_worktree_cleanup_on_failure",
    "agent_worktree_cleanup_on_cancel",
    "agent_worktree_cleanup_delete_branches",
    "agent_worktree_cleanup_ignored_files",
    "agent_worktree_cleanup_paths",
    "agent_worktree_waiting_run",
    "remotes",
    "agents",
];

const LEGACY_CONFIG_PATHS: &[(&str, &str)] = &[
    ("config.project_name", "project_name"),
    ("project.id", "project_name"),
    ("project.name", "project_name"),
    ("server.port", "server_port"),
    ("server.public_url", "server_public_url"),
    ("server.serve", "server_serve"),
    ("server.trusted_services", "server_trusted_services"),
    ("default.project", "default_project"),
    ("default.assignee", "default_assignee"),
    ("default.reporter", "default_reporter"),
    ("default.tags", "default_tags"),
    ("default.members", "members"),
    ("members", "members"),
    ("review.reviewers", "review_reviewers"),
    ("default.strict_members", "strict_members"),
    ("default.priority", "default_priority"),
    ("default.status", "default_status"),
    ("taxonomy.tags", "tags"),
    ("issue.tags", "tags"),
    ("issue.states", "issue_states"),
    ("issue.done_states", "issue_done_states"),
    ("issue.waiting_states", "issue_waiting_states"),
    ("issue.blocked_states", "issue_blocked_states"),
    ("issue.work_states", "issue_work_states"),
    ("issue.merging_states", "issue_merging_states"),
    ("issue.review_states", "issue_review_states"),
    ("issue.wont_do_states", "issue_wont_do_states"),
    ("issue.types", "issue_types"),
    ("issue.bug_types", "issue_bug_types"),
    ("review.states", "review_states"),
    ("issue.priorities", "issue_priorities"),
    ("custom.fields", "custom_fields"),
    ("custom.field_properties", "custom_field_properties"),
    ("ui.custom_fields_from", "ui_custom_fields_from"),
    ("notifications.waiting_filter", "notifications_waiting_filter"),
    ("scan.signal_words", "scan_signal_words"),
    ("scan.ticket_patterns", "scan_ticket_patterns"),
    ("scan.enable_ticket_words", "scan_enable_ticket_words"),
    ("scan.enable_mentions", "scan_enable_mentions"),
    ("scan.strip_attributes", "scan_strip_attributes"),
    ("auto.identity", "auto_identity"),
    ("auto.identity_git", "auto_identity_git"),
    ("auto.populate_members", "auto_populate_members"),
    ("auto.set_reporter", "auto_set_reporter"),
    ("auto.reciprocal_relationships", "auto_reciprocal_relationships"),
    ("auto.link_mentions", "auto_link_mentions"),
    ("auto.assign_on_status", "auto_assign_on_status"),
    ("auto.codeowners_assign", "auto_codeowners_assign"),
    ("auto.tags_from_path", "auto_tags_from_path"),
    ("auto.branch_infer_type", "auto_branch_infer_type"),
    ("auto.branch_infer_status", "auto_branch_infer_status"),
    ("auto.branch_infer_priority", "auto_branch_infer_priority"),
    ("branch.type_aliases", "branch_type_aliases"),
    ("branch.status_aliases", "branch_status_aliases"),
    ("issue.tag_properties", "tag_properties"),
    ("branch.priority_aliases", "branch_priority_aliases"),
    ("attachments.dir", "attachments_dir"),
    ("attachments.max_upload_mb", "attachments_max_upload_mb"),
    ("sync.reports_dir", "sync_reports_dir"),
    ("sync.write_reports", "sync_write_reports"),
    ("agent.context_enabled", "agent_context_enabled"),
    ("agent.context_extension", "agent_context_extension"),
    ("agent.logs_dir", "agent_logs_dir"),
    ("agent.instructions", "agent_instructions"),
    ("agent.worktree", "agent_worktree"),
    ("agent.merge", "agent_merge"),
    ("agent.memory_gate", "agent_memory_gate"),
    ("agent.memory_gate.enabled", "agent_memory_gate_enabled"),
    ("agent.memory_gate.max_swap_percent", "agent_memory_gate_max_swap_percent"),
    ("agent.memory_gate.warn_min_free_percent", "agent_memory_gate_warn_min_free_percent"),
    ("agent.memory_gate.max_load_per_core", "agent_memory_gate_max_load_per_core"),
    ("agent.memory_gate.settle_seconds", "agent_memory_gate_settle_seconds"),
    ("agent.disk_gate", "agent_disk_gate"),
    ("agent.disk_gate.min_free_gb", "agent_disk_gate_min_free_gb"),
    ("agent.disk_gate.idle_hours", "agent_disk_gate_idle_hours"),
    ("agent.disk_gate.clean_below_gb", "agent_disk_gate_clean_below_gb"),
    ("agent.stall", "agent_stall"),
    ("agent.provider_gate", "agent_provider_gate"),
    ("agent.provider_gate.max_parallel_jobs", "agent_provider_gate_max_parallel_jobs"),
    ("agent.provider_gate.max_used_percent", "agent_provider_gate_max_used_percent"),
    ("agent.provider_gate.reserve_window_hours", "agent_provider_gate_reserve_window_hours"),
    ("agent.provider_health", "agent_provider_health"),
    ("agent.provider_health.failures", "agent_provider_health_failures"),
    ("agent.provider_health.window", "agent_provider_health_window"),
    ("agent.provider_health.hold", "agent_provider_health_hold"),
    ("agent.anomaly", "agent_anomaly"),
    ("agent.planner", "agent_planner"),
    ("agent.job_history", "agent_job_history"),
    ("agent.job_limits", "agent_job_limits"),
    ("agent.model_prices", "agent_model_prices"),
    ("agent.providers", "agent_providers"),
    ("agent.models", "agent_models"),
    ("agent.hosts", "agent_hosts"),
    ("sync.remotes", "remotes"),
    ("sync.auth_profiles", "auth_profiles"),
    ("ui.theme", "ui_theme"),
    ("ui.name", "ui_name"),
    ("ui.logo", "ui_logo"),
    ("ui.logo_dark", "ui_logo_dark"),
    ("ui.icon", "ui_icon"),
    ("ui.theme_file", "ui_theme_file"),
];

// (label path, label key, inspect key)
const LEGACY_SOURCE_ENTRIES: &[(&str, &str, &str)] = &[
    ("server.port", "server_port", "server_port"),
    ("server.public_url", "server_public_url", "server_public_url"),
    ("default.project", "default_project", "default_project"),
    ("default.assignee", "default_assignee", "default_assignee"),
    ("default.reporter", "default_reporter", "default_reporter"),
    ("default.tags", "default_tags", "default_tags"),
    ("members", "members", "members"),
    ("review.reviewers", "review_reviewers", "review_reviewers"),
    ("default.strict_members", "strict_members", "strict_members"),
    ("default.priority", "default_priority", "default_priority"),
    ("default.status", "default_status", "default_status"),
    ("issue.states", "issue_states", "issue_states"),
    ("issue.done_states", "issue_done_states", "issue_done_states"),
    ("issue.waiting_states", "issue_waiting_states", "issue_waiting_states"),
    ("issue.blocked_states", "issue_blocked_states", "issue_blocked_states"),
    ("issue.work_states", "issue_work_states", "issue_work_states"),
    ("issue.merging_states", "issue_merging_states", "issue_merging_states"),
    ("issue.review_states", "issue_review_states", "issue_review_states"),
    ("issue.wont_do_states", "issue_wont_do_states", "issue_wont_do_states"),
    ("issue.types", "issue_types", "issue_types"),
    ("issue.bug_types", "issue_bug_types", "issue_bug_types"),
    ("review.states", "review_states", "review_states"),
    ("issue.priorities", "issue_priorities", "issue_priorities"),
    ("issue.tags", "issue_tags", "tags"),
    ("issue.tag_properties", "tag_properties", "tag_properties"),
    ("custom.fields", "custom_fields", "custom_fields"),
    ("custom.field_properties", "custom_field_properties", "custom_field_properties"),
    ("ui.custom_fields_from", "ui_custom_fields_from", "ui_custom_fields_from"),
    ("notifications.waiting_filter", "notifications_waiting_filter", "notifications_waiting_filter"),
    ("scan.signal_words", "scan_signal_words", "scan_signal_words"),
    ("scan.ticket_patterns", "scan_ticket_patterns", "scan_ticket_patterns"),
    ("scan.enable_ticket_words", "scan_enable_ticket_words", "scan_enable_ticket_words"),
    ("scan.enable_mentions", "scan_enable_mentions", "scan_enable_mentions"),
    ("scan.strip_attributes", "scan_strip_attributes", "scan_strip_attributes"),
    ("auto.populate_members", "auto_populate_members", "auto_populate_members"),
    ("auto.set_reporter", "auto_set_reporter", "auto_set_reporter"),
    ("auto.reciprocal_relationships", "auto_reciprocal_relationships", "auto_reciprocal_relationships"),
    ("auto.link_mentions", "auto_link_mentions", "auto_link_mentions"),
    ("auto.assign_on_status", "auto_assign_on_status", "auto_assign_on_status"),
    ("auto.codeowners_assign", "auto_codeowners_assign", "auto_codeowners_assign"),
    ("auto.tags_from_path", "auto_tags_from_path", "auto_tags_from_path"),
    ("auto.branch_infer_type", "auto_branch_infer_type", "auto_branch_infer_type"),
    ("auto.branch_infer_status", "auto_branch_infer_status", "auto_branch_infer_status"),
    ("auto.branch_infer_priority", "auto_branch_infer_priority", "auto_branch_infer_priority"),
    ("auto.identity", "auto_identity", "auto_identity"),
    ("auto.identity_git", "auto_identity_git", "auto_identity_git"),
    ("attachments.dir", "attachments_dir", "attachments_dir"),
    ("attachments.max_upload_mb", "attachments_max_upload_mb", "attachments_max_upload_mb"),
    ("sync.reports_dir", "sync_reports_dir", "sync_reports_dir"),
    ("sync.write_reports", "sync_write_reports", "sync_write_reports"),
    ("sprints.defaults.capacity_points", "sprints_defaults_capacity_points", "sprints_defaults_capacity_points"),
    ("sprints.defaults.capacity_hours", "sprints_defaults_capacity_hours", "sprints_defaults_capacity_hours"),
    ("sprints.defaults.length", "sprints_defaults_length", "sprints_defaults_length"),
    ("sprints.defaults.overdue_after", "sprints_defaults_overdue_after", "sprints_defaults_overdue_after"),
    ("sprints.notifications.enabled", "sprints_notifications_enabled", "sprints_notifications_enabled"),
    ("agent.context_enabled", "agent_context_enabled", "agent_context_enabled"),
    ("agent.context_extension", "agent_context_extension", "agent_context_extension"),
    ("agent.logs_dir", "agent_logs_dir", "agent_logs_dir"),
    ("agent.instructions", "agent_instructions", "agent_instructions"),
    ("agent.worktree.enabled", "agent_worktree_enabled", "agent_worktree_enabled"),
    ("agent.worktree.dir", "agent_worktree_dir", "agent_worktree_dir"),
    ("agent.worktree.build_root", "agent_worktree_build_root", "agent_worktree_build_root"),
    ("agent.worktree.branch_prefix", "agent_worktree_branch_prefix", "agent_worktree_branch_prefix"),
    ("agent.worktree.max_parallel_jobs", "agent_worktree_max_parallel_jobs", "agent_worktree_max_parallel_jobs"),
    ("agent.worktree.cleanup_on_done", "agent_worktree_cleanup_on_done", "agent_worktree_cleanup_on_done"),
    ("agent.worktree.cleanup_on_failure", "agent_worktree_cleanup_on_failure", "agent_worktree_cleanup_on_failure"),
    ("agent.worktree.cleanup_on_cancel", "agent_worktree_cleanup_on_cancel", "agent_worktree_cleanup_on_cancel"),
    ("agent.worktree.cleanup_delete_branches", "agent_worktree_cleanup_delete_branches", "agent_worktree_cleanup_delete_branches"),
    ("agent.worktree.cleanup_ignored_files", "agent_worktree_cleanup_ignored_files", "agent_worktree_cleanup_ignored_files"),
    ("agent.worktree.cleanup_paths", "agent_worktree_cleanup_paths", "agent_worktree_cleanup_paths"),
    ("agent.worktree.waiting_run", "agent_worktree_waiting_run", "agent_worktree_waiting_run"),
    ("agent.memory_gate", "agent_memory_gate", "agent_memory_gate"),
    ("agent.memory_gate.enabled", "agent_memory_gate_enabled", "agent_memory_gate_enabled"),
    ("agent.memory_gate.max_swap_percent", "agent_memory_gate_max_swap_percent", "agent_memory_gate_max_swap_percent"),
    ("agent.memory_gate.warn_min_free_percent", "agent_memory_gate_warn_min_free_percent", "agent_memory_gate_warn_min_free_percent"),
    ("agent.memory_gate.max_load_per_core", "agent_memory_gate_max_load_per_core", "agent_memory_gate_max_load_per_core"),
    ("agent.memory_gate.settle_seconds", "agent_memory_gate_settle_seconds", "agent_memory_gate_settle_seconds"),
    ("agent.disk_gate", "agent_disk_gate", "agent_disk_gate"),
    ("agent.disk_gate.min_free_gb", "agent_disk_gate_min_free_gb", "agent_disk_gate_min_free_gb"),
    ("agent.disk_gate.idle_hours", "agent_disk_gate_idle_hours", "agent_disk_gate_idle_hours"),
    ("agent.disk_gate.clean_below_gb", "agent_disk_gate_clean_below_gb", "agent_disk_gate_clean_below_gb"),
    ("agent.stall", "agent_stall", "agent_stall"),
    ("agent.provider_gate", "agent_provider_gate", "agent_provider_gate"),
    ("agent.provider_gate.max_parallel_jobs", "agent_provider_gate_max_parallel_jobs", "agent_provider_gate_max_parallel_jobs"),
    ("agent.provider_gate.max_used_percent", "agent_provider_gate_max_used_percent", "agent_provider_gate_max_used_percent"),
    ("agent.provider_gate.reserve_window_hours", "agent_provider_gate_reserve_window_hours", "agent_provider_gate_reserve_window_hours"),
    ("agent.provider_health", "agent_provider_health", "agent_provider_health"),
    ("agent.provider_health.failures", "agent_provider_health_failures", "agent_provider_health_failures"),
    ("agent.provider_health.window", "agent_provider_health_window", "agent_provider_health_window"),
    ("agent.provider_health.hold", "agent_provider_health_hold", "agent_provider_health_hold"),
    ("agent.anomaly", "agent_anomaly", "agent_anomaly"),
    ("agent.planner", "agent_planner", "agent_planner"),
    ("agent.job_history", "agent_job_history", "agent_job_history"),
    ("agent.job_limits", "agent_job_limits", "agent_job_limits"),
    ("branch.type_aliases", "branch_type_aliases", "branch_type_aliases"),
    ("branch.status_aliases", "branch_status_aliases", "branch_status_aliases"),
    ("branch.priority_aliases", "branch_priority_aliases", "branch_priority_aliases"),
    ("remotes", "remotes", "remotes"),
    ("ui.theme", "ui_theme", "ui_theme"),
    ("ui.name", "ui_name", "ui_name"),
    ("ui.logo", "ui_logo", "ui_logo"),
    ("ui.logo_dark", "ui_logo_dark", "ui_logo_dark"),
    ("ui.icon", "ui_icon", "ui_icon"),
    ("ui.theme_file", "ui_theme_file", "ui_theme_file"),
];

fn set<'a>(items: impl IntoIterator<Item = &'a str>) -> BTreeSet<&'a str> {
    items.into_iter().collect()
}

#[test]
fn global_settable_fields_match_legacy_list_in_order() {
    assert_eq!(settable_fields(true), LEGACY_GLOBAL);
}

#[test]
fn project_settable_fields_match_legacy_list() {
    let derived = settable_fields(false);
    assert_eq!(derived.len(), LEGACY_PROJECT.len(), "no duplicates or extras");
    assert_eq!(set(derived.iter().copied()), set(LEGACY_PROJECT.iter().copied()));
}

#[test]
fn alias_paths_match_legacy_table_with_per_field_order() {
    let derived: Vec<_> = alias_paths().collect();
    let mut expected: Vec<_> = LEGACY_CONFIG_PATHS.to_vec();
    let mut actual = derived.clone();
    expected.sort();
    actual.sort();
    assert_eq!(actual, expected);
    // Later aliases override earlier ones for the same field while
    // loading, so the relative order within a field must be preserved.
    let order = |pairs: &[(&'static str, &'static str)]| {
        let mut by_field: HashMap<&str, Vec<&str>> = HashMap::new();
        for (alias, flat) in pairs {
            by_field.entry(flat).or_default().push(alias);
        }
        by_field
    };
    assert_eq!(order(&derived), order(LEGACY_CONFIG_PATHS));
}

#[test]
fn source_entries_match_legacy_table() {
    let derived: BTreeSet<(&str, &str, &str)> = config_fields().iter().filter_map(|meta| meta.source.map(|(path, label)| (path, label, meta.flat))).collect();
    let expected: BTreeSet<_> = LEGACY_SOURCE_ENTRIES.iter().copied().collect();
    assert_eq!(derived, expected);
}

#[test]
fn validation_flags_match_legacy_sets() {
    let resolved: BTreeSet<_> = config_fields().iter().filter(|meta| meta.resolved_relevant).map(|meta| meta.flat).collect();
    assert_eq!(
        resolved,
        set([
            "issue_states",
            "issue_done_states",
            "issue_waiting_states",
            "issue_blocked_states",
            "issue_work_states",
            "issue_merging_states",
            "issue_review_states",
            "issue_wont_do_states",
            "issue_types",
            "issue_bug_types",
            "review_states",
            "issue_priorities",
            "tags",
            "default_tags",
            "default_priority",
            "default_status",
            "members",
            "strict_members",
            "branch_type_aliases",
            "branch_status_aliases",
            "branch_priority_aliases",
            "agents",
        ])
    );
    let conflicts: BTreeSet<_> = config_fields().iter().filter(|meta| meta.task_conflict).map(|meta| meta.flat).collect();
    assert_eq!(conflicts, set(["issue_states", "issue_types", "issue_priorities"]));
}

#[test]
fn config_set_accepts_catalog_names_only_in_their_scopes() {
    use lotar_core::config::operations::{canonicalize_field_name, is_global_only_field_name};
    for meta in config_fields() {
        for (is_global, allowed) in [(true, meta.global), (false, meta.project)] {
            for name in std::iter::once(meta.flat).chain(meta.aliases.iter().copied()) {
                let result = canonicalize_field_name(name, is_global);
                if allowed {
                    assert_eq!(result.ok().as_deref(), Some(meta.flat), "{name} global={is_global}");
                } else {
                    assert!(result.is_err(), "{name} must be rejected for global={is_global}");
                }
            }
        }
        let global_only = meta.global && !meta.project;
        assert_eq!(is_global_only_field_name(meta.flat).is_some(), global_only, "{} global-only promotion", meta.flat);
        // Inspect label paths are display names, not accepted spellings,
        // unless they are also listed as aliases.
        if let Some((path, _)) = meta.source
            && path != meta.flat
            && !meta.aliases.contains(&path)
        {
            assert!(canonicalize_field_name(path, true).is_err(), "{path}");
            assert!(canonicalize_field_name(path, false).is_err(), "{path}");
        }
    }
}

#[test]
fn catalog_invariants_hold() {
    let mut flats = BTreeSet::new();
    let mut aliases = BTreeSet::new();
    let mut paths = BTreeSet::new();
    for meta in config_fields() {
        assert!(flats.insert(meta.flat), "duplicate field {}", meta.flat);
        for alias in meta.aliases {
            assert!(aliases.insert(*alias), "alias {alias} maps to two fields");
        }
        if let Some((path, _)) = meta.source {
            assert!(paths.insert(path), "duplicate source path {path}");
            assert!(!path.contains('-'), "{path}: `config show` prints it, and a config file spells keys with underscores");
        }
        // Task-conflict fields are always revalidated.
        assert!(!meta.task_conflict || meta.resolved_relevant);
        // Every field is reachable somehow.
        assert!(meta.global || meta.project || !meta.aliases.is_empty() || meta.source.is_some(), "{} has no role", meta.flat);
    }
}

/// A field's setter writes exactly the scopes its row makes settable.
#[test]
fn setters_match_the_settable_scopes() {
    use lotar_core::config::types::{GlobalConfig, ProjectConfig};
    for meta in config_fields() {
        let Some(setter) = meta.setter else {
            assert!(!meta.global && !meta.project, "{} is settable but has no setter", meta.flat);
            continue;
        };
        let global = setter.set_global(&mut GlobalConfig::default(), meta.flat, "").is_some();
        let project = setter.set_project(&mut ProjectConfig::new("PRJ".into()), meta.flat, "").is_some();
        assert_eq!((global, project), (meta.global, meta.project), "{}: setter scopes differ from the row", meta.flat);
    }
}
