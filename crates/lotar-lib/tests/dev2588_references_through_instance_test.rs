//! DEV-2588: with a `lotar serve` instance on the folder, reference changes
//! and uploads from the CLI and the MCP server go through its REST API, also
//! when the command itself can't write the tasks folder.
#![cfg(unix)]

use crate::common::env_mutex::EnvVarGuard;
use crate::dev1171_relationships_agent_through_instance_test::{Server, Workspace, lotar, serve, serve_in, workspace};
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::agent_queue_service::{canonical_tasks_dir, queue_hash};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const NOTE: &str = "Writing through the running instance at";

/// A repository with a file to refer to, and two files to upload.
fn repository() -> Workspace {
    let ws = workspace();
    std::fs::create_dir_all(ws.root.join(".git")).unwrap();
    std::fs::create_dir_all(ws.root.join("src")).unwrap();
    std::fs::write(ws.root.join("src/a.rs"), "one\ntwo\n").unwrap();
    std::fs::write(ws.root.join("one.txt"), "first file").unwrap();
    std::fs::write(ws.root.join("two.txt"), "second file").unwrap();
    std::fs::write(ws.root.join("empty.txt"), "").unwrap();
    ws
}

/// Every file and folder below `dir`, with its content.
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.push((path.display().to_string(), Vec::new()));
            found.extend(tree(&path));
        } else {
            found.push((path.display().to_string(), std::fs::read(&path).unwrap()));
        }
    }
    found.sort();
    found
}

fn set_writable(dir: &Path, writable: bool) {
    for (path, _) in tree(dir) {
        let bits = if Path::new(&path).is_dir() { 0o555 } else { 0o444 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(if writable { bits | 0o200 } else { bits })).unwrap();
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(if writable { 0o755 } else { 0o555 })).unwrap();
}

/// A view of the instance's folder the command can read but not write, as a
/// sandbox gives it: a read-only copy, whose record names the same instance.
struct ReadOnly {
    ws: Workspace,
    before: Vec<(String, Vec<u8>)>,
}

impl ReadOnly {
    fn of(served: &Workspace) -> Self {
        let ws = repository();
        let (from, to) = (&served.fixtures.tasks_root, &ws.fixtures.tasks_root);
        for (path, content) in tree(from) {
            let copy = to.join(Path::new(&path).strip_prefix(from).unwrap());
            if Path::new(&path).is_dir() {
                std::fs::create_dir_all(copy).unwrap();
            } else {
                std::fs::write(copy, content).unwrap();
            }
        }
        let name = |folder: &Path| format!("instance-{}.json", queue_hash(folder));
        let served_record = name(&canonical_tasks_dir(from));
        let (path, record) = tree(&served.root.join("queue")).into_iter().find(|(path, _)| path.ends_with(&served_record)).unwrap();
        let folder = canonical_tasks_dir(to);
        let mut instance: Value = serde_json::from_slice(&record).unwrap();
        instance["folders"] = json!([folder]);
        let queue = ws.root.join(Path::new(&path).parent().unwrap().strip_prefix(&served.root).unwrap());
        std::fs::create_dir_all(&queue).unwrap();
        std::fs::write(queue.join(name(&folder)), instance.to_string()).unwrap();
        set_writable(to, false);
        assert!(std::fs::write(to.join("probe"), "").is_err(), "the command must not be able to write");
        let before = tree(to);
        Self { ws, before }
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        set_writable(&self.ws.fixtures.tasks_root, true);
        if !std::thread::panicking() {
            assert_eq!(tree(&self.ws.fixtures.tasks_root), self.before, "the command wrote nothing itself");
        }
    }
}

/// Run `lotar task reference <args>`: whether it worked, its JSON answer, and stderr.
fn reference(ws: &Workspace, args: &[&str]) -> (bool, Value, String) {
    reference_as(lotar(ws), args)
}

fn reference_as(mut command: Command, args: &[&str]) -> (bool, Value, String) {
    let out = command.args(["--verbose", "--format", "json", "task", "reference"]).args(args).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    (out.status.success(), serde_json::from_str(&stdout).unwrap_or(Value::Null), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn ticket(ws: &Workspace, number: u32) -> Value {
    let text = std::fs::read_to_string(ws.fixtures.tasks_root.join(format!("TEST/{number}.yml"))).unwrap();
    serde_yaml_ng::from_str(&text).unwrap()
}

fn references(ws: &Workspace, number: u32) -> Value {
    let found = ticket(ws, number)["references"].take();
    if found.is_null() { json!([]) } else { found }
}

fn last_actor(ws: &Workspace, number: u32) -> Value {
    ticket(ws, number)["history"].as_array().unwrap().last().unwrap()["actor"].clone()
}

fn blobs(ws: &Workspace) -> usize {
    let is_blob = |path: &Path| path.is_file() && !path.file_name().unwrap().to_string_lossy().starts_with('.');
    std::fs::read_dir(ws.fixtures.tasks_root.join("@attachments")).map_or(0, |files| files.flatten().filter(|file| is_blob(&file.path())).count())
}

/// Add and remove each kind, then upload, as `command` runs it; `stored` has
/// the files the writes end up in.
fn change_every_kind(command: &Workspace, stored: &Workspace, through: bool) {
    let run = |args: &[&str]| {
        let (ok, answer, stderr) = reference(command, args);
        assert!(ok, "{args:?}: {stderr}");
        assert_eq!(stderr.contains(NOTE), through, "{args:?}: {stderr}");
        answer
    };
    for (kind, value) in [("link", "https://example.com"), ("file", "src/a.rs"), ("code", "src/a.rs#2")] {
        for changed in [true, false] {
            let answer = run(&["add", kind, "TEST-1", value]);
            assert_eq!((&answer["changed"], &answer["value"], &answer["task"]["id"]), (&json!(changed), &json!(value), &json!("TEST-1")), "{answer}");
        }
        assert_eq!(references(stored, 1), json!([{kind: value}]));
        assert_eq!(last_actor(stored, 1), "tester", "the author is the command's");
        for changed in [true, false] {
            assert_eq!(run(&["remove", kind, "TEST-1", value])["changed"], changed);
        }
        assert_eq!(references(stored, 1), json!([]));
    }

    let local = |name: &str| command.root.join(name).display().to_string();
    let (one, two, empty) = (local("one.txt"), local("two.txt"), local("empty.txt"));
    let answer = run(&["add", "upload", "TEST-1", &one]);
    let first = answer["value"].as_str().unwrap().to_string();
    assert!(first.starts_with("one.") && answer["changed"] == true, "{answer}");
    assert_eq!(references(stored, 1), json!([{"attachment": first}]));
    assert_eq!(std::fs::read_to_string(stored.fixtures.tasks_root.join("@attachments").join(&first)).unwrap(), "first file");

    let answer = run(&["add", "upload", "TEST-1", &two, "--replace", &first]);
    let second = answer["value"].as_str().unwrap().to_string();
    assert_eq!(references(stored, 1), json!([{"attachment": second}]), "{answer}");

    assert_eq!(run(&["add", "attachment", "TEST-1", &first])["changed"], true);
    assert_eq!(run(&["remove", "attachment", "TEST-1", &first])["changed"], true);
    assert_eq!(run(&["remove", "attachment", "TEST-1", &first])["changed"], false, "not attached is no error");
    assert_eq!(blobs(stored), 2, "a detached file stays in the store");

    let answer = run(&["add", "upload", "TEST-1", &one, &two, &empty]);
    let changed: Vec<_> = answer["files"].as_array().unwrap().iter().map(|file| file["changed"].as_bool().unwrap()).collect();
    assert_eq!(changed, [true, false, true], "{answer}");
    assert_eq!(references(stored, 1).as_array().unwrap().len(), 3);
    assert_eq!(blobs(stored), 3);
}

#[test]
fn a_command_that_cannot_write_the_folder_changes_references_through_the_instance() {
    let served = repository();
    let _server = serve(&served);
    let sandboxed = ReadOnly::of(&served);
    change_every_kind(&sandboxed.ws, &served, true);
}

#[test]
fn without_an_instance_the_command_writes_the_files() {
    let ws = repository();
    change_every_kind(&ws, &ws, false);
}

/// A refusal reads the same from the instance as from the command itself,
/// and leaves nothing behind.
#[test]
fn a_refused_reference_reads_the_same_either_way() {
    let refusals = |ws: &Workspace| -> Vec<String> {
        let one = ws.root.join("one.txt").display().to_string();
        let calls: [&[&str]; 5] = [
            &["add", "link", "TEST-1", "javascript:alert(1)"],
            &["add", "file", "TEST-1", "src/none.rs"],
            &["add", "code", "TEST-1", "src/a.rs#9"],
            &["add", "attachment", "TEST-1", "none.0123456789abcdef0123456789abcdef.txt"],
            &["add", "upload", "TEST-1", &one, "--replace", "none.txt"],
        ];
        let errors = calls
            .iter()
            .map(|args| {
                let (ok, _, stderr) = reference(ws, args);
                assert!(!ok, "{args:?}");
                let told: Vec<_> = stderr.lines().filter(|line| !line.contains("instance")).collect();
                told.join("\n").replace(&ws.root.canonicalize().unwrap().display().to_string(), "ROOT")
            })
            .collect();
        assert_eq!((references(ws, 1), blobs(ws)), (json!([]), 0));
        errors
    };
    let alone = refusals(&repository());
    let served = repository();
    let _server = serve(&served);
    assert_eq!(refusals(&served), alone);
    assert!(alone[4].contains("TEST-1 has no attachment 'none.txt' to replace"), "{alone:?}");

    let outside = repository();
    std::fs::remove_dir(outside.root.join(".git")).unwrap();
    let missing = reference(&outside, &["add", "code", "TEST-1", "src/a.rs#1"]).2;
    let _server = serve(&outside);
    let through = reference(&outside, &["add", "code", "TEST-1", "src/a.rs#1"]).2;
    let line = |text: &str| text.lines().find(|line| line.contains("git repository")).map(str::to_string);
    assert_eq!(line(&through), line(&missing));
}

/// Call MCP `tools` one after another: the text of each answer.
fn mcp(mut command: Command, tools: &[(&str, Value)]) -> Vec<Value> {
    let mut server = command.arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let client = json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}});
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": client})).unwrap();
    lines.next().unwrap().unwrap();
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
    let answers = tools
        .iter()
        .map(|(name, arguments)| {
            writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}})).unwrap();
            let answer: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            let text = answer["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name}: {answer}"));
            serde_json::from_str(text).unwrap_or_else(|_| json!(text))
        })
        .collect();
    let _ = server.kill();
    let _ = server.wait();
    answers
}

#[test]
fn mcp_reference_tools_go_through_the_instance() {
    let served = repository();
    let _server: Server = serve(&served);
    let (ok, uploaded, stderr) = reference(&served, &["add", "upload", "TEST-1", &served.root.join("one.txt").display().to_string()]);
    assert!(ok, "{stderr}");
    let name = uploaded["value"].as_str().unwrap();
    assert!(reference(&served, &["remove", "attachment", "TEST-1", name]).0);

    let sandboxed = ReadOnly::of(&served);
    let kinds =
        [("link", "https://example.com"), ("file", "src/a.rs"), ("code", "src/a.rs#1"), ("jira", "ABC-1"), ("github", "org/repo#1"), ("attachment", name)];
    for (kind, value) in kinds {
        let single = json!({"id": "TEST-1", "kind": kind, "value": value});
        let bulk = json!({"ids": ["TEST-1", "TEST-2"], "kind": kind, "value": value});
        let added = mcp(lotar(&sandboxed.ws), &[("task_reference_add", single.clone()), ("task_bulk_reference_add", bulk.clone())]);
        assert_eq!(added[0]["changed"], true, "{added:?}");
        assert_eq!((&added[1]["updated"][0]["changed"], &added[1]["updated"][1]["changed"]), (&json!(false), &json!(true)), "{added:?}");
        for number in [1, 2] {
            assert_eq!(references(&served, number), json!([{kind: value}]));
        }
        assert_eq!(last_actor(&served, 2), "tester");
        let removed = mcp(lotar(&sandboxed.ws), &[("task_reference_remove", single), ("task_bulk_reference_remove", bulk)]);
        assert_eq!((&removed[0]["changed"], &removed[1]["updated"][1]["changed"]), (&json!(true), &json!(true)), "{removed:?}");
        for number in [1, 2] {
            assert_eq!(references(&served, number), json!([]));
        }
    }
}

/// A linked worktree of `ws` without a tasks folder, as `git worktree add`
/// leaves it when git ignores `.tasks`. Its `src/a.rs` is longer, and only
/// it has `src/new.rs`.
fn linked_worktree(ws: &Workspace) -> PathBuf {
    let top = ws.root.join("wt");
    let admin = ws.root.join(".git/worktrees/wt");
    std::fs::create_dir_all(&admin).unwrap();
    std::fs::create_dir_all(top.join("src")).unwrap();
    std::fs::write(admin.join("gitdir"), format!("{}\n", top.join(".git").display())).unwrap();
    std::fs::write(admin.join("commondir"), "../..\n").unwrap();
    std::fs::write(admin.join("HEAD"), "ref: refs/heads/work\n").unwrap();
    std::fs::write(top.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    std::fs::write(top.join("src/a.rs"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(top.join("src/new.rs"), "new\nfile\n").unwrap();
    top
}

/// The tickets are the main checkout's, the code is the worktree's, with an
/// instance on the main checkout as without one.
#[test]
fn references_from_a_linked_worktree_name_its_own_files() {
    for through in [false, true] {
        let ws = repository();
        let worktree = linked_worktree(&ws);
        let _server = through.then(|| serve(&ws));
        let command = |dir: &Path| {
            let mut command = lotar(&ws);
            command.current_dir(dir);
            command
        };
        let absolute = worktree.join("src/new.rs").display().to_string();
        for (kind, typed, saved) in [
            ("file", "src/new.rs", "src/new.rs"),
            ("file", absolute.as_str(), "src/new.rs"),
            ("code", "src/new.rs#2", "src/new.rs#2"),
            ("code", "src/a.rs#3", "src/a.rs#3"),
        ] {
            let (ok, _, stderr) = reference_as(command(&worktree.join("src")), &["add", kind, "TEST-1", typed]);
            assert!(ok, "{typed}: {stderr}");
            assert_eq!(stderr.contains(NOTE), through, "{stderr}");
            assert_eq!(references(&ws, 1), json!([{kind: saved}]), "{typed}");
            // A code reference is removed by its saved text.
            let typed = if kind == "code" { saved } else { typed };
            let (ok, answer, stderr) = reference_as(command(&worktree), &["remove", kind, "TEST-1", typed]);
            assert!(ok && answer["changed"] == true, "{typed}: {stderr}");
            assert_eq!(references(&ws, 1), json!([]), "{typed}");

            let reference = json!({"id": "TEST-1", "kind": kind, "value": typed});
            let answers = mcp(command(&worktree), &[("task_reference_add", reference.clone()), ("task_reference_remove", reference)]);
            assert_eq!((&answers[0]["changed"], &answers[1]["changed"]), (&json!(true), &json!(true)), "{typed}: {answers:?}");
        }
        let (ok, _, stderr) = reference_as(command(&worktree), &["add", "code", "TEST-1", "src/a.rs#4"]);
        assert!(!ok && stderr.contains("Reference line 4 exceeds file length 3"), "{stderr}");
        let (ok, _, stderr) = reference(&ws, &["add", "file", "TEST-1", "src/new.rs"]);
        assert!(!ok && stderr.contains("Reference target not found"), "the main checkout has no such file: {stderr}");
    }
}

/// The instance runs in a linked worktree, the command in the main checkout:
/// the main checkout's files are meant (DEV-2592).
#[test]
fn references_from_the_main_checkout_name_its_files_with_the_instance_in_a_worktree() {
    let ws = repository();
    let worktree = linked_worktree(&ws);
    std::fs::write(ws.root.join("src/main_only.rs"), "main\nonly\n").unwrap();
    let _server = serve_in(&ws, &worktree);
    let absolute = ws.root.join("src/main_only.rs").display().to_string();
    for (kind, typed, saved) in [
        ("file", "src/main_only.rs", "src/main_only.rs"),
        ("file", absolute.as_str(), "src/main_only.rs"),
        ("code", "src/main_only.rs#2", "src/main_only.rs#2"),
    ] {
        let (ok, _, stderr) = reference(&ws, &["add", kind, "TEST-1", typed]);
        assert!(ok && stderr.contains(NOTE), "{typed}: {stderr}");
        assert_eq!(references(&ws, 1), json!([{kind: saved}]), "{typed}");
        let (ok, answer, stderr) = reference(&ws, &["remove", kind, "TEST-1", typed]);
        assert!(ok && answer["changed"] == true, "{typed}: {stderr}");
        assert_eq!(references(&ws, 1), json!([]), "{typed}");
    }
    let (ok, _, stderr) = reference(&ws, &["add", "code", "TEST-1", "src/a.rs#3"]);
    assert!(!ok && stderr.contains("Reference line 3 exceeds file length 2"), "{stderr}");
    let (ok, _, stderr) = reference(&ws, &["add", "file", "TEST-1", "src/new.rs"]);
    assert!(!ok && stderr.contains("Reference target not found"), "the main checkout has no such file: {stderr}");
}

/// A request can't make the instance look at a folder git doesn't list as a
/// worktree of the repository, also not one whose `.git` file claims to be.
#[test]
fn a_reference_request_names_only_a_worktree_of_the_repository() {
    let ws = repository();
    let worktree = linked_worktree(&ws);
    let claims = ws.root.join("claims");
    std::fs::create_dir_all(claims.join("src")).unwrap();
    std::fs::copy(worktree.join(".git"), claims.join(".git")).unwrap();
    std::fs::write(claims.join("src/new.rs"), "new\n").unwrap();
    let _tasks_dir = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.fixtures.tasks_root.to_string_lossy());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let send = |path: &str, body: Value| {
        let response = api.handle_request(&HttpRequest {
            method: "POST".to_string(),
            path: format!("/api/tasks/references/{path}"),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&body).unwrap(),
        });
        (response.status, String::from_utf8_lossy(&response.body).into_owned())
    };
    for folder in [claims, worktree.join("src"), ws.root.join("gone"), PathBuf::from("/")] {
        for (path, field) in [("file/add", "path"), ("file/remove", "path"), ("code/add", "code")] {
            let (status, body) = send(path, json!({"id": "TEST-1", field: "src/new.rs", "worktree": folder}));
            assert!(status == 400 && body.contains("is not a worktree of this repository"), "{path} {}: {status} {body}", folder.display());
        }
    }
    let (status, body) = send("file/add", json!({"id": "TEST-1", "path": "src/new.rs", "worktree": worktree}));
    assert_eq!(status, 200, "{body}");
}
