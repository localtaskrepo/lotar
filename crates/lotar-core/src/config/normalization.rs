use serde::de::DeserializeOwned;
use serde_yaml_ng::Value;

use crate::config::types::{ConfigError, GlobalConfig, ProjectConfig};

pub(crate) fn expand_dotted_keys(value: Value) -> Result<Value, ConfigError> {
    match value {
        Value::Mapping(map) => {
            let mut root = Value::Mapping(serde_yaml_ng::Mapping::new());
            for (k, v) in map {
                let Value::String(key) = k else {
                    return Err(ConfigError::ParseError("Config keys must be strings".into()));
                };
                let value = if matches!(
                    key.rsplit('.').next().unwrap_or_default(),
                    "auth_profiles"
                        | "remotes"
                        | "repos"
                        | "agents"
                        | "env"
                        | "type_aliases"
                        | "status_aliases"
                        | "priority_aliases"
                        | "branch_type_aliases"
                        | "branch_status_aliases"
                        | "branch_priority_aliases"
                        | "tag_properties"
                        | "field_properties"
                        | "model_prices"
                        | "agent_model_prices"
                        | "providers"
                        | "agent_providers"
                        | "models"
                        | "agent_models"
                ) {
                    // These maps contain user-defined names, not config paths.
                    v
                } else {
                    expand_dotted_keys(v)?
                };
                let nested = key.rsplit('.').fold(value, |value, part| {
                    let mut map = serde_yaml_ng::Mapping::new();
                    map.insert(Value::String(part.into()), value);
                    Value::Mapping(map)
                });
                root = merge_values(root, nested)?;
            }
            Ok(root)
        }
        Value::Sequence(seq) => seq.into_iter().map(expand_dotted_keys).collect::<Result<Vec<_>, _>>().map(Value::Sequence),
        other => Ok(other),
    }
}

fn merge_values(a: Value, b: Value) -> Result<Value, ConfigError> {
    match (a, b) {
        (Value::Mapping(mut m1), Value::Mapping(m2)) => {
            for (k, v2) in m2 {
                if let Some(v1) = m1.get(&k).cloned() {
                    m1.insert(k, merge_values(v1, v2)?);
                } else {
                    m1.insert(k, v2);
                }
            }
            Ok(Value::Mapping(m1))
        }
        (a, b) if a == b => Ok(b),
        // Do not silently discard a malformed or conflicting representation.
        _ => Err(ConfigError::ParseError("Conflicting dotted and nested config keys".into())),
    }
}

// Dotted aliases come from the field catalog (`crate::config::fields`) and
// are applied from legacy to canonical. Flat fields are the typed schema
// itself, so newly shipped fields cannot silently disappear here.

/// Tag lists may hold objects with properties next to plain names (DEV-20):
/// `tags: [bug, { name: ui, color: "#0ea5e9" }]`, and so may custom field
/// lists (DEV-373): `fields: [product, { name: affects, type: version }]`.
/// Replace each object with its name and move its other keys to
/// `issue.tag_properties` or `custom.field_properties`, so the typed lists
/// stay lists of names. Inline entries win over entries of the same name in
/// an explicit properties map.
fn split_named_objects(data: &mut Value) -> Result<(), ConfigError> {
    split_list_objects(data, &["tags"], &[("issue", "tags"), ("taxonomy", "tags")], ("issue", "tag_properties"), "Tag")?;
    split_list_objects(data, &["custom_fields"], &[("custom", "fields")], ("custom", "field_properties"), "Custom field")
}

fn split_list_objects(
    data: &mut Value,
    root_lists: &[&str],
    section_lists: &[(&str, &str)],
    (target_section, target_key): (&str, &str),
    label: &str,
) -> Result<(), ConfigError> {
    let Value::Mapping(root) = data else {
        return Ok(());
    };
    let mut collected = serde_yaml_ng::Mapping::new();
    let mut lists: Vec<&mut Value> = Vec::new();
    let mut sections = Vec::new();
    for (key, value) in root.iter_mut() {
        let Some(key) = key.as_str() else {
            continue;
        };
        if root_lists.contains(&key) {
            lists.push(value);
        } else if let Some((_, list_key)) = section_lists.iter().find(|(section, _)| *section == key) {
            sections.push((value, *list_key));
        }
    }
    for (section, list_key) in sections {
        if let Some(list) = section.as_mapping_mut().and_then(|map| map.get_mut(Value::String(list_key.into()))) {
            lists.push(list);
        }
    }
    for list in lists {
        let Value::Sequence(entries) = list else {
            continue;
        };
        for entry in entries.iter_mut() {
            let Value::Mapping(object) = entry else {
                continue;
            };
            let name = match object.remove(Value::String("name".into())) {
                Some(Value::String(name)) if !name.trim().is_empty() => name.trim().to_string(),
                _ => {
                    return Err(ConfigError::ParseError(format!("{label} entries with properties need a non-empty 'name'")));
                }
            };
            if !object.is_empty() {
                collected.insert(Value::String(name.clone()), Value::Mapping(std::mem::take(object)));
            }
            *entry = Value::String(name);
        }
    }
    if collected.is_empty() {
        return Ok(());
    }
    let section = root.entry(Value::String(target_section.into())).or_insert_with(|| Value::Mapping(serde_yaml_ng::Mapping::new()));
    let Value::Mapping(section) = section else {
        return Err(ConfigError::ParseError(format!("Config section for '{target_section}' must be a mapping")));
    };
    let properties = section.entry(Value::String(target_key.into())).or_insert_with(|| Value::Mapping(serde_yaml_ng::Mapping::new()));
    let Value::Mapping(properties) = properties else {
        return Err(ConfigError::ParseError(format!("Config section for '{target_section}.{target_key}' must be a mapping")));
    };
    properties.extend(collected);
    Ok(())
}

/// A name list with properties folded back in as objects, plus the
/// properties that have no entry in it (DEV-20, DEV-373). A `*` list takes
/// every name with properties as an object; a fixed list leaves unlisted
/// ones over.
fn names_with_properties<P: serde::Serialize>(
    names: &[String],
    properties: &std::collections::BTreeMap<String, P>,
    is_empty: impl Fn(&P) -> bool,
) -> (Value, serde_yaml_ng::Mapping) {
    let entry = |name: &str, props: &P| {
        let mut object = serde_yaml_ng::Mapping::new();
        object.insert(Value::String("name".into()), Value::String(name.to_string()));
        if let Value::Mapping(fields) = serde_yaml_ng::to_value(props).unwrap_or(Value::Null) {
            object.extend(fields);
        }
        Value::Mapping(object)
    };
    let mut list: Vec<Value> = names
        .iter()
        .map(|name| match properties.get(name) {
            Some(props) if !is_empty(props) => entry(name, props),
            _ => Value::String(name.clone()),
        })
        .collect();
    let wildcard = names.iter().any(|name| name == "*");
    let mut leftover = serde_yaml_ng::Mapping::new();
    for (name, props) in properties {
        if is_empty(props) || names.contains(name) {
            continue;
        }
        if wildcard {
            list.push(entry(name, props));
        } else {
            leftover.insert(Value::String(name.clone()), serde_yaml_ng::to_value(props).unwrap_or(Value::Null));
        }
    }
    (Value::Sequence(list), leftover)
}

fn tags_with_properties(
    names: &[String],
    properties: &std::collections::BTreeMap<String, crate::config::types::TagProperties>,
) -> (Value, serde_yaml_ng::Mapping) {
    names_with_properties(names, properties, crate::config::types::TagProperties::is_empty)
}

fn fields_with_properties(
    names: &[String],
    properties: &std::collections::BTreeMap<String, crate::config::types::CustomFieldProperties>,
) -> (Value, serde_yaml_ng::Mapping) {
    names_with_properties(names, properties, crate::config::types::CustomFieldProperties::is_empty)
}

/// The dotted path of the config key whose value does not deserialize, such as `agents.bad.stall_timeout_seconds`
/// (DEV-883), found by dropping one key at a time: the key names, never the values, which may be credentials.
fn invalid_field_path<T: DeserializeOwned>(defaults: &serde_yaml_ng::Mapping, input: &serde_yaml_ng::Mapping) -> Option<String> {
    fn without(map: &serde_yaml_ng::Mapping, path: &[Value]) -> serde_yaml_ng::Mapping {
        let mut map = map.clone();
        match path {
            [] => {}
            [key] => {
                map.remove(key);
            }
            [key, rest @ ..] => {
                if let Some(Value::Mapping(child)) = map.get(key) {
                    let child = without(child, rest);
                    map.insert(key.clone(), Value::Mapping(child));
                }
            }
        }
        map
    }
    let passes = |input: &serde_yaml_ng::Mapping| {
        let mut flat = defaults.clone();
        flat.extend(input.clone());
        serde_yaml_ng::from_value::<T>(Value::Mapping(flat)).is_ok()
    };
    let mut path: Vec<Value> = Vec::new();
    let mut level = input;
    loop {
        let culprit = level.keys().find(|key| {
            let mut trial = path.clone();
            trial.push((*key).clone());
            passes(&without(input, &trial))
        });
        let Some(key) = culprit else { break };
        path.push(key.clone());
        let Some(Value::Mapping(child)) = level.get(key) else { break };
        level = child;
    }
    (!path.is_empty()).then(|| path.iter().map(|key| key.as_str().map_or_else(|| "?".to_string(), str::to_string)).collect::<Vec<_>>().join("."))
}

/// Config fields that were removed: a file that still has one is refused,
/// with what replaced it (`agent.automation`, DEV-152 and DEV-1181).
fn refuse_removed_fields(input: &serde_yaml_ng::Mapping) -> Result<(), ConfigError> {
    let nested = input.get("agent").and_then(Value::as_mapping).is_some_and(|agent| agent.contains_key("automation"));
    if nested || input.contains_key("agent_automation") {
        return Err(ConfigError::ParseError(
            "Config field 'agent.automation' was removed: agent job status changes and reassignment are automation rules \
             (on.job_started, on.job_completed, on.job_failed, on.job_cancelled). Remove the block; see `lotar help automation`"
                .into(),
        ));
    }
    Ok(())
}

fn parse_config<T: DeserializeOwned>(content: &str, defaults: Value) -> Result<T, ConfigError> {
    let raw: Value = serde_yaml_ng::from_str(content).map_err(|_| ConfigError::ParseError("Invalid config YAML".into()))?;
    let raw = if raw.is_null()
        && content.lines().all(|line| {
            let line = line.trim();
            line.is_empty() || line.starts_with('#') || line == "---" || line == "..."
        }) {
        Value::Mapping(serde_yaml_ng::Mapping::new())
    } else {
        raw
    };
    let mut data = expand_dotted_keys(raw)?;
    split_named_objects(&mut data)?;
    let input = data.as_mapping().ok_or_else(|| ConfigError::ParseError("Config root must be a mapping".into()))?;
    refuse_removed_fields(input)?;
    let Value::Mapping(defaults) = defaults else {
        return Err(ConfigError::ParseError("Config defaults must be a mapping".into()));
    };
    let mut flat = defaults.clone();
    flat.extend(input.clone());
    // Validate flat fields even when a canonical alias will override them.
    // Do not expose deserializer messages: they may include credential values.
    serde_yaml_ng::from_value::<T>(Value::Mapping(flat.clone())).map_err(|_| {
        ConfigError::ParseError(match invalid_field_path::<T>(&defaults, input) {
            Some(path) => format!("Invalid type for config field '{path}'"),
            None => "Invalid type in flat config fields".into(),
        })
    })?;
    for (path, field) in crate::config::fields::alias_paths() {
        let mut value = &data;
        let mut present = true;
        for part in path.split('.') {
            let map = value.as_mapping().ok_or_else(|| ConfigError::ParseError(format!("Config section for '{path}' must be a mapping")))?;
            let Some(child) = map.get(Value::String(part.into())) else {
                present = false;
                break;
            };
            value = child;
        }
        if !present {
            continue;
        }
        let key = Value::String(field.into());
        let mut candidate = flat.clone();
        candidate.insert(key.clone(), value.clone());
        serde_yaml_ng::from_value::<T>(Value::Mapping(candidate)).map_err(|_| ConfigError::ParseError(format!("Invalid type for config field '{path}'")))?;
        let mut value = value.clone();
        if matches!(field, "remotes" | "auth_profiles") {
            // Root profile maps are canonical; keep disjoint legacy entries,
            // but replace whole profiles rather than merging credentials.
            if let (Value::Mapping(legacy), Some(Value::Mapping(root))) = (&mut value, data.get(field)) {
                legacy.extend(root.clone());
            }
        }
        flat.insert(key, value);
    }
    for field in ["branch_type_aliases", "branch_status_aliases", "branch_priority_aliases"] {
        if let Some(Value::Mapping(map)) = flat.get_mut(Value::String(field.into())) {
            *map = std::mem::take(map)
                .into_iter()
                .map(|(key, value)| {
                    (
                        match key {
                            Value::String(s) => Value::String(s.to_lowercase()),
                            other => other,
                        },
                        value,
                    )
                })
                .collect();
        }
    }
    serde_yaml_ng::from_value(Value::Mapping(flat)).map_err(|_| ConfigError::ParseError("Invalid config field types".into()))
}

/// Parse all shipped flat fields and canonical nested/dotted aliases.
pub fn parse_global_from_yaml_str(content: &str) -> Result<GlobalConfig, ConfigError> {
    parse_config(content, serde_yaml_ng::to_value(GlobalConfig::default()).map_err(|_| ConfigError::ParseError("Failed to serialize global defaults".into()))?)
}

/// Parse project overrides with the same alias and validation rules as global config.
pub fn parse_project_from_yaml_str(project_name: &str, content: &str) -> Result<ProjectConfig, ConfigError> {
    let mut config: ProjectConfig = parse_config(
        content,
        serde_yaml_ng::to_value(ProjectConfig::new(project_name.into())).map_err(|_| ConfigError::ParseError("Failed to serialize project defaults".into()))?,
    )?;
    if let Some(reviewers) = &config.review_reviewers {
        config.review_reviewers = Some(crate::config::types::normalize_review_reviewers(reviewers)?);
    }
    Ok(config)
}

/// Options for canonical global YAML rendering (server-port intent only;
/// every other field keeps its differs-from-default emission rule).
#[derive(Debug, Clone, Copy, Default)]
pub struct GlobalYamlOptions {
    /// Emit `server.port` even when the value equals the built-in default,
    /// preserving an explicit default-port pin through mutations. Without
    /// this flag a default-valued port stays implicit so fresh configs keep
    /// the user's fallback eligibility.
    pub explicit_server_port: bool,
}

/// Render GlobalConfig into canonical nested YAML form
pub fn to_canonical_global_yaml(cfg: &GlobalConfig) -> String {
    to_canonical_global_yaml_with(cfg, GlobalYamlOptions::default())
}

/// Render GlobalConfig into canonical nested YAML form with explicit
/// server-port intent.
pub fn to_canonical_global_yaml_with(cfg: &GlobalConfig, options: GlobalYamlOptions) -> String {
    use serde_yaml_ng::Value as Y;
    let defaults = GlobalConfig::default();
    let mut root = serde_yaml_ng::Mapping::new();

    // server
    let mut server = serde_yaml_ng::Mapping::new();
    if options.explicit_server_port || cfg.server_port != defaults.server_port {
        server.insert(Y::String("port".into()), Y::Number(cfg.server_port.into()));
    }
    if let Some(url) = &cfg.server_public_url {
        server.insert(Y::String("public_url".into()), Y::String(url.clone()));
    }
    if let Some(serve) = &cfg.server_serve {
        server.insert(Y::String("serve".into()), serde_yaml_ng::to_value(serve).unwrap_or(Y::Null));
    }
    if !server.is_empty() {
        root.insert(Y::String("server".into()), Y::Mapping(server));
    }
    if let Some(path) = &cfg.web_ui_path {
        root.insert(Y::String("web_ui_path".into()), Y::String(path.clone()));
    }
    if let Some(path) = &cfg.instance {
        root.insert(Y::String("instance".into()), Y::String(path.clone()));
    }
    if !cfg.repos.is_empty() {
        root.insert(Y::String("repos".into()), serde_yaml_ng::to_value(&cfg.repos).unwrap_or(Y::Null));
    }

    // ui (DEV-218)
    let mut ui = serde_yaml_ng::Mapping::new();
    for (key, value) in [
        ("theme", &cfg.ui_theme),
        ("name", &cfg.ui_name),
        ("logo", &cfg.ui_logo),
        ("logo_dark", &cfg.ui_logo_dark),
        ("icon", &cfg.ui_icon),
        ("theme_file", &cfg.ui_theme_file),
    ] {
        if let Some(value) = value {
            ui.insert(Y::String(key.into()), Y::String(value.clone()));
        }
    }
    if cfg.ui_custom_fields_from != defaults.ui_custom_fields_from {
        ui.insert(Y::String("custom_fields_from".into()), Y::String(cfg.ui_custom_fields_from.as_str().into()));
    }
    if !ui.is_empty() {
        root.insert(Y::String("ui".into()), Y::Mapping(ui));
    }

    // default
    let mut default = serde_yaml_ng::Mapping::new();
    if cfg.default_project != defaults.default_project && !cfg.default_project.is_empty() {
        default.insert(Y::String("project".into()), Y::String(cfg.default_project.clone()));
    }
    if let Some(v) = &cfg.default_assignee {
        default.insert(Y::String("assignee".into()), Y::String(v.clone()));
    }
    if let Some(v) = &cfg.default_reporter {
        default.insert(Y::String("reporter".into()), Y::String(v.clone()));
    }
    if cfg.strict_members {
        default.insert(Y::String("strict_members".into()), Y::Bool(true));
    }
    if !cfg.default_tags.is_empty() {
        default.insert(Y::String("tags".into()), serde_yaml_ng::to_value(&cfg.default_tags).unwrap_or(Y::Null));
    }
    if cfg.default_priority != defaults.default_priority {
        default.insert(Y::String("priority".into()), serde_yaml_ng::to_value(&cfg.default_priority).unwrap_or(Y::Null));
    }
    if let Some(v) = &cfg.default_status {
        default.insert(Y::String("status".into()), serde_yaml_ng::to_value(v).unwrap_or(Y::Null));
    }
    if !default.is_empty() {
        root.insert(Y::String("default".into()), Y::Mapping(default));
    }

    if !cfg.members.is_empty() {
        root.insert(Y::String("members".into()), serde_yaml_ng::to_value(&cfg.members).unwrap_or(Y::Null));
    }

    // issue
    let mut issue = serde_yaml_ng::Mapping::new();
    if cfg.issue_states.values != defaults.issue_states.values {
        issue.insert(Y::String("states".into()), serde_yaml_ng::to_value(&cfg.issue_states.values).unwrap_or(Y::Null));
    }
    // Presence-based: only an explicit global issue.done_states is written;
    // absence keeps the legacy inferred completion policy.
    if let Some(done) = &cfg.issue_done_states {
        issue.insert(Y::String("done_states".into()), serde_yaml_ng::to_value(&done.values).unwrap_or(Y::Null));
    }
    if cfg.issue_types.values != defaults.issue_types.values {
        issue.insert(Y::String("types".into()), serde_yaml_ng::to_value(&cfg.issue_types.values).unwrap_or(Y::Null));
    }
    if cfg.issue_priorities.values != defaults.issue_priorities.values {
        issue.insert(Y::String("priorities".into()), serde_yaml_ng::to_value(&cfg.issue_priorities.values).unwrap_or(Y::Null));
    }
    if cfg.tags.values != defaults.tags.values || !cfg.tag_properties.is_empty() {
        let (tags, leftover) = tags_with_properties(&cfg.tags.values, &cfg.tag_properties);
        issue.insert(Y::String("tags".into()), tags);
        if !leftover.is_empty() {
            issue.insert(Y::String("tag_properties".into()), Y::Mapping(leftover));
        }
    }
    if !issue.is_empty() {
        root.insert(Y::String("issue".into()), Y::Mapping(issue));
    }

    // custom
    let mut custom = serde_yaml_ng::Mapping::new();
    if cfg.custom_fields.values != defaults.custom_fields.values || !cfg.custom_field_properties.is_empty() {
        let (fields, leftover) = fields_with_properties(&cfg.custom_fields.values, &cfg.custom_field_properties);
        custom.insert(Y::String("fields".into()), fields);
        if !leftover.is_empty() {
            custom.insert(Y::String("field_properties".into()), Y::Mapping(leftover));
        }
    }
    if !custom.is_empty() {
        root.insert(Y::String("custom".into()), Y::Mapping(custom));
    }

    // scan
    let mut scan = serde_yaml_ng::Mapping::new();
    if cfg.scan_signal_words != defaults.scan_signal_words {
        scan.insert(Y::String("signal_words".into()), serde_yaml_ng::to_value(&cfg.scan_signal_words).unwrap_or(Y::Null));
    }
    if let Some(patterns) = &cfg.scan_ticket_patterns {
        scan.insert(Y::String("ticket_patterns".into()), serde_yaml_ng::to_value(patterns).unwrap_or(Y::Null));
    }
    if cfg.scan_enable_ticket_words != defaults.scan_enable_ticket_words {
        scan.insert(Y::String("enable_ticket_words".into()), Y::Bool(cfg.scan_enable_ticket_words));
    }
    if cfg.scan_enable_mentions != defaults.scan_enable_mentions {
        scan.insert(Y::String("enable_mentions".into()), Y::Bool(cfg.scan_enable_mentions));
    }
    // include scan.strip_attributes only if false to avoid redundant true defaults
    if !cfg.scan_strip_attributes {
        scan.insert(Y::String("strip_attributes".into()), Y::Bool(cfg.scan_strip_attributes));
    }
    if !scan.is_empty() {
        root.insert(Y::String("scan".into()), Y::Mapping(scan));
    }

    // attachments
    if cfg.attachments_dir != defaults.attachments_dir || cfg.attachments_max_upload_mb != defaults.attachments_max_upload_mb {
        let mut attachments = serde_yaml_ng::Mapping::new();
        if cfg.attachments_dir != defaults.attachments_dir {
            attachments.insert(Y::String("dir".into()), Y::String(cfg.attachments_dir.clone()));
        }
        if cfg.attachments_max_upload_mb != defaults.attachments_max_upload_mb {
            attachments.insert(Y::String("max_upload_mb".into()), Y::Number(cfg.attachments_max_upload_mb.into()));
        }
        if !attachments.is_empty() {
            root.insert(Y::String("attachments".into()), Y::Mapping(attachments));
        }
    }

    // sync reports
    let mut sync = serde_yaml_ng::Mapping::new();
    if cfg.sync_reports_dir != defaults.sync_reports_dir {
        sync.insert(Y::String("reports_dir".into()), Y::String(cfg.sync_reports_dir.clone()));
    }
    if cfg.sync_write_reports != defaults.sync_write_reports {
        sync.insert(Y::String("write_reports".into()), Y::Bool(cfg.sync_write_reports));
    }
    if !sync.is_empty() {
        root.insert(Y::String("sync".into()), Y::Mapping(sync));
    }

    // agent
    let mut agent = serde_yaml_ng::Mapping::new();
    if cfg.agent_context_extension != defaults.agent_context_extension {
        agent.insert(Y::String("context_extension".into()), Y::String(cfg.agent_context_extension.clone()));
    }
    if let Some(dir) = &cfg.agent_logs_dir {
        agent.insert(Y::String("logs_dir".into()), Y::String(dir.clone()));
    }
    if cfg.agent_context_enabled != defaults.agent_context_enabled {
        agent.insert(Y::String("context_enabled".into()), Y::Bool(cfg.agent_context_enabled));
    }
    if let Some(instructions) = &cfg.agent_instructions {
        agent.insert(Y::String("instructions".into()), serde_yaml_ng::to_value(instructions).unwrap_or(Y::Null));
    }
    if cfg.agent_worktree != defaults.agent_worktree {
        agent.insert(Y::String("worktree".into()), serde_yaml_ng::to_value(&cfg.agent_worktree).unwrap_or(Y::Null));
    }
    if let Some(merge) = &cfg.agent_merge {
        agent.insert(Y::String("merge".into()), serde_yaml_ng::to_value(merge).unwrap_or(Y::Null));
    }
    if cfg.agent_memory_gate != defaults.agent_memory_gate {
        agent.insert(Y::String("memory_gate".into()), serde_yaml_ng::to_value(&cfg.agent_memory_gate).unwrap_or(Y::Null));
    }
    if cfg.agent_disk_gate != defaults.agent_disk_gate {
        agent.insert(Y::String("disk_gate".into()), serde_yaml_ng::to_value(&cfg.agent_disk_gate).unwrap_or(Y::Null));
    }
    if cfg.agent_stall != defaults.agent_stall {
        agent.insert(Y::String("stall".into()), serde_yaml_ng::to_value(&cfg.agent_stall).unwrap_or(Y::Null));
    }
    if cfg.agent_provider_gate != defaults.agent_provider_gate {
        agent.insert(Y::String("provider_gate".into()), serde_yaml_ng::to_value(&cfg.agent_provider_gate).unwrap_or(Y::Null));
    }
    if cfg.agent_provider_health != defaults.agent_provider_health {
        agent.insert(Y::String("provider_health".into()), serde_yaml_ng::to_value(&cfg.agent_provider_health).unwrap_or(Y::Null));
    }
    if cfg.agent_anomaly != defaults.agent_anomaly {
        agent.insert(Y::String("anomaly".into()), serde_yaml_ng::to_value(&cfg.agent_anomaly).unwrap_or(Y::Null));
    }
    if !cfg.agent_planner.is_empty() {
        agent.insert(Y::String("planner".into()), serde_yaml_ng::to_value(&cfg.agent_planner).unwrap_or(Y::Null));
    }
    if cfg.agent_job_history != defaults.agent_job_history {
        agent.insert(Y::String("job_history".into()), serde_yaml_ng::to_value(&cfg.agent_job_history).unwrap_or(Y::Null));
    }
    if !cfg.agent_model_prices.is_empty() {
        agent.insert(Y::String("model_prices".into()), serde_yaml_ng::to_value(&cfg.agent_model_prices).unwrap_or(Y::Null));
    }
    if !cfg.agent_providers.is_empty() {
        agent.insert(Y::String("providers".into()), serde_yaml_ng::to_value(&cfg.agent_providers).unwrap_or(Y::Null));
    }
    if !cfg.agent_models.is_empty() {
        agent.insert(Y::String("models".into()), serde_yaml_ng::to_value(&cfg.agent_models).unwrap_or(Y::Null));
    }
    if !cfg.agent_hosts.is_empty() {
        agent.insert(Y::String("hosts".into()), serde_yaml_ng::to_value(&cfg.agent_hosts).unwrap_or(Y::Null));
    }
    if !agent.is_empty() {
        root.insert(Y::String("agent".into()), Y::Mapping(agent));
    }
    if !cfg.agents.is_empty() {
        root.insert(Y::String("agents".into()), serde_yaml_ng::to_value(&cfg.agents).unwrap_or(Y::Null));
    }

    // sprints
    let mut sprints = serde_yaml_ng::Mapping::new();
    let mut sprint_defaults = serde_yaml_ng::Mapping::new();
    if let Some(points) = cfg.sprints.defaults.capacity_points {
        sprint_defaults.insert(Y::String("capacity_points".into()), Y::Number(points.into()));
    }
    if let Some(hours) = cfg.sprints.defaults.capacity_hours {
        sprint_defaults.insert(Y::String("capacity_hours".into()), Y::Number(hours.into()));
    }
    if let Some(length) = &cfg.sprints.defaults.length {
        sprint_defaults.insert(Y::String("length".into()), Y::String(length.clone()));
    }
    if let Some(overdue) = &cfg.sprints.defaults.overdue_after {
        sprint_defaults.insert(Y::String("overdue_after".into()), Y::String(overdue.clone()));
    }
    if !sprint_defaults.is_empty() {
        sprints.insert(Y::String("defaults".into()), Y::Mapping(sprint_defaults));
    }

    if cfg.sprints.notifications.enabled != defaults.sprints.notifications.enabled {
        let mut notifications = serde_yaml_ng::Mapping::new();
        notifications.insert(Y::String("enabled".into()), Y::Bool(cfg.sprints.notifications.enabled));
        sprints.insert(Y::String("notifications".into()), Y::Mapping(notifications));
    }

    if !sprints.is_empty() {
        root.insert(Y::String("sprints".into()), Y::Mapping(sprints));
    }

    // auto
    let mut auto = serde_yaml_ng::Mapping::new();
    if cfg.auto_identity != defaults.auto_identity {
        auto.insert(Y::String("identity".into()), Y::Bool(cfg.auto_identity));
    }
    if cfg.auto_identity_git != defaults.auto_identity_git {
        auto.insert(Y::String("identity_git".into()), Y::Bool(cfg.auto_identity_git));
    }
    if cfg.auto_set_reporter != defaults.auto_set_reporter {
        auto.insert(Y::String("set_reporter".into()), Y::Bool(cfg.auto_set_reporter));
    }
    if cfg.auto_reciprocal_relationships != defaults.auto_reciprocal_relationships {
        auto.insert(Y::String("reciprocal_relationships".into()), Y::Bool(cfg.auto_reciprocal_relationships));
    }
    if cfg.auto_link_mentions != defaults.auto_link_mentions {
        auto.insert(Y::String("link_mentions".into()), Y::Bool(cfg.auto_link_mentions));
    }
    if cfg.auto_assign_on_status != defaults.auto_assign_on_status {
        auto.insert(Y::String("assign_on_status".into()), Y::Bool(cfg.auto_assign_on_status));
    }
    if cfg.auto_populate_members != defaults.auto_populate_members {
        auto.insert(Y::String("populate_members".into()), Y::Bool(cfg.auto_populate_members));
    }
    if cfg.auto_codeowners_assign != defaults.auto_codeowners_assign {
        auto.insert(Y::String("codeowners_assign".into()), Y::Bool(cfg.auto_codeowners_assign));
    }
    if cfg.auto_tags_from_path != defaults.auto_tags_from_path {
        auto.insert(Y::String("tags_from_path".into()), Y::Bool(cfg.auto_tags_from_path));
    }
    if cfg.auto_branch_infer_type != defaults.auto_branch_infer_type {
        auto.insert(Y::String("branch_infer_type".into()), Y::Bool(cfg.auto_branch_infer_type));
    }
    if cfg.auto_branch_infer_status != defaults.auto_branch_infer_status {
        auto.insert(Y::String("branch_infer_status".into()), Y::Bool(cfg.auto_branch_infer_status));
    }
    if cfg.auto_branch_infer_priority != defaults.auto_branch_infer_priority {
        auto.insert(Y::String("branch_infer_priority".into()), Y::Bool(cfg.auto_branch_infer_priority));
    }
    if !auto.is_empty() {
        root.insert(Y::String("auto".into()), Y::Mapping(auto));
    }

    // branch alias maps (canonical)
    if !cfg.branch_type_aliases.is_empty() || !cfg.branch_status_aliases.is_empty() || !cfg.branch_priority_aliases.is_empty() {
        let mut branch = serde_yaml_ng::Mapping::new();
        if !cfg.branch_type_aliases.is_empty() {
            branch.insert(Y::String("type_aliases".into()), serde_yaml_ng::to_value(&cfg.branch_type_aliases).unwrap_or(Y::Null));
        }
        if !cfg.branch_status_aliases.is_empty() {
            branch.insert(Y::String("status_aliases".into()), serde_yaml_ng::to_value(&cfg.branch_status_aliases).unwrap_or(Y::Null));
        }
        if !cfg.branch_priority_aliases.is_empty() {
            branch.insert(Y::String("priority_aliases".into()), serde_yaml_ng::to_value(&cfg.branch_priority_aliases).unwrap_or(Y::Null));
        }
        root.insert(Y::String("branch".into()), Y::Mapping(branch));
    }

    if !cfg.remotes.is_empty() {
        root.insert(Y::String("remotes".into()), serde_yaml_ng::to_value(&cfg.remotes).unwrap_or(Y::Null));
    }
    if !cfg.auth_profiles.is_empty() {
        root.insert(Y::String("auth_profiles".into()), serde_yaml_ng::to_value(&cfg.auth_profiles).unwrap_or(Y::Null));
    }

    if root.is_empty() {
        return "# Global configuration uses built-in defaults.\n# See docs/help/config.md for available settings.\n".to_string();
    }

    serde_yaml_ng::to_string(&Y::Mapping(root)).unwrap_or_default()
}

/// Render `cfg` over the project config file the user wrote: only the keys
/// whose value changed are rewritten, so comments, key order, spelling and the
/// formatting of other keys stay (DEV-407, DEV-811). Falls back to canonical
/// YAML when there is no file, or the file can't be patched into exactly `cfg`.
pub fn to_project_yaml_preserving(project_prefix: &str, existing: Option<&str>, cfg: &ProjectConfig) -> String {
    let canonical = to_canonical_project_yaml(cfg);
    existing
        .and_then(|existing| {
            let current = parse_project_from_yaml_str(project_prefix, existing).ok()?;
            crate::config::yaml_patch::patch(existing, &to_canonical_project_yaml(&current), &canonical, |text| {
                parse_project_from_yaml_str(project_prefix, text).is_ok_and(|patched| to_canonical_project_yaml(&patched) == canonical)
            })
        })
        .unwrap_or(canonical)
}

/// The global counterpart of [`to_project_yaml_preserving`]; the patched file
/// must also pin `server.port` exactly when `options` asks for it.
pub fn to_global_yaml_preserving(existing: Option<&str>, cfg: &GlobalConfig, options: GlobalYamlOptions) -> String {
    let canonical = to_canonical_global_yaml_with(cfg, options);
    existing
        .and_then(|existing| {
            let current = parse_global_from_yaml_str(existing).ok()?;
            let current_options = GlobalYamlOptions { explicit_server_port: crate::config::persistence::config_sets_server_port(existing) };
            crate::config::yaml_patch::patch(existing, &to_canonical_global_yaml_with(&current, current_options), &canonical, |text| {
                crate::config::persistence::config_sets_server_port(text) == options.explicit_server_port
                    && parse_global_from_yaml_str(text).is_ok_and(|patched| to_canonical_global_yaml_with(&patched, options) == canonical)
            })
        })
        .unwrap_or(canonical)
}

/// Render ProjectConfig into canonical nested YAML form
pub fn to_canonical_project_yaml(cfg: &ProjectConfig) -> String {
    use serde_yaml_ng::Value as Y;
    let mut root = serde_yaml_ng::Mapping::new();
    if let Some(reviewers) = &cfg.review_reviewers {
        let mut review = serde_yaml_ng::Mapping::new();
        review.insert(Y::String("reviewers".into()), serde_yaml_ng::to_value(reviewers).unwrap_or(Y::Null));
        root.insert(Y::String("review".into()), Y::Mapping(review));
    }

    // project
    if !cfg.project_name.trim().is_empty() {
        let mut project = serde_yaml_ng::Mapping::new();
        project.insert(Y::String("name".into()), Y::String(cfg.project_name.clone()));
        root.insert(Y::String("project".into()), Y::Mapping(project));
    }

    // default
    let mut default = serde_yaml_ng::Mapping::new();
    if let Some(v) = &cfg.default_assignee {
        default.insert(Y::String("assignee".into()), Y::String(v.clone()));
    }
    if let Some(v) = &cfg.default_reporter {
        default.insert(Y::String("reporter".into()), Y::String(v.clone()));
    }
    if let Some(strict) = cfg.strict_members {
        default.insert(Y::String("strict_members".into()), Y::Bool(strict));
    }
    if let Some(tags) = &cfg.default_tags {
        default.insert(Y::String("tags".into()), serde_yaml_ng::to_value(tags).unwrap_or(Y::Null));
    }
    if let Some(v) = &cfg.default_priority {
        default.insert(Y::String("priority".into()), serde_yaml_ng::to_value(v).unwrap_or(Y::Null));
    }
    if let Some(v) = &cfg.default_status {
        default.insert(Y::String("status".into()), serde_yaml_ng::to_value(v).unwrap_or(Y::Null));
    }
    if !default.is_empty() {
        root.insert(Y::String("default".into()), Y::Mapping(default));
    }

    if let Some(members) = &cfg.members {
        root.insert(Y::String("members".into()), serde_yaml_ng::to_value(members).unwrap_or(Y::Null));
    }

    let mut auto = serde_yaml_ng::Mapping::new();
    if let Some(v) = cfg.auto_populate_members {
        auto.insert(Y::String("populate_members".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_set_reporter {
        auto.insert(Y::String("set_reporter".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_reciprocal_relationships {
        auto.insert(Y::String("reciprocal_relationships".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_link_mentions {
        auto.insert(Y::String("link_mentions".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_assign_on_status {
        auto.insert(Y::String("assign_on_status".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_codeowners_assign {
        auto.insert(Y::String("codeowners_assign".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_tags_from_path {
        auto.insert(Y::String("tags_from_path".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_branch_infer_type {
        auto.insert(Y::String("branch_infer_type".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_branch_infer_status {
        auto.insert(Y::String("branch_infer_status".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_branch_infer_priority {
        auto.insert(Y::String("branch_infer_priority".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_identity {
        auto.insert(Y::String("identity".into()), Y::Bool(v));
    }
    if let Some(v) = cfg.auto_identity_git {
        auto.insert(Y::String("identity_git".into()), Y::Bool(v));
    }
    if !auto.is_empty() {
        root.insert(Y::String("auto".into()), Y::Mapping(auto));
    }

    // issue
    let mut issue = serde_yaml_ng::Mapping::new();
    if let Some(v) = &cfg.issue_states {
        let vals: Vec<Y> = v.values.iter().map(|s| Y::String(s.as_str().to_string())).collect();
        issue.insert(Y::String("states".into()), Y::Sequence(vals));
    }
    if let Some(v) = &cfg.issue_done_states {
        let vals: Vec<Y> = v.values.iter().map(|s| Y::String(s.as_str().to_string())).collect();
        issue.insert(Y::String("done_states".into()), Y::Sequence(vals));
    }
    if let Some(v) = &cfg.issue_types {
        let vals: Vec<Y> = v.values.iter().map(|t| Y::String(t.as_str().to_string())).collect();
        issue.insert(Y::String("types".into()), Y::Sequence(vals));
    }
    if let Some(v) = &cfg.issue_priorities {
        issue.insert(Y::String("priorities".into()), serde_yaml_ng::to_value(&v.values).unwrap_or(Y::Null));
    }
    if !issue.is_empty() {
        root.insert(Y::String("issue".into()), Y::Mapping(issue));
    }

    // tags under issue.* in canonical project YAML. Tag properties sit in
    // the list as objects; a project that inherits the list keeps them in
    // issue.tag_properties instead (DEV-20).
    let empty_properties = std::collections::BTreeMap::new();
    let properties = cfg.tag_properties.as_ref().unwrap_or(&empty_properties);
    let mut tag_entries = serde_yaml_ng::Mapping::new();
    if let Some(v) = &cfg.tags {
        let (tags, leftover) = tags_with_properties(&v.values, properties);
        tag_entries.insert(Y::String("tags".into()), tags);
        if !leftover.is_empty() {
            tag_entries.insert(Y::String("tag_properties".into()), Y::Mapping(leftover));
        }
    } else if !properties.is_empty() {
        tag_entries.insert(Y::String("tag_properties".into()), serde_yaml_ng::to_value(properties).unwrap_or(Y::Null));
    }
    if !tag_entries.is_empty() {
        if let Some(issue_map) = root.get_mut(Y::String("issue".into())).and_then(|v| v.as_mapping_mut()) {
            issue_map.extend(tag_entries);
        } else {
            root.insert(Y::String("issue".into()), Y::Mapping(tag_entries));
        }
    }

    // Field properties sit in the list as objects; a project that inherits
    // the list keeps them in custom.field_properties instead (DEV-373).
    let empty_field_properties = std::collections::BTreeMap::new();
    let field_properties = cfg.custom_field_properties.as_ref().unwrap_or(&empty_field_properties);
    let mut custom = serde_yaml_ng::Mapping::new();
    if let Some(fields) = &cfg.custom_fields {
        let (fields, leftover) = fields_with_properties(&fields.values, field_properties);
        custom.insert(Y::String("fields".into()), fields);
        if !leftover.is_empty() {
            custom.insert(Y::String("field_properties".into()), Y::Mapping(leftover));
        }
    } else if !field_properties.is_empty() {
        custom.insert(Y::String("field_properties".into()), serde_yaml_ng::to_value(field_properties).unwrap_or(Y::Null));
    }
    if !custom.is_empty() {
        root.insert(Y::String("custom".into()), Y::Mapping(custom));
    }
    if let Some(from) = cfg.ui_custom_fields_from {
        let mut ui = serde_yaml_ng::Mapping::new();
        ui.insert(Y::String("custom_fields_from".into()), Y::String(from.as_str().into()));
        root.insert(Y::String("ui".into()), Y::Mapping(ui));
    }

    // scan
    let mut scan = serde_yaml_ng::Mapping::new();
    if let Some(v) = &cfg.scan_signal_words {
        scan.insert(Y::String("signal_words".into()), serde_yaml_ng::to_value(v).unwrap_or(Y::Null));
    }
    if let Some(patterns) = &cfg.scan_ticket_patterns {
        scan.insert(Y::String("ticket_patterns".into()), serde_yaml_ng::to_value(patterns).unwrap_or(Y::Null));
    }
    if let Some(enabled) = cfg.scan_enable_ticket_words {
        scan.insert(Y::String("enable_ticket_words".into()), Y::Bool(enabled));
    }
    if let Some(enabled) = cfg.scan_enable_mentions {
        scan.insert(Y::String("enable_mentions".into()), Y::Bool(enabled));
    }
    if let Some(b) = &cfg.scan_strip_attributes {
        scan.insert(Y::String("strip_attributes".into()), Y::Bool(*b));
    }
    if !scan.is_empty() {
        root.insert(Y::String("scan".into()), Y::Mapping(scan));
    }

    // attachments
    let has_attachments = cfg.attachments_dir.is_some() || cfg.attachments_max_upload_mb.is_some();
    if has_attachments {
        let mut attachments = serde_yaml_ng::Mapping::new();
        if let Some(dir) = &cfg.attachments_dir {
            attachments.insert(Y::String("dir".into()), Y::String(dir.clone()));
        }
        if let Some(max_mb) = cfg.attachments_max_upload_mb {
            attachments.insert(Y::String("max_upload_mb".into()), Y::Number(max_mb.into()));
        }
        if !attachments.is_empty() {
            root.insert(Y::String("attachments".into()), Y::Mapping(attachments));
        }
    }

    // sync reports
    let has_sync_reports = cfg.sync_reports_dir.is_some() || cfg.sync_write_reports.is_some();
    if has_sync_reports {
        let mut sync = serde_yaml_ng::Mapping::new();
        if let Some(dir) = &cfg.sync_reports_dir {
            sync.insert(Y::String("reports_dir".into()), Y::String(dir.clone()));
        }
        if let Some(enabled) = cfg.sync_write_reports {
            sync.insert(Y::String("write_reports".into()), Y::Bool(enabled));
        }
        if !sync.is_empty() {
            root.insert(Y::String("sync".into()), Y::Mapping(sync));
        }
    }

    // agent
    for (key, value) in [("context_extension", &cfg.agent_context_extension), ("logs_dir", &cfg.agent_logs_dir)] {
        if let Some(value) = value {
            let entry = root.entry(Y::String("agent".into())).or_insert_with(|| Y::Mapping(serde_yaml_ng::Mapping::new()));
            if let Y::Mapping(map) = entry {
                map.insert(Y::String(key.into()), Y::String(value.clone()));
            }
        }
    }
    if let Some(enabled) = cfg.agent_context_enabled {
        let entry = root.entry(Y::String("agent".into())).or_insert_with(|| Y::Mapping(serde_yaml_ng::Mapping::new()));
        if let Y::Mapping(map) = entry {
            map.insert(Y::String("context_enabled".into()), Y::Bool(enabled));
        }
    }
    if let Some(instructions) = &cfg.agent_instructions {
        let entry = root.entry(Y::String("agent".into())).or_insert_with(|| Y::Mapping(serde_yaml_ng::Mapping::new()));
        if let Y::Mapping(map) = entry {
            map.insert(Y::String("instructions".into()), serde_yaml_ng::to_value(instructions).unwrap_or(Y::Null));
        }
    }
    if let Some(worktree) = &cfg.agent_worktree {
        let entry = root.entry(Y::String("agent".into())).or_insert_with(|| Y::Mapping(serde_yaml_ng::Mapping::new()));
        if let Y::Mapping(map) = entry {
            map.insert(Y::String("worktree".into()), serde_yaml_ng::to_value(worktree).unwrap_or(Y::Null));
        }
    }
    if let Some(merge) = &cfg.agent_merge {
        let entry = root.entry(Y::String("agent".into())).or_insert_with(|| Y::Mapping(serde_yaml_ng::Mapping::new()));
        if let Y::Mapping(map) = entry {
            map.insert(Y::String("merge".into()), serde_yaml_ng::to_value(merge).unwrap_or(Y::Null));
        }
    }
    if let Some(profiles) = &cfg.agents {
        root.insert(Y::String("agents".into()), serde_yaml_ng::to_value(profiles).unwrap_or(Y::Null));
    }

    // branch alias maps in project canonical YAML
    let has_branch = cfg.branch_type_aliases.is_some() || cfg.branch_status_aliases.is_some() || cfg.branch_priority_aliases.is_some();
    if has_branch {
        let mut branch = serde_yaml_ng::Mapping::new();
        if let Some(m) = &cfg.branch_type_aliases {
            branch.insert(Y::String("type_aliases".into()), serde_yaml_ng::to_value(m).unwrap_or(Y::Null));
        }
        if let Some(m) = &cfg.branch_status_aliases {
            branch.insert(Y::String("status_aliases".into()), serde_yaml_ng::to_value(m).unwrap_or(Y::Null));
        }
        if let Some(m) = &cfg.branch_priority_aliases {
            branch.insert(Y::String("priority_aliases".into()), serde_yaml_ng::to_value(m).unwrap_or(Y::Null));
        }
        root.insert(Y::String("branch".into()), Y::Mapping(branch));
    }

    if !cfg.remotes.is_empty() {
        root.insert(Y::String("remotes".into()), serde_yaml_ng::to_value(&cfg.remotes).unwrap_or(Y::Null));
    }
    if !cfg.auth_profiles.is_empty() {
        root.insert(Y::String("auth_profiles".into()), serde_yaml_ng::to_value(&cfg.auth_profiles).unwrap_or(Y::Null));
    }

    serde_yaml_ng::to_string(&Y::Mapping(root)).unwrap_or_default()
}

#[cfg(test)]
mod invalid_field_tests {
    use super::parse_global_from_yaml_str;

    /// DEV-883: the parse error names the profile and key of a bad agent value, not its value.
    #[test]
    fn names_the_agent_profile_and_key() {
        let err = parse_global_from_yaml_str("agents:\n  good: claude\n  bad:\n    runner: claude\n    stall_timeout_seconds: notanumber\n").unwrap_err();
        assert_eq!(err.to_string(), "Parse Error: Invalid type for config field 'agents.bad.stall_timeout_seconds'");
        assert!(!err.to_string().contains("notanumber"));
    }

    /// DEV-1085: `usage_fallback` is one entry or an ordered list; an entry
    /// names a headless profile's runner as `runner` too.
    #[test]
    fn usage_fallback_is_one_entry_or_a_list() {
        let yaml = "agents:\n  one:\n    runner: t3\n    usage_fallback:\n      provider: codex\n      model: gpt\n  list:\n    runner: claude\n    usage_fallback:\n      - runner: antigravity\n        model: gemini-4-neon\n      - provider: codex\n        model: gpt\n";
        let config = parse_global_from_yaml_str(yaml).expect("parses");
        let entries = |name: &str| {
            config.agents[name].to_detail().usage_fallback.expect("a fallback").entries().iter().map(|entry| entry.provider.clone()).collect::<Vec<_>>()
        };
        assert_eq!(entries("one"), ["codex"]);
        assert_eq!(entries("list"), ["antigravity", "codex"]);
        let written = serde_yaml_ng::to_string(&config.agents["one"]).unwrap();
        assert!(written.contains("usage_fallback:\n  provider: codex"), "the one-entry form is written back as it was: {written}");
    }
}

#[cfg(test)]
mod agent_hosts_tests {
    use super::parse_global_from_yaml_str;
    use crate::config::types::{HostHours, validate_agent_hosts};

    const HOSTS: &str = "agent:\n  hosts:\n    dyson:\n      ssh: dyson\n      t3_environment: dyson\n      max_jobs: 2\n      hours: \"09:00-21:00\"\n      timezone: America/Los_Angeles\n      wake: wake-dyson\n";

    fn check(yaml: &str) -> Result<(), String> {
        let config = parse_global_from_yaml_str(yaml).map_err(|err| err.to_string())?;
        validate_agent_hosts(&config.agent_hosts, &profiles(&config))
    }

    fn profiles(config: &crate::config::types::GlobalConfig) -> indexmap::IndexMap<String, crate::config::types::AgentProfileDetail> {
        config.agents.iter().map(|(name, profile)| (name.clone(), profile.to_detail())).collect()
    }

    /// DEV-901: `agent.hosts` and a t3 profile's `host` load.
    #[test]
    fn a_host_and_a_t3_profile_on_it_load() {
        let config = parse_global_from_yaml_str(&format!("{HOSTS}agents:\n  fix:\n    runner: t3\n    host: dyson\n")).expect("parses");
        let dyson = &config.agent_hosts["dyson"];
        assert_eq!((dyson.ssh.as_str(), dyson.max_jobs, dyson.wake.as_deref()), ("dyson", 2, Some("wake-dyson")));
        assert_eq!(dyson.host_hours(), Ok(Some(HostHours { start: 540, end: 1260 })));
        assert_eq!(profiles(&config)["fix"].host.as_deref(), Some("dyson"));
        assert_eq!(validate_agent_hosts(&config.agent_hosts, &profiles(&config)), Ok(()));
        let one = parse_global_from_yaml_str("agent:\n  hosts:\n    dyson:\n      ssh: dyson\n      t3_environment: dyson\n").expect("parses");
        assert_eq!(one.agent_hosts["dyson"].max_jobs, 1);
    }

    #[test]
    fn an_unknown_host_or_one_on_a_command_or_merge_profile_is_refused() {
        for runner in ["claude", "codex"] {
            assert_eq!(check(&format!("{HOSTS}agents:\n  review:\n    runner: {runner}\n    host: dyson\n")), Ok(()), "DEV-911: {runner} runs there");
        }
        assert_eq!(check(&format!("{HOSTS}agents:\n  fix:\n    runner: t3\n    host: nyx\n")), Err("agents.fix.host: 'nyx' is not in agent.hosts".to_string()));
        assert_eq!(
            check(&format!("{HOSTS}agents:\n  build:\n    runner: command\n    command: make\n    host: dyson\n")),
            Err("agents.build.host: only t3, claude and codex profiles run on a host, this one runs command".to_string())
        );
        assert_eq!(
            check(&format!("{HOSTS}agents:\n  ask:\n    runner: copilot\n    host: dyson\n")),
            Err("agents.ask.host: only t3, claude and codex profiles run on a host, this one runs copilot".to_string())
        );
        assert_eq!(
            check(&format!("{HOSTS}agents:\n  merge:\n    runner: t3\n    host: dyson\n")),
            Err("agents.merge.host: a merge job runs on the Mac".to_string())
        );
    }

    /// DEV-977: a host's `repos` names resolve to the home config's paths;
    /// a name it doesn't list is refused, a path loads.
    #[test]
    fn host_repos_resolve_by_name_and_unknown_names_are_refused() {
        let yaml = format!("{HOSTS}      repos: [lotar, ~/Development/gairola]\nrepos:\n  lotar: ~/Development/@localtaskrepo/lotar\n");
        let mut config = parse_global_from_yaml_str(&yaml).expect("parses");
        crate::config::types::resolve_host_repos(&mut config);
        assert_eq!(config.agent_hosts["dyson"].repos, vec!["~/Development/@localtaskrepo/lotar", "~/Development/gairola"]);
        assert_eq!(validate_agent_hosts(&config.agent_hosts, &profiles(&config)), Ok(()));
        let mut unknown = parse_global_from_yaml_str(&yaml.replace("[lotar,", "[local,")).expect("parses");
        crate::config::types::resolve_host_repos(&mut unknown);
        assert_eq!(validate_agent_hosts(&unknown.agent_hosts, &profiles(&unknown)), Err("agent.hosts.dyson: repos: 'local' is not in repos".to_string()));
    }

    #[test]
    fn bad_hours_or_timezone_are_refused() {
        assert_eq!(check(&HOSTS.replace("09:00-21:00", "9-21")), Err("agent.hosts.dyson: hours '9-21' is not HH:MM-HH:MM".to_string()));
        assert_eq!(
            check(&HOSTS.replace("America/Los_Angeles", "Mars/Olympus")),
            Err("agent.hosts.dyson: timezone 'Mars/Olympus' is not a known time zone".to_string())
        );
    }
}

#[cfg(test)]
mod profile_inheritance_tests {
    use super::parse_global_from_yaml_str;
    use crate::config::types::{ResolvedConfig, validate_agent_profile_inheritance};

    fn resolved(yaml: &str) -> ResolvedConfig {
        ResolvedConfig::from_global(parse_global_from_yaml_str(yaml).expect("parses"))
    }

    /// DEV-1369: a chain resolves; each key a child writes wins whole, the rest
    /// comes from the parent; abstract profiles aren't assignable.
    #[test]
    fn extends_resolves_a_chain_and_leaves_abstract_profiles_out() {
        let config = resolved(concat!(
            "agents:\n",
            "  headless:\n    abstract: true\n    runner: claude\n    effort: medium\n    stall_timeout_seconds: 3900\n    env: { A: '1', B: '2' }\n",
            "  review:\n    extends: headless\n    model: opus\n",
            "  review-light:\n    extends: review\n    model: sonnet\n    env: { C: '3' }\n",
        ));
        assert!(!config.agent_profiles.contains_key("headless"), "abstract: not assignable");
        assert!(config.agent_profiles_written["headless"].is_abstract);
        let light = &config.agent_profiles["review-light"];
        assert_eq!(light.runner, "claude", "from the grandparent");
        assert_eq!(light.model.as_deref(), Some("sonnet"), "the child's own key wins");
        assert_eq!(light.effort.as_deref(), Some("medium"));
        assert_eq!(light.stall_timeout_seconds, Some(3900));
        assert_eq!(light.env.keys().collect::<Vec<_>>(), ["C"], "a written map replaces the parent's whole");
        assert_eq!(light.extends, None);
        assert!(!light.is_abstract, "abstract is not inherited");
        assert_eq!(config.agent_profiles["review"].model.as_deref(), Some("opus"));
        assert_eq!(validate_agent_profile_inheritance(&config.agent_profiles_written), Ok(()));
    }

    #[test]
    fn a_config_without_extends_resolves_as_written() {
        let config = resolved("agents:\n  fix: claude\n  review:\n    runner: codex\n    model: gpt\n");
        assert_eq!(config.agent_profiles, config.agent_profiles_written);
    }

    #[test]
    fn a_cycle_an_unknown_parent_or_no_runner_fails() {
        let check = |yaml: &str| validate_agent_profile_inheritance(&resolved(yaml).agent_profiles_written);
        assert_eq!(check("agents:\n  a:\n    extends: b\n  b:\n    extends: a\n"), Err("agents.a.extends: a cycle: a -> b -> a".to_string()));
        assert_eq!(check("agents:\n  a:\n    runner: claude\n    extends: a\n"), Err("agents.a.extends: a cycle: a -> a".to_string()));
        assert_eq!(check("agents:\n  a:\n    extends: nope\n"), Err("agents.a.extends: 'nope' is not an agent profile".to_string()));
        assert_eq!(
            check("agents:\n  base:\n    abstract: true\n    effort: low\n  a:\n    extends: base\n"),
            Err("agents.a: no runner, written or from extends".to_string())
        );
    }

    /// A key the child writes at its default (`false`, `[]`, `{}`) still
    /// replaces the parent's, and is written back.
    #[test]
    fn a_child_value_at_its_default_still_wins_and_is_written_back() {
        let yaml = concat!(
            "agents:\n",
            "  base:\n    abstract: true\n    runner: claude\n    light: true\n    args: [--x]\n    env: { A: '1' }\n    options: { fast: true }\n",
            "  fix:\n    extends: base\n    abstract: false\n    light: false\n    args: []\n    env: {}\n    options: {}\n",
        );
        let fix = &resolved(yaml).agent_profiles["fix"];
        assert!(!fix.light);
        assert!(fix.args.is_empty() && fix.env.is_empty() && fix.options.is_empty(), "{fix:?}");
        let written = serde_yaml_ng::to_string(&parse_global_from_yaml_str(yaml).unwrap().agents["fix"]).unwrap();
        assert_eq!(written, "extends: base\nabstract: false\nlight: false\nargs: []\nenv: {}\noptions: {}\n");
    }

    /// `config set` writes the profile back as written, not resolved.
    #[test]
    fn extends_is_written_back_as_written() {
        let config =
            parse_global_from_yaml_str("agents:\n  base:\n    abstract: true\n    runner: claude\n  fix:\n    extends: base\n    model: opus\n").unwrap();
        let written = serde_yaml_ng::to_string(&config.agents).unwrap();
        assert_eq!(written, "base:\n  abstract: true\n  runner: claude\nfix:\n  extends: base\n  model: opus\n");
    }
}

#[cfg(test)]
mod stall_config_tests {
    use super::{parse_global_from_yaml_str, to_canonical_global_yaml};

    /// DEV-1479: `agent.stall` reads and writes back; defaults stay unwritten.
    #[test]
    fn agent_stall_round_trips_and_defaults_stay_unwritten() {
        let config = parse_global_from_yaml_str("agent:\n  stall:\n    running: 0\n    minutes: 45\n").unwrap();
        assert_eq!((config.agent_stall.running, config.agent_stall.minutes), (0, 45));
        let written = to_canonical_global_yaml(&config);
        assert!(written.contains("stall:\n    running: 0\n    minutes: 45"), "{written}");
        let defaults = parse_global_from_yaml_str("agent:\n  stall:\n    minutes: 30\n").unwrap();
        assert_eq!(defaults.agent_stall.running, 2);
        assert!(!to_canonical_global_yaml(&defaults).contains("stall:"));
    }
}

#[cfg(test)]
mod provider_config_tests {
    use super::{parse_global_from_yaml_str, to_canonical_global_yaml};

    /// DEV-1208: `agent.providers` reads its user-named entries as they are and writes them back.
    #[test]
    fn agent_providers_round_trip() {
        let yaml = "agent:\n  providers:\n    open.code:\n      aliases: ['*opencode*']\n      account_env: OPENCODE_HOME\n      usage_groups:\n        open.code-3p: ['gpt*']\n";
        let config = parse_global_from_yaml_str(yaml).unwrap();
        let entry = &config.agent_providers["open.code"];
        assert_eq!(entry.aliases.as_deref(), Some(&["*opencode*".to_string()][..]));
        assert_eq!(entry.account_env.as_deref(), Some("OPENCODE_HOME"));
        assert!(entry.usage_groups.as_ref().unwrap().contains_key("open.code-3p"));
        let again = parse_global_from_yaml_str(&to_canonical_global_yaml(&config)).unwrap();
        assert_eq!(again.agent_providers, config.agent_providers);
    }
}
