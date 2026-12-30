//! DEV-2052: a mistake inside a sync remote's mapping loaded without a word,
//! and the field silently never synced. `config validate`, `verify` and
//! `sync check` name it.
#![cfg(unix)]

use crate::common::cli::{Run, silent_in};
use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use tempfile::TempDir;

const GLOBAL: &str = "default:\n  project: APP\n";

const PROJECT: &str = "\
issue:
  states: [Backlog, Doing, Überprüfung, Shipped]
  types: [Bug, Story]
  priorities: [Low, High]
custom:
  fields: [fixed_in, team]
";

const REMOTE: &str = "\
remotes:
  gh:
    provider: github
    repo: acme/demo
    auth_profile: fixture
    mapping:
      titel: title
      Fixed_In: milestone
      tag_list: labels
      team: labels
      finding: labels
      status:
        field: State
        default: Backlog
        values:
          backlog: OPEN
          überprüfung: open
          Doin: open
          Shipped: close
      type:
        field: labels
        values:
          Bug: bug
          Feature: enhancement
      priority:
        field: labels
        values:
          HIGH: urgent
          Urgent: urgent
";

/// Each mistake in [`REMOTE`], and what its warning says.
const WARNINGS: &[(&str, &[&str])] = &[
    ("remotes.gh.mapping.titel", &["did you mean 'title'?"]),
    ("remotes.gh.mapping.Fixed_In", &["did you mean 'fixed_in'?"]),
    ("remotes.gh.mapping.tag_list", &["nor a custom field"]),
    ("remotes.gh.mapping.status.values.Doin", &["'Doin'", "did you mean 'Doing'?"]),
    ("remotes.gh.mapping.status.values.Shipped", &["'close'", "'open'", "'closed'"]),
    ("remotes.gh.mapping.type.values.Feature", &["'Feature'"]),
    ("remotes.gh.mapping.priority.values.Urgent", &["'Urgent'"]),
];

fn workspace(global: &str, project: Option<&str>) -> TempDir {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".tasks/APP")).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), global).unwrap();
    if let Some(project) = project {
        fs::write(tmp.path().join(".tasks/APP/config.yml"), project).unwrap();
    }
    tmp
}

/// Whether `lotar args` succeeded, its standard output and all it printed.
fn run(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    cmd.env("HOME", dir).env("LOTAR_IGNORE_HOME_CONFIG", "0");
    let out = cmd.output_of(args);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let all = format!("{stdout}{}", String::from_utf8_lossy(&out.stderr));
    (out.status.success(), stdout, all)
}

fn validate(dir: &Path) -> String {
    let (passed, _, out) = run(dir, &["config", "validate", "--project=APP"]);
    assert!(passed, "{out}");
    out
}

/// The mapping warnings `verify` finds in APP.
fn verify(dir: &Path) -> Vec<String> {
    let (passed, stdout, out) = run(dir, &["--format=json", "verify"]);
    assert!(passed, "{out}");
    let json: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {out}"));
    let findings = json["findings"].as_array().unwrap().iter();
    findings
        .filter(|finding| finding["severity"] == "warning" && finding["message"].as_str().unwrap().contains(".mapping."))
        .map(|finding| {
            assert!(finding.to_string().contains("\"APP\""), "{finding}");
            finding["message"].as_str().unwrap().to_string()
        })
        .collect()
}

/// One warning for each entry of `expected`, and no other about a mapping.
fn assert_warnings(lines: &[String], expected: &[(&str, &[&str])]) {
    for (path, says) in expected {
        let found: Vec<_> = lines.iter().filter(|line| line.contains(&format!("{path}: "))).collect();
        assert_eq!(found.len(), 1, "one warning for {path} in {lines:#?}");
        for text in *says {
            assert!(found[0].contains(text), "{path}: {text:?} in {:?}", found[0]);
        }
    }
    assert_eq!(lines.len(), expected.len(), "{lines:#?}");
}

fn mapping_lines(out: &str) -> Vec<String> {
    out.lines().filter(|line| line.contains(".mapping.")).map(str::to_string).collect()
}

/// A project whose GitHub remote has this mapping, given at the indentation of [`REMOTE`]'s.
fn with_mapping(mapping: &str) -> String {
    let (head, _) = REMOTE.split_once("      titel").unwrap();
    format!("{head}{mapping}")
}

#[test]
fn validate_and_verify_name_each_mistake() {
    let tmp = workspace(GLOBAL, Some(&format!("{PROJECT}{REMOTE}")));
    assert_warnings(&mapping_lines(&validate(tmp.path())), WARNINGS);
    assert_warnings(&verify(tmp.path()), WARNINGS);
    let (passed, _, out) = run(tmp.path(), &["verify", "--strict"]);
    assert!(!passed, "{out}");
    let (_, _, out) = run(tmp.path(), &["config", "validate", "--project=APP", "--errors-only"]);
    assert_warnings(&mapping_lines(&out), &[]);
}

#[test]
fn an_inherited_remote_is_checked_against_the_project() {
    let tmp = workspace(&format!("{GLOBAL}{REMOTE}"), Some(PROJECT));
    assert_warnings(&mapping_lines(&validate(tmp.path())), WARNINGS);
    assert_warnings(&verify(tmp.path()), WARNINGS);

    // The project's folder has no config of its own.
    let tmp = workspace(&format!("{GLOBAL}{PROJECT}{REMOTE}"), None);
    assert_warnings(&verify(tmp.path()), WARNINGS);
}

#[test]
fn with_any_custom_field_allowed_only_a_near_name_is_a_mistake() {
    let project = with_mapping("      titel: title\n      Assignee: assignees\n      squad: labels\n      task_type: labels\n      affect: milestone\n");
    let expected: &[(&str, &[&str])] =
        &[("remotes.gh.mapping.titel", &["did you mean 'title'?"]), ("remotes.gh.mapping.Assignee", &["did you mean 'assignee'?"])];
    let tmp = workspace(GLOBAL, Some(&project));
    assert_warnings(&mapping_lines(&validate(tmp.path())), expected);

    let typed = format!("{project}custom_field_properties:\n  affects:\n    type: version\n");
    let tmp = workspace(GLOBAL, Some(&typed));
    let expected = [expected, &[("remotes.gh.mapping.affect", &["did you mean 'affects'?"][..])]].concat();
    assert_warnings(&mapping_lines(&validate(tmp.path())), &expected);
}

#[test]
fn a_github_state_is_open_or_closed() {
    let state = |mapping: &str| {
        let tmp = workspace(GLOBAL, Some(&with_mapping(mapping)));
        mapping_lines(&validate(tmp.path()))
    };
    let both: &[&str] = &["'done'", "'open'", "'closed'"];
    assert_warnings(&state("      status:\n        field: state\n        set: done\n"), &[("remotes.gh.mapping.status.set", both)]);
    assert_warnings(&state("      status:\n        field: state\n        default: done\n"), &[("remotes.gh.mapping.status.default", both)]);
    // Without `field` it is GitHub's `status`, another name for the state.
    assert_warnings(&state("      status:\n        values:\n          Todo: done\n"), &[("remotes.gh.mapping.status.values.Todo", both)]);
    assert_warnings(&state("      status:\n        field: state\n        set: Closed\n        default: OPEN\n"), &[]);
    // Labels and Jira statuses are free names.
    assert_warnings(&state("      status:\n        field: labels\n        set: done\n        values:\n          Todo: waiting\n"), &[]);
}

#[test]
fn a_list_that_leaves_statuses_out_is_fine() {
    let tmp = workspace(GLOBAL, Some(&with_mapping("      title: title\n      status:\n        field: state\n        values:\n          Done: closed\n")));
    assert_warnings(&mapping_lines(&validate(tmp.path())), &[]);
    assert_warnings(&verify(tmp.path()), &[]);
}

/// Answers every request with an empty object until the test ends.
fn github() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            let _ = write!(reader.into_inner(), "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
        }
    });
    url
}

#[test]
fn sync_check_shows_the_warnings_and_succeeds() {
    let tmp = workspace(&format!("{GLOBAL}{REMOTE}"), Some(PROJECT));
    let home = tmp.path().join(".lotar");
    let profile = "auth_profiles:\n  fixture:\n    provider: github\n    method: token\n    token_env: dev2052-fake-token\n    api_url: ";
    fs::write(&home, format!("{profile}{}\n", github())).unwrap();
    fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();

    let (passed, _, out) = run(tmp.path(), &["sync", "check", "gh"]);
    assert!(passed, "{out}");
    assert_warnings(&mapping_lines(&out), WARNINGS);

    let (passed, stdout, out) = run(tmp.path(), &["--format=json", "sync", "check", "gh", "--project=APP"]);
    assert!(passed, "{out}");
    let json: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {out}"));
    let warnings: Vec<String> = json["warnings"].as_array().unwrap().iter().map(|warning| warning.as_str().unwrap().to_string()).collect();
    assert_warnings(&warnings, WARNINGS);
}

/// The `yaml` blocks of the sync help page that hold a mapping, as project configs.
fn documented_configs() -> Vec<String> {
    let page = fs::read_to_string(Path::new(env!("REPO_ROOT")).join("docs/help/sync.md")).unwrap();
    let blocks = page.split("```yaml\n").skip(1).filter_map(|rest| rest.split_once("```")).map(|(block, _)| block);
    blocks
        .filter(|block| block.contains("mapping:"))
        .map(|block| {
            if block.starts_with("mapping:") {
                let nested: String = block.lines().map(|line| format!("    {line}\n")).collect();
                format!("remotes:\n  jira:\n    provider: jira\n    project: ENG\n{nested}")
            } else {
                block.to_string()
            }
        })
        .collect()
}

#[test]
fn documented_mappings_and_scaffolds_have_no_mistake() {
    let configs = documented_configs();
    assert!(configs.len() >= 3, "{configs:#?}");
    for config in configs {
        let tmp = workspace(GLOBAL, Some(&config));
        assert_warnings(&mapping_lines(&validate(tmp.path())), &[]);
    }

    let tmp = TempDir::new().unwrap();
    let (passed, _, out) = run(tmp.path(), &["init", "--project=APP", "--with=sync:jira,sync:github"]);
    assert!(passed, "{out}");
    let path = tmp.path().join(".tasks/APP/config.yml");
    let scaffold = fs::read_to_string(&path).unwrap();
    let at = scaffold.find("# remotes:").unwrap_or_else(|| panic!("{scaffold}"));
    let uncommented: String = scaffold[at..].lines().map(|line| format!("{}\n", line.strip_prefix("# ").unwrap_or(line.trim_start_matches('#')))).collect();
    fs::write(&path, format!("{}{uncommented}", &scaffold[..at])).unwrap();
    let shown = run(tmp.path(), &["config", "show", "--full", "--project=APP"]).2;
    assert!(shown.contains("github: {") && shown.contains("jira: {"), "{shown}\n{uncommented}");
    assert_warnings(&verify(tmp.path()), &[]);
}
