//! DEV-1325: `GET /api/jobs` pages, filters and counts the job history for the
//! Agents page, and names each job's ticket, so the page doesn't download every
//! job ever run and read each ticket on its own. Without `limit` it still lists
//! every job, as the scripts that read it whole expect.

use crate::common;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::agent_log_service::{AgentLogService, JobLogHeader, effective_logs_dir};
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

#[test]
fn the_jobs_route_pages_filters_and_names_the_tickets() {
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let tasks_dir = fixtures.tasks_root.canonicalize().unwrap();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    for title in ["Fix the login page", "Speed up the search"] {
        let add = common::cargo_bin_silent().current_dir(&root).args(["add", title]).output().unwrap();
        assert!(add.status.success(), "{}", String::from_utf8_lossy(&add.stderr));
    }
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());

    let logs_dir = effective_logs_dir(&tasks_dir, None);
    // Six ended jobs, one a minute: TEST-1 gets fix, review, fix; TEST-2 gets fix, review (failed), merge.
    let runs = [
        ("TEST-1", "fix", "completed", "Changed the form"),
        ("TEST-2", "fix", "completed", "Added an index"),
        ("TEST-1", "review", "completed", "Looks right"),
        ("TEST-2", "review", "failed", "The index is unused"),
        ("TEST-1", "fix", "cancelled", "Stopped"),
        ("TEST-2", "merge", "completed", "Merged"),
    ];
    for (minute, (ticket, agent, status, summary)) in runs.iter().enumerate() {
        let id = format!("job-{minute}");
        let at = format!("2026-12-10T10:0{minute}:00Z");
        let header = JobLogHeader {
            job_id: id.clone(),
            ticket_id: (*ticket).to_string(),
            runner: "command".into(),
            created_at: at.clone(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: Some((*agent).to_string()),
            host: None,
        };
        AgentLogService::init_log(&root, logs_dir.as_deref(), header).unwrap();
        AgentLogService::write_status(&root, logs_dir.as_deref(), &id, status, &at, Some(0), Some((*summary).to_string())).unwrap();
    }

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);

    // Without limit: every job, newest first, and none of the page's extras.
    let all = jobs(&api, &[]);
    assert_eq!(ids(&all), ["job-5", "job-4", "job-3", "job-2", "job-1", "job-0"], "{all}");
    for extra in ["status_counts", "next_before", "agents", "tickets"] {
        assert!(all.get(extra).is_none(), "{extra}: {all}");
    }
    assert!(all.get("queue").is_some(), "{all}");

    // Pages of two, with the counts of all matching jobs and the profiles to filter by.
    let first = jobs(&api, &[("limit", "2"), ("tickets", "true")]);
    assert_eq!(ids(&first), ["job-5", "job-4"], "{first}");
    assert_eq!(first["status_counts"], serde_json::json!({"completed": 4, "failed": 1, "cancelled": 1}), "{first}");
    assert_eq!(first["agents"], serde_json::json!(["fix", "merge", "review"]), "{first}");
    assert_eq!(first["tickets"]["TEST-1"]["title"], "Fix the login page", "{first}");
    assert_eq!(first["tickets"]["TEST-2"]["title"], "Speed up the search", "{first}");
    assert!(first["tickets"]["TEST-1"]["status"].is_string(), "{first}");
    let cursor = first["next_before"].as_str().unwrap().to_string();
    let second = jobs(&api, &[("limit", "2"), ("before", &cursor)]);
    assert_eq!(ids(&second), ["job-3", "job-2"], "{second}");
    let cursor = second["next_before"].as_str().unwrap().to_string();
    let last = jobs(&api, &[("limit", "2"), ("before", &cursor)]);
    assert_eq!(ids(&last), ["job-1", "job-0"], "{last}");
    assert!(last.get("next_before").is_none(), "the last page has no next one: {last}");

    // Filters: several statuses, a profile, text in a summary or in the ticket's title.
    let failed = jobs(&api, &[("limit", "10"), ("status", "failed,cancelled")]);
    assert_eq!(ids(&failed), ["job-4", "job-3"], "{failed}");
    let fixes = jobs(&api, &[("limit", "10"), ("agent", "@fix")]);
    assert_eq!(ids(&fixes), ["job-4", "job-1", "job-0"], "{fixes}");
    assert_eq!(fixes["status_counts"], serde_json::json!({"completed": 2, "cancelled": 1}), "counts follow the filters: {fixes}");
    let by_summary = jobs(&api, &[("limit", "10"), ("q", "INDEX")]);
    assert_eq!(ids(&by_summary), ["job-3", "job-1"], "{by_summary}");
    let by_title = jobs(&api, &[("limit", "10"), ("q", "login")]);
    assert_eq!(ids(&by_title), ["job-4", "job-2", "job-0"], "{by_title}");

    // DEV-1327: failed and cancelled jobs first, each group newest first, across pages.
    let failed_first = jobs(&api, &[("limit", "3"), ("order", "failed_first")]);
    assert_eq!(ids(&failed_first), ["job-4", "job-3", "job-5"], "{failed_first}");
    let cursor = failed_first["next_before"].as_str().unwrap().to_string();
    let rest = jobs(&api, &[("limit", "3"), ("order", "failed_first"), ("before", &cursor)]);
    assert_eq!(ids(&rest), ["job-2", "job-1", "job-0"], "{rest}");
    let cut = jobs(&api, &[("limit", "1"), ("order", "failed_first")]);
    let cursor = cut["next_before"].as_str().unwrap().to_string();
    let after_first_failure = jobs(&api, &[("limit", "2"), ("order", "failed_first"), ("before", &cursor)]);
    assert_eq!(ids(&after_first_failure), ["job-3", "job-5"], "{after_first_failure}");

    // A queue-only read and the running jobs: no history.
    let queue_only = jobs(&api, &[("limit", "0")]);
    assert_eq!(ids(&queue_only), Vec::<String>::new(), "{queue_only}");
    assert!(queue_only.get("queue").is_some(), "{queue_only}");
    assert_eq!(ids(&jobs(&api, &[("active", "true")])), Vec::<String>::new());

    for bad in [("limit", "ten"), ("before", "job-3"), ("active", "yes"), ("tickets", "1"), ("order", "oldest")] {
        let (status, body) = get(&api, &[bad]);
        assert_eq!(status, 400, "{bad:?}: {body}");
    }
    let (status, body) = get(&api, &[("order", "failed_first"), ("before", "2026-12-10T10:01:00Z|job-1")]);
    assert_eq!(status, 400, "a newest-first cursor in a failed-first read: {body}");
}
