//! DEV-1729: `lotar agent list-jobs --ticket` lists the jobs of a ticket of
//! another registered repo, found as `lotar show` finds it.

use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::services::agent_active_jobs;
use lotar::services::agent_queue_service::{canonical_tasks_dir, queue_dir, queue_hash};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const ENDED: &str = "job-20260101T000001.000Z-1";
const RUNNING: &str = "job-20260101T000002.000Z-2";
const DIED: &str = "job-20260101T000003.000Z-3";

/// `app` (APP-1) registers `other` (OTH-1, OTH-2), `one` and `two` (both
/// with a project DUP), a missing folder and one that is a file.
struct Repos {
    sandbox: TempDir,
    _env: EnvVarGuard,
}

impl Repos {
    fn new() -> Self {
        let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let env = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", sandbox.path().join("queue").to_str().unwrap());
        let repos = Self { sandbox, _env: env };
        std::fs::create_dir_all(queue_dir()).unwrap();
        std::fs::write(repos.sandbox.path().join("file"), "").unwrap();
        let registry = "repos:\n  other: ../other\n  one: ../one\n  two: ../two\n  gone: ../missing\n  file: ../file\n";
        for (repo, project, more) in [("app", "APP", registry), ("other", "OTH", ""), ("one", "DUP", ""), ("two", "DUP", "")] {
            let tasks = repos.tasks(repo);
            std::fs::create_dir_all(&tasks).unwrap();
            std::fs::write(tasks.join("config.yml"), format!("default:\n  project: {project}\nagent:\n  logs_dir: job-logs\n{more}")).unwrap();
            repos.lotar(repo).succeeds(&["add", &format!("First of {repo}")]);
        }
        repos.lotar("other").succeeds(&["add", "Second of other"]);
        repos
    }

    fn queue(&self) -> PathBuf {
        self.sandbox.path().join("queue")
    }

    fn tasks(&self, repo: &str) -> PathBuf {
        self.sandbox.path().join(repo).join(".tasks")
    }

    fn lotar(&self, repo: &str) -> assert_cmd::Command {
        let mut cmd = lotar_in(self.sandbox.path().join(repo));
        cmd.env("LOTAR_AGENT_QUEUE_DIR", self.queue()).env_remove("LOTAR_TASKS_DIR").arg("--tasks-dir").arg(self.tasks(repo));
        cmd
    }

    /// The log of job `id` in `repo`, with `end` as its recorded end.
    fn log(&self, repo: &str, id: &str, ticket: &str, end: Option<&str>) {
        let logs = self.sandbox.path().join(repo).join("job-logs");
        std::fs::create_dir_all(&logs).unwrap();
        let mut text = json!({"type": "header", "job_id": id, "ticket_id": ticket, "runner": "command", "created_at": "2026-01-01T00:00:00Z"}).to_string();
        if let Some(end) = end {
            text = format!("{text}\n{}", json!({"type": "status", "status": end, "at": "2026-01-01T00:01:00Z"}));
        }
        std::fs::write(logs.join(format!("{id}.jsonl")), text + "\n").unwrap();
    }

    /// A paused queue of `repo`; `message` says why.
    fn pause(&self, repo: &str, message: &str) {
        let state = json!({
            "version": 1, "tasks_dir": self.tasks(repo), "updated_at": "2026-01-01T00:00:00Z", "pending": [],
            "pauses": [{"reason": "signing", "message": message, "since": "2026-01-01T00:00:00Z", "next_try_at": "2099-01-01T00:00:00Z"}],
        });
        std::fs::write(self.queue_file("queue", repo), state.to_string()).unwrap();
    }

    /// The disk hold of `repo`, read just now.
    fn hold_disk(&self, repo: &str, reason: &str) {
        let now = jiff::Timestamp::now().to_string();
        std::fs::write(self.queue_file("disk-gate", repo), json!({"checked_at": now, "held_since": now, "reason": reason}).to_string()).unwrap();
    }

    fn queue_file(&self, kind: &str, repo: &str) -> PathBuf {
        queue_dir().join(format!("{kind}-{}.json", queue_hash(&canonical_tasks_dir(&self.tasks(repo)))))
    }

    fn json(&self, repo: &str, args: &[&str]) -> Value {
        self.lotar(repo).json_ok(&[&["--format", "json", "agent", "list-jobs"], args].concat())
    }

    fn text(&self, repo: &str, args: &[&str]) -> (bool, String) {
        self.lotar(repo).text(&[&["agent", "list-jobs"], args].concat())
    }
}

fn ids(list: &Value) -> Vec<&str> {
    list["jobs"].as_array().unwrap().iter().map(|job| job["id"].as_str().unwrap()).collect()
}

fn files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for path in std::fs::read_dir(root).unwrap().flatten().map(|entry| entry.path()) {
        if path.is_dir() { found.extend(files(&path)) } else { found.push(path) }
    }
    found.sort();
    found
}

#[test]
fn lists_the_jobs_of_a_ticket_in_another_repo_and_says_where_they_are() {
    let repos = Repos::new();
    repos.log("other", ENDED, "OTH-1", Some("completed"));
    repos.log("other", RUNNING, "OTH-1", None);
    repos.log("other", DIED, "OTH-1", None);
    // This test process holds the job; the commands that list it are others.
    let job = json!({
        "job_id": RUNNING, "ticket_id": "OTH-1", "runner": "command", "owner_pid": std::process::id(), "child_pid": 0, "started_at": "2026-01-01T00:00:00Z",
    });
    agent_active_jobs::register(&repos.tasks("other"), &serde_json::from_value(job).unwrap());
    let before = files(repos.sandbox.path());

    for id in ["OTH-1", "other:OTH-1"] {
        let out = repos.lotar("app").stdout_ok(&["agent", "list-jobs", "--ticket", id]);
        let (first, rest) = out.split_once('\n').unwrap();
        assert!(first.starts_with("From repo other: ") && first.ends_with("other/.tasks"), "{id}: {out}");
        assert_eq!(
            rest,
            format!(
                "job_id\tticket\tstatus\trunner\n{DIED}\tOTH-1\tunknown\tcommand\n{RUNNING}\tOTH-1\trunning\tcommand\n{ENDED}\tOTH-1\tcompleted\tcommand\n"
            ),
            "{id}"
        );
        assert_eq!(repos.json("app", &["--ticket", id]), repos.json("other", &["--ticket", "OTH-1"]), "{id}");
    }
    // The timeline reads the same logs.
    assert!(repos.lotar("app").stdout_ok(&["task", "timeline", "OTH-1"]).contains(ENDED));
    // A ticket there without jobs says so, and where it looked.
    let (ok, text) = repos.text("app", &["--ticket", "OTH-2"]);
    assert!(ok && text.contains("From repo other: ") && text.contains("No job logs found for OTH-2."), "{text}");

    // Without a ticket only this repo's jobs are listed.
    assert!(ids(&repos.json("app", &[])).is_empty());
    assert_eq!(files(repos.sandbox.path()), before, "nothing is written");
}

#[test]
fn the_queue_notices_are_those_of_the_repo_the_jobs_come_from() {
    let repos = Repos::new();
    repos.log("other", ENDED, "OTH-1", Some("completed"));
    for repo in ["app", "other"] {
        let config = repos.tasks(repo).join("config.yml");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, text.replace("agent:\n", "agent:\n  worktree:\n    enabled: true\n  disk_gate:\n    min_free_gb: 1\n")).unwrap();
        repos.pause(repo, &format!("signer of {repo}"));
        repos.hold_disk(repo, &format!("disk of {repo}"));
    }

    for (args, repo, foreign) in [(&["--ticket", "OTH-1"][..], "other", "app"), (&["--ticket", "APP-1"], "app", "other"), (&[], "app", "other")] {
        let list = repos.json("app", args);
        assert_eq!(list["pauses"].as_array().unwrap().len(), 1, "{args:?}: {list}");
        assert_eq!(list["pauses"][0]["message"], format!("signer of {repo}"), "{args:?}: {list}");
        assert_eq!(list["disk_hold"]["reason"], format!("disk of {repo}"), "{args:?}: {list}");

        let (ok, text) = repos.text("app", args);
        assert!(ok && text.contains(&format!("signer of {repo}")) && text.contains(&format!("disk of {repo}")), "{args:?}: {text}");
        assert!(!text.contains(&format!("signer of {foreign}")) && !text.contains(&format!("disk of {foreign}")), "{args:?}: {text}");
    }
}

#[test]
fn a_project_of_this_folder_is_never_looked_up_elsewhere() {
    let repos = Repos::new();
    std::fs::create_dir_all(repos.tasks("other").join("APP")).unwrap();
    repos.lotar("other").succeeds(&["--project", "APP", "add", "Foreign"]);
    repos.log("other", ENDED, "APP-1", Some("completed"));
    repos.log("app", RUNNING, "APP-9", Some("completed"));

    assert!(ids(&repos.json("app", &["--ticket", "APP-1"])).is_empty());
    for id in ["APP-1", "1"] {
        let (ok, text) = repos.text("app", &["--ticket", id]);
        assert!(ok && text.contains("No job logs found for APP-1.") && !text.contains("repo"), "{id}: {text}");
    }
    assert_eq!(ids(&repos.json("app", &["--ticket", "other:APP-1"])), [ENDED]);
}

#[test]
fn a_project_in_several_repos_is_an_error_and_one_in_none_has_no_jobs() {
    let repos = Repos::new();
    repos.log("app", RUNNING, "APP-1", Some("completed"));
    repos.log("one", ENDED, "DUP-1", Some("completed"));

    let (ok, text) = repos.text("app", &["--ticket", "DUP-1"]);
    assert!(!ok && text.contains("one, two") && text.contains("one:DUP-1"), "{text}");
    assert_eq!(ids(&repos.json("app", &["--ticket", "one:DUP-1"])), [ENDED]);

    let (ok, text) = repos.text("app", &["--ticket", "NONE-1"]);
    assert!(ok && text.contains("No job logs found for NONE-1.") && !text.contains("repo"), "{text}");

    for (id, reason) in [("nope:OTH-1", "not registered"), ("gone:OTH-1", "no tasks folder"), ("file:OTH-1", "no tasks folder")] {
        let (ok, text) = repos.text("app", &["--ticket", id]);
        assert!(!ok && text.contains(reason), "{id}: {text}");
    }
}
