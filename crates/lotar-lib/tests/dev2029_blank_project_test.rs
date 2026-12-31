//! DEV-2029: a blank `LOTAR_PROJECT` or `LOTAR_DEFAULT_PROJECT` counts as not
//! set, and a blank `--project` or `--config default.project` is refused.
//! `stats` and `changelog` are covered in `dev1682_project_scope_test`.

use crate::common::cli::{Run, lotar_in};
use serde_json::json;
use std::fs;
use tempfile::TempDir;

type Env<'a> = &'a [(&'a str, &'a str)];

const BLANK: [Env; 5] = [
    &[("LOTAR_PROJECT", "")],
    &[("LOTAR_PROJECT", "  ")],
    &[("LOTAR_DEFAULT_PROJECT", "")],
    &[("LOTAR_DEFAULT_PROJECT", " \t")],
    &[("LOTAR_PROJECT", ""), ("LOTAR_DEFAULT_PROJECT", " ")],
];

/// Projects ALPH (the default) and BETA with one ticket each.
fn workspace() -> TempDir {
    let tmp = crate::common::temp_dir();
    for project in ["ALPH", "BETA"] {
        let dir = tmp.path().join(".tasks").join(project);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("1.yml"), format!("title: Seed {project}\nstatus: Todo\npriority: Medium\ntype: Feature\n")).unwrap();
    }
    fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: ALPH\n").unwrap();
    tmp
}

fn lotar(tmp: &TempDir, env: Env) -> assert_cmd::Command {
    let mut cmd = lotar_in(tmp.path());
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT", "LOTAR_TEST_SILENT"] {
        cmd.env_remove(var);
    }
    cmd.env("LOTAR_DEFAULT_REPORTER", "tester").envs(env.iter().copied());
    cmd
}

/// Every ticket and project config file, as `PROJECT/file`.
fn files(tmp: &TempDir) -> Vec<String> {
    let mut found = Vec::new();
    for project in fs::read_dir(tmp.path().join(".tasks")).unwrap().map(Result::unwrap).filter(|entry| entry.path().is_dir()) {
        let project_name = project.file_name().into_string().unwrap();
        if !project_name.starts_with('@') {
            found.extend(fs::read_dir(project.path()).unwrap().map(|file| format!("{project_name}/{}", file.unwrap().file_name().to_string_lossy())));
        }
    }
    found.sort();
    found
}

#[test]
fn a_blank_variable_leaves_the_configured_default_project() {
    for env in BLANK {
        let tmp = workspace();
        let out = lotar(&tmp, env).succeeds(&["add", "One"]);
        assert!(String::from_utf8_lossy(&out.stdout).contains("ALPH-2"), "{env:?}: {out:?}");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("LOTAR_"), "no warning for {env:?}: {out:?}");
        assert!(!tmp.path().join(".tasks/PROJ").exists(), "{env:?}");
        for args in [&["list"][..], &["show", "1"], &["config", "show", "--explain"], &["config", "show", "--full", "--explain"]] {
            assert_eq!(lotar(&tmp, env).text_ok(args), lotar(&tmp, &[]).text_ok(args), "{env:?} {args:?}");
        }
    }
}

#[test]
fn a_blank_first_variable_leaves_the_second() {
    let tmp = workspace();
    let env = [("LOTAR_PROJECT", " "), ("LOTAR_DEFAULT_PROJECT", "BETA")];
    assert!(lotar(&tmp, &env).text_ok(&["add", "One"]).contains("BETA-2"));
    let explained = lotar(&tmp, &env).text_ok(&["config", "show", "--explain"]);
    assert!(explained.lines().any(|line| line.contains("project: BETA") && line.contains("(env)")), "{explained}");
}

#[test]
fn explain_credits_the_file_the_default_project_comes_from() {
    let tmp = workspace();
    let explained = lotar(&tmp, BLANK[0]).text_ok(&["config", "show", "--explain"]);
    assert!(explained.lines().any(|line| line.contains("project: ALPH") && line.contains("(global)")), "{explained}");
}

/// Without a configured default either, a blank variable names no project of its own.
#[test]
fn a_blank_variable_is_no_detected_project_name() {
    for env in [&[][..], BLANK[0], BLANK[1]] {
        let tmp = crate::common::temp_dir();
        let repo = tmp.path().join("orchard");
        fs::create_dir_all(repo.join(".tasks")).unwrap();
        fs::write(repo.join("package.json"), r#"{"name": "orchard"}"#).unwrap();
        let out = lotar(&tmp, env).current_dir(&repo).text_ok(&["config", "init", "--yes", "--dry-run"]);
        assert!(out.contains("ORCH"), "{env:?}: {out}");
    }
}

#[test]
fn mcp_creates_in_the_configured_default_project() {
    for env in BLANK {
        let tmp = workspace();
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}});
        let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "task_create", "arguments": {"title": "One"}}});
        let out = lotar(&tmp, env).write_stdin(format!("{init}\n{ready}\n{call}\n")).succeeds(&["mcp"]);
        assert!(tmp.path().join(".tasks/ALPH/2.yml").exists(), "{env:?}: {out:?}");
        assert!(!tmp.path().join(".tasks/PROJ").exists(), "{env:?}");
    }
}

#[test]
fn a_blank_project_option_is_refused_and_writes_nothing() {
    let tmp = workspace();
    let before = files(&tmp);
    let config = fs::read_to_string(tmp.path().join(".tasks/config.yml")).unwrap();
    for options in [["--project", ""], ["--project", "  "], ["--config", "default.project="], ["--config", "default.project=  "]] {
        for command in [&["add", "One"][..], &["add", "One", "--dry-run"], &["list"], &["config", "set", "default.priority", "High"]] {
            let args = [&options[..], command].concat();
            let out = lotar(&tmp, &[]).output_of(&args);
            assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("Project name cannot be empty"), "{args:?}: {out:?}");
        }
    }
    assert_eq!(files(&tmp), before);
    assert_eq!(fs::read_to_string(tmp.path().join(".tasks/config.yml")).unwrap(), config);
}

#[test]
fn a_name_still_selects_a_project() {
    let tmp = workspace();
    assert!(lotar(&tmp, &[("LOTAR_PROJECT", "BETA")]).text_ok(&["add", "One"]).contains("BETA-2"));
    for name in ["Garden", "Meadow"] {
        lotar(&tmp, &[]).text_ok(&["config", "init", "--project", name]);
    }
    assert!(lotar(&tmp, &[("LOTAR_PROJECT", "Garden")]).text_ok(&["add", "One"]).contains("GARD-1"));
    assert!(lotar(&tmp, &[]).text_ok(&["add", "Two", "--project", "Garden"]).contains("GARD-2"));
    assert!(lotar(&tmp, &[]).text_ok(&["--config", "default.project=Meadow", "add", "One"]).contains("MEAD-1"));
}
