//! DEV-1360: `GET /api/jobs` traces a ticket across its children's jobs and
//! their T3 Code threads, and filters the history by project, provider, model
//! and time, so the Agents page can keep each filter in its link.

use crate::common;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::agent_log_service::{AgentLogService, JobLogEntry, JobLogHeader, effective_logs_dir};
use serde_json::Value;
use std::collections::HashMap;

fn get(api: &ApiServer, query: &[(&str, &str)]) -> (u16, Value) {
    let query = query.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect();
    let resp = api.handle_request(&HttpRequest { method: "GET".into(), path: "/api/jobs".into(), query, headers: HashMap::new(), body: Vec::new() });
    (resp.status, serde_json::from_slice::<Value>(&resp.body).unwrap())
}

fn jobs(api: &ApiServer, query: &[(&str, &str)]) -> Value {
    let (status, body) = get(api, query);
    assert_eq!(status, 200, "{body}");
    body["data"].clone()
}

fn ids(data: &Value) -> Vec<String> {
    data["jobs"].as_array().unwrap().iter().map(|job| job["id"].as_str().unwrap().to_string()).collect()
}

const LINK: &str = "https://app.t3.codes/threads/env/thread-7";

#[test]
fn the_jobs_route_traces_a_ticket_and_its_children_and_filters_by_project_provider_model_and_time() {
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let tasks_dir = fixtures.tasks_root.canonicalize().unwrap();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    // TEST-1 is the epic, TEST-2 its child, TEST-3 the child's child, TEST-5 the grandchild's child; TEST-4 stands
    // apart.
    let adds = [
        &["add", "Epic"][..],
        &["add", "Child", "--parent", "TEST-1"],
        &["add", "Grandchild", "--parent", "TEST-2"],
        &["add", "Other"],
        &["add", "Great-grandchild", "--parent", "TEST-3"],
    ];
    for args in adds {
        let add = common::cargo_bin_silent().current_dir(&root).args(args).output().unwrap();
        assert!(add.status.success(), "{}", String::from_utf8_lossy(&add.stderr));
    }
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());

    let logs_dir = effective_logs_dir(&tasks_dir, None);
    // One job a day from 2026-12-01: (ticket, runner, model).
    let runs = [("TEST-3", "command", None), ("TEST-1", "t3", Some("claude-opus")), ("TEST-4", "command", Some("gpt-5")), ("TEST-2", "command", Some("gpt-5"))];
    for (day, (ticket, runner, model)) in runs.iter().enumerate() {
        let id = format!("job-{day}");
        let at = format!("2026-12-0{}T10:00:00Z", day + 1);
        let header = JobLogHeader {
            job_id: id.clone(),
            ticket_id: (*ticket).to_string(),
            runner: (*runner).to_string(),
            created_at: at.clone(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: model.map(str::to_string),
            effort: None,
            agent_profile: Some("fix".into()),
            host: None,
        };
        AgentLogService::init_log(&root, logs_dir.as_deref(), header).unwrap();
        if *runner == "t3" {
            let entry = JobLogEntry {
                kind: "agent_job_init".into(),
                at: at.clone(),
                message: Some(format!("t3 session started, thread-7: {LINK}")),
                sequence: Some(1),
                tool: None,
                plan: None,
                transcript: None,
                question: None,
            };
            AgentLogService::append_event(&root, logs_dir.as_deref(), &id, entry).unwrap();
        }
        AgentLogService::write_status(&root, logs_dir.as_deref(), &id, "completed", &at, Some(0), None).unwrap();
    }

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);

    // The trace: the epic's jobs and those of its children and grandchildren, with the T3 Code link.
    let trace = jobs(&api, &[("ticket_id", "TEST-1"), ("children", "true"), ("threads", "true")]);
    assert_eq!(ids(&trace), ["job-3", "job-1", "job-0"], "{trace}");
    assert_eq!(trace["thread_links"], serde_json::json!({"job-1": LINK}), "{trace}");
    // Without children only the ticket's own jobs, and no links unless asked.
    let own = jobs(&api, &[("ticket_id", "TEST-1")]);
    assert_eq!(ids(&own), ["job-1"], "{own}");
    assert!(own.get("thread_links").is_none(), "{own}");
    // A child's trace doesn't climb to its parent.
    let child = jobs(&api, &[("ticket_id", "test-2"), ("children", "true")]);
    assert_eq!(ids(&child), ["job-3", "job-0"], "{child}");

    // A long trace pages oldest first: the next page holds the newer jobs.
    let first = jobs(&api, &[("ticket_id", "TEST-1"), ("children", "true"), ("order", "oldest_first"), ("limit", "2")]);
    assert_eq!(ids(&first), ["job-0", "job-1"], "{first}");
    let before = first["next_before"].as_str().unwrap().to_string();
    let rest = jobs(&api, &[("ticket_id", "TEST-1"), ("children", "true"), ("order", "oldest_first"), ("limit", "2"), ("before", &before)]);
    assert_eq!(ids(&rest), ["job-3"], "{rest}");
    assert!(rest["next_before"].is_null(), "{rest}");

    // Filters, with the projects, providers and models to pick from.
    let page = jobs(&api, &[("limit", "10")]);
    assert_eq!(page["projects"], serde_json::json!(["TEST"]), "{page}");
    assert_eq!(page["providers"], serde_json::json!(["command", "t3"]), "{page}");
    assert_eq!(page["models"], serde_json::json!(["claude-opus", "gpt-5"]), "{page}");
    assert_eq!(ids(&jobs(&api, &[("limit", "10"), ("provider", "T3")])), ["job-1"]);
    assert_eq!(ids(&jobs(&api, &[("limit", "10"), ("model", "gpt-5")])), ["job-3", "job-2"]);
    assert_eq!(ids(&jobs(&api, &[("limit", "10"), ("project", "test")])), ["job-3", "job-2", "job-1", "job-0"]);
    assert!(ids(&jobs(&api, &[("limit", "10"), ("project", "OTHER")])).is_empty());
    let recent = jobs(&api, &[("limit", "10"), ("since", "2026-12-03T00:00:00Z")]);
    assert_eq!(ids(&recent), ["job-3", "job-2"], "{recent}");
    assert_eq!(recent["status_counts"], serde_json::json!({"completed": 2}), "counts follow the time range: {recent}");

    // A ticket whose file doesn't load is an error, not an empty trace.
    std::fs::write(fixtures.tasks_root.join("TEST/4.yml"), "title: [unclosed\n").unwrap();
    let (status, body) = get(&api, &[("ticket_id", "TEST-4"), ("children", "true")]);
    assert_eq!(status, 500, "{body}");
    assert!(body["error"]["message"].as_str().is_some_and(|message| message.contains("TEST-4")), "{body}");

    // A listed grandchild that doesn't load fails its ancestors' traces too, instead of leaving its jobs out, also
    // while its readable child TEST-5 still names it as the parent.
    std::fs::write(fixtures.tasks_root.join("TEST/3.yml"), "title: [unclosed\n").unwrap();
    for ticket in ["TEST-1", "TEST-3"] {
        let (status, body) = get(&api, &[("ticket_id", ticket), ("children", "true")]);
        assert_eq!(status, 500, "{ticket}: {body}");
        assert!(body["error"]["message"].as_str().is_some_and(|message| message.contains("TEST-3")), "{ticket}: {body}");
    }

    let (status, body) = get(&api, &[("since", "last week")]);
    assert_eq!(status, 400, "{body}");
    let (status, body) = get(&api, &[("children", "maybe")]);
    assert_eq!(status, 400, "{body}");
}

#[test]
fn a_trace_walks_every_descendant_of_a_large_epic() {
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let tasks_dir = fixtures.tasks_root.canonicalize().unwrap();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    // TEST-1 has 500 children, TEST-2 to TEST-501; TEST-502 is the last child's child, the only one with a job.
    let project = fixtures.tasks_root.join("TEST");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("1.yml"), "title: Epic\nstatus: Todo\n").unwrap();
    for number in 2..=502 {
        let parent = if number == 502 { 501 } else { 1 };
        std::fs::write(project.join(format!("{number}.yml")), format!("title: T{number}\nstatus: Todo\nrelationships:\n  parent: TEST-{parent}\n")).unwrap();
    }
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());
    let logs_dir = effective_logs_dir(&tasks_dir, None);
    let at = "2026-12-01T10:00:00Z";
    let header = JobLogHeader {
        job_id: "job-deep".into(),
        ticket_id: "TEST-502".into(),
        runner: "command".into(),
        created_at: at.into(),
        queued_at: None,
        worktree_path: None,
        worktree_branch: None,
        model: None,
        effort: None,
        agent_profile: Some("fix".into()),
        host: None,
    };
    AgentLogService::init_log(&root, logs_dir.as_deref(), header).unwrap();
    AgentLogService::write_status(&root, logs_dir.as_deref(), "job-deep", "completed", at, Some(0), None).unwrap();

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let trace = jobs(&api, &[("ticket_id", "TEST-1"), ("children", "true")]);
    assert_eq!(ids(&trace), ["job-deep"], "{trace}");
}
