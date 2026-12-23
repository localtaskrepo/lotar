//! DEV-1690: `lotar agent list-jobs` shows a job another live process runs as `running`, and one whose process is
//! gone without a recorded end as `unknown`.

use crate::common::TestFixtures;
use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::services::agent_active_jobs::{self, ActiveJob};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const RUNNING: &str = "job-20260101T000001.000Z-1";
const OTHER: &str = "job-20260101T000002.000Z-2";

struct Jobs {
    fixtures: TestFixtures,
    queue: PathBuf,
    _env: EnvVarGuard,
}

impl Jobs {
    fn new() -> Self {
        let fixtures = TestFixtures::new();
        fixtures.create_config_in_dir(&fixtures.tasks_root, "default:\n  project: ALPH\nagent:\n  logs_dir: job-logs\n");
        let queue = fixtures.get_temp_path().join("queue");
        let env = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", queue.to_str().unwrap());
        Self { fixtures, queue, _env: env }
    }

    fn root(&self) -> &Path {
        self.fixtures.get_temp_path()
    }

    /// The job's log, with `end` as its recorded end.
    fn log(&self, id: &str, ticket: &str, end: Option<&str>) {
        let logs = self.root().join("job-logs");
        std::fs::create_dir_all(&logs).unwrap();
        let mut text = json!({"type": "header", "job_id": id, "ticket_id": ticket, "runner": "command", "created_at": "2026-01-01T00:00:00Z"}).to_string();
        if let Some(end) = end {
            text = format!("{text}\n{}", json!({"type": "status", "status": end, "at": "2026-01-01T00:01:00Z"}));
        }
        std::fs::write(logs.join(format!("{id}.jsonl")), text + "\n").unwrap();
    }

    /// The registry record of a job that process `owner` runs.
    fn record(&self, id: &str, ticket: &str, owner: u32) {
        let job: ActiveJob = serde_json::from_value(json!({
            "job_id": id, "ticket_id": ticket, "runner": "command", "owner_pid": owner, "child_pid": 0, "started_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap();
        agent_active_jobs::register(&self.fixtures.tasks_root, &job);
    }

    fn list(&self, args: &[&str]) -> String {
        let out = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(self.root())
            .env("LOTAR_AGENT_QUEUE_DIR", &self.queue)
            .args(["agent", "list-jobs"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    /// The status of job `id` on `ticket` in the table and in JSON, each with and without `--ticket`.
    fn assert_status(&self, id: &str, ticket: &str, status: &str) {
        for filter in [&[][..], &["--ticket", ticket]] {
            let table = self.list(filter);
            assert!(table.lines().any(|line| line == format!("{id}\t{ticket}\t{status}\tcommand")), "{filter:?}, expected {status}: {table}");
            let json: Value = serde_json::from_str(&self.list(&[filter, &["--format", "json"]].concat())).unwrap();
            let job = json["jobs"].as_array().unwrap().iter().find(|job| job["id"] == id).unwrap();
            assert_eq!(job["status"], status, "{filter:?}: {json}");
        }
    }
}

fn exited_pid() -> u32 {
    let mut child = std::process::Command::new("git").arg("--version").stdout(std::process::Stdio::null()).spawn().unwrap();
    child.wait().unwrap();
    child.id()
}

#[test]
fn a_job_another_live_process_runs_is_running() {
    let jobs = Jobs::new();
    for title in ["one", "two"] {
        lotar_in(jobs.root()).stdout_ok(&["add", title, "-p", "ALPH"]);
    }
    // This test process holds the job; the CLI that lists it is another one.
    jobs.log(RUNNING, "ALPH-1", None);
    jobs.record(RUNNING, "ALPH-1", std::process::id());
    // Its end is logged, its record not yet removed: the end wins.
    jobs.log(OTHER, "ALPH-2", Some("completed"));
    jobs.record(OTHER, "ALPH-2", std::process::id());

    jobs.assert_status(RUNNING, "ALPH-1", "running");
    jobs.assert_status(OTHER, "ALPH-2", "completed");
}

#[test]
fn a_job_whose_process_died_without_an_end_is_unknown() {
    let jobs = Jobs::new();
    for title in ["one", "two"] {
        lotar_in(jobs.root()).stdout_ok(&["add", title, "-p", "ALPH"]);
    }
    // One left its registry record behind, one has none.
    jobs.log(RUNNING, "ALPH-1", None);
    jobs.record(RUNNING, "ALPH-1", exited_pid());
    jobs.log(OTHER, "ALPH-2", None);

    jobs.assert_status(RUNNING, "ALPH-1", "unknown");
    jobs.assert_status(OTHER, "ALPH-2", "unknown");
}
