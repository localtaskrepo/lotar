//! DEV-2542: a job `lotar serve` has no free slot for waits in the queue
//! file, so priority and a rule's `queue` order it like any other job.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::env_mutex::EnvVarGuard;
use lotar::api_types::{AgentJobCreateRequest, TaskCreate, TaskUpdate};
use lotar::services::agent_job_service::{AgentJobService, AgentOrchestratorMode};
use lotar::services::agent_queue_service::AgentQueueService;
use lotar::services::automation_service::AutomationService;
use lotar::services::task_service::TaskService;
use lotar::workspace::TasksDirectoryResolver;
use std::time::{Duration, Instant};

/// A server whose job limit of 0 leaves no slot until [`Server::open`].
struct Server {
    fixtures: TestFixtures,
    _env: [EnvVarGuard; 2],
}

impl Server {
    fn new() -> Self {
        let fixtures = TestFixtures::new();
        let queue = fixtures.get_temp_path().join("queue");
        let env = [EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", queue.to_str().unwrap()), EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1")];
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        let server = Self { fixtures, _env: env };
        server.limit(0);
        AutomationService::set(
            &server.fixtures.tasks_root,
            None,
            "automation:\n  rules:\n    - name: Commented first\n      on:\n        commented:\n          queue: machine\n",
        )
        .unwrap();
        server
    }

    fn limit(&self, jobs: usize) {
        let [ran, hold] = ["RAN", "HOLD"].map(|name| self.fixtures.get_temp_path().join(name));
        std::fs::write(
            self.fixtures.tasks_root.join("config.yml"),
            format!(
                "default:\n  project: TEST\nissue:\n  priorities: [Low, Medium, High]\nagent:\n  memory_gate:\n    enabled: false\n  worktree:\n    max_parallel_jobs: {jobs}\nagents:\n  fix:\n    runner: command\n    command: sh\n    args: ['-c', 'echo $LOTAR_TICKET_ID >> \"{}\"; while [ -e \"{}\" ]; do sleep 0.1; done']\n",
                ran.display(),
                hold.display()
            ),
        )
        .unwrap();
    }

    fn ticket(&self, priority: &str) -> String {
        let create = TaskCreate { title: priority.to_string(), project: Some("TEST".to_string()), priority: Some(priority.into()), ..Default::default() };
        TaskService::create(&mut self.fixtures.create_storage(), create).unwrap().id
    }

    fn assign(&self, id: &str) {
        let patch = TaskUpdate { assignee: Some("@fix".to_string()), ..Default::default() };
        TaskService::update(&mut self.fixtures.create_storage(), id, patch).unwrap();
    }

    fn comment(&self, id: &str) {
        TaskService::add_comment(&mut self.fixtures.create_storage(), id, "go on").unwrap();
    }

    /// `POST /api/jobs`.
    fn post(&self, id: &str) -> lotar::errors::LoTaRResult<lotar::api_types::AgentJob> {
        let req = AgentJobCreateRequest { ticket_id: id.to_string(), prompt: "go".to_string(), agent: Some("fix".to_string()), ..Default::default() };
        let resolver = TasksDirectoryResolver::resolve(self.fixtures.tasks_root.to_str(), None).unwrap();
        AgentJobService::start_api_job(req, &resolver)
    }

    /// Each waiting ticket and whether it goes first on the machine.
    fn order(&self) -> Vec<(String, bool)> {
        AgentQueueService::list_pending(&self.fixtures.tasks_root).unwrap().into_iter().map(|entry| (entry.ticket_id, entry.machine)).collect()
    }

    /// Frees one slot and runs the queue: the tickets in the order they started.
    fn open(&self) -> Vec<String> {
        self.limit(1);
        AgentQueueService::run_worker(&self.fixtures.tasks_root).unwrap();
        std::fs::read_to_string(self.fixtures.get_temp_path().join("RAN")).unwrap().lines().map(str::to_string).collect()
    }
}

#[test]
fn assigned_jobs_start_by_priority_and_queue_machine_goes_first() {
    let server = Server::new();
    let [low, medium, asked] = ["Low", "Medium", "Low"].map(|priority| server.ticket(priority));
    for id in [&low, &medium, &asked] {
        server.assign(id);
    }
    assert_eq!(server.order(), [(medium.clone(), false), (low.clone(), false), (asked.clone(), false)]);

    server.comment(&asked);
    assert_eq!(server.order(), [(asked.clone(), true), (medium.clone(), false), (low.clone(), false)]);
    assert_eq!(server.open(), [asked, medium, low]);
}

#[test]
fn jobs_of_the_api_keep_their_id_and_start_by_priority() {
    let server = Server::new();
    let [low, medium] = ["Low", "Medium"].map(|priority| server.ticket(priority));
    let jobs = [&low, &medium].map(|id| server.post(id).unwrap());
    for job in &jobs {
        assert_eq!(job.status, "queued");
        assert!(job.last_message.as_deref().is_some_and(|why| why.contains("waiting for a free slot")), "{job:?}");
    }
    assert_eq!(server.order(), [(medium.clone(), false), (low.clone(), false)]);
    let listed = AgentJobService::queued_jobs_in(&server.fixtures.tasks_root);
    assert!(jobs.iter().all(|job| listed.iter().any(|item| item.id == job.id && item.status == "queued")), "{listed:?}");
    assert!(server.post(&low).is_err(), "the ticket's job waits already");
    assert_eq!(server.open(), [medium, low]);
}

/// A slot that frees just before a second event doesn't start a second job
/// beside the waiting one.
#[test]
fn a_ticket_whose_job_waits_gets_no_second_one() {
    let server = Server::new();
    let id = server.ticket("Medium");
    server.assign(&id);
    server.limit(1);
    AutomationService::set(
        &server.fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Tell\n      on:\n        commented:\n          tell_agent: { agent: fix, message: '${{comment.text}}' }\n",
    )
    .unwrap();
    server.comment(&id);
    let events = lotar::services::ticket_event_log::load(&server.fixtures.tasks_root, &id);
    assert!(events.iter().any(|event| event.text.contains("already has a job in the queue")), "{events:?}");
    assert_eq!(server.open(), [id]);
}

/// "Stop all" reaches the jobs that wait in the queue file and the one a queue worker runs.
#[test]
fn cancel_all_stops_waiting_jobs_and_the_workers_running_one() {
    let server = Server::new();
    let [running, assigned, posted] = ["High", "Medium", "Low"].map(|priority| server.ticket(priority));
    let hold = server.fixtures.get_temp_path().join("HOLD");
    std::fs::write(&hold, "").unwrap();
    server.assign(&running);
    server.assign(&assigned);
    let posted = server.post(&posted).unwrap();
    server.limit(1);
    let tasks_root = &server.fixtures.tasks_root;
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_root.to_str().unwrap());
    let root = server.fixtures.get_temp_path();
    let mut worker = common::cli::queue_lotar(root, root.join("queue"))
        .env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER")
        .env("LOTAR_TRUST_ALL", "1")
        .args(["agent", "worker"])
        .spawn()
        .unwrap();
    let started = Instant::now();
    while server.order().len() != 2 || !server.fixtures.get_temp_path().join("RAN").exists() {
        assert!(started.elapsed() < Duration::from_secs(30), "the worker starts one job: {:?}", server.order());
        std::thread::sleep(Duration::from_millis(50));
    }

    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".into(),
        path: "/api/jobs/cancel-all".into(),
        query: Default::default(),
        headers: Default::default(),
        body: b"{}".to_vec(),
    });
    let waiting = server.order();
    std::fs::remove_file(&hold).unwrap();
    worker.wait().unwrap();

    let answer: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!((response.status, &answer["data"]["cancelled"]), (200, &3.into()), "{answer}");
    assert_eq!(waiting, [], "{answer}");
    let jobs = answer["data"]["jobs"].as_array().unwrap();
    assert!(jobs.iter().all(|job| job["status"] == "cancelled"), "{answer}");
    assert!(jobs.iter().any(|job| job["id"] == posted.id.as_str()), "{answer}");
    assert_eq!(std::fs::read_to_string(server.fixtures.get_temp_path().join("RAN")).unwrap().trim(), running, "no other job starts");
}
