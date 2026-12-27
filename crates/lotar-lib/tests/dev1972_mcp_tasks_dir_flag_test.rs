//! DEV-1972: `lotar --tasks-dir <dir> mcp` ignored the folder: its tools read
//! and wrote the `.tasks` of the folder the server was started in.

use crate::common;
use common::TestFixtures;
use common::cli::queue_lotar;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// A repository with an initialized tasks folder.
fn repo(dir: &Path, prefix: &str) -> PathBuf {
    let tasks_dir = dir.join(".tasks");
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::create_dir_all(&tasks_dir).unwrap();
    write_config(&tasks_dir, prefix, "alpha");
    tasks_dir
}

fn write_config(tasks_dir: &Path, prefix: &str, tag: &str) {
    let config = format!(
        "default:\n  project: {prefix}\nissue:\n  tags:\n    - {tag}\nagent:\n  worktree:\n    enabled: false\nagents:\n  echo:\n    runner: command\n    command: echo\n"
    );
    std::fs::write(tasks_dir.join("config.yml"), config).unwrap();
}

fn lotar(cwd: &Path, queue: &Path) -> Command {
    let mut cmd = queue_lotar(cwd, queue);
    for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT", "LOTAR_MCP_TOOLS"] {
        cmd.env_remove(name);
    }
    cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").env("LOTAR_MCP_AUTORELOAD", "0").env("LOTAR_TRUST_ALL", "1");
    cmd
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
    id: u64,
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Mcp {
    /// A ready session of the prepared `lotar … mcp` command.
    fn start(cmd: &mut Command) -> Self {
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, messages) = channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if tx.send(serde_json::from_str(&line).unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut mcp = Self { child, stdin, messages, id: 0 };
        mcp.request("initialize", &json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
        writeln!(mcp.stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
        mcp
    }

    fn next(&self) -> Value {
        self.messages.recv_timeout(Duration::from_secs(30)).expect("a message from lotar mcp")
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.id += 1;
        writeln!(self.stdin, "{}", json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})).unwrap();
        loop {
            let message = self.next();
            if message["id"] == self.id {
                return message;
            }
        }
    }

    /// The JSON payload of a tool call that succeeds.
    fn call(&mut self, name: &str, arguments: &Value) -> Value {
        let answer = self.request("tools/call", &json!({"name": name, "arguments": arguments}));
        assert!(answer.get("error").is_none() && answer["result"]["isError"] != true, "{name}: {answer}");
        serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// Creates a ticket and returns the titles `task_list` then finds.
    fn create_and_list(&mut self, project: &str, title: &str) -> Vec<String> {
        self.call("task_create", &json!({"title": title, "project": project}));
        let list = self.call("task_list", &json!({}));
        list["tasks"].as_array().unwrap().iter().map(|task| task["title"].as_str().unwrap().to_string()).collect()
    }
}

#[test]
fn the_flag_names_the_folder_of_every_tool() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().canonicalize().unwrap();
    let wanted = repo(&root.join("wanted"), "ALPH");
    let variable = repo(&root.join("variable"), "VARI");
    let other = root.join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let path = wanted.to_str().unwrap();

    // Before and after `mcp`, relative, and over the variable.
    let mut expected = Vec::new();
    for (title, args) in
        [("before", ["--tasks-dir", path, "mcp"]), ("after", ["mcp", "--tasks-dir", path]), ("relative", ["--tasks-dir", "../wanted/.tasks", "mcp"])]
    {
        let mut mcp = Mcp::start(lotar(&other, &root.join("queue")).args(args).env("LOTAR_TASKS_DIR", &variable));
        let mut found = mcp.create_and_list("ALPH", title);
        found.sort();
        expected.push(title.to_string());
        expected.sort();
        assert_eq!(found, expected, "{args:?}");
    }
    assert!(wanted.join("ALPH/3.yml").exists());
    assert!(!variable.join("ALPH").exists(), "nothing is written to the variable's folder");
    assert!(!other.join(".tasks").exists(), "nothing is created in the current folder");
}

#[test]
fn hints_watcher_and_agent_tools_use_the_flag() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().canonicalize().unwrap();
    let wanted = repo(&root.join("wanted"), "ALPH");
    let other = root.join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();

    let mut mcp = Mcp::start(lotar(&other, &root.join("queue")).arg("--tasks-dir").arg(&wanted).arg("mcp"));
    mcp.call("task_create", &json!({"title": "first", "project": "ALPH"}));
    let tools = mcp.request("tools/list", &json!({})).to_string();
    assert!(tools.contains("\"ALPH\"") && tools.contains("\"alpha\""), "the enum hints come from the flag's folder");

    let job = mcp.call("agent_run", &json!({"ticket_id": "ALPH-1", "prompt": "do it", "agent": "echo"}));
    let jobs = mcp.call("agent_list_jobs", &json!({}));
    assert!(jobs["jobs"].as_array().unwrap().iter().any(|listed| listed["id"] == job["id"]), "{jobs}");

    write_config(&wanted, "ALPH", "beta");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let message = mcp.next();
        if message["method"] == "notifications/tools/list_changed" && mcp.request("tools/list", &json!({})).to_string().contains("\"beta\"") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the watcher missed the new tag");
    }
    assert!(!other.join(".tasks").exists(), "nothing is created in the current folder");
}

/// In an agent job, another repository's own `.tasks` wins over the job's
/// variable (DEV-979), but not over the flag.
#[test]
fn in_an_agent_job_only_the_flag_overrules_the_repository_it_runs_in() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().canonicalize().unwrap();
    let job_repo = root.join("job");
    let job_tasks = repo(&job_repo, "JOBS");
    let other = root.join("other");
    let other_tasks = repo(&other, "OTHE");
    let in_job = || {
        let mut cmd = lotar(&other, &root.join("queue"));
        cmd.env("LOTAR_TASKS_DIR", &job_tasks).env("LOTAR_WORKSPACE_ROOT", &job_repo);
        cmd
    };

    assert_eq!(Mcp::start(in_job().arg("--tasks-dir").arg(&job_tasks).arg("mcp")).create_and_list("JOBS", "flag"), ["flag"]);
    assert!(job_tasks.join("JOBS/1.yml").exists());

    assert_eq!(Mcp::start(in_job().arg("mcp")).create_and_list("OTHE", "no flag"), ["no flag"]);
    assert!(other_tasks.join("OTHE/1.yml").exists());

    // Outside a job the variable wins, and without it the folder search.
    let mut variable = lotar(&other, &root.join("queue"));
    assert_eq!(Mcp::start(variable.env("LOTAR_TASKS_DIR", &job_tasks).arg("mcp")).create_and_list("JOBS", "variable").len(), 2);
    assert_eq!(Mcp::start(lotar(&other, &root.join("queue")).arg("mcp")).create_and_list("OTHE", "search").len(), 2);
}
