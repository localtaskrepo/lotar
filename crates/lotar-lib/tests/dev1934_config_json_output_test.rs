//! DEV-1934: with `--format json`, `config templates`, `config normalize` and
//! `init --dry-run` print one JSON object; their text output stays as it was.

use crate::common::cli::silent_in;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Output;
use tempfile::TempDir;

fn run(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    cmd.args(args).output().unwrap()
}

fn text(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// The whole stdout as one JSON value.
fn json_of(dir: &Path, args: &[&str]) -> Value {
    let out = text(dir, &[&["--format=json"], args].concat());
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}:\n{out}"))
}

const GLOBAL: &str = "default_project: APP\n";
const PROJECT: &str = "project:\n  name: Demo app\n";

/// A global config in the flat spelling and a canonical project APP.
fn workspace() -> TempDir {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".tasks/APP")).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), GLOBAL).unwrap();
    fs::write(tmp.path().join(".tasks/APP/config.yml"), PROJECT).unwrap();
    text(tmp.path(), &["config", "normalize", "--project=APP", "--write"]);
    tmp
}

#[test]
fn templates_is_one_object_that_lists_what_init_accepts() {
    let tmp = TempDir::new().unwrap();
    let listed = json_of(tmp.path(), &["config", "templates"]);
    assert_eq!(listed["status"], "success");
    let names = |key: &str| -> Vec<String> {
        let entries = listed[key].as_array().unwrap();
        assert!(entries.iter().all(|entry| entry["description"].as_str().is_some_and(|text| !text.is_empty())), "{listed}");
        entries.iter().map(|entry| entry["name"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(names("presets"), ["default", "agile", "kanban"]);
    assert_eq!(names("templates"), ["agent-pipeline", "agent-reviewed", "agent-team", "jira", "github", "jira-github"]);
    for name in [names("presets"), names("templates")].concat() {
        json_of(tmp.path(), &["init", "--yes", "--dry-run", "--project=app", &format!("--workflow={name}")]);
    }
}

#[test]
fn templates_text_output_is_unchanged() {
    let tmp = TempDir::new().unwrap();
    let expected = "\
✅ Available Workflow Presets:
  • default   - Minimal setup; inherits global defaults
  • agile     - Epic/Feature/Bug/Spike/Chore with Verify state
  • kanban    - Flow-based states (Todo/InProgress/Verify/Done)

✅ Templates (a preset plus scaffolds):
  • agent-pipeline - agent statuses, profiles and worktrees + --with=agents:pipeline,automation:pipeline
  • agent-reviewed - agent statuses, profiles and worktrees + --with=agents:reviewed,automation:reviewed
  • agent-team     - agent statuses, profiles and worktrees + --with=agents:team,automation:team
  • jira           - default workflow + --with=sync:jira
  • github         - default workflow + --with=sync:github
  • jira-github    - default workflow + --with=sync:jira,sync:github
ℹ️  Use 'lotar init --workflow=<name>' to initialize.
";
    assert_eq!(text(tmp.path(), &["config", "templates"]), expected);
}

#[test]
fn normalize_preview_is_one_object_with_every_file() {
    let tmp = workspace();
    let global = tmp.path().join(".tasks/config.yml");
    let project = tmp.path().join(".tasks/APP/config.yml");
    let canonical = fs::read_to_string(&project).unwrap();

    let all = json_of(tmp.path(), &["config", "normalize"]);
    assert_eq!(all["status"], "success");
    let files = all["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{all}");
    let path_of = |file: &Value| fs::canonicalize(file["path"].as_str().unwrap()).unwrap();
    assert_eq!((&files[0]["scope"], &files[0]["prefix"], &files[0]["would_change"]), (&json!("global"), &Value::Null, &json!(true)));
    assert_eq!(path_of(&files[0]), fs::canonicalize(&global).unwrap());
    assert_eq!((&files[1]["scope"], &files[1]["prefix"], &files[1]["would_change"]), (&json!("project"), &json!("APP"), &json!(false)));
    assert_eq!(path_of(&files[1]), fs::canonicalize(&project).unwrap());
    assert_eq!(files[1]["yaml"], canonical.as_str());
    assert_eq!(fs::read_to_string(&global).unwrap(), GLOBAL, "the preview wrote the file");

    let one = json_of(tmp.path(), &["config", "normalize", "--project=APP"]);
    assert_eq!(one["files"], json!([files[1]]));

    // The YAML is what `--write` writes, and what the text output shows.
    let yaml = files[0]["yaml"].as_str().unwrap();
    let shown = text(tmp.path(), &["config", "normalize", "--global"]);
    let (heading, body) = shown.split_once('\n').unwrap();
    assert!(heading.starts_with("ℹ️  Would normalize global -> "), "{shown}");
    assert_eq!(body, format!("{yaml}\n"));
    text(tmp.path(), &["config", "normalize", "--global", "--write"]);
    assert_eq!(fs::read_to_string(&global).unwrap(), yaml);
}

#[test]
fn normalize_preview_without_a_config_is_an_empty_list() {
    let tmp = TempDir::new().unwrap();
    assert_eq!(json_of(tmp.path(), &["config", "normalize"])["files"], json!([]));
}

#[test]
fn a_failing_normalize_prints_only_a_json_error_on_stderr() {
    let tmp = workspace();
    fs::write(tmp.path().join(".tasks/APP/config.yml"), "project: [\n").unwrap();
    for args in [&["--project=NOPE"][..], &[]] {
        let output = run(tmp.path(), &[&["--format=json", "config", "normalize"], args].concat());
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let error: Value = serde_json::from_slice(&output.stderr).unwrap_or_else(|e| panic!("{args:?}: {e}: {output:?}"));
        assert_eq!(error["status"], "error");
    }
}
