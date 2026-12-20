//! Golden test over every settable config field for `config set` (DEV-1509):
//! [`validate_field_value`], [`apply_field_to_global_config`],
//! [`apply_field_to_project_config`] and [`clear_project_override_field`],
//! with valid and invalid values. The expected output was recorded from the
//! hand-written matches before they moved to the field table, so a changed
//! parse, error message or clear shows up as a diff here.
//!
//! Regenerate after an intended change:
//! `LOTAR_UPDATE_GOLDEN=1 cargo nextest run -p lotar-core set_golden`.

use super::*;
use crate::config::fields::settable_fields;
use serde_json::{Map, Value};

const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/config_set_golden.json");

/// Values of every kind the fields take, and the near misses around them.
const LONG: &str = "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvw";

const VALUES: &[&str] = &[
    "",
    "  ",
    "inherit",
    "true",
    " FALSE ",
    "maybe",
    "0",
    "-1",
    "-2",
    "42",
    "70000",
    "unlimited",
    "High",
    "Todo",
    " a , b ",
    "x,,y",
    "[x, y]",
    "Done, done",
    "feat=Feature; bug:Bug",
    "{ui: {color: red}}",
    "ui=#zzz",
    "{affects: {type: version}}",
    "{fix: claude}",
    "{fix: nope}",
    "{gh: {provider: github, repo: o/r}}",
    "{lotar: ~/repo}",
    "all",
    "https://lotar.example/",
    "config",
    "2w",
    "@team",
    "status",
    "../escape",
    "theme.css",
    // Over the 50- and 100-character limits.
    LONG,
];

fn json_map<T: serde::Serialize>(value: &T) -> Map<String, Value> {
    match serde_json::to_value(value).expect("serializes") {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

/// The top-level keys whose value changed, with the new value (null when gone).
fn diff(before: &Map<String, Value>, after: &Map<String, Value>) -> Value {
    let mut changed = Map::new();
    for key in before.keys().chain(after.keys()) {
        if before.get(key) != after.get(key) {
            changed.insert(key.clone(), after.get(key).cloned().unwrap_or(Value::Null));
        }
    }
    if changed.is_empty() { Value::String("unchanged".into()) } else { Value::Object(changed) }
}

/// The outcome as one line: the changed keys as compact JSON, or the error.
fn outcome(result: Result<Value, ConfigError>) -> String {
    match result {
        Ok(Value::String(text)) => text,
        Ok(value) => compact(&value),
        Err(err) => format!("error: {err}"),
    }
}

/// Compact JSON with keys sorted at every level, so the output is the same
/// whether or not a workspace build turns on serde_json's `preserve_order`.
fn compact(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let sorted: std::collections::BTreeMap<&String, &Value> = map.iter().collect();
            let fields: Vec<String> = sorted.iter().map(|(key, child)| format!("{}:{}", Value::String((*key).clone()), compact(child))).collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// Each outcome with the values that led to it, so the file stays short.
fn grouped(outcomes: impl Iterator<Item = (&'static str, String)>) -> Value {
    let mut groups: std::collections::BTreeMap<String, Vec<Value>> = std::collections::BTreeMap::new();
    for (value, result) in outcomes {
        groups.entry(result).or_default().push(Value::String(value.into()));
    }
    Value::Object(groups.into_iter().map(|(result, values)| (result, Value::Array(values))).collect())
}

fn scenarios() -> Value {
    let mut out = Map::new();
    let global_base = GlobalConfig::default();
    let project_base = ProjectConfig::new("PRJ".into());
    let populated = crate::config::resolution::merge_golden_tests::project_layer(3);
    let (global_json, project_json, populated_json) = (json_map(&global_base), json_map(&project_base), json_map(&populated));
    for field in settable_fields(true).iter().chain(settable_fields(false)) {
        let mut entry = Map::new();
        let validate = VALUES.iter().map(|value| (*value, outcome(validate_field_value(field, value).map(|()| Value::String("ok".into())))));
        entry.insert("validate".into(), grouped(validate));
        let global = VALUES.iter().map(|value| {
            let mut config = global_base.clone();
            (*value, outcome(apply_field_to_global_config(&mut config, field, value).map(|()| diff(&global_json, &json_map(&config)))))
        });
        entry.insert("global".into(), grouped(global));
        let project = VALUES.iter().map(|value| {
            let mut config = project_base.clone();
            (*value, outcome(apply_field_to_project_config(&mut config, field, value).map(|()| diff(&project_json, &json_map(&config)))))
        });
        entry.insert("project".into(), grouped(project));
        let mut cleared = populated.clone();
        entry.insert(
            "clear".into(),
            Value::String(outcome(clear_project_override_field(&mut cleared, field).map(|()| diff(&populated_json, &json_map(&cleared))))),
        );
        out.insert((*field).to_string(), Value::Object(entry));
    }
    Value::Object(out)
}

/// Pretty JSON with keys sorted and each list of values on one line, so a
/// changed outcome is one changed line.
fn render(value: &Value, indent: usize, out: &mut String) {
    match value {
        Value::Object(map) => {
            let sorted: std::collections::BTreeMap<&String, &Value> = map.iter().collect();
            out.push_str("{\n");
            for (index, (key, child)) in sorted.iter().enumerate() {
                out.push_str(&"  ".repeat(indent + 1));
                out.push_str(&Value::String((*key).clone()).to_string());
                out.push_str(": ");
                render(child, indent + 1, out);
                out.push_str(if index + 1 < sorted.len() { ",\n" } else { "\n" });
            }
            out.push_str(&"  ".repeat(indent));
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

#[test]
fn set_validate_and_clear_match_the_golden_output() {
    let mut actual = String::new();
    render(&scenarios(), 0, &mut actual);
    actual.push('\n');
    if std::env::var_os("LOTAR_UPDATE_GOLDEN").is_some() {
        std::fs::write(GOLDEN_PATH, &actual).expect("writes the golden file");
        return;
    }
    let expected = std::fs::read_to_string(GOLDEN_PATH).expect("the golden file exists; regenerate with LOTAR_UPDATE_GOLDEN=1");
    if actual != expected {
        let first = actual.lines().zip(expected.lines()).position(|(a, e)| a != e).unwrap_or(0);
        panic!(
            "config set output differs from {GOLDEN_PATH} at line {}:\n  actual:   {}\n  expected: {}",
            first + 1,
            actual.lines().nth(first).unwrap_or(""),
            expected.lines().nth(first).unwrap_or("")
        );
    }
}
