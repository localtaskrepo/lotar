//! DEV-1940: REST `tasks/add` and MCP `task_create` find the project they name as `lotar add -p` does: by its prefix
//! in any letter case or by its name, also through a hub. A name no project has starts the project `add -p` starts.

use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

struct Workspace {
    _temp: tempfile::TempDir,
    tasks: PathBuf,
    _env: EnvVarGuard,
}

/// Project DE, named Delta, with DE-1; sprint 1 and release 1 are empty.
fn workspace() -> Workspace {
    let temp = tempfile::tempdir().unwrap();
    let tasks = temp.path().join(".tasks");
    fs::create_dir_all(tasks.join("DE")).unwrap();
    fs::write(tasks.join("config.yml"), "default:\n  project: DE\n").unwrap();
    fs::write(tasks.join("DE/config.yml"), "project:\n  name: Delta\n").unwrap();
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap());
    let ws = Workspace { _temp: temp, tasks, _env: env };
    rest(&json!({"title": "First thing"}), None);
    ws.cli(&["sprint", "create", "--label", "One"]);
    ws.cli(&["release", "create", "v1.0.0"]);
    ws
}

impl Workspace {
    fn cli(&self, args: &[&str]) -> Value {
        let mut command = crate::common::lotar_cmd().unwrap();
        let output = command.current_dir(self.tasks.parent().unwrap()).args(["-f", "json"]).args(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn read(&self, path: &str) -> String {
        read(&self.tasks, path)
    }

    fn projects(&self) -> Vec<String> {
        projects(&self.tasks)
    }
}

fn read(tasks: &Path, path: &str) -> String {
    fs::read_to_string(tasks.join(path)).unwrap_or_else(|err| panic!("{path}: {err}"))
}

/// The project folders as the disk spells them.
fn projects(tasks: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(tasks)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().into_string().unwrap())
        .filter(|name| !name.starts_with(['.', '@']))
        .collect();
    names.sort_unstable();
    names
}

/// `POST /api/tasks/add`: the whole answer.
fn rest(body: &Value, query: Option<&str>) -> Value {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: "/api/tasks/add".to_string(),
        query: query.map(|project| ("project".to_string(), project.to_string())).into_iter().collect(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    let reply: Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(resp.status < 300, "{body}: {reply}");
    reply
}

/// MCP `task_create`: the task and finding it answers with.
fn mcp(body: &Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "task_create", "arguments": body}}).to_string();
    let reply: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
    assert!(reply["error"].is_null(), "{body}: {reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// Create through a surface; the ID it answers with.
type Create = fn(Value) -> String;

fn id(answer: &Value) -> String {
    answer["id"].as_str().unwrap_or_else(|| panic!("no id: {answer}")).to_string()
}

const SURFACES: [(&str, Create); 3] = [
    ("REST body", |body| id(&rest(&body, None)["data"])),
    ("REST query", |mut body| {
        let project = body.as_object_mut().unwrap().remove("project");
        id(&rest(&body, project.as_ref().and_then(Value::as_str))["data"])
    }),
    ("MCP", |body| id(&mcp(&body)["task"])),
];

#[test]
fn sprint_release_and_links_hold_the_id_of_the_existing_project() {
    for (surface, create) in SURFACES {
        for project in ["de", "De", "Delta", "delta", "DELTA", " DE "] {
            let ws = workspace();
            let case = format!("{surface} {project:?}");
            assert_eq!(create(json!({"title": "Planned work", "project": project, "sprints": [1], "releases": [1]})), "DE-2", "{case}");
            assert_eq!(create(json!({"title": "Linked", "project": project, "relationships": {"depends_on": ["DE-1"]}})), "DE-3", "{case}");

            assert_eq!(ws.projects(), ["DE"], "{case}");
            assert!(ws.read("@sprints/1.yml").contains("DE-2"), "{case}: {}", ws.read("@sprints/1.yml"));
            let listed = ws.cli(&["list", "sprint:1"]).to_string();
            assert!(listed.contains("DE-2"), "{case}: {listed}");
            let first = ws.read("DE/1.yml");
            assert!(first.contains("blocks") && first.contains("DE-3"), "{case}: {first}");
        }
    }
}

#[test]
fn a_finding_and_a_bundle_are_reported_once_whatever_the_spelling() {
    let ws = workspace();
    let body = |project: &str, key: &str| json!({"title": "Disk full", "project": project, "finding": key});
    assert_eq!(id(&rest(&body("de", "disk:a"), None)["data"]), "DE-2");
    assert_eq!(id(&mcp(&body("Delta", "disk:a"))["task"]), "DE-2");
    let bundled = |key: &str, project: &str| json!({"title": key, "project": project, "finding": key, "bundle": "health"});
    assert_eq!(id(&mcp(&bundled("disk:b", "de"))["task"]), "DE-3");
    assert_eq!(id(&rest(&bundled("disk:c", "Delta"), None)["data"]), "DE-3");
    assert_eq!(ws.projects(), ["DE"]);
}

#[test]
fn an_unknown_name_starts_the_project_lotar_add_starts() {
    for name in ["zz", "ZZ", "Omega Tools", "Omegas"] {
        let expected = {
            let ws = workspace();
            ws.cli(&["add", "New", "--project", name]);
            let prefix = ws.projects().into_iter().find(|prefix| prefix != "DE").unwrap();
            let config = ws.read(&format!("{prefix}/config.yml"));
            (prefix, config)
        };
        for (surface, create) in SURFACES {
            let ws = workspace();
            let prefix = &expected.0;
            assert_eq!(create(json!({"title": "New", "project": name})), format!("{prefix}-1"), "{surface} {name}");
            assert_eq!(ws.read(&format!("{prefix}/config.yml")), expected.1, "{surface} {name}");
            assert_eq!(create(json!({"title": "Again", "project": name})), format!("{prefix}-2"), "{surface} {name}: found by its name");
        }
    }
}

#[test]
fn without_a_project_the_default_is_used() {
    let ws = workspace();
    for (number, (surface, create)) in SURFACES.into_iter().enumerate() {
        assert_eq!(create(json!({"title": "Plain"})), format!("DE-{}", number + 2), "{surface}");
    }
    assert_eq!(ws.projects(), ["DE"]);
}

#[cfg(unix)]
mod through_a_hub {
    use super::super::dev1425_unscoped_repair_through_hub_test::{NOTE, lotar, serve};
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    /// MCP `task_create` calls in a `lotar mcp` started in `dir`; the IDs they answer with.
    fn mcp_in(dir: &Path, queue: &Path, calls: &[Value]) -> Vec<String> {
        let mut child = lotar(dir, queue).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut call = |id: usize, method: &str, params: Value| -> Value {
            writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
            let reply = loop {
                let mut line = String::new();
                assert!(stdout.read_line(&mut line).unwrap() > 0, "{params}: the server ended");
                let message: Value = serde_json::from_str(&line).unwrap();
                // Notifications come in between.
                if message["id"] == id {
                    break message;
                }
            };
            assert!(reply["error"].is_null(), "{params}: {reply}");
            if id == 0 {
                writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
            }
            reply
        };
        call(0, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
        let ids = calls
            .iter()
            .enumerate()
            .map(|(index, body)| {
                let reply = call(index + 1, "tools/call", json!({"name": "task_create", "arguments": body}));
                let answer: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{body}: {reply}"))).unwrap();
                id(&answer["task"])
            })
            .collect();
        let _ = child.kill();
        let _ = child.wait();
        ids
    }

    #[test]
    fn a_create_finds_its_project_and_starts_a_new_one_in_its_own_folder() {
        let temp = tempfile::tempdir().unwrap();
        let (hub, app, queue) = (temp.path().join("hub"), temp.path().join("app"), temp.path().join("queue"));
        for (dir, prefix, name, config) in [
            (&hub, "HU", "Hubble", "default:\n  project: HU\nserver:\n  serve: [app]\nrepos:\n  app: ../app\n"),
            // As written by hand: no project HOMEWS yet, and the name alone would give HOME.
            (&app, "DE", "Delta", "default:\n  project: HOMEWS\n"),
        ] {
            fs::create_dir_all(dir.join(".tasks").join(prefix)).unwrap();
            fs::write(dir.join(".tasks/config.yml"), config).unwrap();
            fs::write(dir.join(format!(".tasks/{prefix}/config.yml")), format!("project:\n  name: {name}\n")).unwrap();
        }
        let _server = serve(&hub, &queue);

        let ids = mcp_in(
            &app,
            &queue,
            &[
                json!({"title": "One", "project": "de"}),
                json!({"title": "Two things", "project": "Delta", "relationships": {"depends_on": ["DE-1"]}}),
                json!({"title": "Three", "project": "hu"}),
                json!({"title": "Four", "project": "Hubble"}),
                json!({"title": "Five", "project": "Omega Tools"}),
                json!({"title": "Six", "project": "Omega Tools"}),
            ],
        );
        assert_eq!(ids, ["DE-1", "DE-2", "HU-1", "HU-2", "OT-1", "OT-2"]);
        assert_eq!(projects(&hub.join(".tasks")), ["HU"]);
        assert_eq!(projects(&app.join(".tasks")), ["DE", "OT"]);
        assert!(read(&app.join(".tasks"), "DE/1.yml").contains("DE-2"));
        assert!(read(&app.join(".tasks"), "OT/config.yml").contains("Omega Tools"));

        // The default is a prefix the CLI already chose: the instance keeps it.
        let out = lotar(&app, &queue).args(["--verbose", "add", "Seven"]).output().unwrap();
        let text = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
        assert!(out.status.success() && text.contains(NOTE), "{text}");
        assert_eq!(projects(&hub.join(".tasks")), ["HU"]);
        assert_eq!(projects(&app.join(".tasks")), ["DE", "HOMEWS", "OT"]);
    }
}
