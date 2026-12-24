//! DEV-1680: a `LOTAR_*` variable with a value LoTaR can't read is named in one
//! warning on stderr, and the command runs with the next layer's value.

use crate::common::cli::{Run, lotar_in};
use serde_json::Value;
use std::fs;
use std::process::Output;
use tempfile::TempDir;

fn workspace(config: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let project = tmp.path().join(".tasks/DEMO");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("1.yml"), "title: T\nstatus: Todo\npriority: Medium\ntype: Feature\n").unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), format!("default:\n  project: DEMO\n{config}")).unwrap();
    tmp
}

fn run(tmp: &TempDir, env: &[(&str, &str)], args: &[&str]) -> Output {
    lotar_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_TEST_SILENT").envs(env.iter().copied()).output_of(args)
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The one warning about `variable`, which must be there exactly once.
fn warning(out: &Output, variable: &str) -> String {
    let text = stderr(out);
    let lines: Vec<&str> = text.lines().filter(|line| line.contains(variable)).collect();
    assert_eq!(lines.len(), 1, "one warning about {variable}: {out:?}");
    lines[0].to_string()
}

fn shown_config(out: &Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{err}: {out:?}"))
}

#[test]
fn an_unreadable_flag_is_named_once_and_the_config_file_decides() {
    let tmp = workspace("auto:\n  identity: false\n");
    let args = ["--format", "json", "config", "show"];
    let expected = run(&tmp, &[], &args);
    assert!(!stderr(&expected).contains("LOTAR_"), "an unset variable gives no warning: {expected:?}");
    for value in ["0", "off", "yes", ""] {
        let out = run(&tmp, &[("LOTAR_AUTO_IDENTITY", value)], &args);
        let line = warning(&out, "LOTAR_AUTO_IDENTITY");
        for part in [format!("='{value}'"), "'true' or 'false'".to_string()] {
            assert!(line.contains(&part), "{part} is missing: {line}");
        }
        assert_eq!(shown_config(&out), shown_config(&expected), "{value:?}");
    }
    let readable = run(&tmp, &[("LOTAR_AUTO_IDENTITY", "TRUE")], &args);
    assert!(!stderr(&readable).contains("LOTAR_"), "{readable:?}");
    assert_ne!(shown_config(&readable), shown_config(&expected), "the readable value counts");
}

#[test]
fn an_unreadable_number_names_the_accepted_range() {
    let tmp = workspace("");
    let env = [("LOTAR_PORT", "abc"), ("LOTAR_SPRINTS_DEFAULT_CAPACITY_POINTS", "x"), ("LOTAR_ATTACHMENTS_MAX_UPLOAD_MB", "big")];
    let plain = run(&tmp, &[], &["list", "--format", "json"]);
    let out = run(&tmp, &env, &["list", "--format", "json"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, plain.stdout, "stdout stays the same");
    for (variable, value, accepted) in [
        ("LOTAR_PORT", "abc", "from 1 to 65535"),
        ("LOTAR_SPRINTS_DEFAULT_CAPACITY_POINTS", "x", "whole number"),
        ("LOTAR_ATTACHMENTS_MAX_UPLOAD_MB", "big", "integer (MiB)"),
    ] {
        let line = warning(&out, variable);
        assert!(line.contains(value) && line.contains(accepted), "{line}");
        // JSON output keeps its warnings machine readable too.
        let json: Value = serde_json::from_str(&line).unwrap_or_else(|err| panic!("{err}: {line}"));
        assert_eq!(json["status"], "warning", "{line}");
    }
}

#[test]
fn a_failing_command_keeps_its_exit_code() {
    let tmp = workspace("");
    let args = ["show", "DEMO-99"];
    let out = run(&tmp, &[("LOTAR_STRICT_MEMBERS", "maybe")], &args);
    warning(&out, "LOTAR_STRICT_MEMBERS");
    assert_eq!(out.status.code(), run(&tmp, &[], &args).status.code());
    assert!(!out.status.success(), "{out:?}");
}

#[test]
fn the_first_of_two_variables_decides_also_when_unreadable() {
    let tmp = workspace("server:\n  port: 9123\n");
    let out = run(&tmp, &[("LOTAR_PORT", "abc"), ("LOTAR_SERVER_PORT", "9456")], &["--format", "json", "config", "show"]);
    warning(&out, "LOTAR_PORT");
    // The port itself: the output also prints the scratch folder, whose random name can hold either number.
    let config = shown_config(&out);
    assert_eq!(config["config"]["server_port"], 9123, "{config}");
}

#[test]
fn mcp_warns_at_start_and_keeps_stdout_for_the_protocol() {
    let tmp = workspace("");
    // Empty stdin: the server starts and ends.
    let out = run(&tmp, &[("LOTAR_AUTO_IDENTITY", "0")], &["mcp"]);
    warning(&out, "LOTAR_AUTO_IDENTITY");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("LOTAR_"), "{out:?}");
}

#[test]
fn serve_refuses_an_unreadable_port_without_also_calling_it_ignored() {
    let tmp = workspace("");
    let env = [("LOTAR_PORT", "abc"), ("LOTAR_AUTO_IDENTITY", "0")];
    let out = run(&tmp, &env, &["serve", "--host", "127.0.0.1"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(warning(&out, "LOTAR_PORT").contains("Invalid port configured in LOTAR_PORT"), "{out:?}");
    warning(&out, "LOTAR_AUTO_IDENTITY");
}

#[test]
fn completions_do_not_read_the_config_and_do_not_warn() {
    let tmp = workspace("");
    let out = run(&tmp, &[("LOTAR_AUTO_IDENTITY", "0")], &["completions", "generate", "--shell", "bash"]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
}
