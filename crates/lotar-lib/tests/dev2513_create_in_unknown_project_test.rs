//! DEV-2513: a ticket for a project the tasks folder doesn't have is refused, so a command meant for another
//! repository's folder leaves no stray ticket. A folder without any project still starts its first one.

use crate::common::cli::silent_in;
use crate::common::env_mutex::EnvVarGuard;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Output;
use tempfile::TempDir;

struct Workspace(TempDir);

impl Workspace {
    /// Project STD, named Standards, with STD-1.
    fn new() -> Self {
        let workspace = Self::empty();
        let project = workspace.tasks().join("STD");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("config.yml"), "project:\n  name: Standards\n").unwrap();
        fs::write(project.join("1.yml"), "title: Seed\nstatus: Todo\npriority: Medium\ntype: Feature\n").unwrap();
        workspace
    }

    fn empty() -> Self {
        let workspace = Self(TempDir::new().unwrap());
        fs::create_dir_all(workspace.tasks()).unwrap();
        workspace
    }

    fn tasks(&self) -> PathBuf {
        self.0.path().join(".tasks")
    }

    /// Runs lotar from another folder, with `--tasks-dir`.
    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let elsewhere = TempDir::new().unwrap();
        let mut cmd = silent_in(elsewhere.path());
        cmd.env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_WORKSPACE_ROOT").env("LOTAR_DEFAULT_REPORTER", "ann");
        cmd.envs(env.iter().copied()).arg("--tasks-dir").arg(self.tasks()).args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) {
        let output = self.run_with(args, &[]);
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    fn refused(&self, args: &[&str], env: &[(&str, &str)]) -> String {
        let output = self.run_with(args, env);
        assert!(!output.status.success(), "{args:?} {env:?}: {output:?}");
        assert_eq!(self.projects(), ["STD"], "{args:?} {env:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn projects(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.tasks())
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().into_string().unwrap())
            .filter(|name| !name.starts_with(['.', '@']))
            .collect();
        names.sort_unstable();
        names
    }
}

#[test]
fn add_refuses_a_project_the_folder_lacks() {
    let ws = Workspace::new();
    for args in [
        &["add", "Meant for lotar", "--project", "DEV"][..],
        &["add", "Meant for lotar", "--project", "DEV", "--dry-run"],
        &["add", "Meant for lotar", "--project", "DEV", "--finding", "check:subject"],
        // The project's own statuses can't be known, so the project comes first.
        &["add", "Meant for lotar", "--project", "DEV", "--type", "Elsewhere"],
    ] {
        let stderr = ws.refused(args, &[]);
        assert!(stderr.contains("Project 'DEV' not found. Existing projects: STD."), "{args:?}: {stderr}");
        assert!(stderr.contains("lotar config init --project DEV'"), "{args:?}: {stderr}");
    }
    let stderr = ws.refused(&["add", "Meant for lotar"], &[("LOTAR_PROJECT", "DEV")]);
    assert!(stderr.contains("Project 'DEV' not found. Existing projects: STD."), "{stderr}");
}

#[test]
fn an_existing_project_and_one_made_on_purpose_take_tickets() {
    let ws = Workspace::new();
    ws.ok(&["add", "By prefix", "--project", "std"]);
    ws.ok(&["add", "By name", "--project", "Standards"]);
    assert_eq!(ws.projects(), ["STD"]);

    // As the hint says it, for a name that needs quotes.
    let stderr = ws.refused(&["add", "Too early", "--project", "Alpha Tools"], &[]);
    assert!(stderr.contains("lotar config init --project \"Alpha Tools\"'"), "{stderr}");
    ws.ok(&["init", "--project", "Alpha Tools"]);
    ws.ok(&["add", "In the new project", "--project", "Alpha Tools"]);
    assert_eq!(ws.projects().len(), 2);
}

#[test]
fn a_folder_without_projects_starts_its_first_one() {
    let ws = Workspace::empty();
    ws.ok(&["add", "First ticket", "--project", "DEV"]);
    assert_eq!(ws.projects(), ["DEV"]);
}

fn rest_add(body: serde_json::Value) -> (u16, String) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let request = lotar::api_server::HttpRequest {
        method: "POST".into(),
        path: "/api/tasks/add".into(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(&body).unwrap(),
    };
    let response = api.handle_request(&request);
    (response.status, String::from_utf8_lossy(&response.body).into_owned())
}

/// The server saves no guessed default for an empty folder: it would name a project the folder doesn't have.
#[test]
fn a_first_project_from_the_server_takes_tickets_without_a_project() {
    let ws = Workspace::empty();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks().to_str().unwrap());
    for body in [json!({"title": "First", "project": "DEV"}), json!({"title": "Second"})] {
        let (status, body) = rest_add(body);
        assert_eq!(status, 201, "{body}");
    }
    assert_eq!(ws.projects(), ["DEV"]);
}

#[test]
fn rest_and_mcp_refuse_it_too() {
    let ws = Workspace::new();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks().to_str().unwrap());

    let (status, body) = rest_add(json!({"title": "Stray", "project": "DEV"}));
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("Existing projects: STD."), "{body}");
    assert_eq!(ws.projects(), ["STD"]);

    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "task_create", "arguments": {"title": "Stray", "project": "DEV"}}});
    let reply = lotar::mcp::server::handle_json_line(&call.to_string());
    assert!(reply.contains("Existing projects: STD."), "{reply}");
    assert_eq!(ws.projects(), ["STD"]);
}
