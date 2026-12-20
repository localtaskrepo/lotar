use lotar::cli::validation::CliValidator;
use lotar::config::types::{ConfigurableField, ResolvedConfig, StringConfigField};
use lotar::storage::task::Task;
use lotar::types::{Priority, TaskStatus, TaskType};
use std::path::PathBuf;

fn cfg() -> ResolvedConfig {
    ResolvedConfig {
        review_reviewers: vec![],
        server_port: 8080,
        server_public_url: None,
        default_project: "TEST".to_string(),
        issue_states: ConfigurableField { values: vec![TaskStatus::from("Todo"), TaskStatus::from("InProgress"), TaskStatus::from("Done")] },
        issue_done_states: None,
        issue_types: ConfigurableField { values: vec![TaskType::from("Feature"), TaskType::from("Bug"), TaskType::from("Epic")] },
        issue_priorities: ConfigurableField { values: vec![Priority::from("Low"), Priority::from("Medium"), Priority::from("High")] },
        tags: StringConfigField::new_wildcard(),
        tag_properties: Default::default(),
        custom_field_properties: Default::default(),
        ui_custom_fields_from: Default::default(),
        default_assignee: None,
        default_reporter: None,
        default_tags: vec![],
        members: vec![],
        strict_members: false,
        auto_populate_members: true,
        auto_set_reporter: true,
        auto_reciprocal_relationships: true,
        auto_link_mentions: true,
        auto_assign_on_status: true,
        auto_codeowners_assign: true,
        default_priority: Priority::from("Medium"),
        default_status: None,
        custom_fields: StringConfigField::new_wildcard(),
        scan_signal_words: vec!["TODO".to_string(), "FIXME".to_string(), "HACK".to_string(), "BUG".to_string(), "NOTE".to_string()],
        scan_strip_attributes: true,
        scan_ticket_patterns: None,
        scan_enable_ticket_words: false,
        scan_enable_mentions: true,
        auto_identity: true,
        auto_identity_git: true,
        auto_tags_from_path: true,
        auto_branch_infer_type: true,
        auto_branch_infer_status: true,
        auto_branch_infer_priority: true,
        branch_type_aliases: std::collections::BTreeMap::new(),
        branch_status_aliases: std::collections::BTreeMap::new(),
        branch_priority_aliases: std::collections::BTreeMap::new(),
        sprint_defaults: Default::default(),
        sprint_notifications: Default::default(),
        attachments_dir: "@attachments".to_string(),
        attachments_max_upload_mb: 10,
        sync_reports_dir: "@reports".to_string(),
        sync_write_reports: true,
        agent_context_enabled: true,
        agent_context_extension: ".context".to_string(),
        agent_logs_dir: None,
        agent_instructions: None,
        agent_profiles: Default::default(),
        agent_profiles_written: Default::default(),
        agent_worktree: Default::default(),
        agent_merge: None,
        agent_memory_gate: Default::default(),
        agent_disk_gate: Default::default(),
        agent_stall: Default::default(),
        agent_provider_gate: Default::default(),
        agent_provider_health: Default::default(),
        agent_anomaly: Default::default(),
        agent_planner: Default::default(),
        agent_job_history: Default::default(),
        agent_model_prices: Default::default(),
        agent_providers: Default::default(),
        agent_models: Default::default(),
        remotes: Default::default(),
        ui: Default::default(),
        agent_hosts: Default::default(),
    }
}

#[test]
fn validate_status_variants() {
    let conf = cfg();
    let validator = CliValidator::new(&conf);
    assert!(validator.validate_status("TODO").is_ok());
    assert!(validator.validate_status("IN_PROGRESS").is_ok());
    assert!(validator.validate_status("InProgress").is_ok());
    assert!(validator.validate_status("in progress").is_ok());
    assert!(validator.validate_status("DONE").is_ok());
    assert!(validator.validate_status("todo").is_ok());
    assert!(validator.validate_status("in_progress").is_ok());
    assert!(validator.validate_status("done").is_ok());
    assert!(validator.validate_status("Invalid").is_err());
}

#[test]
fn validate_assignee_formats() {
    let conf = cfg();
    let validator = CliValidator::new(&conf);
    assert!(validator.validate_assignee("@me").is_ok());
    // @username normalizes to bare username
    assert_eq!(validator.validate_assignee("@john").unwrap(), "john");
    assert!(validator.validate_assignee("john@example.com").is_ok());
    // Bare usernames are now accepted
    assert_eq!(validator.validate_assignee("alice").unwrap(), "alice");
    assert_eq!(validator.validate_assignee("john.doe").unwrap(), "john.doe");
    assert_eq!(validator.validate_assignee("not-an-email").unwrap(), "not-an-email");
    assert!(validator.validate_assignee("@").is_err());
    assert!(validator.validate_assignee("john@").is_err());
}

#[test]
fn validate_assignee_enforces_members_when_strict() {
    let mut conf = cfg();
    conf.strict_members = true;
    conf.members = vec!["allowed@example.com".to_string()];
    let validator = CliValidator::new(&conf);

    assert!(validator.validate_assignee("allowed@example.com").is_ok());
    let err = validator.validate_assignee("someone@example.com").unwrap_err();
    assert!(err.contains("not in configured members"));
}

#[test]
fn validate_reporter_formats() {
    let conf = cfg();
    let validator = CliValidator::new(&conf);
    assert!(validator.validate_reporter("@me").is_ok());
    // @username normalizes to bare username
    assert_eq!(validator.validate_reporter("@john").unwrap(), "john");
    assert!(validator.validate_reporter("john@example.com").is_ok());
    // Bare usernames are now accepted
    assert_eq!(validator.validate_reporter("alice").unwrap(), "alice");
    assert_eq!(validator.validate_reporter("not-an-email").unwrap(), "not-an-email");
    assert!(validator.validate_reporter("@").is_err());
    assert!(validator.validate_reporter("john@").is_err());
}

#[test]
fn validate_assignee_bare_username_matches_at_prefixed_member() {
    let mut conf = cfg();
    conf.strict_members = true;
    // Old-style @-prefixed member in config
    conf.members = vec!["@alice".to_string()];
    let validator = CliValidator::new(&conf);

    // Bare username matches member with @ prefix (backward compat)
    assert!(validator.validate_assignee("alice").is_ok());
    // @-prefixed input also matches
    assert!(validator.validate_assignee("@alice").is_ok());
}

#[test]
fn validate_reporter_enforces_members_when_strict() {
    let mut conf = cfg();
    conf.strict_members = true;
    conf.members = vec!["allowed@example.com".to_string()];
    let validator = CliValidator::new(&conf);

    assert!(validator.validate_reporter("allowed@example.com").is_ok());
    let err = validator.validate_reporter("someone@example.com").unwrap_err();
    assert!(err.contains("not in configured members"));
}

#[test]
fn validate_tags_trim_and_reject_empty() {
    let conf = cfg();
    let validator = CliValidator::new(&conf);
    assert_eq!(validator.validate_tag(" backend ").unwrap(), "backend");
    assert!(validator.validate_tag("").is_err());
    assert!(validator.validate_tag("   ").is_err());
}

#[test]
fn parse_due_date_variants() {
    let conf = cfg();
    let validator = CliValidator::new(&conf);
    assert!(validator.parse_due_date("today").is_ok());
    assert!(validator.parse_due_date("tomorrow").is_ok());
    assert!(validator.parse_due_date("next week").is_ok());
    assert!(validator.parse_due_date("2024-12-25").is_ok());
    assert!(validator.parse_due_date("invalid-date").is_err());
    assert!(validator.parse_due_date("12/25/2024").is_err());
}

#[test]
fn validate_effort_formats() {
    let conf = cfg();
    let validator = CliValidator::new(&conf);
    assert!(validator.validate_effort("2h").is_ok());
    assert!(validator.validate_effort("1.5d").is_ok());
    assert!(validator.validate_effort("1w").is_ok());
    assert!(validator.validate_effort("2").is_ok()); // points unit (plain number) is now valid
    assert!(validator.validate_effort("2x").is_err());
    assert!(validator.validate_effort("abc").is_err());
}

#[test]
fn custom_field_collision_is_rejected() {
    let conf = cfg();
    let validator = CliValidator::new(&conf);
    // Built-in names should be rejected as custom fields (case/sep insensitive)
    for bad in ["status", "Status", "due-date", "Due_Date", "TAGS", "effort"] {
        assert!(validator.validate_custom_field_name(bad).is_err(), "expected collision for {bad}");
    }
}

#[test]
fn ensure_task_membership_allows_listed_members() {
    let mut conf = cfg();
    conf.strict_members = true;
    conf.members = vec!["alice@example.com".to_string(), "bob@example.com".to_string()];
    let validator = CliValidator::new(&conf);
    let mut task = Task::new(PathBuf::from("."), "demo".to_string(), Priority::from("Medium"));
    task.reporter = Some("alice@example.com".to_string());
    task.assignee = Some("bob@example.com".to_string());

    assert!(validator.ensure_task_membership(&task).is_ok());
}

#[test]
fn ensure_task_membership_rejects_unlisted_member() {
    let mut conf = cfg();
    conf.strict_members = true;
    conf.members = vec!["alice@example.com".to_string()];
    let validator = CliValidator::new(&conf);
    let mut task = Task::new(PathBuf::from("."), "demo".to_string(), Priority::from("Medium"));
    task.reporter = Some("bob@example.com".to_string());

    let err = validator.ensure_task_membership(&task).unwrap_err();
    assert!(err.contains("Reporter 'bob@example.com'"));
}

#[test]
fn ensure_task_membership_requires_configured_members() {
    let mut conf = cfg();
    conf.strict_members = true;
    conf.members.clear();
    let validator = CliValidator::new(&conf);
    let task = Task::new(PathBuf::from("."), "demo".to_string(), Priority::from("Medium"));

    let err = validator.ensure_task_membership(&task).unwrap_err();
    assert!(err.contains("Strict members are enabled"));
}

// Merged from types_priority_unit_test.rs
#[test]
fn priority_serialization() {
    let priority = Priority::from("High");
    assert_eq!(priority.to_string(), "High");
    let yaml = serde_yaml_ng::to_string(&priority).unwrap();
    assert!(yaml.contains("High"));
    let json = serde_json::to_string(&priority).unwrap();
    assert_eq!(json, "\"High\"");
}
