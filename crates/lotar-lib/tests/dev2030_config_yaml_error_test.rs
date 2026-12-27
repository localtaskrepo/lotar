//! DEV-2030: a mistake in a config file names the file and, for a YAML error,
//! the line and column, but never the parser's message or the file's content.

use crate::common::cli::{Run, lotar_in};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const SECRET: &str = "ghp_dev2030secret";

struct Workspace {
    tmp: TempDir,
    tasks: PathBuf,
}

impl Workspace {
    fn new(global: &str, project: &str) -> Self {
        let tmp = TempDir::new().unwrap();
        let tasks = tmp.path().canonicalize().unwrap().join(".tasks");
        fs::create_dir_all(tasks.join("APP")).unwrap();
        fs::create_dir_all(tmp.path().join("home")).unwrap();
        fs::write(tasks.join("config.yml"), global).unwrap();
        fs::write(tasks.join("APP/config.yml"), project).unwrap();
        fs::write(tasks.join("APP/1.yml"), "title: One\nstatus: Todo\npriority: Medium\ntask_type: Feature\n").unwrap();
        Self { tmp, tasks }
    }

    fn home_config(&self) -> PathBuf {
        self.tmp.path().join("home/.lotar")
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let mut cmd = lotar_in(self.tmp.path());
        for var in ["LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT", "RUST_TEST_THREADS", "LOTAR_TEST_MODE", "LOTAR_TEST_SILENT"] {
            cmd.env_remove(var);
        }
        cmd.env("HOME", self.tmp.path().join("home"))
            .env("USERPROFILE", self.tmp.path().join("home"))
            .env("LOTAR_IGNORE_HOME_CONFIG", "0")
            .env("LOTAR_TASKS_DIR", &self.tasks);
        cmd.text(args)
    }
}

fn strings(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::String(text) => found.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| strings(item, found)),
        Value::Object(map) => map.values().for_each(|item| strings(item, found)),
        _ => {}
    }
}

/// The printed messages that hold `needle`: lines of text, strings of JSON.
fn messages(output: &str, needle: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in output.lines() {
        match serde_json::from_str::<Value>(line) {
            Ok(value) => strings(&value, &mut found),
            Err(_) => found.push(line.to_string()),
        }
    }
    found.retain(|message| message.contains(needle));
    found
}

/// Every message about `error` names `file` once, and the secret stays out.
fn check(output: &str, error: &str, file: &Path, case: &str) {
    let found = messages(output, error);
    assert!(!found.is_empty(), "{case}: no message with '{error}'\n{output}");
    let file = file.display().to_string();
    for message in found {
        assert_eq!(message.matches(&file).count(), 1, "{case}: names {file} once: {message}");
    }
    for leak in [SECRET, "mapping values", "duplicate", "did not find"] {
        assert!(!output.contains(leak), "{case}: '{leak}' must stay out\n{output}");
    }
}

/// A broken config, the error it gives, and the commands that must name it.
fn broken_configs() -> Vec<(&'static str, String, &'static str)> {
    vec![
        ("indentation", format!("default:\n  reporter: ann\n   assignee: {SECRET}\n"), "Invalid config YAML at line 3 column 12"),
        (
            "duplicate key",
            format!("default:\n  reporter: ann\ndefault:\n  reporter: {SECRET}\n"),
            "Invalid config YAML at line 1 column 1: a key appears twice in the mapping that starts there",
        ),
        ("wrong type", format!("issue:\n  tags:\n    {SECRET}: 1\n"), "Invalid type for config field 'issue.tags'"),
    ]
}

const COMMANDS: &[&[&str]] = &[
    &["list"],
    &["add", "Two"],
    &["config", "validate", "--project=APP"],
    &["config", "normalize"],
    &["config", "set", "default.reporter", "bob"],
    &["verify"],
];

#[test]
fn a_mistake_in_the_global_config_names_the_file_and_line() {
    for (name, content, error) in broken_configs() {
        let workspace = Workspace::new(&content, "project:\n  name: App\n");
        for command in COMMANDS {
            for format in ["text", "json"] {
                let args = [&["--format", format], *command].concat();
                let (ok, output) = workspace.run(&args);
                let case = format!("{name}, {args:?}");
                assert!(!ok, "{case}: must fail\n{output}");
                check(&output, error, &workspace.tasks.join("config.yml"), &case);
            }
        }
    }
}

#[test]
fn a_mistake_in_a_project_config_names_the_file_and_line() {
    for (name, content, error) in broken_configs() {
        let workspace = Workspace::new("default:\n  project: APP\n", &content);
        for command in COMMANDS {
            let mut command = command.to_vec();
            if command.contains(&"set") {
                command.push("--project=APP");
            }
            for format in ["text", "json"] {
                let args = [&["--format", format], command.as_slice()].concat();
                let (ok, output) = workspace.run(&args);
                let case = format!("{name}, {args:?}");
                assert!(!ok, "{case}: must fail\n{output}");
                check(&output, error, &workspace.tasks.join("APP/config.yml"), &case);
            }
        }
    }
}

#[test]
fn a_mistake_in_the_home_config_names_the_file_and_line() {
    for (name, content, error) in broken_configs() {
        let workspace = Workspace::new("default:\n  project: APP\n", "project:\n  name: App\n");
        fs::write(workspace.home_config(), &content).unwrap();
        // Reads skip a broken home config with a warning; checks and edits fail.
        for (command, succeeds) in [(&["list"][..], true), (&["config", "validate"], false), (&["verify"], false), (&["status", "APP-1", "InProgress"], false)]
        {
            for format in ["text", "json"] {
                let args = [&["--format", format], command].concat();
                let (ok, output) = workspace.run(&args);
                let case = format!("{name}, {args:?}");
                assert_eq!(ok, succeeds, "{case}\n{output}");
                check(&output, error, &workspace.home_config(), &case);
            }
        }
    }
}
