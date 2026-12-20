//! Golden test over every config field for the three layer merges
//! (DEV-1211): `merge_global_config_with`, `overlay_global_into_resolved_with`
//! and `apply_project_config_overrides`. The expected output was recorded
//! from the hand-written merges before they moved to one field table, so a
//! change of precedence shows up as a diff here.
//!
//! Regenerate after an intended change:
//! `LOTAR_UPDATE_GOLDEN=1 cargo nextest run -p lotar-core merge_golden`.

use super::*;
use crate::config::fields::CONFIG_FIELDS;
use serde_json::{Value, json};

const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/config_merge_golden.json");

/// Flat fields that are not top-level keys of `GlobalConfig`: sub-keys of
/// `agent_worktree` and `sprints`, project-only keys, and
/// `agent_instructions_file`, which `config set` writes into `agent_instructions`.
fn is_top_level_global_key(flat: &str) -> bool {
    !(flat.starts_with("agent_worktree_") || flat.starts_with("sprints_") || matches!(flat, "project_name" | "review_reviewers" | "agent_instructions_file"))
}

/// A value of the same shape that differs from `value` in every leaf.
fn mutate(value: &Value, n: u8) -> Value {
    match value {
        Value::Bool(flag) => Value::Bool(!flag),
        Value::Number(number) => match number.as_i64() {
            Some(int) => json!(int + i64::from(n)),
            None => json!(number.as_f64().unwrap_or_default() + f64::from(n)),
        },
        Value::String(text) => Value::String(format!("{text}-{n}")),
        Value::Array(items) => {
            let mut items: Vec<Value> = items.iter().map(|item| mutate(item, n)).collect();
            items.push(json!(format!("extra-{n}")));
            Value::Array(items)
        }
        Value::Object(map) => Value::Object(map.iter().map(|(key, child)| (key.clone(), mutate(child, n))).collect()),
        Value::Null => Value::Null,
    }
}

/// Values for keys the default leaves out or whose strings are enum names.
fn hand_values(n: u8) -> serde_json::Map<String, Value> {
    let tag = |name: &str| format!("{name}{n}");
    let value = json!({
        "server_public_url": format!("https://lotar{n}.example"),
        "server_serve": [tag("repo")],
        "issue_done_states": [tag("Done")],
        "tag_properties": { tag("tag"): { "color": "#ff0000" }, "shared": { "color": format!("#00000{n}") } },
        "default_assignee": tag("assignee"),
        "default_reporter": tag("reporter"),
        "default_tags": [tag("tag")],
        "members": [tag("member")],
        "default_status": tag("Status"),
        "custom_field_properties": { tag("field"): { "type": "number" }, "shared": { "type": "text" } },
        "ui_custom_fields_from": if n % 2 == 1 { "config" } else { "scanned" },
        "scan_ticket_patterns": [tag("PAT-\\d+")],
        "branch_type_aliases": { tag("Feat"): "Feature" },
        "branch_status_aliases": { tag("Wip"): "InProgress" },
        "branch_priority_aliases": { tag("Hot"): "High" },
        "agent_logs_dir": tag("logs"),
        "agent_instructions": tag("Be brief "),
        // A profile keeps its keys' order: name order, which `json!` keeps
        // with and without serde_json's `preserve_order` (DEV-1510).
        "agents": { tag("fix"): "claude", "shared": { "model": tag("model"), "runner": "codex" } },
        "agent_merge": { "checks": [tag("npm test ")], "push": true },
        "agent_planner": { tag("claude"): { "window": "5h" }, "shared": { "window": format!("{n}h") } },
        "agent_model_prices": { tag("opus"): { "input": f64::from(n), "output": 2.0 }, "shared": { "input": 1.0, "output": f64::from(n) } },
        "agent_providers": { tag("open.code"): { "account_env": tag("HOME") }, "shared": { "account_env": tag("SHARED") } },
        "agent_models": { tag("big"): tag("model-id"), "shared": { "claude": tag("opus") } },
        "agent_hosts": { tag("host"): { "ssh": tag("ssh"), "t3_environment": tag("env") } },
        "ui_theme": tag("dark"),
        "ui_name": tag("Name"),
        "ui_logo": tag("logo.png"),
        "ui_logo_dark": tag("logo-dark.png"),
        "ui_icon": tag("icon.png"),
        "ui_theme_file": tag("theme.css"),
        "web_ui_path": tag("ui"),
        "instance": tag("instance"),
        "repos": { tag("repo"): tag("~/repo") },
        "remotes": { tag("remote"): { "provider": "github", "repo": tag("o/r") }, "shared": { "provider": "jira", "project": tag("P") } },
        "auth_profiles": { tag("auth"): { "token_env": tag("TOKEN") }, "shared": { "token_env": tag("SHARED") } },
    });
    match value {
        Value::Object(map) => map,
        _ => unreachable!("an object literal"),
    }
}

fn global_json(config: &GlobalConfig) -> serde_json::Map<String, Value> {
    match serde_json::to_value(config).expect("serializes") {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

/// A global layer in which every field differs from the built-in default.
pub(crate) fn global_layer(n: u8) -> GlobalConfig {
    let mut map: serde_json::Map<String, Value> = global_json(&GlobalConfig::default()).iter().map(|(key, value)| (key.clone(), mutate(value, n))).collect();
    map.extend(hand_values(n));
    serde_json::from_value(Value::Object(map)).expect("a valid global layer")
}

/// A project layer that sets every field it has.
pub(crate) fn project_layer(n: u8) -> ProjectConfig {
    let mut map = global_json(&global_layer(n));
    map.insert("project_name".into(), json!(format!("PRJ{n}")));
    map.insert("review_reviewers".into(), json!([format!("reviewer{n}")]));
    map.insert("sync_reports_dir".into(), json!(format!("reports{n}")));
    serde_json::from_value(Value::Object(map)).expect("a valid project layer")
}

fn all_keys() -> LayerKeys {
    LayerKeys::from_fields(CONFIG_FIELDS.iter().map(|meta| meta.flat))
}

fn resolved_json(config: &ResolvedConfig) -> Value {
    serde_json::to_value(config).expect("serializes")
}

fn scenarios() -> Value {
    let mut out = serde_json::Map::new();
    let no_keys = LayerKeys::default();
    let defaults = GlobalConfig::default;

    let mut global = |name: &str, base: GlobalConfig, layer: GlobalConfig, keys: &LayerKeys| {
        let mut base = base;
        merge_global_config_with(&mut base, layer, keys);
        out.insert(format!("merge/{name}"), serde_json::to_value(&base).expect("serializes"));
    };
    global("layer over defaults", defaults(), global_layer(1), &no_keys);
    global("layer over layer", global_layer(1), global_layer(2), &no_keys);
    global("defaults over layer", global_layer(1), defaults(), &no_keys);
    global("defaults set explicitly over layer", global_layer(1), defaults(), &all_keys());

    let mut overlay = |name: &str, base: GlobalConfig, layer: GlobalConfig, keys: &LayerKeys| {
        let mut resolved = ResolvedConfig::from_global(base);
        overlay_global_into_resolved_with(&mut resolved, layer, keys);
        out.insert(format!("overlay/{name}"), resolved_json(&resolved));
    };
    overlay("layer over defaults", defaults(), global_layer(1), &no_keys);
    overlay("layer over layer", global_layer(1), global_layer(2), &no_keys);
    overlay("defaults over layer", global_layer(1), defaults(), &no_keys);
    overlay("defaults set explicitly over layer", global_layer(1), defaults(), &all_keys());

    let mut project = |name: &str, base: GlobalConfig, layer: ProjectConfig| {
        let mut resolved = ResolvedConfig::from_global(base);
        apply_project_config_overrides(&mut resolved, layer);
        out.insert(format!("project/{name}"), resolved_json(&resolved));
    };
    project("project over defaults", defaults(), project_layer(3));
    project("project over layer", global_layer(1), project_layer(3));
    project("empty project over layer", global_layer(1), ProjectConfig::new("PRJ".into()));
    let mut blank = project_layer(3);
    blank.sync_reports_dir = Some("  ".into());
    blank.agent_context_extension = Some(String::new());
    blank.agent_logs_dir = Some(" ".into());
    blank.branch_type_aliases = Some(Default::default());
    project("blank project values over layer", global_layer(1), blank);

    Value::Object(out)
}

/// The fixtures reach every field, so the golden output covers them all.
#[test]
fn fixtures_set_every_field() {
    let defaults = global_json(&GlobalConfig::default());
    for n in [1, 2] {
        let layer = global_json(&global_layer(n));
        for meta in CONFIG_FIELDS.iter().filter(|meta| is_top_level_global_key(meta.flat)) {
            assert!(layer.contains_key(meta.flat), "global layer {n} lacks {}", meta.flat);
        }
        for (key, value) in &layer {
            assert_ne!(defaults.get(key), Some(value), "global layer {n}: {key} equals the default");
        }
    }
    let project = serde_json::to_value(project_layer(3)).expect("serializes");
    let blank = serde_json::to_value(ProjectConfig::new("PRJ".into())).expect("serializes");
    for (key, value) in project.as_object().expect("an object") {
        assert_ne!(blank.get(key), Some(value), "project layer: {key} is unset");
    }
    // Every `ProjectConfig` field: a new field there fails here until the fixture sets it.
    assert_eq!(project.as_object().expect("an object").len(), 51, "every ProjectConfig field is set");
}

/// `value` with object keys sorted at every level, so the output doesn't
/// depend on serde_json's `preserve_order` feature, which another workspace
/// crate turns on.
fn sorted_keys(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: std::collections::BTreeMap<String, Value> = map.into_iter().map(|(key, child)| (key, sorted_keys(child))).collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted_keys).collect()),
        other => other,
    }
}

#[test]
fn merges_match_the_golden_output() {
    let actual = serde_json::to_string_pretty(&sorted_keys(scenarios())).expect("serializes") + "\n";
    if std::env::var_os("LOTAR_UPDATE_GOLDEN").is_some() {
        std::fs::write(GOLDEN_PATH, &actual).expect("writes the golden file");
        return;
    }
    let expected = std::fs::read_to_string(GOLDEN_PATH).expect("the golden file exists; regenerate with LOTAR_UPDATE_GOLDEN=1");
    if actual != expected {
        let first = actual.lines().zip(expected.lines()).position(|(a, e)| a != e).unwrap_or(0);
        panic!(
            "merge output differs from {GOLDEN_PATH} at line {}:\n  actual:   {}\n  expected: {}",
            first + 1,
            actual.lines().nth(first).unwrap_or(""),
            expected.lines().nth(first).unwrap_or("")
        );
    }
}

/// A layer over the defaults comes through whole, so a field added to
/// `GlobalConfig` but left out of the merge rules fails here.
#[test]
fn every_field_of_a_layer_over_the_defaults_is_taken() {
    // Read from the folder's own config file only, never merged.
    const NOT_MERGED: &[&str] = &["server_serve", "web_ui_path", "instance", "repos"];
    let mut merged = GlobalConfig::default();
    merge_global_config_with(&mut merged, global_layer(1), &LayerKeys::default());
    let (merged, layer) = (global_json(&merged), global_json(&global_layer(1)));
    for (key, value) in &layer {
        if NOT_MERGED.contains(&key.as_str()) {
            assert_ne!(merged.get(key), Some(value), "{key} is merged now: drop it from NOT_MERGED");
        } else {
            assert_eq!(merged.get(key), Some(value), "merge_global_config_with drops {key}");
        }
    }
    let mut overlaid = ResolvedConfig::from_global(GlobalConfig::default());
    overlay_global_into_resolved_with(&mut overlaid, global_layer(1), &LayerKeys::default());
    let (overlaid, expected) = (resolved_json(&overlaid), resolved_json(&ResolvedConfig::from_global(global_layer(1))));
    for (key, value) in expected.as_object().expect("an object") {
        assert_eq!(overlaid.get(key), Some(value), "overlay_global_into_resolved_with drops {key}");
    }
}
