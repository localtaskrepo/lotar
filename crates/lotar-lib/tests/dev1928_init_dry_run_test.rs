//! DEV-1928: `lotar init --dry-run` makes the checks of the real command,
//! says what would happen to each file, and creates nothing.

use crate::common::cli::silent_in;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use tempfile::TempDir;

fn run(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    cmd.args(args).output().unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> Output {
    let output = run(dir, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Every file (with its content) and folder below `dir`.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(tree(&path));
            found.insert(path, None);
        } else {
            let content = fs::read(&path).unwrap();
            found.insert(path, Some(content));
        }
    }
    found
}

/// Runs `args` as a dry run, under both command names, and checks that it changes nothing.
fn dry(dir: &Path, args: &[&str]) -> Output {
    let before = tree(dir);
    let alias = run(dir, &[&["init", "--yes", "--dry-run"], args].concat());
    let canonical = run(dir, &[&["config", "init", "--yes", "--dry-run"], args].concat());
    assert_eq!(alias, canonical, "{args:?}");
    assert_eq!(tree(dir), before, "{args:?} changed files");
    alias
}

fn dry_ok(dir: &Path, args: &[&str]) -> Output {
    let output = dry(dir, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

/// A workspace with project `backend` in BACK, which is `default.project`.
fn workspace() -> TempDir {
    let tmp = TempDir::new().unwrap();
    ok(tmp.path(), &["init", "--yes", "--project=backend"]);
    tmp
}

fn global_line(output: &Output) -> String {
    stdout(output).lines().find(|line| line.contains("Global config:")).unwrap_or_default().to_string()
}

#[test]
fn a_dry_run_fails_as_the_real_command_does() {
    let cases: [(&[&str], &str); 5] = [
        (&["--project=team2"], "TEAM"),
        (&["--project=frontend", "--copy-from=NOPE"], "Source project 'NOPE' does not exist"),
        (&["--project=other", "--prefix=OTHER"], "Project config already exists"),
        (&["--global", "--workflow=agile"], "Global config already exists"),
        (&["--project=roles", "--copy-from=OTHER", "--states=Open,Closed"], "gives roles to statuses the new project doesn't have"),
    ];
    let tmp = workspace();
    ok(tmp.path(), &["init", "--yes", "--project=team"]);
    let other = tmp.path().join(".tasks/OTHER");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("config.yml"), "issue:\n  done_states: [Done]\n").unwrap();
    for (args, message) in cases {
        for format in [&[][..], &["--format=json"]] {
            let args = [args, format].concat();
            let preview = dry(tmp.path(), &args);
            let before = tree(tmp.path());
            let real = run(tmp.path(), &[&["init", "--yes"], &args[..]].concat());
            assert!(!real.status.success(), "{args:?}: {real:?}");
            assert!(stderr(&real).contains(message), "{args:?}: {real:?}");
            assert_eq!(preview, real, "{args:?}");
            assert_eq!(tree(tmp.path()), before);
        }
    }
}

#[test]
fn force_lets_the_dry_run_succeed_where_the_real_command_does() {
    let tmp = workspace();
    for (args, line) in [
        (&["--project=backend", "--force"][..], "BACK/config.yml (overwritten)"),
        (&["--global", "--workflow=agile", "--force"], ".tasks/config.yml (updated)"),
    ] {
        let text = stdout(&dry_ok(tmp.path(), args)).replace('\\', "/");
        assert!(text.contains(line), "{text}");
        ok(tmp.path(), &[&["init", "--yes"], args].concat());
    }
}

#[test]
fn a_dry_run_shows_the_warnings_of_the_real_run() {
    for (args, warning) in [
        (&["--project=app", "--states=Todo", "--default-status=Foo"][..], "Foo"),
        (&["--project=app", "--workflow=agent-pipeline", "--states=Todo,Done"], "name statuses this project doesn't have"),
        (&["--global", "--states=Todo", "--default-status=Foo"], "Default status 'Foo' not found in issue_states list"),
        (&["--global", "--priorities=Low", "--default-priority=High"], "Default priority 'High' not found in issue_priorities list"),
        (&["--global", "--workflow=agent-pipeline", "--states=Todo,Done"], "name statuses this global config doesn't have"),
    ] {
        let tmp = TempDir::new().unwrap();
        let preview = dry_ok(tmp.path(), args);
        let real = ok(tmp.path(), &[&["init", "--yes"], args].concat());
        assert!(stderr(&preview).contains(warning), "{args:?}: {preview:?}");
        assert_eq!(stderr(&preview), stderr(&real), "{args:?}");
    }
}

#[test]
fn an_existing_automation_file_is_left_out_of_the_plan_without_force() {
    let args = ["--project=mobile", "--workflow=agent-pipeline", "--states=Todo,Done"];
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".tasks/MOBI")).unwrap();
    fs::write(tmp.path().join(".tasks/MOBI/automation.yml"), "automation:\n  rules: []\n").unwrap();

    let forced = dry_ok(tmp.path(), &[&args[..], &["--force"]].concat());
    assert!(stdout(&forced).contains("automation.yml (overwritten)"), "{forced:?}");
    assert!(stderr(&forced).contains("name statuses this project doesn't have"), "{forced:?}");

    let preview = dry_ok(tmp.path(), &args);
    assert!(stdout(&preview).contains("automation.yml (unchanged)"), "{preview:?}");
    assert!(stderr(&preview).contains("Skipping existing"), "{preview:?}");
    let real = ok(tmp.path(), &[&["init", "--yes"], &args[..]].concat());
    assert_eq!(stderr(&preview), stderr(&real));
}

#[test]
fn the_global_config_line_says_what_will_happen() {
    let tmp = TempDir::new().unwrap();
    let args = ["--project=frontend"];
    let global = tmp.path().join(".tasks/config.yml");
    assert!(global_line(&dry_ok(tmp.path(), &args)).ends_with("config.yml (new, default.project=FRON)"));

    fs::create_dir(tmp.path().join(".tasks")).unwrap();
    fs::write(&global, "default:\n  assignee: alice\n").unwrap();
    assert!(global_line(&dry_ok(tmp.path(), &args)).ends_with("config.yml (setting default.project=FRON)"));
    ok(tmp.path(), &["init", "--yes", "--project=frontend"]);
    assert!(fs::read_to_string(&global).unwrap().contains("project: FRON"));

    let line = global_line(&dry_ok(tmp.path(), &["--project=backend"]));
    assert!(line.ends_with("config.yml (unchanged, default.project=FRON)"), "{line}");
    let before = fs::read(&global).unwrap();
    ok(tmp.path(), &["init", "--yes", "--project=backend"]);
    assert_eq!(fs::read(&global).unwrap(), before);
}

#[test]
fn json_output_is_one_object_with_the_planned_paths() {
    let plan = |dir: &Path, args: &[&str]| -> Value {
        let output = dry_ok(dir, &[args, &["--format=json"]].concat());
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
    };
    let actions = |plan: &Value| -> Vec<(String, String, String)> {
        let text = |item: &Value, key: &str| item[key].as_str().unwrap_or_default().to_string();
        let file = |path: String| path.replace('\\', "/").rsplit_once(".tasks/").map(|(_, file)| file.to_string()).unwrap_or_default();
        plan["plan"].as_array().unwrap().iter().map(|item| (text(item, "kind"), file(text(item, "path")), text(item, "action"))).collect()
    };
    let expect = |items: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
        items.iter().map(|(kind, path, action)| (kind.to_string(), path.to_string(), action.to_string())).collect()
    };

    let tmp = workspace();
    let project = plan(tmp.path(), &["--project=frontend", "--workflow=agent-team", "--with=sync:jira"]);
    assert_eq!(project["status"], "success");
    assert_eq!(project["dry_run"], true);
    assert_eq!(project["workflow"], "agent-team");
    assert_eq!(project["prefix"], "FRON");
    assert_eq!(
        actions(&project),
        expect(&[
            ("project_config", "FRON/config.yml", "create"),
            ("global_config", "config.yml", "unchanged"),
            ("automation", "FRON/automation.yml", "create"),
            ("agent_template", "FRON/config.yml", "merge"),
            ("sync_jira", "FRON/config.yml", "append"),
        ])
    );

    let global = plan(tmp.path(), &["--global", "--with=agents,automation", "--force"]);
    assert_eq!(global["prefix"], Value::Null);
    assert_eq!(
        actions(&global),
        expect(&[("global_config", "config.yml", "update"), ("automation", "automation.yml", "create"), ("agents_example", "config.yml", "append")])
    );
}

/// DEV-1933: init shows every config warning `config validate --global` finds afterwards.
#[test]
fn a_global_init_shows_the_warnings_of_config_validate() {
    let tmp = TempDir::new().unwrap();
    let args = ["init", "--yes", "--global", "--states=Todo", "--default-status=Foo", "--priorities=Low", "--default-priority=High"];
    let shown = stderr(&ok(tmp.path(), &args));
    let found = stdout(&ok(tmp.path(), &["config", "validate", "--global"]));
    let warnings: Vec<&str> = found.lines().filter(|line| line.contains("⚠️")).collect();
    assert_eq!(warnings.len(), 4, "{found}");
    for warning in warnings {
        let text = warning.trim_start_matches("⚠️").trim();
        assert!(shown.contains(text), "{text} is missing in:\n{shown}");
    }
}

/// DEV-1933: a global config with errors is not written, also with `--force`.
#[test]
fn a_global_init_with_errors_fails_and_writes_nothing() {
    for (existing, args, message) in [
        ("issue:\n  states: [Todo, Done]\n  done_states: [Done]\n", &["--states=Open,Closed"][..], "values not present in issue_states: Done"),
        ("strict_members: true\n", &["--workflow=agent-pipeline"], "no members are configured"),
    ] {
        let tmp = TempDir::new().unwrap();
        fs::create_dir(tmp.path().join(".tasks")).unwrap();
        fs::write(tmp.path().join(".tasks/config.yml"), existing).unwrap();
        let args = [&["--global", "--force"], args].concat();
        let preview = dry(tmp.path(), &args);
        let before = tree(tmp.path());
        let real = run(tmp.path(), &[&["init", "--yes"], &args[..]].concat());
        assert!(!real.status.success(), "{args:?}: {real:?}");
        assert!(stderr(&real).contains(message), "{args:?}: {real:?}");
        assert!(stderr(&real).contains("Generated global configuration failed validation"), "{args:?}: {real:?}");
        assert_eq!(preview, real, "{args:?}");
        assert_eq!(tree(tmp.path()), before, "{args:?} changed files");
    }
}

/// DEV-1937: init shows each finding as `config validate` does: one sign in text, none inside a JSON message.
#[test]
fn init_shows_each_finding_with_one_sign() {
    let foo = ["--states=Todo", "--default-status=Foo"];
    let warning = ("⚠️  ", "default_status: ", "warning");
    for (existing, args, (sign, field, status)) in [
        (None, [&["--project=app"], &foo[..]].concat(), warning),
        (None, [&["--global"], &foo[..]].concat(), warning),
        (Some(("OTHER/config.yml", "issue:\n  priorities: []\n")), vec!["--project=app", "--copy-from=OTHER"], ("❌ ", "issue_priorities: ", "error")),
        (Some(("config.yml", "strict_members: true\n")), vec!["--global", "--workflow=agent-pipeline", "--force"], ("❌ ", "members: ", "error")),
    ] {
        for dry_run in [&[][..], &["--dry-run"]] {
            let init = |format: &[&str]| {
                let tmp = TempDir::new().unwrap();
                if let Some((file, content)) = existing {
                    let path = tmp.path().join(".tasks").join(file);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, content).unwrap();
                }
                let output = run(tmp.path(), &[&["init", "--yes"], &args[..], dry_run, format].concat());
                assert_eq!(output.status.success(), status == "warning", "{args:?} {dry_run:?}: {output:?}");
                stderr(&output)
            };
            let text = init(&[]);
            assert!(text.lines().any(|line| line.starts_with(&format!("{sign}{field}"))), "{args:?} {dry_run:?}: {text}");

            let json = init(&["--format=json"]);
            let shown = json
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .any(|item| item["status"] == status && item["message"].as_str().is_some_and(|message| message.starts_with(field)));
            assert!(shown, "{args:?} {dry_run:?}: {json}");
        }
    }
}

/// DEV-2416: the preview names the template chosen, not the preset it builds on.
#[test]
fn a_dry_run_names_the_chosen_template() {
    let tmp = TempDir::new().unwrap();
    let listed: Value = serde_json::from_slice(&ok(tmp.path(), &["config", "templates", "--format=json"]).stdout).unwrap();
    let names: Vec<String> =
        ["presets", "templates"].iter().flat_map(|key| listed[key].as_array().unwrap()).map(|item| item["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names.len(), 9, "{listed}");

    let mut cases = vec![(None, "default".to_string()), (Some("Agent-Team".to_string()), "agent-team".to_string())];
    cases.extend(names.into_iter().map(|name| (Some(name.clone()), name)));
    for (given, name) in cases {
        let flag = given.map(|given| format!("--workflow={given}"));
        for (scope, line) in
            [("--project=app", format!("DRY RUN — workflow '{name}', prefix 'APP'")), ("--global", format!("DRY RUN — global workflow '{name}'"))]
        {
            let args: Vec<&str> = [scope].into_iter().chain(flag.as_deref()).collect();
            let text = dry_ok(tmp.path(), &args);
            assert!(format!("{}{}", stdout(&text), stderr(&text)).contains(&line), "{args:?}: {text:?}");
            let json = dry_ok(tmp.path(), &[&args[..], &["--format=json"]].concat());
            let json: Value = serde_json::from_slice(&json.stdout).unwrap();
            assert_eq!(json["workflow"], name.as_str(), "{args:?}");
        }
    }
}
