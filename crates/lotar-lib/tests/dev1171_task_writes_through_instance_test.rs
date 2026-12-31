//! DEV-1171: with a `lotar serve` instance on the folder, `add`, comment
//! edits, archive, delete, restore and move go through its REST API: their
//! rules fire once, in the instance, and the change keeps its author. With
//! no instance the CLI writes the files and fires the rules itself, and
//! `--format json` prints the same either way.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const NOTE: &str = "Writing through the running instance at";

struct Workspace {
    fixtures: TestFixtures,
    root: PathBuf,
    log: PathBuf,
}

/// TEST-1 and OTHE-1, and a rule that logs each event with the process that ran it (`$WHO`).
fn workspace() -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let log = root.join("events.log");
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    std::fs::create_dir_all(fixtures.tasks_root.join("OTHE")).unwrap();
    let ws = Workspace { fixtures, root, log };
    assert!(lotar(&ws, "cli").args(["add", "first"]).status().unwrap().success());
    assert!(lotar(&ws, "cli").args(["add", "other", "--project", "OTHE"]).status().unwrap().success());
    let run = format!("echo \"$LOTAR_AUTOMATION_EVENT $LOTAR_TICKET_ID $WHO\" >> \"{}\"", ws.log.display());
    let events = ["created", "archived", "unarchived", "deleted", "restored", "moved"];
    let on: String = events.iter().map(|event| format!("        {event}:\n          run: '{run}'\n")).collect();
    std::fs::write(ws.fixtures.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n    - name: log\n      on:\n{on}")).unwrap();
    ws
}

/// A `lotar` command; `who` names the process in the rule's log line.
fn lotar(ws: &Workspace, who: &str) -> Command {
    let mut cmd = queue_lotar(&ws.root, ws.root.join("queue"));
    cmd.env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env("LOTAR_TRUST_ALL", "1")
        .env_remove("LOTAR_AGENT_JOB_ID")
        .env_remove("LOTAR_TICKET_ID")
        .env_remove("LOTAR_AUTOMATION_EVENT")
        .env("WHO", who);
    cmd
}

/// A running `lotar serve`, stopped on drop.
struct Server {
    child: Child,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(ws: &Workspace) -> Server {
    // Another identity than the CLI's, so the kept author is the sender's.
    let mut child = lotar(ws, "server")
        .env("LOTAR_DEFAULT_REPORTER", "server")
        .args(["serve", "--port", "0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("URL:") {
                let _ = tx.send(());
            }
        }
    });
    let server = Server { child };
    assert!(rx.recv_timeout(Duration::from_secs(60)).is_ok(), "lotar serve did not start");
    server
}

/// Run `lotar --verbose --format json <args>`: its JSON, and whether it said it wrote through the instance.
fn verbose_json(ws: &Workspace, args: &[&str]) -> (serde_json::Value, bool) {
    let out = lotar(ws, "cli").args(["--verbose", "--format", "json"]).succeeds(args);
    let json = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{args:?}: {err}: {}", String::from_utf8_lossy(&out.stdout)));
    (json, String::from_utf8_lossy(&out.stderr).contains(NOTE))
}

fn task(ws: &Workspace, path: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(&std::fs::read_to_string(ws.fixtures.tasks_root.join(path)).unwrap()).unwrap()
}

fn last_actor(task: &serde_yaml_ng::Value) -> String {
    task["history"].as_sequence().and_then(|history| history.last()).and_then(|entry| entry["actor"].as_str()).unwrap_or_default().to_string()
}

/// Every write of the ticket's life; the JSON of each but `add`, whose task carries timestamps.
fn writes(ws: &Workspace, through: bool) -> Vec<serde_json::Value> {
    let mut outputs = Vec::new();
    let (added, said) = verbose_json(ws, &["add", "second"]);
    assert_eq!(said, through, "add");
    assert_eq!(added["task_id"], "TEST-2");
    assert_eq!(task(ws, "TEST/2.yml")["reporter"], "tester", "the sender's reporter, not the instance's");

    let (_, said) = verbose_json(ws, &["comment", "TEST-2", "first words"]);
    assert_eq!(said, through, "comment");
    for args in [&["comment", "TEST-2", "--edit", "1", "better words"][..], &["comment", "TEST-2", "--delete", "1"], &["comment", "TEST-2", "--restore", "1"]] {
        let (mut json, said) = verbose_json(ws, args);
        assert_eq!(said, through, "{args:?}");
        // When the comment was written differs from run to run.
        if let Some(comment) = json["comment"].as_object_mut() {
            comment.remove("date");
            comment.remove("deleted_at");
        }
        outputs.push(json);
    }
    let ticket = task(ws, "TEST/2.yml");
    assert_eq!(ticket["comments"][0]["text"], "better words");
    assert_eq!(last_actor(&ticket), "tester", "the comment restore keeps its author");

    for args in [
        &["task", "archive", "TEST-2"][..],
        &["task", "unarchive", "TEST-2"],
        &["task", "delete", "TEST-2", "--force"],
        &["task", "restore", "TEST-2"],
        &["task", "move", "TEST-2", "--to", "OTHE"],
    ] {
        let (json, said) = verbose_json(ws, args);
        assert_eq!(said, through, "{args:?}");
        outputs.push(json);
    }
    assert_eq!(last_actor(&task(ws, "OTHE/2.yml")), "tester", "the move keeps its author");
    outputs
}

/// The rule's log: one line per event, naming the process that fired it.
fn fired(ws: &Workspace, who: &str) -> Vec<String> {
    let log = std::fs::read_to_string(&ws.log).unwrap_or_default();
    let expected =
        ["created TEST-2", "archived TEST-2", "unarchived TEST-2", "deleted TEST-2", "restored TEST-2", "moved OTHE-2"].map(|event| format!("{event} {who}"));
    assert_eq!(log.lines().collect::<Vec<_>>(), expected, "each rule fired once, in the {who} process");
    expected.to_vec()
}

#[test]
fn task_writes_go_through_the_running_instance() {
    let alone = workspace();
    let local = writes(&alone, false);
    fired(&alone, "cli");

    let ws = workspace();
    let _server = serve(&ws);
    let through = writes(&ws, true);
    fired(&ws, "server");
    assert_eq!(through, local, "the same JSON either way");

    let out = lotar(&ws, "cli").args(["task", "delete", "TEST-99", "--force"]).output().unwrap();
    assert!(!out.status.success(), "an error the instance names fails the command");
}

/// Call MCP tools in a `lotar mcp` started in `dir`; each must succeed.
fn mcp(ws: &Workspace, dir: &std::path::Path, calls: &[(&str, serde_json::Value)]) {
    let mut mcp = lotar(ws, "mcp").current_dir(dir).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut stdout = BufReader::new(mcp.stdout.take().unwrap());
    let mut call = |id: usize, method: &str, params: serde_json::Value| {
        writeln!(stdin, "{}", serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        assert!(!line.contains("\"error\"") && !line.contains("\"isError\":true"), "{method} {params}: {line}");
        if id == 0 {
            writeln!(stdin, "{}", serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
        }
    };
    call(0, "initialize", serde_json::json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
    for (index, (name, arguments)) in calls.iter().enumerate() {
        call(index + 1, "tools/call", serde_json::json!({"name": name, "arguments": arguments}));
    }
    drop(stdin);
    let _ = mcp.kill();
    let _ = mcp.wait();
}

#[test]
fn mcp_task_writes_go_through_the_running_instance() {
    let ws = workspace();
    let _server = serve(&ws);
    mcp(
        &ws,
        &ws.root,
        &[
            ("task_create", serde_json::json!({"title": "second", "project": "TEST"})),
            ("task_archive", serde_json::json!({"id": "TEST-2"})),
            ("task_unarchive", serde_json::json!({"id": "TEST-2"})),
            ("task_delete", serde_json::json!({"id": "TEST-2"})),
            ("task_restore", serde_json::json!({"id": "TEST-2"})),
            ("task_move", serde_json::json!({"id": "TEST-2", "project": "OTHE"})),
        ],
    );
    fired(&ws, "server");
    assert_eq!(task(&ws, "OTHE/2.yml")["reporter"], "tester", "the MCP server's identity, not the instance's");
}

mod git_required {
    use super::*;

    /// MCP `task_create` takes type, priority and status from the MCP server's
    /// branch and the tag from its folder, also through an instance that runs
    /// elsewhere in the checkout.
    #[test]
    fn mcp_task_create_infers_from_its_own_branch_and_folder() {
        crate::common::require_git();
        let ws = workspace();
        std::fs::write(
            ws.fixtures.tasks_root.join("config.yml"),
            "default.project: TEST\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug, Chore]\nissue.priorities: [Low, Medium, High]\nissue.tags: ['*']\nbranch:\n  priority_aliases: { fix: High }\n  status_aliases: { fix: InProgress }\n",
        )
        .unwrap();
        for args in [&["init", "-q"][..], &["checkout", "-q", "-b", "fix/crash"]] {
            assert!(Command::new("git").current_dir(&ws.root).args(args).status().unwrap().success());
        }
        let api = ws.root.join("packages/api");
        std::fs::create_dir_all(&api).unwrap();
        let inferred = |path: &str| {
            let ticket = task(&ws, path);
            (ticket["type"].clone(), ticket["priority"].clone(), ticket["status"].clone(), ticket["tags"].clone())
        };

        mcp(&ws, &api, &[("task_create", serde_json::json!({"title": "alone", "project": "TEST"}))]);
        let alone = inferred("TEST/2.yml");
        assert_eq!(alone.0, "Bug", "{alone:?}");
        assert_eq!(alone.1, "High", "{alone:?}");
        assert_eq!(alone.2, "InProgress", "{alone:?}");
        assert_eq!(alone.3, serde_yaml_ng::to_value(["api"]).unwrap(), "{alone:?}");

        let _server = serve(&ws);
        mcp(&ws, &api, &[("task_create", serde_json::json!({"title": "through", "project": "TEST"}))]);
        assert_eq!(inferred("TEST/3.yml"), alone, "the same through the instance");
        let log = std::fs::read_to_string(&ws.log).unwrap_or_default();
        assert!(log.contains("created TEST-3 server"), "{log}");
    }

    /// DEV-2195: a branch alias to a priority the project doesn't have is
    /// ignored, by MCP `task_create` and `lotar add`, alone and through an instance.
    #[test]
    fn a_branch_alias_to_a_priority_the_project_lacks_is_ignored() {
        crate::common::require_git();
        let ws = workspace();
        std::fs::write(
            ws.fixtures.tasks_root.join("config.yml"),
            "default.project: TEST\nissue.priorities: [Low, High, Urgent]\nbranch:\n  priority_aliases: { hotfix: Urgent }\n",
        )
        .unwrap();
        std::fs::write(ws.fixtures.tasks_root.join("TEST/config.yml"), "issue.priorities: [Low, High]\n").unwrap();
        for args in [&["init", "-q"][..], &["checkout", "-q", "-b", "hotfix/crash"]] {
            assert!(Command::new("git").current_dir(&ws.root).args(args).status().unwrap().success());
        }
        let create = || {
            mcp(&ws, &ws.root, &[("task_create", serde_json::json!({"title": "from MCP", "project": "TEST"}))]);
            lotar(&ws, "cli").succeeds(&["add", "from the CLI"]);
        };

        create();
        let _server = serve(&ws);
        create();
        for number in 2..=5 {
            assert_eq!(task(&ws, &format!("TEST/{number}.yml"))["priority"], "Low", "TEST-{number}");
        }
        let log = std::fs::read_to_string(&ws.log).unwrap_or_default();
        assert!(log.contains("created TEST-4 server") && log.contains("created TEST-5 server"), "{log}");
    }
}

/// DEV-1679: a folder tag the project doesn't allow is left out, by MCP
/// `task_create` and `lotar add`, alone and through an instance.
#[test]
fn a_folder_tag_that_is_not_allowed_is_skipped() {
    let ws = workspace();
    let web = ws.root.join("apps/web");
    std::fs::create_dir_all(&web).unwrap();
    let config = |tags: &str| std::fs::write(ws.fixtures.tasks_root.join("config.yml"), format!("default.project: TEST\nissue.tags: [{tags}]\n")).unwrap();
    let create = |title: &str| {
        mcp(&ws, &web, &[("task_create", serde_json::json!({"title": title, "project": "TEST"}))]);
        lotar(&ws, "cli").current_dir(&web).succeeds(&["add", title]);
    };
    let tags = |path: &str| task(&ws, path)["tags"].clone();

    config("a");
    create("alone");
    for path in ["TEST/2.yml", "TEST/3.yml"] {
        assert!(tags(path).is_null(), "{path}: {:?}", tags(path));
    }
    {
        let _server = serve(&ws);
        create("through");
        for path in ["TEST/4.yml", "TEST/5.yml"] {
            assert!(tags(path).is_null(), "{path}: {:?}", tags(path));
        }
        let log = std::fs::read_to_string(&ws.log).unwrap_or_default();
        assert!(log.contains("created TEST-4 server") && log.contains("created TEST-5 server"), "{log}");
    }

    config("a, web");
    let _server = serve(&ws);
    create("allowed");
    for path in ["TEST/6.yml", "TEST/7.yml"] {
        assert_eq!(tags(path), serde_yaml_ng::to_value(["web"]).unwrap(), "{path}");
    }
}
