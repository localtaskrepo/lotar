//! Every integration test in one binary (DEV-302).
//!
//! Each file in `tests/` is a module here instead of its own test binary:
//! one link instead of ~180, and on macOS one first-launch security scan
//! instead of one per binary. nextest still runs every test in its own
//! process, so environment and working-directory changes stay isolated.
//! Test names start with the file name (`dev300_cli_sync_followups_test::...`);
//! select a file with `-E 'test(/^dev300_/)'` or a plain substring.
//!
//! `nextest_guard_test`, `performance_test` and `windows_regressions` stay
//! separate binaries.
//! New test files must be added below (crates/lotar-lib/Cargo.toml sets
//! `autotests = false`).

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] fns")]

mod common;

mod agent_automation_integration_test;
mod agent_safety_test;
mod audit_last_change_test;
mod auto_branch_infer_type_toggle_test;
mod auto_tags_from_path_toggle_test;
mod branch_alias_inference_integration_test;
mod branch_inference_integration_test;
mod build_script_checkout_test;
mod changelog_integration_test;
mod ci_windows_reporting_contract_test;
mod cli_add_defaults_unit_test;
mod cli_agent_check_test;
mod cli_arg_deser_test;
mod cli_commands_integration_test;
mod cli_init_alias_test;
mod cli_init_behavior_test;
mod cli_list_alias_test;
mod cli_list_effort_filters_and_sort_test;
mod cli_list_pagination_test;
mod cli_manifest_identity_test;
mod cli_noop_mutations_test;
mod cli_project_resolver_unit_test;
mod cli_serve_features_test;
mod cli_serve_flag_isolation_test;
mod cli_serve_port_parsing_test;
mod cli_serve_port_pin_test;
mod cli_serve_port_resolution_test;
mod cli_single_field_automation_test;
mod cli_sprint_basic_test;
mod cli_sprint_burndown_test;
mod cli_sprint_calendar_test;
mod cli_sprint_summary_test;
mod cli_sprint_velocity_test;
mod cli_status_pattern_test;
mod cli_task_dryrun_test;
mod cli_task_references_test;
mod cli_task_relationships_test;
mod cli_unit_test;
mod cli_validation_unit_test;
mod cli_whoami_and_dryrun_test;
mod codeowners_auto_assign_test;
mod comment_command_test;
mod comment_shortcut_test;
mod comment_task_parity_test;
mod completions_command_test;
mod config_advanced_features_test;
mod config_branch_alias_parse_test;
mod config_custom_field_types_test;
mod config_explain_test;
mod config_integration_test;
mod config_normalization_safety_test;
mod config_normalize_and_ticket_patterns_test;
mod config_precedence_test;
mod config_service_branch_alias_test;
mod config_service_inspect_test;
mod config_set_categories_tags_test;
mod config_sprint_defaults_test;
mod config_tag_properties_test;
mod config_validate_integration_test;
mod config_validation_test;
mod custom_field_versions_test;
mod default_category_and_tags_test;
mod dev102_automation_noop_test;
mod dev102_config_noop_test;
mod dev102_noop_rest_test;
mod dev102_sprint_noop_test;
mod dev1035_comment_feed_test;
mod dev1038_lifecycle_automation_events_test;
mod dev1049_no_stray_project_config_test;
mod dev1061_epic_progress_test;
mod dev1063_cross_repo_epic_test;
mod dev1074_worker_config_error_test;
mod dev111_sprint_default_durations_test;
mod dev1168_edit_keeps_assignee_test;
mod dev1188_orphaned_processes_test;
mod dev1237_session_agent_ends_with_lotar_test;
mod dev138_verify_test;
mod dev152_retired_agent_automation_test;
mod dev153_worktree_settings_test;
mod dev15_relationship_transport_test;
mod dev15_relationships_cli_test;
mod dev167_text_search_test;
mod dev16_dev7_relationship_automation_test;
mod dev183_move_test;
mod dev18_show_update_aliases_test;
mod dev197_search_regex_scope_test;
mod dev209_agent_profiles_rest_test;
mod dev210_agent_setup_test;
mod dev216_attachments_test;
mod dev218_branding_test;
mod dev21_completion_policy_runtime_test;
mod dev21_done_states_config_test;
mod dev21_review_fixes_test;
mod dev230_shared_task_query_test;
mod dev231_cli_search_syntax_test;
mod dev236_backlog_and_selection_query_test;
mod dev241_automation_test;
mod dev258_automation_shell_injection_test;
mod dev259_workspace_trust_test;
mod dev265_config_presence_test;
mod dev266_stable_key_order_test;
mod dev267_workspace_boundaries_test;
mod dev268_nested_extra_keys_test;
mod dev269_project_case_test;
mod dev270_task_numbers_test;
mod dev271_storage_robustness_test;
mod dev275_export_and_query_keys_test;
mod dev276_rest_contract_test;
mod dev278_automation_runner_test;
mod dev279_cross_process_jobs_test;
mod dev280_mcp_docs_test;
mod dev281_cli_preprocessing_test;
mod dev282_cli_safety_test;
mod dev283_cli_output_test;
mod dev285_scan_rename_test;
mod dev286_sync_mentions_test;
mod dev287_git_integration_test;
mod dev291_workflow_hardening_test;
mod dev292_performance_test;
mod dev300_cli_sync_followups_test;
mod dev301_stale_write_test;
mod dev305_serve_exit_on_upgrade_test;
mod dev311_default_project_precedence_test;
mod dev312_existing_project_before_detection_test;
mod dev317_finding_report_test;
mod dev319_runtime_gitignore_test;
mod dev320_job_outcome_test;
mod dev322_wait_for_end_automation_test;
mod dev327_comment_author_test;
mod dev332_task_url_test;
mod dev361_worker_restarts_after_upgrade_test;
mod dev362_simulate_change_events_test;
mod dev370_release_waiting_checks_test;
mod dev386_cross_repo_relationships_test;
mod dev393_releases_test;
mod dev394_cli_edit_select_test;
mod dev3_dev13_recent_and_sum_test;
mod dev407_auto_config_comments_test;
mod dev470_comment_author_prefix_test;
mod dev477_simulate_all_rules_test;
mod dev482_macos_signing_test;
mod dev485_offered_custom_fields_test;
mod dev488_question_comments_test;
mod dev489_review_comments_test;
mod dev490_report_comment_test;
mod dev494_add_relationships_test;
mod dev497_cargo_install_root_test;

mod dev1030_writes_through_instance_test;
mod dev1171_relationships_agent_through_instance_test;
mod dev1171_sprint_release_through_instance_test;
mod dev1171_task_writes_through_instance_test;
mod dev1184_mcp_agent_jobs_test;
mod dev1185_task_body_parsing_test;
mod dev1325_jobs_route_pages_test;
mod dev4_archive_test;
mod dev503_harness_jobs_test;
mod dev510_t3_session_test;
mod dev522_agent_queue_count_test;
mod dev528_agent_reporter_hand_back_test;
mod dev545_task_values_test;
mod dev549_file_viewer_test;
mod dev54_mutation_contract_test;
mod dev55_transactional_mutations_test;
mod dev562_similar_open_ticket_test;
mod dev56_task_identity_test;
mod dev57_task_query_test;
mod dev584_usage_limit_pause_test;
mod dev58_typed_error_mapping_test;
mod dev592_queue_resumes_after_restart_test;
mod dev604_queue_pauses_test;
mod dev605_merge_without_agent_test;
mod dev60_shared_mutation_test;
mod dev61_reference_kinds_test;
mod dev623_memory_gate_test;
mod dev626_resumed_t3_threads_test;
mod dev630_queue_project_parallel_limit_test;
mod dev646_serve_shared_job_limits_test;
mod dev64_mcp_schema_contract_test;
mod dev660_worker_outlives_its_launcher_test;
mod dev67_sync_events_test;
mod dev692_list_rows_test;
mod dev71_config_set_candidate_test;
mod dev732_worker_leaves_its_launchers_folder_test;
mod dev733_worker_drops_agent_session_env_test;
mod dev744_job_started_run_notes_test;
mod dev75_cli_list_contract_test;
mod dev763_list_running_all_test;
mod dev771_jobs_route_shows_the_queue_test;
mod dev786_queue_order_test;
mod dev797_one_merge_checks_at_a_time_test;
mod dev800_finding_bundle_test;
mod dev809_comment_delete_test;
mod dev811_config_set_comments_test;
mod dev82_contract_semantics_test;
mod dev82_get_conformance_test;
mod dev837_disk_gate_test;
mod dev842_description_from_stdin_test;
mod dev852_rule_question_comment_test;
mod dev860_relative_tasks_dir_test;
mod dev861_test_loops_end_with_the_test_test;
mod dev881_status_feed_test;
mod dev892_release_merge_done_test;
mod dev89_cli_add_transaction_test;
mod dev92_cli_soft_delete_test;
mod dev92_soft_deletion_test;
mod dev944_orphaned_t3_job_listed_test;
mod dev949_identical_question_test;
mod dev94_sync_report_contract_test;
mod dev950_open_questions_condition_test;
mod dev955_refuse_done_test;
mod dev979_job_tasks_dir_other_repo_test;
mod dev99_cli_edit_transaction_test;
mod dual_interface_integration_test;
mod due_date_and_sorting_unit_test;
mod due_date_new_formats_test;
mod effort_normalization_on_write_test;
mod effort_util_test;
mod git_capability_test;
mod git_hooks_install_test;
mod global_options_consistency_test;
mod help_module_unit_test;
mod logging_behavior_test;
mod mcp_server_unit_test;
mod mcp_wire_lifecycle_test;
mod me_alias_behavior_test;
mod mentions_toggle_and_reanchor_test;
mod openapi_contract_test;
mod output_format_consistency_test;
mod project_integration_test;
mod project_monorepo_detection_integration_test;
mod project_nested_workspace_integration_test;
mod property_commands_json_integration_test;
mod relative_path_parent_search_test;
mod relocation_no_todo_test;
mod relocation_resilience_test;
mod review_config_test;
mod root_command_overview_test;
mod scan_bidir_references_test;
mod scanner_features_test;
mod scanner_integration_test;
mod smart_defaults_focused_test;
mod sprint_single_membership_test;
mod sprint_status_unit_test;
mod sprint_storage_test;
mod stats_age_snapshot_test;
mod stats_git_test;
mod stats_snapshot_test;
mod stats_stale_git_test;
mod storage_integration_test;
mod storage_path_safety_test;
mod storage_search_freshness_test;
mod sync_report_safety_test;
mod tag_sanitization_test;
mod task_creation_file_format_test;
mod task_diff_fields_test;
mod task_diff_structured_unit_test;
mod task_history_git_test;
mod task_noop_update_test;
mod task_order_test;
mod task_storage_error_paths_test;
mod task_suggestion_ranking_test;
mod task_yaml_tolerance_unit_test;
mod web_api_integration_test;
mod workspace_bin_test;
mod workspace_unit_test;

// The ctor in common installs the agent hooks (DEV-634); without them the
// task services would skip automation silently.
#[test]
fn integration_tests_run_with_the_agent_hooks_installed() {
    assert!(lotar::hooks::installed(), "common's ctor must call lotar::install_hooks()");
}

// Tests write trust records for their fixtures; the real trust file in the
// home folder would collect them (DEV-1282).
#[test]
fn integration_tests_keep_trust_records_in_the_process_scratch() {
    let trust_file = std::env::var("LOTAR_TRUST_FILE").expect("common's ctor sets LOTAR_TRUST_FILE");
    assert!(std::path::Path::new(&trust_file).starts_with(std::env::temp_dir()), "{trust_file} is outside the test's temp folder");
}
