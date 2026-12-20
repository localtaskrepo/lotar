use lotar::cli::validation::CliValidator;
use lotar::config::types::{ConfigurableField, ResolvedConfig, StringConfigField};
use lotar::types::{Priority, TaskStatus, TaskType};

fn cfg() -> ResolvedConfig {
    ResolvedConfig {
        review_reviewers: vec![],
        server_port: 8080,
        server_public_url: None,
        default_project: "TEST".to_string(),
        issue_states: ConfigurableField {
            values: vec![
                TaskStatus::from("Todo"),
                TaskStatus::from("InProgress"),
                TaskStatus::from("Verify"),
                TaskStatus::from("Blocked"),
                TaskStatus::from("Done"),
            ],
        },
        issue_done_states: None,
        issue_types: ConfigurableField { values: vec![TaskType::from("Feature"), TaskType::from("Bug"), TaskType::from("Epic")] },
        issue_priorities: ConfigurableField {
            values: vec![Priority::from("Low"), Priority::from("Medium"), Priority::from("High"), Priority::from("Critical")],
        },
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
fn due_date_next_weekday_and_offsets() {
    let conf = cfg();
    let validator = CliValidator::new(&conf);
    // next weekday variants
    assert!(validator.parse_due_date("next monday").is_ok());
    assert!(validator.parse_due_date("next Friday").is_ok());
    // offset variants
    assert!(validator.parse_due_date("+2d").is_ok());
    assert!(validator.parse_due_date("+1 day").is_ok());
    assert!(validator.parse_due_date("+2w").is_ok());
    assert!(validator.parse_due_date("+3 weeks").is_ok());
}

#[test]
fn ordering_invariants_for_status_and_priority() {
    assert!(Priority::from("Low") < Priority::from("Medium"));
    assert!(Priority::from("Medium") < Priority::from("High"));
    assert!(Priority::from("High") < Priority::from("Critical"));

    // TaskStatus: Todo < InProgress < Verify < Blocked < Done
    assert!(TaskStatus::from("Todo") < TaskStatus::from("InProgress"));
    assert!(TaskStatus::from("InProgress") < TaskStatus::from("Verify"));
    assert!(TaskStatus::from("Verify") < TaskStatus::from("Blocked"));
    assert!(TaskStatus::from("Blocked") < TaskStatus::from("Done"));
}
