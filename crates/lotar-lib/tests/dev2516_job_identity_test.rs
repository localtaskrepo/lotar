//! DEV-2516: an agent job's writes carry the job's own name, whatever name
//! the caller sends, and under `agent.job_limits` they change only what the
//! job's ticket allows: over the CLI, MCP and REST, for a job on this
//! machine, a T3 Code thread and a job on an agent host.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use common::env_mutex::EnvVarGuard;
use lotar::services::job_identity::{self, IDENTITY_VAR, Start};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const LIMITS: &str = "{ enabled: true, tags: [ready], fields: [engine], allow: { triage: [tickets, tags, fields, agents] } }";

/// Where the job's agent runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// Here, with the job's variables.
    Local,
    /// A T3 Code thread in the job's worktree: no variables but its thread.
    T3,
    /// An agent host: its MCP server runs here with the job's variables.
    Host,
}

struct Workspace {
    fixtures: TestFixtures,
    root: PathBuf,
    _env: [EnvVarGuard; 5],
}

/// Two tickets of `ann`: TEST-1, the job's own, and TEST-2.
fn workspace(limits: &str) -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let limits = if limits.is_empty() { String::new() } else { format!("  job_limits: {limits}\n") };
    let config = format!(
        "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, Done]\ncustom:\n  fields: [engine, team]\nagent:\n  logs_dir: .logs\n  worktree:\n    enabled: false\n{limits}agents:\n  fix:\n    runner: command\n    command: echo\n"
    );
    std::fs::write(fixtures.tasks_root.join("config.yml"), config).unwrap();
    let env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap()),
        EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "server"),
        EnvVarGuard::set("LOTAR_TRUST_ALL", "1"),
        EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1"),
    ];
    let ws = Workspace { fixtures, root, _env: env };
    for title in ["first", "second"] {
        lotar(&ws, "ann").succeeds(&["add", title]);
    }
    ws
}

/// `lotar` as `name`, in no job.
fn lotar(ws: &Workspace, name: &str) -> Command {
    let mut cmd = queue_lotar(&ws.root, ws.root.join("queue"));
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT", "T3CODE_THREAD_ID", IDENTITY_VAR]
    {
        cmd.env_remove(var);
    }
    cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").env("LOTAR_TRUST_ALL", "1").env("LOTAR_DEFAULT_REPORTER", name);
    cmd
}

struct Job<'a> {
    ws: &'a Workspace,
    place: Place,
    file: PathBuf,
    worktree: PathBuf,
}

/// Job `job-1` of TEST-1, whose writes carry the name `bot`.
fn job<'a>(ws: &'a Workspace, place: Place, profile: &str) -> Job<'a> {
    let worktree = ws.root.join("tree");
    if place == Place::T3 && !worktree.exists() {
        common::git::init_repo(&ws.root);
        common::git::git(&ws.root, &["commit", "-q", "--allow-empty", "--no-verify", "-m", "first"]);
        common::git::git(&ws.root, &["worktree", "add", "-q", "-b", "tree", worktree.to_str().unwrap()]);
    }
    let in_worktree = (place == Place::T3).then_some(worktree.as_path());
    let start = Start { job: "job-1", ticket: "TEST-1", tasks_dir: &ws.fixtures.tasks_root, agent: Some("bot"), profile: Some(profile), worktree: in_worktree };
    let file = job_identity::issue(&start).unwrap();
    Job { ws, place, file, worktree }
}

impl Job<'_> {
    fn token(&self) -> String {
        let file: Value = serde_json::from_slice(&std::fs::read(&self.file).unwrap()).unwrap();
        file["token"].as_str().unwrap().to_string()
    }

    /// `lotar` as the job's agent starts it, under the name `mallory`.
    fn lotar(&self) -> Command {
        let mut cmd = lotar(self.ws, "mallory");
        cmd.env("LOTAR_TASKS_DIR", &self.ws.fixtures.tasks_root);
        if self.place == Place::T3 {
            cmd.current_dir(&self.worktree).env("T3CODE_THREAD_ID", "thread-1");
        } else {
            cmd.env(IDENTITY_VAR, &self.file).env("LOTAR_AGENT_JOB_ID", "job-1").env("LOTAR_TICKET_ID", "TEST-1");
        }
        cmd
    }

    /// The answers of the job's own MCP server to calls of `tools`.
    fn mcp(&self, tools: &[(&str, Value)]) -> Vec<Result<String, String>> {
        self.mcp_with(&[], tools)
    }

    /// [`Self::mcp`] of a server with these variables.
    fn mcp_with(&self, vars: &[(&str, &str)], tools: &[(&str, Value)]) -> Vec<Result<String, String>> {
        let mut child = self.lotar().envs(vars.iter().copied()).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut ask = |id: usize, method: &str, params: Value| {
            writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
            if id == 0 {
                writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
            }
            loop {
                let line: Value = serde_json::from_str(&lines.next().expect("an answer").unwrap()).unwrap();
                if line["id"] == id {
                    return line;
                }
            }
        };
        ask(0, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}));
        let answers = tools
            .iter()
            .enumerate()
            .map(|(at, (tool, arguments))| {
                let answer = ask(at + 1, "tools/call", json!({"name": tool, "arguments": arguments}));
                let failed = !answer["error"].is_null() || answer["result"]["isError"] == true;
                if failed { Err(answer.to_string()) } else { Ok(answer.to_string()) }
            })
            .collect();
        drop(stdin);
        child.wait().unwrap();
        answers
    }

    fn rest(&self, path: &str, body: &Value) -> (u16, String) {
        rest(&[("x-lotar-job-identity", &self.token()), ("x-lotar-actor", "mallory")], path, body)
    }
}

fn rest(headers: &[(&str, &str)], path: &str, body: &Value) -> (u16, String) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let answer = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: headers.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (answer.status, String::from_utf8(answer.body).unwrap())
}

fn text(ws: &Workspace, number: u32) -> String {
    std::fs::read_to_string(ws.fixtures.tasks_root.join(format!("TEST/{number}.yml"))).unwrap()
}

fn all_tickets(ws: &Workspace) -> Vec<String> {
    let folder = ws.fixtures.tasks_root.join("TEST");
    let mut names: Vec<_> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).collect();
    names.sort();
    names.iter().filter(|path| path.extension().is_some_and(|ext| ext == "yml")).map(|path| std::fs::read_to_string(path).unwrap()).collect()
}

/// Nothing the job wrote carries the name it sent.
fn written_by_bot(ws: &Workspace) {
    for ticket in all_tickets(ws) {
        assert!(!ticket.contains("mallory"), "{ticket}");
    }
}

const CLI_ALLOWED: &[&[&str]] = &[
    &["task", "edit", "TEST-1", "--description", "the plan"],
    &["status", "TEST-1", "InProgress"],
    &["comment", "TEST-1", "own"],
    &["comment", "TEST-2", "other"],
    &["task", "reference", "add", "link", "TEST-1", "https://example.com/a"],
    &["add", "third"],
    &["task", "relationships", "add", "TEST-1", "TEST-3", "--kind", "related"],
    &["assignee", "TEST-1", "ann"],
];

const CLI_REFUSED: &[(&[&str], &str)] = &[
    (&["task", "edit", "TEST-2", "--title", "mine"], "may not change TEST-2"),
    (&["status", "TEST-2", "Done"], "may not change TEST-2"),
    (&["task", "edit", "TEST-1", "--field", "engine=x"], "field engine"),
    (&["assignee", "TEST-1", "@fix"], "assign the agent @fix"),
    (&["task", "edit", "TEST-1", "--tag", "ready"], "the tag ready"),
    (&["task", "edit", "TEST-1", "--reporter", "ann2"], "who reported"),
    (&["add", "bad", "--tag", "ready"], "the tag ready"),
    (&["add", "bad", "--assignee", "@fix"], "assign the agent @fix"),
    (&["add", "bad", "--field", "engine=x"], "field engine"),
    (&["task", "delete", "TEST-2", "--force"], "may not"),
    (&["task", "delete", "TEST-1", "--force"], "may not"),
    (&["config", "set", "default.priority", "High"], "change the config"),
    (&["agent", "run", "TEST-1", "go", "--agent", "fix"], "agent jobs"),
];

fn cli_changes_only_what_the_ticket_allows(place: Place) {
    let ws = workspace(LIMITS);
    let job = job(&ws, place, "fix");
    for args in CLI_ALLOWED {
        job.lotar().succeeds(args);
    }
    let before = all_tickets(&ws);
    for (args, says) in CLI_REFUSED {
        let (ok, text) = job.lotar().text(args);
        assert!(!ok && text.contains(says) && text.contains("job-1"), "{place:?} {args:?}: {text}");
    }
    assert_eq!(all_tickets(&ws), before, "a refused change leaves the tickets alone");
    let own = text(&ws, 1);
    assert!(own.contains("the plan") && own.contains("author: bot") && own.contains("actor: bot"), "{own}");
    assert!(text(&ws, 2).contains("author: bot"));
    assert!(text(&ws, 3).contains("reporter: bot"), "{}", text(&ws, 3));
    written_by_bot(&ws);
}

#[test]
fn a_local_jobs_commands_change_only_what_its_ticket_allows() {
    cli_changes_only_what_the_ticket_allows(Place::Local);
}

#[test]
fn a_t3_threads_commands_change_only_what_its_ticket_allows() {
    cli_changes_only_what_the_ticket_allows(Place::T3);
}

fn mcp_changes_only_what_the_ticket_allows(place: Place) {
    let ws = workspace(LIMITS);
    let job = job(&ws, place, "fix");
    let allowed = [
        ("task_update", json!({"id": "TEST-1", "patch": {"description": "the plan", "status": "InProgress"}})),
        ("task_comment_add", json!({"id": "TEST-1", "text": "own"})),
        ("task_comment_add", json!({"id": "TEST-2", "text": "other"})),
        ("task_create", json!({"title": "third", "project": "TEST"})),
        ("task_reference_add", json!({"id": "TEST-1", "kind": "link", "value": "https://example.com/a"})),
    ];
    for (answer, (tool, arguments)) in job.mcp(&allowed).iter().zip(&allowed) {
        assert!(answer.is_ok(), "{place:?} {tool} {arguments}: {answer:?}");
    }
    let before = all_tickets(&ws);
    let refused = [
        ("task_update", json!({"id": "TEST-2", "patch": {"title": "mine"}})),
        ("task_update", json!({"id": "TEST-1", "patch": {"assignee": "@fix"}})),
        ("task_update", json!({"id": "TEST-1", "patch": {"tags": ["ready"]}})),
        ("task_update", json!({"id": "TEST-1", "patch": {"custom_fields": {"engine": "x"}}})),
        ("task_update", json!({"id": "TEST-1", "patch": {"reporter": "mallory"}})),
        ("task_create", json!({"title": "bad", "project": "TEST", "reporter": "ann"})),
        ("task_create", json!({"title": "bad", "project": "TEST", "tags": ["ready"]})),
        ("task_delete", json!({"id": "TEST-2"})),
        ("agent_run", json!({"ticket_id": "TEST-1", "prompt": "go", "agent": "fix"})),
        ("sprint_create", json!({"label": "s"})),
    ];
    for (answer, (tool, arguments)) in job.mcp(&refused).iter().zip(&refused) {
        assert!(answer.as_ref().is_err_and(|text| text.contains("may not") && text.contains("job-1")), "{place:?} {tool} {arguments}: {answer:?}");
    }
    assert_eq!(all_tickets(&ws), before, "a refused change leaves the tickets alone");
    assert!(text(&ws, 3).contains("reporter: bot"), "{}", text(&ws, 3));
    written_by_bot(&ws);
}

#[test]
fn a_local_jobs_mcp_server_changes_only_what_its_ticket_allows() {
    mcp_changes_only_what_the_ticket_allows(Place::Local);
}

#[test]
fn a_t3_threads_mcp_server_changes_only_what_its_ticket_allows() {
    mcp_changes_only_what_the_ticket_allows(Place::T3);
}

#[test]
fn the_mcp_server_of_a_job_on_a_host_changes_only_what_its_ticket_allows() {
    mcp_changes_only_what_the_ticket_allows(Place::Host);
}

fn rest_changes_only_what_the_ticket_allows(place: Place) {
    let ws = workspace(LIMITS);
    let job = job(&ws, place, "fix");
    for (path, body) in [
        ("/api/tasks/update", json!({"id": "TEST-1", "description": "the plan"})),
        ("/api/tasks/status", json!({"id": "TEST-1", "status": "InProgress"})),
        ("/api/tasks/comment", json!({"id": "TEST-1", "text": "own"})),
        ("/api/tasks/comment", json!({"id": "TEST-2", "text": "other"})),
        ("/api/tasks/add", json!({"title": "third", "project": "TEST"})),
    ] {
        let (status, answer) = job.rest(path, &body);
        assert!(status < 300, "{place:?} {path} {body}: {status} {answer}");
    }
    let before = all_tickets(&ws);
    for (path, body) in [
        ("/api/tasks/update", json!({"id": "TEST-2", "title": "mine"})),
        ("/api/tasks/status", json!({"id": "TEST-2", "status": "Done"})),
        ("/api/tasks/update", json!({"id": "TEST-1", "assignee": "@fix"})),
        ("/api/tasks/update", json!({"id": "TEST-1", "tags": ["ready"]})),
        ("/api/tasks/update", json!({"id": "TEST-1", "custom_fields": {"engine": "x"}})),
        ("/api/tasks/add", json!({"title": "bad", "project": "TEST", "reporter": "ann"})),
        ("/api/tasks/delete", json!({"id": "TEST-1"})),
        ("/api/jobs", json!({"ticket_id": "TEST-1", "prompt": "go", "agent": "fix"})),
        ("/api/config/set", json!({"values": {"default_priority": "High"}})),
    ] {
        let (status, answer) = job.rest(path, &body);
        assert!((400..500).contains(&status) && answer.contains("may not") && answer.contains("job-1"), "{place:?} {path} {body}: {status} {answer}");
    }
    assert_eq!(all_tickets(&ws), before, "a refused change leaves the tickets alone");
    assert!(text(&ws, 1).contains("author: bot") && text(&ws, 3).contains("reporter: bot"));
    written_by_bot(&ws);
}

#[test]
fn a_jobs_requests_change_only_what_its_ticket_allows() {
    for place in [Place::Local, Place::T3, Place::Host] {
        rest_changes_only_what_the_ticket_allows(place);
    }
}

#[test]
fn a_profile_the_config_allows_more_changes_more() {
    let ws = workspace(LIMITS);
    let job = job(&ws, Place::Local, "triage");
    job.lotar().succeeds(&["task", "edit", "TEST-2", "--title", "sorted", "--tag", "ready", "--field", "engine=x"]);
    job.lotar().succeeds(&["assignee", "TEST-2", "@fix"]);
    let (ok, text) = job.lotar().text(&["config", "set", "default.priority", "High"]);
    assert!(!ok && text.contains("change the config"), "{text}");
}

#[test]
fn an_ended_job_reads_but_writes_nothing() {
    for place in [Place::Local, Place::T3, Place::Host] {
        let ws = workspace(LIMITS);
        let job = job(&ws, place, "fix");
        let token = job.token();
        job_identity::revoke("job-1");
        let (status, answer) = rest(&[("x-lotar-job-identity", &token)], "/api/tasks/comment", &json!({"id": "TEST-1", "text": "late"}));
        assert!(status >= 400 && answer.contains("is over"), "{place:?}: {status} {answer}");
        // Without variables nothing tells a thread's shell from another one.
        if place != Place::T3 {
            let (ok, text) = job.lotar().text(&["comment", "TEST-1", "late"]);
            assert!(!ok && text.contains("is over"), "{place:?}: {text}");
            job.lotar().succeeds(&["show", "TEST-1"]);
            let answers = job.mcp(&[("task_comment_add", json!({"id": "TEST-1", "text": "late"})), ("task_get", json!({"id": "TEST-1"}))]);
            assert!(answers[0].as_ref().is_err_and(|text| text.contains("is over")) && answers[1].is_ok(), "{answers:?}");
            assert!(!text_has(&ws, "late"));
        }
    }
}

/// DEV-2520: the server isn't in the job, so the token alone tells it whose limits hold.
#[test]
fn an_ended_job_is_refused_over_rest_by_its_own_projects_limits() {
    for limited in ["TEST", "OTHER"] {
        let ws = workspace("");
        let folder = ws.fixtures.tasks_root.join(limited);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("config.yml"), format!("agent:\n  job_limits: {LIMITS}\n")).unwrap();
        let job = job(&ws, Place::Local, "fix");
        let token = job.token();
        job_identity::revoke("job-1");
        let (status, answer) = rest(&[("x-lotar-job-identity", &token)], "/api/tasks/update", &json!({"id": "TEST-2", "title": "late"}));
        if limited == "TEST" {
            assert!(status >= 400 && answer.contains("job-1 is over"), "{status} {answer}");
            assert!(!text_has(&ws, "late"));
        } else {
            assert!(status < 300, "another project's limits aren't the job's: {status} {answer}");
        }
    }
}

fn text_has(ws: &Workspace, part: &str) -> bool {
    all_tickets(ws).iter().any(|ticket| ticket.contains(part))
}

/// Without `agent.job_limits` a job does what it did before, under its own name.
#[test]
fn without_limits_a_job_changes_other_tickets_under_its_own_name() {
    let ws = workspace("");
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["task", "edit", "TEST-2", "--title", "changed", "--tag", "ready", "--field", "engine=x"]);
    job.lotar().succeeds(&["assignee", "TEST-2", "@fix"]);
    job.lotar().succeeds(&["comment", "TEST-2", "hello"]);
    assert!(job.rest("/api/tasks/update", &json!({"id": "TEST-2", "title": "again"})).0 < 300);
    assert!(text(&ws, 2).contains("author: bot"));
    written_by_bot(&ws);
    job_identity::revoke("job-1");
    job.lotar().succeeds(&["comment", "TEST-2", "after the end"]);
}

/// A refusal rule tells a verified writer from one that only sends a name.
#[test]
fn a_rule_knows_a_verified_writer_from_a_name() {
    let ws = workspace("");
    std::fs::write(
        ws.fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: known\n      when: { status: Done, actor_verified: false }\n      on: { updating: { refuse: \"who are you\" } }\n    - name: answered\n      when: { comment: { verified: true } }\n      on: { commented: { add: { tags: [heard] } } }\n",
    )
    .unwrap();
    let done = json!({"id": "TEST-1", "status": "Done"});
    let (status, answer) = rest(&[("x-lotar-actor", "ann")], "/api/tasks/status", &done);
    assert!(status >= 400 && answer.contains("who are you"), "{answer}");
    let (ok, text) = lotar(&ws, "ann").text(&["status", "TEST-1", "Done"]);
    assert!(!ok && text.contains("who are you"), "a command without a terminal: {text}");
    assert!(rest(&[("x-lotar-actor", "ann")], "/api/tasks/comment", &json!({"id": "TEST-1", "text": "yes"})).0 < 300);
    assert!(!text_has(&ws, "heard"));

    let key = job_identity::person_key().unwrap();
    assert!(rest(&[("x-lotar-actor", "ann"), ("x-lotar-person", &key)], "/api/tasks/comment", &json!({"id": "TEST-1", "text": "yes"})).0 < 300);
    assert!(text_has(&ws, "heard"));
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["status", "TEST-1", "Done"]);

    // The web UI's own page, which names no actor.
    let page = [("host", "127.0.0.1:8080"), ("origin", "http://127.0.0.1:8080"), ("sec-fetch-site", "same-origin")];
    let (status, answer) = rest(&page, "/api/tasks/status", &json!({"id": "TEST-2", "status": "Done"}));
    assert!(status < 300, "{answer}");
}

/// The instance checks a write the job's command hands it, and records the job's name.
#[test]
fn a_running_instance_knows_the_job_behind_a_command() {
    let ws = workspace(LIMITS);
    let mut server = lotar(&ws, "server").args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let up = BufReader::new(server.stdout.take().unwrap()).lines().map_while(Result::ok).any(|line| line.contains("URL: http://"));
    let checks = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert!(up);
        let job = job(&ws, Place::Local, "fix");
        let (ok, text) = job.lotar().text(&["--verbose", "comment", "TEST-1", "through"]);
        assert!(ok && text.contains("through the running instance"), "{text}");
        let (ok, text) = job.lotar().text(&["--verbose", "task", "edit", "TEST-2", "--title", "mine"]);
        assert!(!ok && text.contains("may not change TEST-2"), "{text}");
        // References and uploads have the same limits there (DEV-2588).
        let file = ws.root.join("shot.txt").display().to_string();
        for (args, content) in [(["link", "https://example.com"], "link"), (["upload", file.as_str()], "attachment: shot")] {
            let [kind, value] = args;
            std::fs::write(&file, "picture").unwrap();
            let (ok, text) = job.lotar().text(&["--verbose", "task", "reference", "add", kind, "TEST-2", value]);
            assert!(!ok && text.contains("may not change TEST-2") && text.contains("through the running instance"), "{text}");
            let store = ws.fixtures.tasks_root.join("@attachments");
            assert!(
                !std::fs::read_dir(store).is_ok_and(|files| files.flatten().any(|file| file.file_name().to_string_lossy().starts_with("shot"))),
                "a refused upload leaves no file"
            );
            let (ok, text) = job.lotar().text(&["--verbose", "task", "reference", "add", kind, "TEST-1", value]);
            assert!(ok && text.contains("through the running instance") && text_has(&ws, content), "{text}");
        }
        assert!(text_has(&ws, "author: bot"));
        written_by_bot(&ws);
    }));
    let _ = server.kill();
    let _ = server.wait();
    if let Err(panic) = checks {
        std::panic::resume_unwind(panic);
    }
}

const HEARD: &str =
    "automation:\n  rules:\n    - name: answered\n      when: { comment: { verified: true } }\n      on: { commented: { add: { tags: [heard] } } }\n";

/// A workspace that trusts the service `desk` for `ann`, and its key file.
fn desk() -> (Workspace, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let ws = workspace("");
    let key = ws.root.join("desk.key");
    std::fs::write(&key, "k".repeat(64) + "\n").unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let config = ws.fixtures.tasks_root.join("config.yml");
    let setting = format!("server:\n  trusted_services:\n    desk: {{ key_file: '{}', users: [ann] }}\n", key.display());
    std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + &setting).unwrap();
    std::fs::write(ws.fixtures.tasks_root.join("automation.yml"), HEARD).unwrap();
    (ws, key)
}

/// `lotar` as the service with the key in `key` runs it, for `name`.
fn service(ws: &Workspace, key: &Path, name: &str) -> Command {
    let mut cmd = lotar(ws, name);
    // The test itself may run in an agent's session.
    for (var, _) in
        std::env::vars_os().filter(|(var, _)| var.to_str().is_some_and(|var| ["CLAUDE", "CODEX", "AI_AGENT"].iter().any(|own| var.starts_with(own))))
    {
        cmd.env_remove(var);
    }
    cmd.env_remove("LOTAR_TEST_SILENT").env("LOTAR_SERVICE_KEY_FILE", key);
    cmd
}

/// DEV-2528: an answer a trusted service sends counts as the person's own.
#[test]
fn a_trusted_service_proves_the_person_it_writes_for() {
    let (ws, key) = desk();
    service(&ws, &key, "ann").succeeds(&["comment", "TEST-1", "--question", "Go?", "--option", "yes: Yes", "--option", "no: No"]);
    let heard = |id: u32| text(&ws, id).contains("heard");
    assert!(heard(1), "{}", text(&ws, 1));

    let comment = ["comment", "TEST-2", "yes"];
    // The same command from a shell without the key, from an agent's shell, and under another name.
    lotar(&ws, "ann").succeeds(&comment);
    service(&ws, &key, "ann").env("CLAUDECODE", "1").succeeds(&comment);
    service(&ws, &key, "ann").env("LOTAR_AUTOMATION_EVENT", "commented").succeeds(&comment);
    service(&ws, &key, "bot").succeeds(&comment);
    assert!(!heard(2), "{}", text(&ws, 2));
    let job = job(&ws, Place::Local, "fix");
    let (ok, out) = job.lotar().env("LOTAR_SERVICE_KEY_FILE", &key).text(&["comment", "TEST-1", "mine"]);
    assert!(ok && text(&ws, 1).contains("author: bot"), "{out}");

    // Over REST, as the running instance gets it.
    let body = json!({"id": "TEST-2", "text": "yes"});
    assert!(rest(&[("x-lotar-actor", "ann"), ("x-lotar-service-key", "wrong")], "/api/tasks/comment", &body).0 < 300);
    assert!(rest(&[("x-lotar-actor", "bot"), ("x-lotar-service-key", &"k".repeat(64))], "/api/tasks/comment", &body).0 < 300);
    assert!(!heard(2), "{}", text(&ws, 2));
    assert!(rest(&[("x-lotar-actor", "ann"), ("x-lotar-service-key", &"k".repeat(64))], "/api/tasks/comment", &body).0 < 300);
    assert!(heard(2), "{}", text(&ws, 2));
}

/// A key that proves nothing leaves the write unverified and says why.
#[test]
fn a_service_key_that_proves_nothing_warns_and_writes() {
    use std::os::unix::fs::PermissionsExt;
    let (ws, key) = desk();
    let unverified = |key: &Path, reason: &str| {
        let (ok, out) = service(&ws, key, "ann").text(&["comment", "TEST-1", "yes"]);
        assert!(ok && out.contains("doesn't verify this command") && out.contains(reason), "{out}");
        assert!(!text(&ws, 1).contains("heard"), "{}", text(&ws, 1));
    };
    unverified(&ws.root.join("none.key"), "can't read");
    let other = ws.root.join("other.key");
    for (content, mode, reason) in [("o".repeat(64), 0o600, "of no service"), ("short".into(), 0o600, "shorter than"), ("o".repeat(64), 0o644, "chmod 600")] {
        std::fs::write(&other, content).unwrap();
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(mode)).unwrap();
        unverified(&other, reason);
    }
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    unverified(&key, "chmod 600");
    let (_, out) = lotar(&ws, "ann").text(&["config", "validate"]);
    assert!(out.contains("server.trusted_services.desk proves nothing"), "{out}");
}

/// A repository can't name a service by itself: the user trusts it first.
#[test]
fn a_repositorys_service_needs_trust() {
    let (ws, key) = desk();
    let trusting = |mut cmd: Command| {
        cmd.env_remove("LOTAR_TRUST_ALL").env("LOTAR_TRUST_FILE", ws.root.join("trust.yml"));
        cmd
    };
    let (ok, out) = trusting(service(&ws, &key, "ann")).text(&["comment", "TEST-1", "yes"]);
    assert!(ok && out.contains("of no service") && !text(&ws, 1).contains("heard"), "{out}");
    let (_, out) = trusting(lotar(&ws, "ann")).text(&["config", "validate"]);
    assert!(out.contains("has no effect until you trust it"), "{out}");
    let (ok, out) = trusting(lotar(&ws, "ann")).text(&["trust"]);
    assert!(ok && out.contains("the service 'desk'") && out.contains("proves ann"), "{out}");
    let (ok, out) = trusting(service(&ws, &key, "ann")).text(&["comment", "TEST-1", "yes"]);
    assert!(ok && text(&ws, 1).contains("heard"), "{out}");
}

/// A trust record from before lotar knew the setting says nothing about it.
#[test]
fn an_older_trust_record_trusts_no_service() {
    let (ws, key) = desk();
    let (config, record) = (ws.fixtures.tasks_root.join("config.yml"), ws.root.join("trust.yml"));
    let with_service = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, with_service.split("server:").next().unwrap()).unwrap();
    let trusting = |mut cmd: Command| {
        cmd.env_remove("LOTAR_TRUST_ALL").env("LOTAR_TRUST_FILE", &record);
        cmd
    };
    trusting(lotar(&ws, "ann")).succeeds(&["trust"]);
    let kinds = std::fs::read_to_string(&record).unwrap();
    let older: String = kinds.lines().filter(|line| line.trim() != "- trusted_services").map(|line| format!("{line}\n")).collect();
    assert_ne!(kinds, older);
    std::fs::write(&record, older).unwrap();
    std::fs::write(&config, with_service).unwrap();
    let (ok, out) = trusting(service(&ws, &key, "ann")).text(&["comment", "TEST-1", "yes"]);
    assert!(ok && out.contains("of no service") && !text(&ws, 1).contains("heard"), "{out}");
    let (_, out) = trusting(lotar(&ws, "ann")).text(&["trust", "--status"]);
    assert!(out.contains("Trusted: "), "{out}");

    // A save by lotar keeps the folder trusted, and approves no service.
    trusting(lotar(&ws, "ann")).succeeds(&["config", "set", "agents", "{ helper: { runner: command, command: 'true' } }", "--global"]);
    let (_, out) = trusting(lotar(&ws, "ann")).text(&["trust", "--status"]);
    assert!(out.contains("Trusted: ") && out.contains("helper"), "{out}");
    let (ok, out) = trusting(service(&ws, &key, "ann")).text(&["comment", "TEST-1", "yes"]);
    assert!(ok && out.contains("of no service") && !text(&ws, 1).contains("heard"), "{out}");
    trusting(lotar(&ws, "ann")).succeeds(&["trust"]);
    trusting(service(&ws, &key, "ann")).succeeds(&["comment", "TEST-1", "yes"]);
    assert!(text(&ws, 1).contains("heard"), "`lotar trust` approves it");
}

/// A hub's services count in a folder it serves, whatever that folder's file
/// says; a folder that only names an instance takes its services.
#[test]
fn the_instance_says_which_services_a_folder_trusts() {
    let (ws, key) = desk();
    let hub = ws.root.join("hub");
    std::fs::create_dir_all(hub.join(".tasks")).unwrap();
    let own = ws.fixtures.tasks_root.join("config.yml");
    let with_service = std::fs::read_to_string(&own).unwrap();
    let hub_config = |head: &str, name: &str| {
        let text = format!("{head}server:\n  serve: [folder]\n  trusted_services:\n    {name}: {{ key_file: '{}', users: [bo] }}\n", key.display());
        std::fs::write(hub.join(".tasks/config.yml"), text).unwrap();
    };
    let write = |name: &str, number: u32| {
        service(&ws, &key, name).env("LOTAR_INSTANCE_DIR", hub.join(".tasks")).succeeds(&["comment", &format!("TEST-{number}"), "yes"]);
        text(&ws, number).contains("heard")
    };
    hub_config(&format!("repos:\n  folder: '{}'\n", ws.fixtures.tasks_root.display()), "hubs");
    assert!(!write("ann", 1), "the served folder's own service");
    assert!(write("bo", 1), "the hub's service");

    hub_config("repos: {}\n", "hubs");
    std::fs::write(&own, format!("instance: '{}'\n", hub.display()) + with_service.split("server:").next().unwrap()).unwrap();
    assert!(!write("ann", 2), "the named instance trusts it for bo only");
    let (_, out) = lotar(&ws, "ann").text(&["config", "show", "--explain"]);
    assert!(out.contains("hubs") && out.contains("trusted_services"), "{out}");
    assert!(write("bo", 2), "the named instance's service");
}

/// The command shows the running instance its key.
#[test]
fn a_running_instance_knows_the_service_behind_a_command() {
    let (ws, key) = desk();
    let mut server = lotar(&ws, "server").args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let up = BufReader::new(server.stdout.take().unwrap()).lines().map_while(Result::ok).any(|line| line.contains("URL: http://"));
    let checks = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert!(up);
        for (mut cmd, heard) in [(lotar(&ws, "ann"), false), (service(&ws, &key, "ann"), true)] {
            let (ok, out) = cmd.text(&["--verbose", "comment", "TEST-1", "yes"]);
            assert!(ok && out.contains("through the running instance"), "{out}");
            assert_eq!(text(&ws, 1).contains("heard"), heard, "{}", text(&ws, 1));
        }
    }));
    let _ = server.kill();
    let _ = server.wait();
    if let Err(panic) = checks {
        std::panic::resume_unwind(panic);
    }
}

fn files_with(dir: &Path, part: &str, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_with(&path, part, found);
        } else if std::fs::read(&path).is_ok_and(|text| String::from_utf8_lossy(&text).contains(part)) {
            found.push(path);
        }
    }
}

/// A real job: its command writes under the job's name, its secret shows up
/// nowhere, and stops working as the job ends.
#[test]
fn a_running_job_has_an_identity_that_ends_with_it() {
    let ws = workspace(LIMITS);
    let script = ws.root.join("agent.sh");
    let lotar_bin = common::lotar_bin();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nenv | sort\nLOTAR_DEFAULT_REPORTER=ann '{0}' comment TEST-1 'from the job'\n'{0}' status TEST-2 Done || echo refused as it should\ncp \"$LOTAR_JOB_IDENTITY\" '{1}/kept.json'\n",
            lotar_bin.display(),
            ws.root.display()
        ),
    )
    .unwrap();
    common::git::init_repo(&ws.root);
    let config = ws.fixtures.tasks_root.join("config.yml");
    let text_of = std::fs::read_to_string(&config)
        .unwrap()
        .replace("command: echo", &format!("command: sh\n    args: ['{}']\n    env: {{ LOTAR_DEFAULT_REPORTER: bot }}", script.display()));
    std::fs::write(&config, text_of).unwrap();
    let (ok, out) = lotar(&ws, "ann").env("LOTAR_TASKS_DIR", &ws.fixtures.tasks_root).text(&["agent", "run", "TEST-1", "go", "--agent", "fix", "--wait"]);
    assert!(ok, "{out}");
    let kept: Value = serde_json::from_slice(&std::fs::read(ws.root.join("kept.json")).unwrap()).unwrap();
    std::fs::remove_file(ws.root.join("kept.json")).unwrap();
    let ticket = text(&ws, 1);
    let at = ticket.find("from the job").unwrap_or_else(|| panic!("{ticket}\n{out}"));
    assert!(ticket[..at].rsplit("- ").next().unwrap().contains("bot") || ticket[at..].contains("bot"), "{ticket}");
    assert!(text(&ws, 2).contains("status: Todo"), "{}", text(&ws, 2));
    let token = kept["token"].as_str().unwrap();
    let secret = token.rsplit_once('.').unwrap().1;
    let mut found = Vec::new();
    files_with(&ws.root, secret, &mut found);
    assert!(found.is_empty() && !out.contains(secret), "the secret is in {found:?}");
    let (status, answer) = rest(&[("x-lotar-job-identity", token)], "/api/tasks/comment", &json!({"id": "TEST-1", "text": "late"}));
    assert!(status >= 400 && answer.contains("is over"), "{answer}");
}

/// The members of each sprint, which its file holds, not the ticket.
fn sprints(ws: &Workspace) -> Vec<Vec<String>> {
    let storage = lotar::storage::manager::Storage::new(&ws.fixtures.tasks_root);
    let records = lotar::services::sprint_service::SprintService::list(&storage).unwrap();
    records.iter().map(|record| record.sprint.tasks.iter().map(|entry| entry.id.clone()).collect()).collect()
}

/// A workspace with TEST-2 in the first of two sprints.
fn planned() -> Workspace {
    let ws = workspace(LIMITS);
    for label in ["one", "two"] {
        lotar(&ws, "ann").succeeds(&["sprint", "create", "--label", label]);
    }
    lotar(&ws, "ann").succeeds(&["sprint", "add", "--sprint", "1", "TEST-2"]);
    ws
}

#[test]
fn a_job_plans_only_its_own_ticket_over_the_cli() {
    for place in [Place::Local, Place::T3] {
        let ws = planned();
        let job = job(&ws, place, "fix");
        let before = (sprints(&ws), all_tickets(&ws));
        for args in [
            &["sprint", "add", "--sprint", "2", "TEST-2", "--allow-closed"][..],
            &["sprint", "add", "--sprint", "2", "TEST-1", "TEST-2"],
            &["sprint", "move", "--sprint", "2", "TEST-2"],
            &["sprint", "remove", "--sprint", "1", "TEST-2"],
        ] {
            let (ok, text) = job.lotar().text(args);
            assert!(!ok && text.contains("sprints of TEST-2") && text.contains("job-1"), "{place:?} {args:?}: {text}");
        }
        assert_eq!((sprints(&ws), all_tickets(&ws)), before, "a refused change leaves the sprints alone");
        job.lotar().succeeds(&["sprint", "add", "--sprint", "1", "TEST-1"]);
        job.lotar().succeeds(&["sprint", "move", "--sprint", "2", "TEST-1"]);
        assert_eq!(sprints(&ws), [vec!["TEST-2"], vec!["TEST-1"]]);
        job.lotar().succeeds(&["sprint", "remove", "--sprint", "2", "TEST-1"]);
        assert_eq!(sprints(&ws), before.0);
    }
}

#[test]
fn a_job_plans_only_its_own_ticket_over_mcp() {
    for place in [Place::Local, Place::T3, Place::Host] {
        let ws = planned();
        let job = job(&ws, place, "fix");
        let before = (sprints(&ws), all_tickets(&ws));
        let refused = [
            ("sprint_add", json!({"sprint": 2, "tasks": ["TEST-2"]})),
            ("sprint_remove", json!({"sprint": 1, "tasks": ["TEST-2"]})),
            ("task_update", json!({"id": "TEST-2", "patch": {"sprints": [2]}})),
            ("task_update", json!({"id": "TEST-2", "patch": {"sprints": []}})),
        ];
        for (answer, (tool, arguments)) in job.mcp(&refused).iter().zip(&refused) {
            assert!(
                answer.as_ref().is_err_and(|text| text.contains("sprints of TEST-2") && text.contains("job-1")),
                "{place:?} {tool} {arguments}: {answer:?}"
            );
        }
        assert_eq!((sprints(&ws), all_tickets(&ws)), before, "a refused change leaves the sprints alone");
        let allowed = [
            ("sprint_add", json!({"sprint": 1, "tasks": ["TEST-1"]})),
            ("sprint_remove", json!({"sprint": 1, "tasks": ["TEST-1"]})),
            ("task_update", json!({"id": "TEST-1", "patch": {"sprints": [2]}})),
        ];
        let answers = job.mcp(&allowed);
        assert!(answers.iter().all(Result::is_ok), "{place:?}: {answers:?}");
        assert_eq!(sprints(&ws), [vec!["TEST-2"], vec!["TEST-1"]]);
    }
}

#[test]
fn a_job_plans_only_its_own_ticket_over_rest() {
    for place in [Place::Local, Place::T3, Place::Host] {
        let ws = planned();
        let job = job(&ws, place, "fix");
        let before = (sprints(&ws), all_tickets(&ws));
        for (path, body) in [
            ("/api/sprints/add", json!({"sprint": 2, "tasks": ["TEST-2"]})),
            ("/api/sprints/remove", json!({"sprint": 1, "tasks": ["TEST-2"]})),
            ("/api/tasks/update", json!({"id": "TEST-2", "sprints": [2]})),
            ("/api/tasks/update", json!({"id": "TEST-2", "sprints": []})),
        ] {
            let (status, answer) = job.rest(path, &body);
            assert!(status == 400 && answer.contains("sprints of TEST-2") && answer.contains("job-1"), "{place:?} {path} {body}: {status} {answer}");
        }
        assert_eq!((sprints(&ws), all_tickets(&ws)), before, "a refused change leaves the sprints alone");
        for (path, body) in [
            ("/api/sprints/add", json!({"sprint": 1, "tasks": ["TEST-1"]})),
            ("/api/sprints/remove", json!({"sprint": 1, "tasks": ["TEST-1"]})),
            ("/api/tasks/update", json!({"id": "TEST-1", "sprints": [2]})),
        ] {
            let (status, answer) = job.rest(path, &body);
            assert!(status < 300, "{place:?} {path} {body}: {status} {answer}");
        }
        assert_eq!(sprints(&ws), [vec!["TEST-2"], vec!["TEST-1"]]);
    }
}

/// The cleanup of missing sprints edits every ticket that names one.
#[test]
fn a_job_does_not_clean_up_the_sprints_of_all_tickets() {
    let ws = planned();
    let ticket = ws.fixtures.tasks_root.join("TEST/2.yml");
    std::fs::write(&ticket, format!("{}sprints: [9]\n", text(&ws, 2))).unwrap();
    let job = job(&ws, Place::Local, "fix");
    for args in [
        &["sprint", "add", "--sprint", "1", "TEST-1", "--cleanup-missing"][..],
        &["sprint", "list", "--cleanup-missing"],
        &["sprint", "backlog", "--cleanup-missing"],
    ] {
        let (ok, text) = job.lotar().text(args);
        assert!(!ok && text.contains("the sprints of TEST-2"), "{args:?}: {text}");
    }
    let (status, answer) = job.rest("/api/sprints/add", &json!({"sprint": 1, "tasks": ["TEST-1"], "cleanup_missing": true}));
    assert!(status == 400 && answer.contains("the sprints of TEST-2"), "{status} {answer}");
    let calls = [("sprint_add", json!({"sprint": 1, "tasks": ["TEST-1"], "cleanup_missing": true})), ("sprint_backlog", json!({"cleanup_missing": true}))];
    for answer in job.mcp(&calls) {
        assert!(answer.as_ref().is_err_and(|text| text.contains("the sprints of TEST-2")), "{answer:?}");
    }
    assert!(text(&ws, 2).contains("sprints: [9]"));
    assert_eq!(sprints(&ws), [vec!["TEST-2".to_string()], vec![]]);
}

#[test]
fn a_profile_that_may_change_other_tickets_plans_them() {
    let ws = planned();
    job(&ws, Place::Local, "triage").lotar().succeeds(&["sprint", "move", "--sprint", "2", "TEST-2"]);
    assert_eq!(sprints(&ws), [vec![], vec!["TEST-2".to_string()]]);
}

/// Another job, `job_id`, runs on `ticket_id` and holds its status and assignee.
fn running(ws: &Workspace, job_id: &str, ticket_id: &str) {
    use lotar::services::agent_active_jobs::{ActiveJob, register};

    register(
        &ws.fixtures.tasks_root,
        &ActiveJob {
            job_id: job_id.into(),
            ticket_id: ticket_id.into(),
            runner: "t3".into(),
            agent: Some("fix".into()),
            owner_pid: 1,
            owner_started: None,
            child_pid: 1,
            started_at: "2026-11-11T00:00:00Z".into(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        },
    );
}

/// DEV-2522: what a running job holds back is saved later by lotar itself,
/// so a limited job is refused at once: it can't clear another ticket's
/// assignee, nor replace or drop a change held for that ticket.
#[test]
fn a_job_changes_nothing_held_for_another_ticket() {
    use lotar::services::agent_active_jobs;

    let ws = workspace(LIMITS);
    lotar(&ws, "ann").succeeds(&["assignee", "TEST-2", "ann"]);
    lotar(&ws, "ann").succeeds(&["add", "unassigned"]);
    lotar(&ws, "ann").succeeds(&["assignee", "TEST-3", "--clear"]);
    let tasks_dir = &ws.fixtures.tasks_root;
    for (job_id, ticket_id) in [("job-2", "TEST-2"), ("job-3", "TEST-3")] {
        running(&ws, job_id, ticket_id);
    }
    let held = |job_id: &str| agent_active_jobs::peek_outcome(tasks_dir, job_id).and_then(|outcome| outcome.assignee);
    let limited = job(&ws, Place::Local, "fix");
    let refused = |ticket: &str, assignee: &str| {
        let command: &[&str] = if assignee.is_empty() { &["assignee", ticket, "--clear"] } else { &["assignee", ticket, assignee] };
        let (ok, text) = limited.lotar().text(command);
        assert!(!ok && text.contains(&format!("may not change {ticket}")), "{command:?}: {text}");
        let (status, answer) = limited.rest("/api/tasks/update", &json!({"id": ticket, "assignee": assignee}));
        assert!((400..500).contains(&status) && answer.contains(&format!("may not change {ticket}")), "{ticket} '{assignee}': {status} {answer}");
    };

    refused("TEST-2", "");
    assert_eq!(held("job-2"), None, "nothing is held for a refused change");

    // A person hands both tickets on while their jobs run.
    for ticket in ["TEST-2", "TEST-3"] {
        lotar(&ws, "ann").succeeds(&["assignee", ticket, "eve"]);
    }
    // The ticket's current values again: saved, they would undo that.
    refused("TEST-2", "ann");
    refused("TEST-3", "");
    for job_id in ["job-2", "job-3"] {
        assert_eq!(held(job_id).as_deref(), Some("eve"), "{job_id}");
    }

    // A profile that may change other tickets still clears it.
    job(&ws, Place::Local, "triage").lotar().succeeds(&["assignee", "TEST-2", "--clear"]);
    assert_eq!(held("job-2").as_deref(), Some(""));
}

/// Every built-in field a caller can set on a new ticket, as REST and MCP
/// name it (DEV-2521). The title and the reporter are not among them.
const BUILT_IN: &str =
    "{ enabled: true, fields: [Priority, status, type, assignee, due_date, effort, description, tags, acceptance_criteria, relationships, sprints, releases] }";

fn built_in_values() -> Vec<(&'static str, Value)> {
    vec![
        ("priority", json!("High")),
        ("status", json!("Done")),
        ("type", json!("Bug")),
        ("assignee", json!("ann")),
        ("due_date", json!("2030-01-01")),
        ("effort", json!("2d")),
        ("description", json!("text")),
        ("tags", json!(["x"])),
        ("acceptance_criteria", json!(["x"])),
        ("relationships", json!({"related": ["TEST-2"]})),
        ("sprints", json!([1])),
        ("releases", json!([1])),
    ]
}

#[test]
fn a_new_ticket_sets_no_guarded_built_in_field_over_the_cli() {
    let ws = workspace(BUILT_IN);
    let job = job(&ws, Place::Local, "fix");
    let before = all_tickets(&ws);
    for (args, field) in [
        (["--priority", "High"], "priority"),
        // Named, the default is refused too: no surface has to know it.
        (["--priority", "Medium"], "priority"),
        (["--status", "Done"], "status"),
        (["--type", "Bug"], "type"),
        (["--assignee", "ann"], "assignee"),
        (["--due", "2030-01-01"], "due_date"),
        (["--effort", "2d"], "effort"),
        (["--description", "text"], "description"),
        (["--tag", "x"], "tags"),
        (["--related", "TEST-2"], "relationships"),
    ] {
        for dry_run in [false, true] {
            let mut all = vec!["add", "bad", args[0], args[1]];
            all.extend(dry_run.then_some("--dry-run"));
            let (ok, text) = job.lotar().text(&all);
            assert!(!ok && text.contains(&format!("set the field {field} on a new ticket")) && text.contains("job-1"), "{all:?}: {text}");
        }
    }
    assert_eq!(all_tickets(&ws), before, "a refused ticket is not filed");
    job.lotar().succeeds(&["add", "plain"]);
    assert!(text(&ws, 3).contains("priority: Medium") && text(&ws, 3).contains("reporter: bot"), "{}", text(&ws, 3));
}

#[test]
fn a_new_ticket_sets_no_guarded_built_in_field_over_mcp_and_rest() {
    let ws = workspace(BUILT_IN);
    let job = job(&ws, Place::Local, "fix");
    let before = all_tickets(&ws);
    for (field, value) in built_in_values() {
        let mut body = json!({"title": "bad", "project": "TEST"});
        body[field] = value;
        let says = format!("set the field {field} on a new ticket");
        let (status, answer) = job.rest("/api/tasks/add", &body);
        assert!(status == 400 && answer.contains(&says), "REST {body}: {status} {answer}");
        let answers = job.mcp(&[("task_create", body.clone())]);
        assert!(answers[0].as_ref().is_err_and(|text| text.contains(&says)), "MCP {body}: {answers:?}");
    }
    assert_eq!(all_tickets(&ws), before, "a refused ticket is not filed");
    let plain = json!({"title": "plain", "project": "TEST"});
    let (status, answer) = job.rest("/api/tasks/add", &plain);
    assert!(status < 300, "{answer}");
    assert!(job.mcp(&[("task_create", plain)])[0].is_ok());
}

/// Adds `lines` to the config, right after its default project.
fn add_config(ws: &Workspace, lines: &str) {
    let path = ws.fixtures.tasks_root.join("config.yml");
    let config = std::fs::read_to_string(&path).unwrap().replace("  project: TEST\n", &format!("  project: TEST\n{lines}"));
    std::fs::write(&path, config).unwrap();
}

/// The defaults of a guarded field are the config files', not those the job's
/// own variables or `--config` name.
#[test]
fn a_job_chooses_no_guarded_default_with_its_variables() {
    let ws = workspace(BUILT_IN);
    add_config(&ws, "  priority: Low\n  assignee: ann\n  tags: [inbox]\n");
    let job = job(&ws, Place::Local, "fix");
    let own = [
        ("LOTAR_DEFAULT_PRIORITY", "High"),
        ("LOTAR_DEFAULT_STATUS", "Done"),
        ("LOTAR_DEFAULT_ASSIGNEE", "eve"),
        ("LOTAR_DEFAULT_TAGS", "urgent"),
        ("LOTAR_ISSUE_TYPES", "Bug"),
    ];
    let by_files = |number| {
        let ticket = text(&ws, number);
        for part in ["priority: Low", "status: Todo", "assignee: ann", "- inbox", "type: Feature"] {
            assert!(ticket.contains(part), "{part}: {ticket}");
        }
        assert!(!ticket.contains("urgent"), "{ticket}");
    };
    let (ok, preview) = job.lotar().envs(own).text(&["add", "x", "--dry-run"]);
    assert!(ok && preview.contains("priority Low"), "{preview}");
    job.lotar().envs(own).succeeds(&["add", "by variables"]);
    by_files(3);
    job.lotar().succeeds(&["--config", "default.priority=High", "add", "by option"]);
    by_files(4);
    let answers = job.mcp_with(&own, &[("task_create", json!({"title": "over mcp", "project": "TEST"}))]);
    assert!(answers[0].is_ok(), "{answers:?}");
    by_files(5);
}

/// A variable of the job names no tag or agent the job may not set itself,
/// and still sets the defaults nothing guards.
#[test]
fn a_jobs_default_tags_and_assignee_start_nothing() {
    let ws = workspace(LIMITS);
    let job = job(&ws, Place::Local, "fix");
    let own = [("LOTAR_DEFAULT_TAGS", "ready"), ("LOTAR_DEFAULT_ASSIGNEE", "@fix"), ("LOTAR_DEFAULT_PRIORITY", "High")];
    job.lotar().envs(own).succeeds(&["add", "over the cli"]);
    let answers = job.mcp_with(&own, &[("task_create", json!({"title": "over mcp", "project": "TEST"}))]);
    assert!(answers[0].is_ok(), "{answers:?}");
    for number in [3, 4] {
        let ticket = text(&ws, number);
        assert!(!ticket.contains("ready") && !ticket.contains("fix") && ticket.contains("priority: High"), "{ticket}");
    }
}

/// An empty list asks for nothing: the ticket is the one without the key.
#[test]
fn an_empty_list_of_a_guarded_field_counts_as_left_out() {
    let ws = workspace(BUILT_IN);
    add_config(&ws, "  tags: [inbox]\n");
    let job = job(&ws, Place::Local, "fix");
    let body = json!({"title": "x", "project": "TEST", "tags": [], "acceptance_criteria": [], "relationships": {}, "sprints": [], "releases": []});
    let (status, answer) = job.rest("/api/tasks/add", &body);
    assert!(status < 300, "{answer}");
    assert!(job.mcp(&[("task_create", body)])[0].is_ok());
    for number in [3, 4] {
        assert!(text(&ws, number).contains("- inbox"), "{}", text(&ws, number));
    }
}

/// Defaults and the branch's suggestions, which the CLI fills in by itself,
/// are not the job's wish; the branch is the job's to name.
#[test]
fn a_plain_ticket_gets_the_defaults_of_guarded_fields_here_and_through_the_instance() {
    let ws = workspace(BUILT_IN);
    add_config(
        &ws,
        "  priority: Low\n  assignee: ann\n  tags: [inbox]\nbranch:\n  priority_aliases: { hotfix: High }\n  status_aliases: { hotfix: Done }\n  type_aliases: { hotfix: Bug }\n",
    );
    std::fs::create_dir_all(ws.root.join(".git")).unwrap();
    std::fs::write(ws.root.join(".git/HEAD"), "ref: refs/heads/hotfix/x\n").unwrap();
    let values = |number| {
        let ticket = text(&ws, number);
        let has = |part: &str| ticket.contains(part);
        (has("priority: High"), has("status: Done"), has("type: Bug"), has("priority: Low"), has("assignee: ann"), has("inbox"))
    };
    lotar(&ws, "ann").succeeds(&["add", "a person's"]);
    assert_eq!(values(3), (true, true, true, false, true, true), "{}", text(&ws, 3));
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["add", "plain here"]);
    assert_eq!(values(4), (false, false, false, true, true, true), "{}", text(&ws, 4));

    let mut server = lotar(&ws, "server").args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let up = BufReader::new(server.stdout.take().unwrap()).lines().map_while(Result::ok).any(|line| line.contains("URL: http://"));
    let plain = job.lotar().text(&["--verbose", "add", "plain there"]);
    let urgent = job.lotar().text(&["add", "urgent", "--priority", "High"]);
    let _ = server.kill();
    let _ = server.wait();
    assert!(up && plain.0 && plain.1.contains("through the running instance"), "{plain:?}");
    assert_eq!(values(5), (false, false, false, true, true, true), "{}", text(&ws, 5));
    assert!(!urgent.0 && urgent.1.contains("set the field priority"), "{urgent:?}");
}

#[test]
fn a_profile_that_may_set_fields_files_a_ticket_with_them() {
    let ws = workspace("{ enabled: true, fields: [priority], allow: { triage: [fields] } }");
    let job = job(&ws, Place::Local, "triage");
    job.lotar().succeeds(&["add", "urgent", "--priority", "High"]);
    assert!(text(&ws, 3).contains("priority: High"), "{}", text(&ws, 3));
}

/// DEV-2524: a field the limits guard stays guarded while another job holds
/// the ticket, also for a profile that may change other tickets.
#[test]
fn a_guarded_field_is_refused_whether_or_not_a_job_holds_the_ticket() {
    use lotar::services::agent_active_jobs;

    let ws = workspace("{ enabled: true, fields: [assignee, status], allow: { merge: [tickets], triage: [tickets, fields] } }");
    lotar(&ws, "ann").succeeds(&["assignee", "TEST-2", "ann"]);
    let tasks_dir = &ws.fixtures.tasks_root;
    let held = || agent_active_jobs::peek_outcome(tasks_dir, "job-2").map(|outcome| (outcome.assignee, outcome.status));
    let refused = |field: &str, value: &str| {
        let limited = job(&ws, Place::Local, "merge");
        let says = format!("may not change the field {field} of TEST-2");
        let command = [field, "TEST-2", if value.is_empty() { "--clear" } else { value }];
        let (ok, text) = limited.lotar().text(&command);
        assert!(!ok && text.contains(&says), "{command:?}: {text}");
        let (status, answer) = limited.rest("/api/tasks/update", &json!({"id": "TEST-2", field: value}));
        assert!((400..500).contains(&status) && answer.contains(&says), "{field} '{value}': {status} {answer}");
    };
    let changes = [("assignee", "sam"), ("assignee", ""), ("status", "Done")];

    let before = text(&ws, 2);
    for (field, value) in changes {
        refused(field, value);
    }
    assert_eq!(text(&ws, 2), before);
    let allowed = || job(&ws, Place::Local, "triage");
    allowed().lotar().succeeds(&["assignee", "TEST-2", "--clear"]);
    allowed().lotar().succeeds(&["status", "TEST-2", "InProgress"]);
    allowed().lotar().succeeds(&["assignee", "TEST-2", "ann"]);

    running(&ws, "job-2", "TEST-2");
    let before = text(&ws, 2);
    for (field, value) in changes {
        refused(field, value);
    }
    assert_eq!(held(), None, "nothing is held for a refused change");

    // A person hands the ticket on while its job runs.
    lotar(&ws, "ann").succeeds(&["assignee", "TEST-2", "eve"]);
    lotar(&ws, "ann").succeeds(&["status", "TEST-2", "Todo"]);
    let handover = Some((Some("eve".to_string()), Some("Todo".to_string())));
    assert_eq!(held(), handover);
    // The ticket's current values too: held, they would undo that.
    for (field, value) in changes.into_iter().chain([("assignee", "ann"), ("status", "InProgress")]) {
        refused(field, value);
    }
    assert_eq!(held(), handover);
    // What the limits don't guard is still open to the profile.
    job(&ws, Place::Local, "merge").lotar().succeeds(&["priority", "TEST-2", "High"]);
    assert_eq!(held(), handover);
    assert_ne!(text(&ws, 2), before);

    allowed().lotar().succeeds(&["assignee", "TEST-2", "--clear"]);
    allowed().lotar().succeeds(&["status", "TEST-2", "Done"]);
    assert_eq!(held(), Some((Some(String::new()), Some("Done".to_string()))));
    let (status, answer) = allowed().rest("/api/tasks/update", &json!({"id": "TEST-2", "assignee": "sam"}));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(held(), Some((Some("sam".to_string()), Some("Done".to_string()))));
}

/// DEV-2593: in a sandbox that hides lotar's records, a job's command doesn't
/// see that its job runs. The ticket's current values set back still reach
/// the instance, which drops what it recorded.
#[test]
fn a_sandboxed_jobs_current_values_drop_what_was_recorded() {
    use lotar::services::agent_active_jobs;
    use std::os::unix::fs::PermissionsExt;

    /// Stops the server and opens the hidden folder again, also when an assertion fails.
    struct Cleanup(std::process::Child, PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            let _ = std::fs::set_permissions(&self.1, std::fs::Permissions::from_mode(0o700));
        }
    }

    let ws = workspace(LIMITS);
    lotar(&ws, "ann").succeeds(&["assignee", "TEST-1", "@fix"]);
    let hidden = ws.root.join("hidden");
    std::fs::create_dir(&hidden).unwrap();
    std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o000)).unwrap();
    let server = lotar(&ws, "server").args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut server = Cleanup(server, hidden.clone());
    let mut lines = BufReader::new(server.0.stdout.take().unwrap()).lines().map_while(Result::ok);
    assert!(lines.any(|line| line.contains("URL: http://")));
    running(&ws, "job-1", "TEST-1");
    let job = job(&ws, Place::Local, "fix");
    let sandboxed = || {
        let mut cmd = job.lotar();
        cmd.env("LOTAR_AGENT_QUEUE_DIR", &hidden);
        cmd
    };
    let held = || agent_active_jobs::peek_outcome(&ws.fixtures.tasks_root, "job-1").map(|outcome| (outcome.assignee, outcome.status));

    sandboxed().succeeds(&["assignee", "TEST-1", "ann"]);
    assert_eq!(held().and_then(|held| held.0).as_deref(), Some("ann"));
    let (ok, text) = sandboxed().text(&["assignee", "TEST-1", "@fix"]);
    assert!(ok && text.contains("deferred assignee cleared"), "{text}");
    assert_eq!(held().and_then(|held| held.0), None);

    sandboxed().succeeds(&["status", "TEST-1", "Done"]);
    assert_eq!(held().and_then(|held| held.1).as_deref(), Some("Done"));
    let (ok, text) = sandboxed().text(&["--format", "json", "status", "TEST-1", "Todo"]);
    assert!(ok && text.contains("deferred status cleared") && text.contains("\"deferred\""), "{text}");
    assert_eq!(held().and_then(|held| held.1), None);
}

/// DEV-2593: an assignee with `@` that names no profile is a mistake, not a
/// person, also for a job that may assign agents.
#[test]
fn a_limited_job_assigns_no_unknown_agent() {
    let ws = workspace(LIMITS);
    let refused = |place: Place, profile: &str| {
        let job = job(&ws, place, profile);
        let says = "may not assign @nobody-here: no agent profile has that name";
        for args in [
            &["assignee", "TEST-1", "@nobody-here"][..],
            &["status", "TEST-1", "InProgress", "--assignee", "@nobody-here"],
            &["task", "edit", "TEST-1", "--assignee", "@nobody-here"],
            &["add", "bad", "--assignee", "@nobody-here"],
        ] {
            let (ok, text) = job.lotar().text(args);
            assert!(!ok && text.contains(says) && text.contains("job-1"), "{profile} {args:?}: {text}");
        }
        for (path, body) in [
            ("/api/tasks/update", json!({"id": "TEST-1", "assignee": "@nobody-here"})),
            ("/api/tasks/add", json!({"title": "bad", "project": "TEST", "assignee": "@nobody-here"})),
        ] {
            let (status, answer) = job.rest(path, &body);
            assert!((400..500).contains(&status) && answer.contains("may not assign"), "{profile} {path}: {status} {answer}");
        }
    };
    let before = all_tickets(&ws);
    refused(Place::Local, "fix");
    refused(Place::Local, "triage");
    assert_eq!(all_tickets(&ws), before);

    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["assignee", "TEST-1", "@me"]);
    job.lotar().succeeds(&["assignee", "TEST-1", "ann"]);
    job.lotar().succeeds(&["assignee", "TEST-1", "@ann"]);
    // Without a job nothing changes: the `@` goes.
    lotar(&ws, "ann").succeeds(&["assignee", "TEST-1", "@bob"]);
    assert!(text(&ws, 1).contains("assignee: bob"), "{}", text(&ws, 1));
}

/// What a job may still correct on TEST-3, a ticket it filed (DEV-2598).
const CORRECTIONS: &[&[&str]] = &[
    &["task", "edit", "TEST-3", "--title", "right title", "--description", "right text", "--tag", "ui", "--due", "2027-02-01", "--priority", "High"],
    &["status", "TEST-3", "InProgress"],
    &["assignee", "TEST-3", "ann"],
    &["comment", "TEST-3", "why"],
    &["task", "edit", "TEST-3", "--title", "right title again", "--untag", "ui", "--due", ""],
];

/// Another job that runs, as the same agent.
fn another_job<'a>(ws: &'a Workspace, name: &str, ticket: &str) -> Job<'a> {
    let start = Start { job: name, ticket, tasks_dir: &ws.fixtures.tasks_root, agent: Some("bot"), profile: Some("fix"), worktree: None };
    Job { ws, place: Place::Local, file: job_identity::issue(&start).unwrap(), worktree: ws.root.join("tree") }
}

/// The job may not change TEST-3, over any way in; the refusal says why.
fn refused_on_filed(job: &Job<'_>, why: &str) {
    let before = text(job.ws, 3);
    let says = |answer: &str| answer.contains("may not change TEST-3") && answer.contains(why);
    for args in [&["task", "edit", "TEST-3", "--title", "late"][..], &["status", "TEST-3", "Done"], &["assignee", "TEST-3", "eve"]] {
        let (ok, answer) = job.lotar().text(args);
        assert!(!ok && says(&answer), "{args:?}: {answer}");
    }
    let answers = job.mcp(&[("task_update", json!({"id": "TEST-3", "patch": {"title": "late"}}))]);
    assert!(answers[0].as_ref().is_err_and(|answer| says(answer)), "{answers:?}");
    for (path, body) in [("/api/tasks/update", json!({"id": "TEST-3", "title": "late"})), ("/api/tasks/status", json!({"id": "TEST-3", "status": "Done"}))] {
        let (status, answer) = job.rest(path, &body);
        assert!((400..500).contains(&status) && says(&answer), "{path}: {status} {answer}");
    }
    assert_eq!(text(job.ws, 3), before, "a refused change leaves the ticket alone");
}

#[test]
fn a_job_corrects_a_ticket_it_filed_over_the_cli() {
    for place in [Place::Local, Place::T3] {
        let ws = workspace(LIMITS);
        let job = job(&ws, place, "fix");
        job.lotar().succeeds(&["add", "third", "--description", "about TEST-2"]);
        for args in CORRECTIONS {
            job.lotar().succeeds(args);
        }
        let filed = text(&ws, 3);
        for part in ["right title again", "right text", "status: InProgress", "priority: High", "assignee: ann", "reporter: bot"] {
            assert!(filed.contains(part), "{place:?} {part}: {filed}");
        }
        written_by_bot(&ws);
    }
}

#[test]
fn a_job_corrects_a_ticket_it_filed_over_mcp() {
    for place in [Place::Local, Place::T3, Place::Host] {
        let ws = workspace(LIMITS);
        let job = job(&ws, place, "fix");
        let patch = json!({"title": "right title", "description": "right text", "status": "InProgress", "tags": ["ui"], "due_date": "2027-02-01", "priority": "High", "assignee": "ann"});
        let answers = job.mcp(&[
            ("task_create", json!({"title": "third", "project": "TEST"})),
            ("task_update", json!({"id": "TEST-3", "patch": patch})),
            ("task_update", json!({"id": "TEST-3", "patch": {"title": "again", "tags": []}})),
        ]);
        assert!(answers.iter().all(Result::is_ok), "{place:?}: {answers:?}");
        let filed = text(&ws, 3);
        assert!(filed.contains("title: again") && filed.contains("right text") && filed.contains("status: InProgress"), "{filed}");
    }
}

#[test]
fn a_job_corrects_a_ticket_it_filed_over_rest() {
    for place in [Place::Local, Place::T3, Place::Host] {
        let ws = workspace(LIMITS);
        let job = job(&ws, place, "fix");
        for (path, body) in [
            ("/api/tasks/add", json!({"title": "third", "project": "TEST"})),
            (
                "/api/tasks/update",
                json!({"id": "TEST-3", "title": "right title", "description": "right text", "tags": ["ui"], "due_date": "2027-02-01", "priority": "High", "assignee": "ann"}),
            ),
            ("/api/tasks/status", json!({"id": "TEST-3", "status": "InProgress"})),
            ("/api/tasks/update", json!({"id": "TEST-3", "title": "again", "tags": []})),
        ] {
            let (status, answer) = job.rest(path, &body);
            assert!(status < 300, "{place:?} {path} {body}: {status} {answer}");
        }
        let filed = text(&ws, 3);
        assert!(filed.contains("title: again") && filed.contains("right text") && filed.contains("status: InProgress"), "{filed}");
    }
}

#[test]
fn a_ticket_the_job_filed_keeps_its_other_limits() {
    let ws = workspace(LIMITS);
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["add", "third"]);
    lotar(&ws, "ann").succeeds(&["comment", "TEST-3", "hers"]);
    let before = all_tickets(&ws);
    for (args, says) in [
        (&["task", "edit", "TEST-3", "--tag", "ready"][..], "the tag ready"),
        (&["task", "edit", "TEST-3", "--field", "engine=x"], "field engine"),
        (&["assignee", "TEST-3", "@fix"], "assign the agent @fix"),
        (&["task", "edit", "TEST-3", "--reporter", "ann"], "who reported"),
        (&["task", "delete", "TEST-3", "--force"], "may not"),
    ] {
        let (ok, text) = job.lotar().text(args);
        assert!(!ok && text.contains(says) && text.contains("job-1"), "{args:?}: {text}");
    }
    for (path, body) in [
        ("/api/tasks/comment/update", json!({"id": "TEST-3", "index": 0, "text": "mine"})),
        ("/api/tasks/delete", json!({"id": "TEST-3"})),
        ("/api/tasks/update", json!({"id": "TEST-3", "tags": ["ready"]})),
    ] {
        let (status, answer) = job.rest(path, &body);
        assert!((400..500).contains(&status) && answer.contains("may not"), "{path}: {status} {answer}");
    }
    assert_eq!(all_tickets(&ws), before);
    // Her comment is no change of the ticket, nor is her link.
    lotar(&ws, "ann").succeeds(&["task", "relationships", "add", "TEST-2", "TEST-3", "--kind", "related"]);
    job.lotar().succeeds(&["task", "edit", "TEST-3", "--title", "right title"]);
    assert!(text(&ws, 3).contains("right title") && text(&ws, 3).contains("hers"));
}

#[test]
fn a_job_does_not_correct_what_another_job_filed() {
    let ws = workspace(LIMITS);
    let other = another_job(&ws, "job-2", "TEST-2");
    other.lotar().succeeds(&["add", "third"]);
    let earlier = another_job(&ws, "job-0", "TEST-1");
    earlier.lotar().succeeds(&["add", "fourth"]);
    earlier.lotar().succeeds(&["status", "TEST-4", "InProgress"]);
    let job = job(&ws, Place::Local, "fix");
    refused_on_filed(&job, "file a ticket of your own");
    let (ok, answer) = job.lotar().text(&["status", "TEST-4", "Done"]);
    assert!(!ok && answer.contains("may not change TEST-4"), "{answer}");
    // Its name on a ticket of someone else proves nothing either.
    lotar(&ws, "ann").succeeds(&["add", "fifth", "--reporter", "bot"]);
    let (ok, answer) = job.lotar().text(&["status", "TEST-5", "Done"]);
    assert!(!ok && answer.contains("may not change TEST-5"), "{answer}");
}

#[test]
fn a_filed_ticket_someone_else_changed_is_the_jobs_no_more() {
    let ws = workspace(LIMITS);
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["add", "third"]);
    job.lotar().succeeds(&["status", "TEST-3", "InProgress"]);
    let changed = "someone else has changed it since";
    // Changed and changed back: she has dealt with it.
    lotar(&ws, "ann").succeeds(&["task", "edit", "TEST-3", "--priority", "High"]);
    refused_on_filed(&job, changed);
    lotar(&ws, "ann").succeeds(&["task", "edit", "TEST-3", "--priority", "Medium"]);
    refused_on_filed(&job, changed);
    job.lotar().succeeds(&["comment", "TEST-3", "still possible"]);
    refused_on_filed(&job, changed);
}

#[test]
fn a_filed_ticket_an_automation_rule_changed_is_the_jobs_no_more() {
    let ws = workspace(LIMITS);
    std::fs::write(
        ws.fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: sort\n      when: { status: InProgress }\n      on: { updated: { add: { tags: [sorted] } } }\n",
    )
    .unwrap();
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["add", "third"]);
    job.lotar().succeeds(&["task", "edit", "TEST-3", "--title", "before the rule"]);
    job.lotar().succeeds(&["status", "TEST-3", "InProgress"]);
    assert!(text(&ws, 3).contains("sorted"), "{}", text(&ws, 3));
    refused_on_filed(&job, "someone else has changed it since");
}

#[test]
fn a_filed_ticket_a_job_started_on_is_the_filers_no_more() {
    let ws = workspace(LIMITS);
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["add", "third"]);
    running(&ws, "job-3", "TEST-3");
    let (ok, answer) = job.lotar().text(&["status", "TEST-3", "Done"]);
    assert!(!ok && answer.contains("a job has started on it"), "{answer}");
    let started = another_job(&ws, "job-2", "TEST-3");
    refused_on_filed(&job, "a job has started on it");
    started.lotar().succeeds(&["task", "edit", "TEST-3", "--title", "its own"]);
    job_identity::revoke("job-2");
    refused_on_filed(&job, "a job has started on it");
}

#[test]
fn the_right_to_correct_a_filed_ticket_ends_with_the_job() {
    let ws = workspace(LIMITS);
    let first = job(&ws, Place::Local, "fix");
    first.lotar().succeeds(&["add", "third"]);
    first.lotar().succeeds(&["status", "TEST-3", "InProgress"]);
    let token = first.token();
    job_identity::revoke("job-1");
    let (status, answer) = rest(&[("x-lotar-job-identity", &token)], "/api/tasks/update", &json!({"id": "TEST-3", "title": "late"}));
    assert!(status >= 400 && answer.contains("is over"), "{status} {answer}");
    // Not even a job that gets the same name has it.
    refused_on_filed(&job(&ws, Place::Local, "fix"), "file a ticket of your own");
}

/// A job whose identity holds for two folders of one instance.
#[test]
fn a_job_corrects_a_ticket_it_filed_in_another_repo() {
    let ws = workspace(LIMITS);
    let other = ws.root.join("other/.tasks");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("config.yml"), "default:\n  project: OTHER\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    lotar::services::instance::record_instance(&[ws.fixtures.tasks_root.clone(), other.clone()], None).unwrap();
    let job = job(&ws, Place::Local, "fix");
    let there = other.to_str().unwrap();
    lotar(&ws, "ann").succeeds(&["add", "hers", "--tasks-dir", there]);
    job.lotar().succeeds(&["add", "filed", "--tasks-dir", there]);
    for args in [
        &["task", "edit", "OTHER-2", "--title", "right title", "--description", "right text", "--tag", "ui", "--priority", "High"][..],
        &["status", "OTHER-2", "InProgress"],
        &["assignee", "OTHER-2", "ann"],
        &["task", "edit", "OTHER-2", "--title", "right title again", "--due", "2027-02-01"],
    ] {
        job.lotar().succeeds(&[args, &["--tasks-dir", there]].concat());
    }
    let (ok, answer) = job.lotar().text(&["status", "OTHER-1", "Done", "--tasks-dir", there]);
    assert!(!ok && answer.contains("may not change OTHER-1"), "{answer}");
    lotar(&ws, "ann").succeeds(&["task", "edit", "OTHER-2", "--title", "hers now", "--tasks-dir", there]);
    let (ok, answer) = job.lotar().text(&["status", "OTHER-2", "Done", "--tasks-dir", there]);
    assert!(!ok && answer.contains("may not change OTHER-2") && answer.contains("someone else has changed it"), "{answer}");
}

/// Ann sets only the effort of TEST-3, as a rule's `run` command does (DEV-2607).
fn estimated(ws: &Workspace, effort: &str) {
    lotar(ws, "ann").succeeds(&["task", "edit", "TEST-3", "--effort", effort]);
    assert!(text(ws, 3).contains(&format!("effort: {effort}")), "{}", text(ws, 3));
}

#[test]
fn a_job_corrects_a_filed_ticket_that_got_an_effort_over_the_cli() {
    let ws = workspace(LIMITS);
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["add", "third"]);
    for (effort, args) in [
        ("3pt", &["task", "edit", "TEST-3", "--title", "right title"][..]),
        ("4pt", &["task", "edit", "TEST-3", "--tag", "ui"]),
        ("5pt", &["task", "edit", "TEST-3", "--due", "2027-02-01"]),
        ("6pt", &["task", "reference", "add", "link", "TEST-3", "https://example.com/why"]),
        ("7pt", &["status", "TEST-3", "InProgress"]),
    ] {
        estimated(&ws, effort);
        job.lotar().succeeds(args);
        assert!(text(&ws, 3).contains(&format!("effort: {effort}")), "{args:?} keeps the effort: {}", text(&ws, 3));
    }
    let filed = text(&ws, 3);
    for part in ["right title", "- ui", "2027-02-01", "https://example.com/why", "status: InProgress"] {
        assert!(filed.contains(part), "{part}: {filed}");
    }
}

#[test]
fn a_job_corrects_a_filed_ticket_that_got_an_effort_over_mcp_and_rest() {
    let ws = workspace(LIMITS);
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["add", "third"]);
    for (effort, tag) in [("3pt", "ui"), ("4pt", "docs")] {
        estimated(&ws, effort);
        let answers = job.mcp(&[
            ("task_update", json!({"id": "TEST-3", "patch": {"title": "over mcp", "tags": [tag], "due_date": "2027-02-01"}})),
            ("task_reference_add", json!({"id": "TEST-3", "kind": "link", "value": format!("https://example.com/mcp-{tag}")})),
        ]);
        assert!(answers.iter().all(Result::is_ok), "{answers:?}");
        estimated(&ws, &format!("1{effort}"));
        for (path, body) in [
            ("/api/tasks/update", json!({"id": "TEST-3", "title": "over rest", "tags": [tag, "rest"], "due_date": "2027-02-02"})),
            ("/api/tasks/references/link/add", json!({"id": "TEST-3", "url": format!("https://example.com/rest-{tag}")})),
        ] {
            let (status, answer) = job.rest(path, &body);
            assert!(status < 300, "{path} {body}: {status} {answer}");
        }
        let filed = text(&ws, 3);
        for part in [&format!("effort: 1{effort}"), "over rest", "- rest", "2027-02-02", &format!("mcp-{tag}"), &format!("rest-{tag}")] {
            assert!(filed.contains(part), "{part}: {filed}");
        }
    }
}

#[test]
fn an_effort_hides_no_other_change_of_a_filed_ticket() {
    for (field, value) in [
        ("status", json!("InProgress")),
        ("assignee", json!("ann")),
        ("tags", json!(["hers"])),
        ("title", json!("hers")),
        ("description", json!("hers")),
        ("priority", json!("High")),
        ("custom_fields", json!({"engine": "x"})),
    ] {
        for together in [true, false] {
            let ws = workspace(LIMITS);
            let job = job(&ws, Place::Local, "fix");
            job.lotar().succeeds(&["add", "third"]);
            let mut change = json!({"id": "TEST-3", field: value});
            if together {
                change["effort"] = json!("3pt");
            } else {
                estimated(&ws, "3pt");
            }
            let (status, answer) = rest(&[], "/api/tasks/update", &change);
            assert!(status < 300, "{change}: {status} {answer}");
            assert!(text(&ws, 3).contains("effort: 3pt"), "{change}: {}", text(&ws, 3));
            refused_on_filed(&job, "someone else has changed it since");
        }
    }
    let ws = workspace(LIMITS);
    let job = job(&ws, Place::Local, "fix");
    job.lotar().succeeds(&["add", "third"]);
    running(&ws, "job-3", "TEST-3");
    let _started = another_job(&ws, "job-2", "TEST-3");
    estimated(&ws, "3pt");
    refused_on_filed(&job, "a job has started on it");
}
