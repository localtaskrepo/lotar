use serde::de::DeserializeOwned;
use serde_yaml_ng::Value;

use crate::config::fields::value_at;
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
    let root = canonical_mapping(cfg, &GlobalConfig::default(), GLOBAL_LAYOUT, options.explicit_server_port);
    if root.is_empty() {
        return "# Global configuration uses built-in defaults.\n# See docs/help/config.md for available settings.\n".to_string();
    }
    serde_yaml_ng::to_string(&Value::Mapping(root)).unwrap_or_default()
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
    let root = canonical_mapping(cfg, &ProjectConfig::new(cfg.project_name.clone()), PROJECT_LAYOUT, false);
    serde_yaml_ng::to_string(&Value::Mapping(root)).unwrap_or_default()
}

/// One key of a canonical YAML layout. A layout lists the keys in the order
/// they are written (DEV-1510).
enum Key<C> {
    /// The config field at this dotted path (a [`CONFIG_FIELDS`] alias or
    /// flat name, else a path into the serialized config), written when its
    /// value differs from the default.
    ///
    /// [`CONFIG_FIELDS`]: crate::config::fields::CONFIG_FIELDS
    Field(&'static str),
    /// `server.port`, also written at its default when the caller pins it.
    Port,
    /// A text field written whenever it is not blank.
    NotBlank(&'static str),
    /// Keys written from more than one field.
    Joined(fn(&C, &mut serde_yaml_ng::Mapping)),
}

use Key::{Field, Joined, NotBlank, Port};

/// Global keys, written when they differ from the built-in default.
const GLOBAL_LAYOUT: &[Key<GlobalConfig>] = &[
    Port,
    Field("server.public_url"),
    Field("server.serve"),
    Field("web_ui_path"),
    Field("instance"),
    Field("repos"),
    Field("ui.theme"),
    Field("ui.name"),
    Field("ui.logo"),
    Field("ui.logo_dark"),
    Field("ui.icon"),
    Field("ui.theme_file"),
    Field("ui.custom_fields_from"),
    Field("default.project"),
    Field("default.assignee"),
    Field("default.reporter"),
    Field("default.strict_members"),
    Field("default.tags"),
    Field("default.priority"),
    Field("default.status"),
    Field("members"),
    Field("issue.states"),
    Field("issue.done_states"),
    Field("issue.types"),
    Field("issue.priorities"),
    Joined(global_tags),
    Joined(global_custom_fields),
    Field("scan.signal_words"),
    Field("scan.ticket_patterns"),
    Field("scan.enable_ticket_words"),
    Field("scan.enable_mentions"),
    Field("scan.strip_attributes"),
    Field("attachments.dir"),
    Field("attachments.max_upload_mb"),
    Field("sync.reports_dir"),
    Field("sync.write_reports"),
    Field("agent.context_extension"),
    Field("agent.logs_dir"),
    Field("agent.context_enabled"),
    Field("agent.instructions"),
    Field("agent.worktree"),
    Field("agent.merge"),
    Field("agent.memory_gate"),
    Field("agent.disk_gate"),
    Field("agent.stall"),
    Field("agent.provider_gate"),
    Field("agent.provider_health"),
    Field("agent.anomaly"),
    Field("agent.planner"),
    Field("agent.job_history"),
    Field("agent.model_prices"),
    Field("agent.providers"),
    Field("agent.models"),
    Field("agent.hosts"),
    Field("agents"),
    Field("sprints.defaults.capacity_points"),
    Field("sprints.defaults.capacity_hours"),
    Field("sprints.defaults.length"),
    Field("sprints.defaults.overdue_after"),
    Field("sprints.notifications.enabled"),
    Field("auto.identity"),
    Field("auto.identity_git"),
    Field("auto.set_reporter"),
    Field("auto.reciprocal_relationships"),
    Field("auto.link_mentions"),
    Field("auto.assign_on_status"),
    Field("auto.populate_members"),
    Field("auto.codeowners_assign"),
    Field("auto.tags_from_path"),
    Field("auto.branch_infer_type"),
    Field("auto.branch_infer_status"),
    Field("auto.branch_infer_priority"),
    Field("branch.type_aliases"),
    Field("branch.status_aliases"),
    Field("branch.priority_aliases"),
    Field("remotes"),
    Field("auth_profiles"),
];

/// Project keys, written when the project sets them.
const PROJECT_LAYOUT: &[Key<ProjectConfig>] = &[
    Field("review.reviewers"),
    NotBlank("project.name"),
    Field("default.assignee"),
    Field("default.reporter"),
    Field("default.strict_members"),
    Field("default.tags"),
    Field("default.priority"),
    Field("default.status"),
    Field("members"),
    Field("auto.populate_members"),
    Field("auto.set_reporter"),
    Field("auto.reciprocal_relationships"),
    Field("auto.link_mentions"),
    Field("auto.assign_on_status"),
    Field("auto.codeowners_assign"),
    Field("auto.tags_from_path"),
    Field("auto.branch_infer_type"),
    Field("auto.branch_infer_status"),
    Field("auto.branch_infer_priority"),
    Field("auto.identity"),
    Field("auto.identity_git"),
    Field("issue.states"),
    Field("issue.done_states"),
    Field("issue.types"),
    Field("issue.priorities"),
    Joined(project_tags),
    Joined(project_custom_fields),
    Field("ui.custom_fields_from"),
    Field("scan.signal_words"),
    Field("scan.ticket_patterns"),
    Field("scan.enable_ticket_words"),
    Field("scan.enable_mentions"),
    Field("scan.strip_attributes"),
    Field("attachments.dir"),
    Field("attachments.max_upload_mb"),
    Field("sync.reports_dir"),
    Field("sync.write_reports"),
    Field("agent.context_extension"),
    Field("agent.logs_dir"),
    Field("agent.context_enabled"),
    Field("agent.instructions"),
    Field("agent.worktree"),
    Field("agent.merge"),
    Field("agents"),
    Field("branch.type_aliases"),
    Field("branch.status_aliases"),
    Field("branch.priority_aliases"),
    Field("remotes"),
    Field("auth_profiles"),
];

/// The nested YAML of `cfg` laid out by `layout`, leaving out values equal to
/// those of `defaults`.
fn canonical_mapping<C: serde::Serialize>(cfg: &C, defaults: &C, layout: &[Key<C>], pin_port: bool) -> serde_yaml_ng::Mapping {
    let value = serde_yaml_ng::to_value(cfg).unwrap_or(Value::Null);
    let default_value = serde_yaml_ng::to_value(defaults).unwrap_or(Value::Null);
    let mut root = serde_yaml_ng::Mapping::new();
    for key in layout {
        let (path, write) = match key {
            Field(path) => (*path, value_at(&value, path).filter(|v| Some(*v) != value_at(&default_value, path))),
            Port => ("server.port", value_at(&value, "server.port").filter(|v| pin_port || Some(*v) != value_at(&default_value, "server.port"))),
            NotBlank(path) => (*path, value_at(&value, path).filter(|v| v.as_str().is_some_and(|text| !text.trim().is_empty()))),
            Joined(write) => {
                write(cfg, &mut root);
                continue;
            }
        };
        if let Some(write) = write {
            insert_at(&mut root, path, write.clone());
        }
    }
    root
}

/// Insert `value` at a dotted `path`, creating the mappings on the way.
fn insert_at(root: &mut serde_yaml_ng::Mapping, path: &str, value: Value) {
    let mut keys = path.split('.').peekable();
    let mut level = root;
    while let Some(key) = keys.next() {
        if keys.peek().is_none() {
            level.insert(Value::String(key.into()), value);
            return;
        }
        let entry = level.entry(Value::String(key.into())).or_insert_with(|| Value::Mapping(serde_yaml_ng::Mapping::new()));
        if !entry.is_mapping() {
            *entry = Value::Mapping(serde_yaml_ng::Mapping::new());
        }
        let Value::Mapping(next) = entry else { return };
        level = next;
    }
}

/// `list` with its `properties` folded in, plus the leftover properties at
/// `properties_path`.
fn insert_named_list(root: &mut serde_yaml_ng::Mapping, list_path: &str, properties_path: &str, (list, leftover): (Value, serde_yaml_ng::Mapping)) {
    insert_at(root, list_path, list);
    if !leftover.is_empty() {
        insert_at(root, properties_path, Value::Mapping(leftover));
    }
}

/// Global tags are written when the list changed or any tag has properties.
fn global_tags(cfg: &GlobalConfig, root: &mut serde_yaml_ng::Mapping) {
    if cfg.tags.values != GlobalConfig::default().tags.values || !cfg.tag_properties.is_empty() {
        insert_named_list(root, "issue.tags", "issue.tag_properties", tags_with_properties(&cfg.tags.values, &cfg.tag_properties));
    }
}

fn global_custom_fields(cfg: &GlobalConfig, root: &mut serde_yaml_ng::Mapping) {
    if cfg.custom_fields.values != GlobalConfig::default().custom_fields.values || !cfg.custom_field_properties.is_empty() {
        insert_named_list(root, "custom.fields", "custom.field_properties", fields_with_properties(&cfg.custom_fields.values, &cfg.custom_field_properties));
    }
}

/// Tag properties sit in the list as objects; a project that inherits the
/// list keeps them in `issue.tag_properties` instead (DEV-20).
fn project_tags(cfg: &ProjectConfig, root: &mut serde_yaml_ng::Mapping) {
    let empty = std::collections::BTreeMap::new();
    let properties = cfg.tag_properties.as_ref().unwrap_or(&empty);
    if let Some(tags) = &cfg.tags {
        insert_named_list(root, "issue.tags", "issue.tag_properties", tags_with_properties(&tags.values, properties));
    } else if !properties.is_empty() {
        insert_at(root, "issue.tag_properties", serde_yaml_ng::to_value(properties).unwrap_or(Value::Null));
    }
}

/// Field properties work like tag properties (DEV-373).
fn project_custom_fields(cfg: &ProjectConfig, root: &mut serde_yaml_ng::Mapping) {
    let empty = std::collections::BTreeMap::new();
    let properties = cfg.custom_field_properties.as_ref().unwrap_or(&empty);
    if let Some(fields) = &cfg.custom_fields {
        insert_named_list(root, "custom.fields", "custom.field_properties", fields_with_properties(&fields.values, properties));
    } else if !properties.is_empty() {
        insert_at(root, "custom.field_properties", serde_yaml_ng::to_value(properties).unwrap_or(Value::Null));
    }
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
            Err("agents.merge.host: a merge job runs on this machine".to_string())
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

#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::config::resolution::merge_golden_tests::{global_layer, project_layer};

    /// The serialized key a layout path is read from.
    fn top_key<C>(key: &Key<C>) -> Vec<String> {
        let path = match key {
            Field(path) | NotBlank(path) => *path,
            Port => "server.port",
            // Tags, custom fields and their properties.
            Joined(_) => return ["tags", "tag_properties", "custom_fields", "custom_field_properties"].map(String::from).to_vec(),
        };
        let flat = crate::config::fields::flat_for_alias(path).or_else(|| crate::config::fields::lookup(path).map(|meta| meta.flat));
        vec![flat.map_or_else(|| path.split('.').next().unwrap_or_default().to_string(), String::from)]
    }

    fn uncovered<C: serde::Serialize>(configs: &[C], layout: &[Key<C>]) -> Vec<String> {
        let covered: Vec<String> = layout.iter().flat_map(top_key).collect();
        let mut missing: Vec<String> = configs
            .iter()
            .filter_map(|cfg| match serde_yaml_ng::to_value(cfg) {
                Ok(Value::Mapping(map)) => Some(map),
                _ => None,
            })
            .flat_map(|map| map.into_iter().filter_map(|(key, _)| key.as_str().map(String::from)))
            .filter(|key| !covered.contains(key))
            .collect();
        missing.sort();
        missing.dedup();
        missing
    }

    /// DEV-1510: a config field the layout misses would be dropped on write.
    #[test]
    fn every_config_key_has_a_place_in_the_canonical_layout() {
        assert_eq!(uncovered(&[GlobalConfig::default(), global_layer(1)], GLOBAL_LAYOUT), Vec::<String>::new());
        assert_eq!(uncovered(&[project_layer(3)], PROJECT_LAYOUT), Vec::<String>::new());
    }
}
