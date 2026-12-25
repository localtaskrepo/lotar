//! DEV-1825: a read command with a `--project` that names no project says so and lists the projects there are,
//! instead of answering "nothing found". Over REST and MCP the config of such a project is an error too.

use crate::common::cli::silent_in;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use tempfile::TempDir;

const TICKET: &str = "title: Seed\nstatus: Todo\npriority: Medium\ntype: Feature\n";

struct Workspace(TempDir);

impl Workspace {
    /// WEB; FRON, named FRONTEND; ALPH without a name; and EMPT without tickets.
    fn new() -> Self {
        let ws = Self(TempDir::new().unwrap());
        ws.write("WEB/config.yml", "project:\n  name: WEB\n");
        ws.write("WEB/1.yml", TICKET);
        ws.write("FRON/config.yml", "project:\n  name: FRONTEND\n");
        ws.write("FRON/1.yml", TICKET);
        ws.write("ALPH/1.yml", TICKET);
        ws.write("EMPT/config.yml", "project:\n  name: EMPT\n");
        ws
    }

    fn tasks(&self) -> PathBuf {
        self.0.path().join(".tasks")
    }

    fn write(&self, file: &str, text: &str) {
        write(&self.tasks().join(file), text);
    }

    fn run(&self, args: &[&str]) -> Output {
        silent_in(self.0.path()).env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_WORKSPACE_ROOT").args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Standard error of a command that exits with 1.
    fn refused(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn git(&self, args: &[&str]) {
        let mut git = std::process::Command::new("git");
        git.current_dir(self.0.path()).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]);
        assert!(git.args(args).output().unwrap().status.success(), "git {args:?}");
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

const COMMANDS: &[&[&str]] = &[
    &["list"],
    &["config", "show"],
    &["stats", "distribution", "--field", "status"],
    &["stats", "due"],
    &["stats", "age"],
    &["stats", "churn"],
    &["stats", "activity"],
    &["stats", "effort"],
    &["changelog"],
    &["sprint", "backlog"],
    &["release", "backlog"],
];

const MESSAGE: &str = "Project 'WBE' not found. Existing projects: ALPH, EMPT, FRON, WEB.";

#[test]
fn a_read_command_names_the_unknown_project_and_the_existing_ones() {
    let ws = Workspace::new();
    for in_git in [false, true] {
        if in_git {
            ws.git(&["init", "-q"]);
        }
        for command in COMMANDS {
            let args = [command, &["--project", "WBE"][..]].concat();
            let stderr = ws.refused(&args);
            assert!(stderr.contains(MESSAGE), "{args:?}: {stderr}");

            let stderr = ws.refused(&[&["--format", "json"][..], &args].concat());
            let error: Value = serde_json::from_str(stderr.trim()).unwrap_or_else(|err| panic!("{args:?}: {err}: {stderr}"));
            assert_eq!((&error["status"], &error["message"]), (&json!("error"), &json!(MESSAGE)), "{args:?}");
        }
    }
}

#[test]
fn a_project_in_the_query_is_checked_too() {
    let ws = Workspace::new();
    for args in [
        &["list", "project:WBE"][..],
        &["list", "project:WBE", "--project", "WEB"],
        &["list", "project:WEB", "--project", "WBE"],
        &["list", "project:WBE", "--all-repos"],
        &["sprint", "backlog", "project:WBE"],
        &["release", "backlog", "project:WBE"],
        &["stats", "age", "--filter", "project:WBE"],
    ] {
        let stderr = ws.refused(args);
        assert!(stderr.contains(MESSAGE), "{args:?}: {stderr}");
    }
}

#[test]
fn an_existing_project_answers_to_every_name_it_has() {
    let ws = Workspace::new();
    ws.git(&["init", "-q"]);
    for name in ["WEB", "web", "FRON", "FRONTEND", "ALPH", "Alphabet", "EMPT"] {
        for command in COMMANDS {
            ws.ok(&[command, &["--project", name][..]].concat());
        }
    }
    assert!(ws.ok(&["list", "--project", "FRONTEND"]).contains("FRON-1"));
    assert!(ws.ok(&["list", "--project", "Alphabet"]).contains("ALPH-1"));
    assert!(!ws.ok(&["list", "--project", "EMPT"]).contains("-1"));
}

#[test]
fn a_project_of_a_nested_workspace_is_known() {
    let ws = Workspace::new();
    write(&ws.0.path().join("sub/.tasks/NESTED/1.yml"), TICKET);
    assert!(ws.ok(&["list", "--project", "NESTED"]).contains("NESTED-1"));
    assert!(ws.refused(&["list", "--project", "WBE"]).contains("FRON, NESTED, WEB"));
}

#[test]
fn a_workspace_without_projects_answers_as_before_without_the_flag() {
    let ws = Workspace(TempDir::new().unwrap());
    fs::create_dir_all(ws.tasks()).unwrap();
    ws.ok(&["list"]);
    ws.ok(&["config", "show"]);
    ws.ok(&["stats", "age"]);
    let stderr = ws.refused(&["list", "--project", "WBE"]);
    assert!(stderr.contains("Project 'WBE' not found. There are no projects yet."), "{stderr}");
}

/// The default project may not exist yet; only a named one is checked.
#[test]
fn a_missing_default_project_is_no_error() {
    let ws = Workspace::new();
    ws.write("config.yml", "default:\n  project: NEXT\n");
    ws.git(&["init", "-q"]);
    // `stats activity` has always refused it.
    for command in COMMANDS.iter().filter(|command| !command.contains(&"activity")) {
        ws.ok(command);
    }
}

#[test]
fn changelog_still_shows_a_deleted_project() {
    let ws = Workspace::new();
    ws.git(&["init", "-q"]);
    ws.git(&["add", "."]);
    ws.git(&["commit", "-q", "-m", "seed"]);
    fs::remove_dir_all(ws.tasks().join("WEB")).unwrap();
    assert!(ws.ok(&["changelog", "--project", "web"]).contains("WEB-1"));
    assert!(ws.refused(&["changelog", "--project", "WBE"]).contains("Project 'WBE' not found"));
}

#[test]
fn all_repos_fails_only_when_no_repo_holds_the_project() {
    let ws = Workspace::new();
    let other = TempDir::new().unwrap();
    write(&other.path().join(".tasks/OPS/1.yml"), TICKET);
    ws.write("config.yml", &format!("repos:\n  infra: {}\n  gone: /nowhere/at/all\n", other.path().display()));
    assert!(ws.ok(&["list", "--all-repos", "--project", "OPS"]).contains("OPS-1"));
    assert!(ws.ok(&["list", "--all-repos", "--project", "WEB"]).contains("WEB-1"));
    let stderr = ws.refused(&["list", "--all-repos", "--project", "WBE"]);
    assert!(stderr.contains("Project 'WBE' not found. Existing projects: ALPH, EMPT, FRON, OPS, WEB."), "{stderr}");
    assert!(stderr.contains("repo 'gone'"), "the project may be in the repo left out: {stderr}");
}

fn get(path: &str, project: &str) -> (u16, Value) {
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "GET".into(),
        path: path.into(),
        query: HashMap::from([("project".to_string(), project.to_string())]),
        headers: HashMap::new(),
        body: Vec::new(),
    });
    (response.status, serde_json::from_slice(&response.body).unwrap())
}

#[test]
fn rest_and_mcp_refuse_the_config_of_an_unknown_project() {
    let ws = Workspace::new();
    ws.write("config.yml", "default:\n  project: NEXT\n");
    ws.write("FRON/config.yml", "project:\n  name: FRONTEND\nissue:\n  tags: [only-here]\n");
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks().to_str().unwrap());
    for path in ["/api/config/show", "/api/config/inspect"] {
        let (status, body) = get(path, "WBE");
        assert_eq!((status, &body["error"]["message"]), (404, &json!(MESSAGE)), "{path}: {body}");
        // The default project may not exist yet: the web UI asks for its config before the first ticket.
        for name in ["web", "FRON", "Alphabet", "EMPT", "NEXT", ""] {
            assert_eq!(get(path, name).0, 200, "{path} {name}");
        }
        assert!(get(path, "FRONTEND").1.to_string().contains("only-here"), "{path}: a full name gets the project's settings");
    }
    let mcp = |project: &str| {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "config_show", "arguments": {"project": project}}});
        lotar::mcp::server::handle_json_line(&request.to_string())
    };
    assert!(mcp("WBE").contains(MESSAGE), "{}", mcp("WBE"));
    assert!(mcp("FRONTEND").contains("only-here"));
}

/// DEV-1829: the counts of a mistyped name read as a project without work.
#[test]
fn mcp_project_stats_refuses_a_name_without_a_project() {
    let ws = Workspace::new();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks().to_str().unwrap());
    let call = |name: &str| -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "project_stats", "arguments": {"name": name}}});
        serde_json::from_str(&lotar::mcp::server::handle_json_line(&request.to_string())).unwrap()
    };

    let unknown = call("WBE");
    assert_eq!(unknown["result"]["isError"], json!(true), "{unknown}");
    assert!(unknown.to_string().contains(MESSAGE), "{unknown}");
    for blank in ["", "  "] {
        let response = call(blank);
        assert_eq!(response["error"]["code"], json!(-32602), "{blank:?}: {response}");
    }

    for (name, open) in [("WEB", 1), ("web", 1), ("FRON", 1), ("FRONTEND", 1), ("Alphabet", 1), ("EMPT", 0)] {
        let response = call(name);
        let stats: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap_or_else(|err| panic!("{name}: {err}: {response}"));
        assert_eq!((&stats["name"], &stats["open_count"]), (&json!(name), &json!(open)), "{name}: {stats}");
    }
}
