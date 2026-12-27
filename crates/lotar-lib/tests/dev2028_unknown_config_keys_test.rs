//! DEV-2028: a misspelled config key loaded as if it weren't there, and no
//! check said so. `config validate`, `verify` and `config normalize` name it.

use crate::common::cli::silent_in;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Output;
use tempfile::TempDir;

const GLOBAL: &str = "\
default:
  project: APP
strict_member: true
auto:
  identitiy: false
agent:
  worktree:
    enabledd: true
  memory_gate:
    max_swap: 50
agents:
  claude:
    runner: claude
    modle: s3cret-value
    usage_fallback:
      - runner: codex
        model: gpt
        modell: s3cret-value
scan.signal_word: [todo]
server.prot: 9000
issue.statuses: [Todo]
sprints_defaults_length: 2w
project.name: Misplaced
";

/// Each key of [`GLOBAL`] lotar doesn't read, and what the warning says of it.
const GLOBAL_WARNINGS: &[(&str, &str)] = &[
    ("strict_member", "did you mean 'strict_members'?"),
    ("auto.identitiy", "did you mean 'auto.identity'?"),
    ("agent.worktree.enabledd", "did you mean 'agent.worktree.enabled'?"),
    ("agent.memory_gate.max_swap", "did you mean 'agent.memory_gate.max_swap_percent'?"),
    ("agents.claude.modle", "did you mean 'agents.claude.model'?"),
    ("agents.claude.usage_fallback[0].modell", "did you mean 'agents.claude.usage_fallback[0].model'?"),
    ("scan.signal_word", "did you mean 'scan.signal_words'?"),
    ("server.prot", "did you mean 'server.port'?"),
    ("issue.statuses", "did you mean 'issue.states'?"),
    ("sprints_defaults_length", "did you mean 'sprints.defaults.length'?"),
    ("project.name", "project only"),
];

const PROJECT: &str = "\
project:
  name: Demo app
server:
  port: 9000
agent.memory_gate.enabled: false
agents:
  local:
    runner: claude
    modle: opus
qwertyuiop:
  nested: s3cret-value
";

const PROJECT_WARNINGS: &[(&str, &str)] = &[
    ("server.port", "global only"),
    ("agent.memory_gate", "global only"),
    ("agents.local.modle", "did you mean 'agents.local.model'?"),
    ("qwertyuiop", "not a config key"),
];

fn workspace(global: &str, project: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".tasks/APP")).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), global).unwrap();
    fs::write(tmp.path().join(".tasks/APP/config.yml"), project).unwrap();
    tmp
}

fn run(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    cmd.args(args).output().unwrap()
}

/// Everything a successful run prints.
fn printed(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

/// One line per expected key, with its text, and no config value.
fn assert_named(out: &str, expected: &[(&str, &str)], line_of: impl Fn(&str) -> String) {
    for (key, says) in expected {
        let start = line_of(key);
        let lines: Vec<&str> = out.lines().filter(|line| line.contains(&start)).collect();
        assert_eq!(lines.len(), 1, "one line with {start:?} in:\n{out}");
        assert!(lines[0].contains(says), "{key}: {says:?} in {:?}", lines[0]);
    }
    assert!(!out.contains("s3cret"), "a value was printed:\n{out}");
}

#[test]
fn validate_warns_once_per_unknown_key() {
    let tmp = workspace(GLOBAL, PROJECT);
    let warning = |key: &str| format!("⚠️  {key}: ");
    let global = printed(tmp.path(), &["config", "validate"]);
    assert_named(&global, GLOBAL_WARNINGS, warning);
    assert_eq!(global.matches("has no effect").count(), GLOBAL_WARNINGS.len(), "{global}");

    let project = printed(tmp.path(), &["config", "validate", "--project=APP"]);
    assert_named(&project, PROJECT_WARNINGS, warning);
    assert_eq!(project.matches("has no effect").count(), PROJECT_WARNINGS.len(), "{project}");

    assert!(!printed(tmp.path(), &["config", "validate", "--errors-only"]).contains("has no effect"));
}

#[test]
fn verify_warns_and_strict_blocks() {
    let tmp = workspace(GLOBAL, PROJECT);
    let report = |args: &[&str]| {
        let output = run(tmp.path(), &[&["--format=json", "verify"], args].concat());
        let json: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"));
        (output.status.success(), json)
    };
    let (passed, json) = report(&[]);
    assert!(passed, "{json}");
    let findings = json["findings"].as_array().unwrap();
    for (location, expected) in [("global", GLOBAL_WARNINGS), ("APP", PROJECT_WARNINGS)] {
        for (key, says) in expected {
            let found = findings.iter().filter(|finding| {
                let text = finding["message"].as_str().unwrap_or_default();
                finding["severity"] == "warning"
                    && finding.to_string().contains(&format!("\"{location}\""))
                    && text.starts_with(&format!("{key}: "))
                    && text.contains(says)
            });
            assert_eq!(found.count(), 1, "{location} {key}: {json:#}");
        }
    }
    assert!(!json.to_string().contains("s3cret"), "{json}");
    assert!(!report(&["--strict"]).0);

    fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: APP\n").unwrap();
    fs::write(tmp.path().join(".tasks/APP/config.yml"), "project:\n  name: Demo app\n").unwrap();
    let (passed, json) = report(&["--strict"]);
    assert!(passed, "{json}");
}

#[test]
fn normalize_names_what_it_drops() {
    let tmp = workspace(GLOBAL, PROJECT);
    let json: Value = serde_json::from_slice(&run(tmp.path(), &["--format=json", "config", "normalize"]).stdout).unwrap();
    for (file, expected) in json["files"].as_array().unwrap().iter().zip([GLOBAL_WARNINGS, PROJECT_WARNINGS]) {
        let mut listed: Vec<&str> = file["unknown_keys"].as_array().unwrap().iter().map(|key| key.as_str().unwrap()).collect();
        let mut keys: Vec<&str> = expected.iter().map(|(key, _)| *key).collect();
        listed.sort_unstable();
        keys.sort_unstable();
        assert_eq!(listed, keys);
    }

    let all: Vec<(&str, &str)> = GLOBAL_WARNINGS.iter().chain(PROJECT_WARNINGS).copied().collect();
    let preview = printed(tmp.path(), &["config", "normalize"]);
    assert_named(&preview, &all, |key| format!("Would drop '{key}' from "));
    let written = printed(tmp.path(), &["config", "normalize", "--write"]);
    assert_named(&written, &all, |key| format!("Dropped '{key}' from "));
    assert!(!printed(tmp.path(), &["config", "normalize", "--write"]).contains("ropped"));
    assert!(!printed(tmp.path(), &["config", "validate"]).contains("has no effect"));
}

#[test]
fn other_commands_say_nothing() {
    let tmp = workspace(GLOBAL, PROJECT);
    let add = printed(tmp.path(), &["add", "A ticket", "--project=APP"]);
    let list = printed(tmp.path(), &["list"]);
    let show = printed(tmp.path(), &["config", "show"]);
    for out in [add, list, show] {
        assert!(!out.contains("identitiy") && !out.contains("no effect"), "{out}");
    }
}

/// Names the user makes up are not lotar's keys.
#[test]
fn names_the_user_chooses_are_not_warned_about() {
    let maps = "\
agents:
  my-own.profile:
    runner: command
    command: sh
    options: { anything: x }
    env: { MY_VAR: x }
    instructions: { file: a.md }
    tools: {}
    mcp: {}
  short: claude
remotes:
  any.name:
    provider: github
    repo: a/b
    mapping:
      status: { field: labels, values: { Todo: open } }
      my_field: title
auth_profiles:
  mine: { provider: github, token_env: X }
custom:
  fields: [{ name: severity, colour: red }]
  field_properties: { other: { label: Other } }
issue:
  tags: [{ name: ui, color: '#0ea5e9', shape: round }]
  tag_properties: { backend: { anything: x } }
branch:
  type_aliases: { fixy: Bug }
  status_aliases: { wippy: Todo }
  priority_aliases: { hotty: High }
";
    let global_maps = "\
repos: { site: /tmp/site }
auto.assign_on_status: true
agent:
  hosts: { box: { ssh: box, t3_environment: box } }
  models: { smart: opus }
";
    let tmp = workspace(&format!("{maps}{global_maps}"), maps);
    for args in [&["config", "validate"][..], &["config", "validate", "--project=APP"]] {
        let output = run(tmp.path(), args);
        let out = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(out.contains("Validating") && !out.contains("no effect"), "{out}");
        assert!(!out.contains("parse"), "{out}");
    }
}

/// Every name the field catalog and lotar's own writer know is a key.
#[test]
fn every_known_spelling_is_accepted() {
    use lotar::config::{fields, unknown_keys::unknown_keys};
    for meta in fields::config_fields() {
        for is_global in [true, false] {
            if !(if is_global { meta.global } else { meta.project }) {
                continue;
            }
            for path in meta.aliases {
                let found = unknown_keys(&format!("{path}: null\n"), is_global);
                assert!(found.is_empty(), "{path} (global: {is_global}): {found:?}");
            }
        }
    }
}

/// Read in the global config, a project's, or both.
fn assert_known(yaml: &str) {
    let [global, project] = [true, false].map(|is_global| lotar::config::unknown_keys::unknown_keys(yaml, is_global));
    assert!(global.is_empty() || project.is_empty(), "{global:?} / {project:?} in:\n{yaml}");
}

/// The key list and the YAML examples of the reference use only keys lotar reads.
#[test]
fn the_documented_examples_are_accepted() {
    let docs = fs::read_to_string(concat!(env!("REPO_ROOT"), "/docs/help/config-reference.md")).unwrap();
    let mut blocks = 0;
    for block in docs.split("```yaml\n").skip(1).filter_map(|rest| rest.split("```").next()) {
        blocks += 1;
        assert_known(block);
    }
    // The key list: `- issue.states: string[]`, `- a.b.c / d: boolean`.
    let mut keys = 0;
    for line in docs.lines().filter_map(|line| line.strip_prefix("- ")) {
        let Some((names, _)) = line.split_once(": ") else { continue };
        let mut section = "";
        for name in names.split(" / ") {
            if !name.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c == '.') {
                continue;
            }
            if name == "agent.automation" {
                continue; // Listed as removed: a config that sets it doesn't load.
            }
            keys += 1;
            if let Some((parent, _)) = name.rsplit_once('.') {
                section = parent;
                assert_known(&format!("{name}: null\n"));
            } else if section.is_empty() {
                assert_known(&format!("{name}: null\n"));
            } else {
                assert_known(&format!("{section}.{name}: null\n"));
            }
        }
    }
    assert!(blocks >= 3 && keys > 80, "{blocks} examples, {keys} keys");
}
