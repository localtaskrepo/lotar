use crate::config::AgentConfigExt;
use crate::config::source_labels::FolderSetting;
use crate::config::types::ResolvedConfig;
use crate::output::{OutputFormat, OutputRenderer};
use serde::Serialize;
use std::collections::HashMap;
use std::fmt::Write;

pub(super) struct YamlRenderOptions<'a> {
    pub(super) include_defaults: bool,
    pub(super) include_comments: bool,
    pub(super) colorize_comments: bool,
    pub(super) allowed_sources: Option<&'a [&'a str]>,
}

impl<'a> YamlRenderOptions<'a> {
    pub(super) fn allows(&self, source: Option<&String>) -> bool {
        // `env LOTAR_MODEL_<NAME>` is an env source (DEV-1368).
        let label = source.and_then(|s| s.split(' ').next()).unwrap_or("default");
        if !self.include_defaults && label == "default" {
            return false;
        }
        if let Some(allowed) = self.allowed_sources {
            return allowed.contains(&label);
        }
        true
    }
}

/// What `config show` prints: the resolved config, the settings it doesn't
/// hold, and where each comes from.
pub(super) struct ShownConfig<'a> {
    pub(super) resolved: &'a ResolvedConfig,
    pub(super) unresolved: &'a [FolderSetting],
    pub(super) sources: &'a HashMap<String, String>,
}

pub(super) fn emit_config_yaml(
    renderer: &OutputRenderer,
    scope: &str,
    label: Option<&str>,
    config: &ShownConfig,
    options: &YamlRenderOptions,
    json_meta: Option<serde_json::Value>,
) {
    let ShownConfig { resolved, unresolved, sources } = *config;
    // Model names as jobs resolve them, env overrides applied (DEV-1368).
    let mut shown = resolved.clone();
    shown.agent_mut().agent_models = resolved.agent().effective_agent_models();
    let resolved = &shown;
    if matches!(renderer.format, OutputFormat::Json) {
        let sources_payload: HashMap<String, String> = if options.include_defaults {
            sources.clone()
        } else {
            sources.iter().filter(|(_, label)| options.allows(Some(*label))).map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let mut payload = serde_json::json!({
            "status": "success",
            "scope": scope,
            "include_defaults": options.include_defaults,
            "config": resolved,
            "sources": sources_payload,
        });
        for setting in unresolved {
            payload["config"][setting.flat] = serde_json::json!(setting.value);
        }
        if let Some(lbl) = label.filter(|s| !s.is_empty()) {
            payload["label"] = serde_json::Value::String(lbl.to_string());
        }

        if let Some(meta) = json_meta
            && let Some(meta_map) = meta.as_object()
            && let Some(payload_map) = payload.as_object_mut()
        {
            for (k, v) in meta_map {
                payload_map.insert(k.clone(), v.clone());
            }
        }
        renderer.emit_json(&payload);
        return;
    }

    let scope_title = match scope {
        "global" => "Global",
        "project" => "Project",
        other => other,
    };

    let heading = match (options.include_defaults, label.filter(|s| !s.is_empty())) {
        (true, Some(lbl)) => {
            format!("Effective {scope_title} configuration ({lbl}) – canonical YAML:")
        }
        (true, None) => format!("Effective {scope_title} configuration – canonical YAML:"),
        (false, Some(lbl)) => {
            format!("{scope_title} configuration ({lbl}) – canonical YAML:")
        }
        (false, None) => format!("{scope_title} configuration – canonical YAML:"),
    };
    renderer.emit_info(&heading);
    let yaml = render_resolved_config_yaml(resolved, unresolved, sources, options);
    renderer.emit_raw_stdout(yaml.trim_end());
}

fn render_resolved_config_yaml(
    resolved: &ResolvedConfig,
    unresolved: &[FolderSetting],
    sources: &HashMap<String, String>,
    options: &YamlRenderOptions,
) -> String {
    let mut sections: Vec<String> = Vec::new();
    let write_unresolved = |buf: &mut String, indent: usize, path: &str| {
        let Some(setting) = unresolved.iter().find(|setting| setting.path == path) else { return false };
        let key = path.rsplit('.').next().unwrap_or(path);
        write_value(buf, indent, key, &setting.value, sources.get(path), options)
    };

    let mut server_body = String::new();
    let mut server_written = write_scalar_line(&mut server_body, 2, "port", &yaml_scalar(&resolved.server_port), sources.get("server.port"), options);
    if let Some(url) = &resolved.server_public_url {
        server_written |= write_scalar_line(&mut server_body, 2, "public_url", &yaml_scalar(url), sources.get("server.public_url"), options);
    }
    server_written |= write_unresolved(&mut server_body, 2, "server.serve");
    server_written |= write_unresolved(&mut server_body, 2, "server.trusted_services");
    if server_written {
        sections.push(format!("server:\n{}", server_body));
    }

    let mut project_body = String::new();
    if write_unresolved(&mut project_body, 2, "project.name") {
        sections.push(format!("project:\n{}", project_body));
    }

    for path in ["instance", "repos", "web_ui_path"] {
        let mut body = String::new();
        if write_unresolved(&mut body, 0, path) {
            sections.push(body);
        }
    }

    let mut default_body = String::new();
    let mut default_written = false;
    if !resolved.default_project.is_empty() {
        default_written |= write_scalar_line(&mut default_body, 2, "project", &yaml_scalar(&resolved.default_project), sources.get("default.project"), options);
    }
    if let Some(assignee) = &resolved.default_assignee {
        default_written |= write_scalar_line(&mut default_body, 2, "assignee", &yaml_scalar(assignee), sources.get("default.assignee"), options);
    }
    if let Some(reporter) = &resolved.default_reporter {
        default_written |= write_scalar_line(&mut default_body, 2, "reporter", &yaml_scalar(reporter), sources.get("default.reporter"), options);
    }
    default_written |= write_sequence(&mut default_body, 2, "tags", &resolved.default_tags, sources.get("default.tags"), options);
    default_written |=
        write_scalar_line(&mut default_body, 2, "strict_members", &yaml_scalar(&resolved.strict_members), sources.get("default.strict_members"), options);
    default_written |= write_scalar_line(&mut default_body, 2, "priority", &yaml_scalar(&resolved.default_priority), sources.get("default.priority"), options);
    if let Some(status) = &resolved.default_status {
        default_written |= write_scalar_line(&mut default_body, 2, "status", &yaml_scalar(status), sources.get("default.status"), options);
    }
    if default_written {
        sections.push(format!("default:\n{}", default_body));
    }

    let mut members_body = String::new();
    if write_sequence(&mut members_body, 0, "members", &resolved.members, sources.get("members"), options) {
        sections.push(members_body);
    }

    let mut issue_body = String::new();
    let mut issue_written = false;
    issue_written |= write_sequence(&mut issue_body, 2, "states", &resolved.issue_states.values, sources.get("issue.states"), options);
    // Presence-based explicit terminal states (DEV-21); inferred policies
    // render nothing here — config show reports them as computed fields.
    if let Some(done) = &resolved.issue_done_states {
        issue_written |= write_sequence(&mut issue_body, 2, "done_states", &done.values, sources.get("issue.done_states"), options);
    }
    if let Some(waiting) = &resolved.issue_waiting_states {
        issue_written |= write_sequence(&mut issue_body, 2, "waiting_states", &waiting.values, sources.get("issue.waiting_states"), options);
    }
    if let Some(blocked) = &resolved.issue_blocked_states {
        issue_written |= write_sequence(&mut issue_body, 2, "blocked_states", &blocked.values, sources.get("issue.blocked_states"), options);
    }
    if let Some(work) = &resolved.issue_work_states {
        issue_written |= write_sequence(&mut issue_body, 2, "work_states", &work.values, sources.get("issue.work_states"), options);
    }
    if let Some(merging) = &resolved.issue_merging_states {
        issue_written |= write_sequence(&mut issue_body, 2, "merging_states", &merging.values, sources.get("issue.merging_states"), options);
    }
    if let Some(review) = &resolved.issue_review_states {
        issue_written |= write_sequence(&mut issue_body, 2, "review_states", &review.values, sources.get("issue.review_states"), options);
    }
    if let Some(wont_do) = &resolved.issue_wont_do_states {
        issue_written |= write_sequence(&mut issue_body, 2, "wont_do_states", &wont_do.values, sources.get("issue.wont_do_states"), options);
    }
    issue_written |= write_sequence(&mut issue_body, 2, "types", &resolved.issue_types.values, sources.get("issue.types"), options);
    if let Some(bugs) = &resolved.issue_bug_types {
        issue_written |= write_sequence(&mut issue_body, 2, "bug_types", &bugs.values, sources.get("issue.bug_types"), options);
    }
    issue_written |= write_sequence(&mut issue_body, 2, "priorities", &resolved.issue_priorities.values, sources.get("issue.priorities"), options);
    issue_written |= write_sequence(&mut issue_body, 2, "tags", &resolved.tags.values, sources.get("issue.tags"), options);
    // Tag properties (DEV-20) as one flow mapping per tag.
    let tag_properties: Vec<(String, String)> =
        resolved.tag_properties.iter().map(|(name, props)| (name.clone(), serde_json::to_string(props).unwrap_or_else(|_| "{}".to_string()))).collect();
    if !tag_properties.is_empty() {
        issue_written |= write_mapping_entries(&mut issue_body, 2, "tag_properties", &tag_properties, sources.get("issue.tag_properties"), options);
    }
    if issue_written {
        sections.push(format!("issue:\n{}", issue_body));
    }

    let mut custom_body = String::new();
    let mut custom_written = write_sequence(&mut custom_body, 2, "fields", &resolved.custom_fields.values, sources.get("custom.fields"), options);
    // Field properties (DEV-373) as one flow mapping per field.
    let field_properties: Vec<(String, String)> = resolved
        .custom_field_properties
        .iter()
        .map(|(name, props)| (name.clone(), serde_json::to_string(props).unwrap_or_else(|_| "{}".to_string())))
        .collect();
    if !field_properties.is_empty() {
        custom_written |= write_mapping_entries(&mut custom_body, 2, "field_properties", &field_properties, sources.get("custom.field_properties"), options);
    }
    if custom_written {
        sections.push(format!("custom:\n{}", custom_body));
    }

    let mut ui_body = String::new();
    let mut ui_written =
        write_scalar_line(&mut ui_body, 2, "custom_fields_from", resolved.ui_custom_fields_from.as_str(), sources.get("ui.custom_fields_from"), options);
    for (key, value) in [
        ("theme", &resolved.ui.theme),
        ("name", &resolved.ui.name),
        ("logo", &resolved.ui.logo),
        ("logo_dark", &resolved.ui.logo_dark),
        ("icon", &resolved.ui.icon),
        ("theme_file", &resolved.ui.theme_file),
    ] {
        if let Some(value) = value {
            ui_written |= write_scalar_line(&mut ui_body, 2, key, &yaml_scalar(value), sources.get(&format!("ui.{key}")), options);
        }
    }
    if ui_written {
        sections.push(format!("ui:\n{}", ui_body));
    }

    if let Some(filter) = &resolved.notifications_waiting_filter {
        let mut body = String::new();
        if write_scalar_line(&mut body, 2, "waiting_filter", &yaml_scalar(filter), sources.get("notifications.waiting_filter"), options) {
            sections.push(format!("notifications:\n{body}"));
        }
    }

    let mut scan_body = String::new();
    let mut scan_written = false;
    scan_written |= write_sequence(&mut scan_body, 2, "signal_words", &resolved.scan_signal_words, sources.get("scan.signal_words"), options);
    if let Some(patterns) = &resolved.scan_ticket_patterns {
        scan_written |= write_sequence(&mut scan_body, 2, "ticket_patterns", patterns, sources.get("scan.ticket_patterns"), options);
    } else {
        scan_written |= write_scalar_line(&mut scan_body, 2, "ticket_patterns", "null", sources.get("scan.ticket_patterns"), options);
    }
    scan_written |= write_scalar_line(
        &mut scan_body,
        2,
        "enable_ticket_words",
        &yaml_scalar(&resolved.scan_enable_ticket_words),
        sources.get("scan.enable_ticket_words"),
        options,
    );
    scan_written |=
        write_scalar_line(&mut scan_body, 2, "enable_mentions", &yaml_scalar(&resolved.scan_enable_mentions), sources.get("scan.enable_mentions"), options);
    scan_written |=
        write_scalar_line(&mut scan_body, 2, "strip_attributes", &yaml_scalar(&resolved.scan_strip_attributes), sources.get("scan.strip_attributes"), options);
    if scan_written {
        sections.push(format!("scan:\n{}", scan_body));
    }

    let mut auto_body = String::new();
    let mut auto_written = false;
    auto_written |=
        write_scalar_line(&mut auto_body, 2, "populate_members", &yaml_scalar(&resolved.auto_populate_members), sources.get("auto.populate_members"), options);
    auto_written |= write_scalar_line(&mut auto_body, 2, "set_reporter", &yaml_scalar(&resolved.auto_set_reporter), sources.get("auto.set_reporter"), options);
    auto_written |= write_scalar_line(
        &mut auto_body,
        2,
        "reciprocal_relationships",
        &yaml_scalar(&resolved.auto_reciprocal_relationships),
        sources.get("auto.reciprocal_relationships"),
        options,
    );
    auto_written |=
        write_scalar_line(&mut auto_body, 2, "link_mentions", &yaml_scalar(&resolved.auto_link_mentions), sources.get("auto.link_mentions"), options);
    auto_written |=
        write_scalar_line(&mut auto_body, 2, "assign_on_status", &yaml_scalar(&resolved.auto_assign_on_status), sources.get("auto.assign_on_status"), options);
    auto_written |= write_scalar_line(
        &mut auto_body,
        2,
        "codeowners_assign",
        &yaml_scalar(&resolved.auto_codeowners_assign),
        sources.get("auto.codeowners_assign"),
        options,
    );
    auto_written |=
        write_scalar_line(&mut auto_body, 2, "tags_from_path", &yaml_scalar(&resolved.auto_tags_from_path), sources.get("auto.tags_from_path"), options);
    auto_written |= write_scalar_line(
        &mut auto_body,
        2,
        "branch_infer_type",
        &yaml_scalar(&resolved.auto_branch_infer_type),
        sources.get("auto.branch_infer_type"),
        options,
    );
    auto_written |= write_scalar_line(
        &mut auto_body,
        2,
        "branch_infer_status",
        &yaml_scalar(&resolved.auto_branch_infer_status),
        sources.get("auto.branch_infer_status"),
        options,
    );
    auto_written |= write_scalar_line(
        &mut auto_body,
        2,
        "branch_infer_priority",
        &yaml_scalar(&resolved.auto_branch_infer_priority),
        sources.get("auto.branch_infer_priority"),
        options,
    );
    auto_written |= write_scalar_line(&mut auto_body, 2, "identity", &yaml_scalar(&resolved.auto_identity), sources.get("auto.identity"), options);
    auto_written |= write_scalar_line(&mut auto_body, 2, "identity_git", &yaml_scalar(&resolved.auto_identity_git), sources.get("auto.identity_git"), options);
    if auto_written {
        sections.push(format!("auto:\n{}", auto_body));
    }

    let mut attachments_body = String::new();
    let mut attachments_written = false;
    attachments_written |= write_scalar_line(&mut attachments_body, 2, "dir", &yaml_scalar(&resolved.attachments_dir), sources.get("attachments.dir"), options);
    attachments_written |= write_scalar_line(
        &mut attachments_body,
        2,
        "max_upload_mb",
        &yaml_scalar(&resolved.attachments_max_upload_mb),
        sources.get("attachments.max_upload_mb"),
        options,
    );
    if attachments_written {
        sections.push(format!("attachments:\n{}", attachments_body));
    }

    // Project-only reviewers (shown when any are set), review statuses, sync reports
    // and agent context files: present in the JSON output, missing here before DEV-300.
    let mut review_body = String::new();
    let mut review_written = false;
    if !resolved.review_reviewers.is_empty() {
        review_written |= write_sequence(&mut review_body, 2, "reviewers", &resolved.review_reviewers, sources.get("review.reviewers"), options);
    }
    if let Some(states) = &resolved.review_states {
        review_written |= write_sequence(&mut review_body, 2, "states", &states.values, sources.get("review.states"), options);
    }
    if review_written {
        sections.push(format!("review:\n{}", review_body));
    }

    let mut sync_body = String::new();
    let mut sync_written = false;
    sync_written |= write_scalar_line(&mut sync_body, 2, "reports_dir", &yaml_scalar(&resolved.sync_reports_dir), sources.get("sync.reports_dir"), options);
    sync_written |=
        write_scalar_line(&mut sync_body, 2, "write_reports", &yaml_scalar(&resolved.sync_write_reports), sources.get("sync.write_reports"), options);
    if sync_written {
        sections.push(format!("sync:\n{}", sync_body));
    }

    let mut remotes_body = String::new();
    if !resolved.remotes.is_empty() && write_nested(&mut remotes_body, 0, "remotes", &resolved.remotes, sources.get("remotes"), options) {
        sections.push(remotes_body);
    }

    let mut agent_body = String::new();
    let mut agent_written = false;
    agent_written |= write_scalar_line(
        &mut agent_body,
        2,
        "context_enabled",
        &yaml_scalar(&resolved.agent().agent_context_enabled),
        sources.get("agent.context_enabled"),
        options,
    );
    agent_written |= write_scalar_line(
        &mut agent_body,
        2,
        "context_extension",
        &yaml_scalar(&resolved.agent().agent_context_extension),
        sources.get("agent.context_extension"),
        options,
    );
    if let Some(dir) = &resolved.agent().agent_logs_dir {
        agent_written |= write_scalar_line(&mut agent_body, 2, "logs_dir", &yaml_scalar(dir), sources.get("agent.logs_dir"), options);
    }
    if let Some(instructions) = &resolved.agent().agent_instructions {
        agent_written |= write_scalar_line(&mut agent_body, 2, "instructions", &yaml_scalar(instructions), sources.get("agent.instructions"), options);
    }
    // agent.worktree: in the JSON output, missing here before DEV-907.
    let worktree = &resolved.agent().agent_worktree;
    let mut worktree_body = String::new();
    let mut worktree_written = false;
    for (key, value) in [
        ("enabled", yaml_scalar(&worktree.enabled)),
        ("dir", yaml_scalar(&worktree.dir)),
        ("build_root", yaml_scalar(&worktree.build_root)),
        ("branch_prefix", yaml_scalar(&worktree.branch_prefix)),
        ("max_parallel_jobs", yaml_scalar(&worktree.max_parallel_jobs)),
        ("cleanup_on_done", yaml_scalar(&worktree.cleanup_on_done)),
        ("cleanup_on_failure", yaml_scalar(&worktree.cleanup_on_failure)),
        ("cleanup_on_cancel", yaml_scalar(&worktree.cleanup_on_cancel)),
        ("cleanup_delete_branches", yaml_scalar(&worktree.cleanup_delete_branches)),
        ("cleanup_ignored_files", yaml_scalar(&worktree.cleanup_ignored_files)),
    ] {
        worktree_written |= write_scalar_line(&mut worktree_body, 4, key, &value, sources.get(&format!("agent.worktree.{key}")), options);
    }
    worktree_written |= write_sequence(&mut worktree_body, 4, "cleanup_paths", &worktree.cleanup_paths, sources.get("agent.worktree.cleanup_paths"), options);
    worktree_written |= write_sequence(&mut worktree_body, 4, "waiting_run", &worktree.waiting_run, sources.get("agent.worktree.waiting_run"), options);
    if worktree_written {
        agent_body.push_str("  worktree:\n");
        agent_body.push_str(&worktree_body);
        agent_written = true;
    }
    // Gates and job history, which an instance can set (DEV-1303).
    agent_written |= write_nested(&mut agent_body, 2, "memory_gate", &resolved.agent().agent_memory_gate, sources.get("agent.memory_gate"), options);
    agent_written |= write_nested(&mut agent_body, 2, "disk_gate", &resolved.agent().agent_disk_gate, sources.get("agent.disk_gate"), options);
    agent_written |= write_nested(&mut agent_body, 2, "stall", &resolved.agent().agent_stall, sources.get("agent.stall"), options);
    agent_written |= write_nested(&mut agent_body, 2, "provider_gate", &resolved.agent().agent_provider_gate, sources.get("agent.provider_gate"), options);
    agent_written |=
        write_nested(&mut agent_body, 2, "provider_health", &resolved.agent().agent_provider_health, sources.get("agent.provider_health"), options);
    agent_written |= write_nested(&mut agent_body, 2, "anomaly", &resolved.agent().agent_anomaly, sources.get("agent.anomaly"), options);
    if !resolved.agent().agent_planner.is_empty() {
        agent_written |= write_nested(&mut agent_body, 2, "planner", &resolved.agent().agent_planner, sources.get("agent.planner"), options);
    }
    agent_written |= write_nested(&mut agent_body, 2, "job_history", &resolved.agent().agent_job_history, sources.get("agent.job_history"), options);
    agent_written |= write_nested(&mut agent_body, 2, "job_limits", &resolved.agent().agent_job_limits, sources.get("agent.job_limits"), options);
    // Model names with their effective models (env overrides applied by
    // the caller); an env override names its variable, also without
    // `--explain` (DEV-1368).
    let mut models_body = String::new();
    for (name, model) in &resolved.agent().agent_models {
        let source = sources.get(&format!("agent.models.{name}"));
        let mut value = match model {
            crate::config::types::AgentModelName::Id(id) => yaml_scalar(id),
            // One line: a flow mapping.
            crate::config::types::AgentModelName::PerRunner(by_runner) => serde_json::to_string(by_runner).unwrap_or_default(),
        };
        if !options.include_comments
            && let Some(var) = source.and_then(|label| label.strip_prefix("env "))
        {
            value.push_str(&format!(" # ({var})"));
        }
        write_scalar_line(&mut models_body, 4, &yaml_scalar(name), &value, source, options);
    }
    if !models_body.is_empty() {
        agent_body.push_str("  models:\n");
        agent_body.push_str(&models_body);
        agent_written = true;
    }
    if agent_written {
        sections.push(format!("agent:\n{}", agent_body));
    }

    // Profiles by name and runner, each with the file that defines it (DEV-1303).
    // A name is a YAML key: quote it when it needs quoting (DEV-1310).
    // One with `extends` or `abstract` shows as written and as resolved, its
    // `env` left out as everywhere in config show (DEV-1369).
    let mut agents_body = String::new();
    for (name, written) in &resolved.agent().agent_profiles_written {
        let Some(source) = sources.get(&format!("agents.{name}")) else {
            continue;
        };
        if written.extends.is_none() && !written.is_abstract {
            write_scalar_line(&mut agents_body, 2, &yaml_scalar(name), &format!("{{ runner: {} }}", written.runner), Some(source), options);
            continue;
        }
        let resolved_profile = crate::config::types::resolve_agent_profile(&resolved.agent().agent_profiles_written, name);
        if options.allows(Some(source)) {
            let _ = writeln!(agents_body, "  {}:{}", yaml_scalar(name), yaml_comment(Some(source), options));
            let _ = writeln!(agents_body, "    written: {}", profile_flow(&written.written_mapping().unwrap_or_default()));
            match resolved_profile {
                Ok(profile) => {
                    let _ = writeln!(agents_body, "    resolved: {}", profile_flow(&profile));
                }
                Err(err) => {
                    let _ = writeln!(agents_body, "    resolved: null # {err}");
                }
            }
        }
    }
    if !agents_body.is_empty() {
        sections.push(format!("agents:\n{}", agents_body));
    }

    let defaults = &resolved.sprint_defaults;
    let mut sprint_defaults_body = String::new();
    for (key, value) in [
        ("capacity_points", defaults.capacity_points.as_ref().map(yaml_scalar)),
        ("capacity_hours", defaults.capacity_hours.as_ref().map(yaml_scalar)),
        ("length", defaults.length.as_ref().map(yaml_scalar)),
        ("overdue_after", defaults.overdue_after.as_ref().map(yaml_scalar)),
    ] {
        if let Some(value) = value {
            write_scalar_line(&mut sprint_defaults_body, 4, key, &value, sources.get(&format!("sprints.defaults.{key}")), options);
        }
    }
    let mut sprint_body = String::new();
    if !sprint_defaults_body.is_empty() {
        let _ = write!(sprint_body, "  defaults:\n{sprint_defaults_body}");
    }
    let mut notifications_body = String::new();
    if write_scalar_line(
        &mut notifications_body,
        4,
        "enabled",
        &yaml_scalar(&resolved.sprint_notifications.enabled),
        sources.get("sprints.notifications.enabled"),
        options,
    ) {
        let _ = write!(sprint_body, "  notifications:\n{notifications_body}");
    }
    if !sprint_body.is_empty() {
        sections.push(format!("sprints:\n{}", sprint_body));
    }

    let mut branch_body = String::new();
    let mut branch_written = false;
    branch_written |= write_alias_map(&mut branch_body, 2, "type_aliases", &resolved.branch_type_aliases, sources.get("branch.type_aliases"), options);
    branch_written |= write_alias_map(&mut branch_body, 2, "status_aliases", &resolved.branch_status_aliases, sources.get("branch.status_aliases"), options);
    branch_written |=
        write_alias_map(&mut branch_body, 2, "priority_aliases", &resolved.branch_priority_aliases, sources.get("branch.priority_aliases"), options);
    if branch_written {
        sections.push(format!("branch:\n{}", branch_body));
    }

    let mut buf = String::from("---\n");
    for (idx, section) in sections.iter().enumerate() {
        if idx > 0 {
            buf.push('\n');
        }
        buf.push_str(section);
    }

    buf
}

/// A profile on one line, `env` left out: its values may be secrets.
fn profile_flow<T: Serialize>(profile: &T) -> String {
    let mut value = serde_json::to_value(profile).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::Object(fields) = &mut value {
        fields.remove("env");
    }
    serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string())
}

/// A value on one line: YAML's own spelling of a plain one, JSON (which YAML
/// reads) for a mapping, a list or a text of several lines (DEV-1704).
fn yaml_scalar<T: Serialize>(value: &T) -> String {
    if let Ok(json) = serde_json::to_value(value)
        && (json.is_object() || json.is_array() || json.as_str().is_some_and(|text| text.contains('\n')))
    {
        return json.to_string();
    }
    match serde_yaml_ng::to_string(value) {
        Ok(mut text) => {
            if let Some(stripped) = text.strip_prefix("---\n") {
                text = stripped.to_string();
            }
            if let Some(stripped) = text.strip_suffix("\n...") {
                text = stripped.to_string();
            }
            text.trim().to_string()
        }
        Err(_) => "\"<invalid>\"".to_string(),
    }
}

fn yaml_comment(source: Option<&String>, options: &YamlRenderOptions) -> String {
    if !options.include_comments {
        return String::new();
    }

    let Some(source) = source.filter(|s| !s.is_empty()) else {
        return String::new();
    };

    if !options.colorize_comments {
        return format!(" # ({source})");
    }

    const COMMENT_COLOR: &str = "\u{001b}[38;5;110m";
    const RESET: &str = "\u{001b}[0m";
    format!(" {COMMENT_COLOR}# ({source}){RESET}")
}

fn write_scalar_line(buf: &mut String, indent: usize, key: &str, value: &str, source: Option<&String>, options: &YamlRenderOptions) -> bool {
    if !options.allows(source) {
        return false;
    }
    let indent_str = " ".repeat(indent);
    let comment = yaml_comment(source, options);
    let _ = writeln!(buf, "{indent_str}{key}: {value}{comment}");
    true
}

/// A mapping whose fields share one source: the source on its key line.
fn write_nested<T: Serialize>(buf: &mut String, indent: usize, key: &str, value: &T, source: Option<&String>, options: &YamlRenderOptions) -> bool {
    if !options.allows(source) {
        return false;
    }
    let indent_str = " ".repeat(indent);
    let comment = yaml_comment(source, options);
    let _ = writeln!(buf, "{indent_str}{key}:{comment}");
    if let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(value) {
        let field_indent = " ".repeat(indent + 2);
        for (field, value) in fields.iter().filter(|(_, value)| !value.is_null()) {
            let _ = writeln!(buf, "{field_indent}{}: {}", yaml_scalar(field), yaml_scalar(value));
        }
    }
    true
}

/// A value of any shape, written as its kind is elsewhere.
fn write_value(buf: &mut String, indent: usize, key: &str, value: &serde_yaml_ng::Value, source: Option<&String>, options: &YamlRenderOptions) -> bool {
    match value {
        serde_yaml_ng::Value::Mapping(_) => write_nested(buf, indent, key, value, source, options),
        serde_yaml_ng::Value::Sequence(values) => write_sequence(buf, indent, key, values, source, options),
        _ => write_scalar_line(buf, indent, key, &yaml_scalar(value), source, options),
    }
}

fn write_sequence<T: Serialize>(buf: &mut String, indent: usize, key: &str, values: &[T], source: Option<&String>, options: &YamlRenderOptions) -> bool {
    if !options.allows(source) {
        return false;
    }
    let indent_str = " ".repeat(indent);
    let comment = yaml_comment(source, options);
    if values.is_empty() {
        let _ = writeln!(buf, "{indent_str}{key}: []{comment}");
        return true;
    }
    let _ = writeln!(buf, "{indent_str}{key}:{comment}");
    let item_indent = " ".repeat(indent + 2);
    for value in values {
        let formatted = yaml_scalar(value);
        let _ = writeln!(buf, "{item_indent}- {formatted}");
    }
    true
}

fn write_mapping_entries(
    buf: &mut String,
    indent: usize,
    key: &str,
    entries: &[(String, String)],
    source: Option<&String>,
    options: &YamlRenderOptions,
) -> bool {
    if entries.is_empty() || !options.allows(source) {
        return false;
    }
    let indent_str = " ".repeat(indent);
    let comment = yaml_comment(source, options);
    let _ = writeln!(buf, "{indent_str}{key}:{comment}");
    let entry_indent = " ".repeat(indent + 2);
    for (name, value) in entries {
        let _ = writeln!(buf, "{entry_indent}{}: {value}", yaml_scalar(name));
    }
    true
}

fn write_alias_map<T: Serialize>(
    buf: &mut String,
    indent: usize,
    key: &str,
    aliases: &std::collections::BTreeMap<String, T>,
    source: Option<&String>,
    options: &YamlRenderOptions,
) -> bool {
    if aliases.is_empty() {
        return false;
    }
    let mut entries: Vec<_> = aliases.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let formatted: Vec<(String, String)> = entries.into_iter().map(|(name, value)| (name.clone(), yaml_scalar(value))).collect();
    write_mapping_entries(buf, indent, key, &formatted, source, options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_alias_map_renders_sorted_entries_and_respects_filters() {
        let mut aliases = std::collections::BTreeMap::new();
        aliases.insert("beta".to_string(), "second".to_string());
        aliases.insert("alpha".to_string(), "first".to_string());

        let mut buf = String::new();
        let source_label = "global".to_string();
        let options = YamlRenderOptions { include_defaults: true, include_comments: true, colorize_comments: false, allowed_sources: None };

        let rendered = write_alias_map(&mut buf, 2, "aliases", &aliases, Some(&source_label), &options);

        assert!(rendered);
        assert_eq!(buf, "  aliases: # (global)\n    alpha: first\n    beta: second\n");

        let mut filtered_buf = String::new();
        let allowed_only_project = ["project"];
        let filtered_options = YamlRenderOptions { allowed_sources: Some(&allowed_only_project), ..options };

        let filtered = write_alias_map(&mut filtered_buf, 2, "aliases", &aliases, Some(&source_label), &filtered_options);

        assert!(!filtered);
        assert!(filtered_buf.is_empty());
    }
}
