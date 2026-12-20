//! DEV-1478: runaway agent work. Job starts that make a profile loop or a
//! ticket run many jobs fire `agent_anomaly` once per subject and window, and
//! `GET /api/status` lists both in `odd`. The thresholds and their defaults:
//! the unit tests in `agent_anomaly`.
#![cfg(unix)]

use crate::common;
use crate::common::env_mutex::EnvVarGuard;
use common::TestFixtures;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::api_types::{AgentJobCreateRequest, TaskCreate};
use lotar::services::agent_job_service::AgentJobService;
use lotar::services::task_service::TaskService;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn wait_idle() {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let stats = AgentJobService::queue_stats();
        if stats.running == 0 && stats.queued == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "the job never ended");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn job_starts_fire_agent_anomaly_once_per_window_and_the_status_lists_both_kinds() {
    let fixtures = TestFixtures::new();
    let queue_dir = fixtures.get_temp_path().join("queue");
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &queue_dir.to_string_lossy());
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &fixtures.tasks_root.to_string_lossy());
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        "default:\n  project: RUN\nissue:\n  states: [Todo, Done]\nagent:\n  anomaly:\n    loop_runs: 3\n    loop_factor: 1\n    ticket_jobs: 2\nagents:\n  fix:\n    runner: command\n    command: 'true'\n",
    );
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Runaway\n      on:\n        agent_anomaly:\n          comment: 'Runaway: ${{anomaly.kind}} ${{anomaly.subject}} ${{anomaly.count}}'\n",
    )
    .unwrap();
    let ticket = TaskService::create(&mut fixtures.create_storage(), TaskCreate { title: "Loops".into(), project: Some("RUN".into()), ..Default::default() })
        .unwrap()
        .id;

    for _ in 0..4 {
        let request = AgentJobCreateRequest { ticket_id: ticket.clone(), prompt: "go".into(), agent: Some("fix".into()), ..Default::default() };
        AgentJobService::start_job_with_tasks_dir(request, &fixtures.tasks_root).unwrap();
        wait_idle();
    }

    let task = TaskService::get(&fixtures.create_storage(), &ticket, None).unwrap();
    let runaway: Vec<&str> = task.comments.iter().map(|comment| comment.text.as_str()).filter(|text| text.starts_with("Runaway:")).collect();
    // The 2nd job makes the ticket run away, the 3rd the profile loop; the 4th
    // finds both sent within their windows.
    assert_eq!(runaway, [format!("Runaway: ticket_jobs {ticket} 2"), "Runaway: profile_loop fix 3".to_string()], "{:?}", task.comments);

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let headers = HashMap::from([("host".to_string(), "127.0.0.1:4242".to_string())]);
    let resp = api.handle_request(&HttpRequest { method: "GET".into(), path: "/api/status".into(), query: HashMap::new(), headers, body: Vec::new() });
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    let feed = serde_json::from_slice::<Value>(&resp.body).unwrap()["data"].clone();
    common::openapi_semantics::SpecValidator::load_published().validate_component("StatusFeed", &feed).unwrap();
    let odd = feed["odd"].as_array().unwrap();
    let summary: Vec<(&str, u64, &str)> =
        odd.iter().map(|odd| (odd["kind"].as_str().unwrap(), odd["count"].as_u64().unwrap(), odd["url"].as_str().unwrap())).collect();
    let ticket_url = format!("http://127.0.0.1:4242/agents?ticket={ticket}");
    assert_eq!(summary, [("profile_loop", 4, "http://127.0.0.1:4242/agents?agent=fix"), ("ticket_jobs", 4, ticket_url.as_str())], "{feed}");
    assert_eq!(odd[0]["text"], "fix: 4 runs in the last hour, usually 0.0");
}
