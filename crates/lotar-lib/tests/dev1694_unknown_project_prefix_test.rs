//! DEV-1694: a `--project` that names no project never falls back to a
//! project that only shares its generated prefix, and a project created by a
//! full name is still found by that name. A create refuses such a name and
//! gives the command that creates the project (DEV-2513).

use crate::common::cli::silent_in;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::utils::project::{generate_project_prefix, resolve_project_input};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Output;
use tempfile::TempDir;

struct Workspace(TempDir);

impl Workspace {
    fn new(projects: &[&str]) -> Self {
        let workspace = Self(TempDir::new().unwrap());
        fs::create_dir_all(workspace.tasks()).unwrap();
        for prefix in projects {
            workspace.write(prefix, "config.yml", &format!("project:\n  name: {prefix}\n"));
            workspace.write(prefix, "1.yml", &format!("title: Seed {prefix}\nstatus: Todo\npriority: Medium\ntype: Feature\n"));
        }
        workspace
    }

    fn tasks(&self) -> PathBuf {
        self.0.path().join(".tasks")
    }

    fn write(&self, prefix: &str, file: &str, text: &str) {
        fs::create_dir_all(self.tasks().join(prefix)).unwrap();
        fs::write(self.tasks().join(prefix).join(file), text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.tasks().join(file)).unwrap()
    }

    fn command(&self, args: &[&str]) -> assert_cmd::Command {
        let mut cmd = silent_in(self.0.path());
        cmd.env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_WORKSPACE_ROOT").env("LOTAR_DEFAULT_REPORTER", "ann").args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Standard output of a command that succeeds.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// `args` are refused, naming the command that creates the project; that command is then run.
    fn refused_then_created(&self, args: &[&str], name: &str, prefix: &str) {
        let before = self.projects();
        let output = self.run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut init = vec!["config", "init", "--project", name];
        if generate_project_prefix(name) != prefix {
            init.extend(["--prefix", prefix]);
        }
        assert!(!output.status.success() && stderr.contains(&format!("'lotar {}'", init.join(" "))), "{args:?}: {output:?}");
        assert_eq!(self.projects(), before, "{args:?}");
        self.ok(&init);
    }

    fn projects(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.tasks())
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().into_string().unwrap())
            .filter(|name| !name.starts_with('@'))
            .collect();
        names.sort();
        names
    }
}

#[test]
fn config_set_refuses_a_name_that_only_shares_the_prefix() {
    let ws = Workspace::new(&["AUTH"]);
    let before = ws.read("AUTH/config.yml");
    let output = ws.run(&["config", "set", "default.priority", "High", "--project", "AUTHOR"]);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "{output:?}");
    assert!(stderr.contains("Project 'AUTHOR' not found"), "{stderr}");
    assert!(stderr.contains("lotar config init --project AUTHOR --prefix AUTH2"), "{stderr}");
    assert_eq!(ws.read("AUTH/config.yml"), before);
    assert_eq!(ws.projects(), ["AUTH"]);

    // The hint works, and the project is then found by its name.
    ws.ok(&["config", "init", "--project", "AUTHOR", "--prefix", "AUTH2"]);
    ws.ok(&["config", "set", "default.priority", "High", "--project", "AUTHOR"]);
    assert!(ws.read("AUTH2/config.yml").contains("priority: High"));
    assert_eq!(ws.read("AUTH/config.yml"), before);
}

#[test]
fn list_shows_no_tickets_of_the_other_project() {
    let ws = Workspace::new(&["AUTH"]);
    for (project, found) in [("AUTHOR", false), ("AUTH", true), ("auth", true)] {
        let output = ws.run(&["list", "--project", project]);
        assert_eq!(String::from_utf8_lossy(&output.stdout).contains("AUTH-1"), found, "{project}: {output:?}");
    }
}

#[test]
fn add_names_the_command_that_creates_the_project_and_then_finds_it() {
    for (existing, prefix) in [(&["AUTH"][..], "AUTH2"), (&["AUTH", "AUTH2"], "AUTH3")] {
        let ws = Workspace::new(existing);
        ws.refused_then_created(&["add", "one", "--project", "AUTHOR"], "AUTHOR", prefix);
        assert!(ws.ok(&["add", "one", "--project", "AUTHOR"]).contains(&format!("{prefix}-1")));
        assert!(ws.ok(&["add", "two", "--project", "AUTHOR"]).contains(&format!("{prefix}-2")));
        assert!(ws.read(&format!("{prefix}/config.yml")).contains("name: AUTHOR"));
        assert!(ws.ok(&["list", "--project", "author"]).contains(&format!("{prefix}-2")));
        for other in existing {
            assert!(!ws.tasks().join(other).join("2.yml").exists());
            assert_eq!(ws.read(&format!("{other}/config.yml")), format!("project:\n  name: {other}\n"));
        }
    }
}

#[test]
fn many_taken_prefixes_never_lead_back_to_the_first() {
    let mut taken = vec!["AUTH".to_string()];
    taken.extend((2..=120).map(|suffix| format!("AUTH{suffix}")));
    let ws = Workspace::new(&taken.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(resolve_project_input("AUTHOR", &ws.tasks()), "AUTH121");
}

/// A project without a configured name is found by any name that gives its
/// prefix. Writing to it must not end that by naming it after its prefix.
#[test]
fn a_project_without_a_name_keeps_answering_to_its_full_name() {
    let ws = Workspace::new(&[]);
    ws.write("ALPH", "1.yml", "title: Seed\nstatus: Todo\npriority: Medium\ntype: Feature\n");
    ws.ok(&["assignee", "ALPH-1", "bob"]);
    assert!(ws.ok(&["list", "--project", "Alphabet"]).contains("ALPH-1"));
    assert!(ws.ok(&["add", "two", "--project", "Alphabet"]).contains("ALPH-2"));
    assert!(ws.read("ALPH/config.yml").contains("name: Alphabet"));
    assert!(ws.ok(&["add", "three", "--project", "Alphabet"]).contains("ALPH-3"));
    assert_eq!(ws.projects(), ["ALPH"]);
}

/// Creates find the project of a full name in the environment, over the CLI and MCP.
#[test]
fn a_project_name_in_the_environment_never_selects_another_project() {
    let ws = Workspace::new(&["AUTH"]);
    let output = ws.command(&["add", "one"]).env("LOTAR_PROJECT", "AUTHOR").output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(ws.projects(), ["AUTH"]);
    ws.ok(&["config", "init", "--project", "AUTHOR", "--prefix", "AUTH2"]);
    for title in ["one", "two"] {
        let output = ws.command(&["add", title]).env("LOTAR_PROJECT", "AUTHOR").output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    mcp_create(&ws, "three", Some("AUTHOR"));
    assert_eq!(ws.projects(), ["AUTH", "AUTH2"]);
    assert!(ws.tasks().join("AUTH2/3.yml").exists());
    assert!(!ws.tasks().join("AUTH/2.yml").exists());
}

/// DEV-1701: `--config default.project` finds the project as `--project` does,
/// also over a name in the environment.
#[test]
fn a_config_override_of_the_default_project_never_selects_another_project() {
    for (value, prefix) in [("AUTHOR", "AUTH2"), ("AUTH", "AUTH"), ("auth", "AUTH"), ("Pay Desk", "PAY"), ("PAY", "PAY"), ("Billing", "BILL")] {
        let ws = Workspace::new(&["AUTH", "PAY"]);
        ws.write("PAY", "config.yml", "project:\n  name: Pay Desk\n");
        let setting = format!("default.project={value}");
        let first = if prefix == "AUTH" || prefix == "PAY" { 2 } else { 1 };
        if first == 1 {
            ws.refused_then_created(&["--config", &setting, "add", "one"], value, prefix);
        }
        for (title, number) in [("one", first), ("two", first + 1)] {
            let output = ws.command(&["--config", &setting, "add", title]).env("LOTAR_PROJECT", "Elsewhere").output().unwrap();
            assert!(output.status.success(), "{value}: {output:?}");
            assert!(ws.tasks().join(prefix).join(format!("{number}.yml")).exists(), "{value}: {output:?} {:?}", ws.projects());
        }
        let shown = ws.ok(&["--config", &setting, "config", "show", "--full"]);
        assert!(shown.contains(&format!("project: {prefix}")), "{value}: {shown}");
    }

    // Over MCP too.
    let ws = Workspace::new(&["AUTH"]);
    ws.ok(&["config", "init", "--project", "AUTHOR", "--prefix", "AUTH2"]);
    for title in ["one", "two"] {
        mcp_create_with(&ws, title, &["--config", "default.project=AUTHOR", "mcp"], Some("Elsewhere"));
    }
    assert_eq!(ws.projects(), ["AUTH", "AUTH2"]);
    assert!(ws.tasks().join("AUTH2/2.yml").exists());

    // A name no project has must still be usable as a prefix.
    let output = ws.run(&["--config", "default.project=No Such", "add", "one"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid --config override"), "{output:?}");
    assert_eq!(ws.projects(), ["AUTH", "AUTH2"]);
}

/// The MCP server (as REST) creates in the default project, which may be
/// configured by a full name.
#[test]
fn creates_without_a_project_find_the_default_by_its_name() {
    let ws = Workspace::new(&["AUTH"]);
    fs::write(ws.tasks().join("config.yml"), "default:\n  project: AUTHOR\n").unwrap();
    ws.ok(&["config", "init", "--project", "AUTHOR", "--prefix", "AUTH2"]);
    for title in ["one", "two"] {
        mcp_create(&ws, title, None);
    }
    assert_eq!(ws.projects(), ["AUTH", "AUTH2"]);
    assert!(ws.tasks().join("AUTH2/2.yml").exists());
}

#[test]
fn scan_finds_the_project_by_its_name() {
    let ws = Workspace::new(&["AUTH"]);
    ws.ok(&["config", "init", "--project", "AUTHOR", "--prefix", "AUTH2"]);
    for file in ["one.rs", "two.rs"] {
        fs::write(ws.0.path().join(file), format!("// TODO: tidy {file}\n")).unwrap();
        ws.ok(&["scan", file, "--project", "AUTHOR"]);
    }
    assert_eq!(ws.projects(), ["AUTH", "AUTH2"]);
    assert!(ws.tasks().join("AUTH2/2.yml").exists());
}

/// DEV-1698: `(value, stored)` next to AUTH and a project PAY named "Pay Desk".
const DEFAULT_PROJECTS: [(&str, &str); 6] = [("AUTHOR", "AUTH2"), ("AUTH", "AUTH"), ("auth", "AUTH"), ("Pay Desk", "PAY"), ("PAY", "PAY"), ("Billing", "BILL")];

fn default_project_workspace() -> Workspace {
    let ws = Workspace::new(&["AUTH", "PAY"]);
    ws.write("PAY", "config.yml", "project:\n  name: Pay Desk\n");
    ws
}

#[test]
fn config_set_default_project_finds_the_project_as_the_flag_does() {
    for (value, stored) in DEFAULT_PROJECTS {
        let ws = default_project_workspace();
        ws.ok(&["config", "set", "default.project", value, "--global"]);
        assert!(ws.read("config.yml").contains(&format!("project: {stored}\n")), "{value}: {}", ws.read("config.yml"));
        assert_eq!(resolve_project_input(value, &ws.tasks()), stored);
        if !ws.projects().contains(&stored.to_string()) {
            ws.refused_then_created(&["add", "one"], stored, stored);
        }
        assert!(ws.ok(&["add", "one"]).contains(&format!("{stored}-")), "{value}");
    }

    // A name no project has must still be usable as a prefix.
    let ws = default_project_workspace();
    let output = ws.run(&["config", "set", "default.project", "No Such", "--global"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(!ws.tasks().join("config.yml").exists());
}

#[test]
fn rest_config_set_default_project_finds_the_project_as_the_flag_does() {
    for (value, stored) in DEFAULT_PROJECTS {
        let ws = default_project_workspace();
        let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks().to_string_lossy());
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: "/api/config/set".into(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&serde_json::json!({"global": true, "values": {"default.project": value}})).unwrap(),
        });
        assert_eq!(response.status, 200, "{value}: {}", String::from_utf8_lossy(&response.body));
        assert!(ws.read("config.yml").contains(&format!("project: {stored}\n")), "{value}: {}", ws.read("config.yml"));
    }
}

/// Projects with these prefixes and names, each with a ticket 1.
fn named_workspace(projects: &[(&str, &str)]) -> Workspace {
    let ws = Workspace::new(&projects.iter().map(|(prefix, _)| *prefix).collect::<Vec<_>>());
    for (prefix, name) in projects {
        ws.write(prefix, "config.yml", &format!("project:\n  name: {name}\n"));
    }
    ws
}

/// DEV-2153: `beta` is the project named `Beta`, not a new one.
#[test]
fn a_project_name_is_found_in_any_letter_case() {
    for (name, spellings) in [("Beta", ["beta", "BETA"]), ("Été", ["été", "ÉTÉ"])] {
        for typed in spellings {
            let ws = named_workspace(&[("BB", name), ("WEB", "Site")]);
            assert!(ws.ok(&["add", "two", "-p", typed]).contains("BB-2"), "{typed}");
            let output = ws.command(&["add", "three"]).env("LOTAR_PROJECT", typed).output().unwrap();
            assert!(String::from_utf8_lossy(&output.stdout).contains("BB-3"), "{typed}: {output:?}");
            mcp_create(&ws, "four", Some(typed));
            assert!(ws.tasks().join("BB/4.yml").exists(), "{typed}");

            assert!(ws.ok(&["list", "-p", typed]).contains("BB-3"), "{typed}");
            assert!(ws.ok(&["list", &format!("project:{typed}")]).contains("BB-3"), "{typed}");
            assert!(ws.ok(&["config", "show", "--project", typed]).contains(name), "{typed}");
            assert!(ws.ok(&["task", "move", "WEB-1", "--to", typed]).contains("BB-5"), "{typed}");
            assert_eq!(ws.projects(), ["BB", "WEB"], "{typed}");
        }
    }
}

#[test]
fn a_prefix_then_the_exact_name_win_over_a_name_in_another_letter_case() {
    let ws = named_workspace(&[("BB", "Beta"), ("CC", "BETA")]);
    for (typed, prefix) in [("Beta", "BB"), ("BETA", "CC"), ("beta", "BB"), ("cc", "CC")] {
        assert_eq!(resolve_project_input(typed, &ws.tasks()), prefix, "{typed}");
    }
    let ws = named_workspace(&[("BB", "Beta"), ("BETA", "Other")]);
    assert_eq!(resolve_project_input("beta", &ws.tasks()), "BETA");
}

/// The prefix of a new project is never another project's name: that project would no longer be found by it.
#[test]
fn a_new_project_gets_no_prefix_that_is_another_projects_name() {
    let ws = named_workspace(&[("BB", "Beta")]);
    assert!(!ws.run(&["list", "-p", "Betamax"]).status.success());
    ws.refused_then_created(&["add", "new", "-p", "Betamax"], "Betamax", "BETA2");
    for number in [1, 2] {
        assert!(ws.ok(&["add", "new", "-p", "Betamax"]).contains(&format!("BETA2-{number}")));
    }
    mcp_create(&ws, "three", Some("Betamax"));
    assert_eq!(ws.projects(), ["BB", "BETA2"]);
    assert!(ws.tasks().join("BETA2/3.yml").exists());
    assert!(ws.ok(&["add", "old", "-p", "beta"]).contains("BB-2"));
}

fn mcp_create(ws: &Workspace, title: &str, env_project: Option<&str>) {
    mcp_create_with(ws, title, &["mcp"], env_project);
}

fn mcp_create_with(ws: &Workspace, title: &str, args: &[&str], env_project: Option<&str>) {
    let init = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}});
    let ready = serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let call = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "task/create", "params": {"title": title, "reporter": "ann"}});
    let mut command = ws.command(args);
    if let Some(name) = env_project {
        command.env("LOTAR_PROJECT", name);
    }
    let output = command.write_stdin(format!("{init}\n{ready}\n{call}\n")).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}
