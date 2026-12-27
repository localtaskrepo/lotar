//! DEV-230: one task query for every interface.
//!
//! The same filter must select the same tasks in the same order from the CLI
//! (`lotar list`), REST (`/api/tasks/list` and `/api/tasks/export`) and MCP
//! (`task_list`), including the filters that used to exist on only one side.
use jiff::SignedDuration;
use jiff::Timestamp;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::routes;
use lotar::utils::time;
use lotar::utils::time::Rfc3339;
use serde_json::{Value, json};
use std::collections::HashMap;

use crate::common;
use crate::common::env_mutex::EnvVarGuard;

struct Fixture {
    _tmp: tempfile::TempDir,
    tasks_dir: std::path::PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("QP")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: QP\nissue:\n  priorities: [Low, Medium, High, Critical]\n  custom_fields: ['*']\n")
            .unwrap();
        Self { _tmp: tmp, tasks_dir }
    }

    fn task(&self, num: u32, title: &str, priority: &str, extra: &str) {
        let modified = (Timestamp::now() - time::days(30) + SignedDuration::from_mins(i64::from(num))).to_rfc3339();
        let yaml = format!("title: {title}\nstatus: Todo\npriority: {priority}\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: {modified}\n{extra}");
        std::fs::write(self.tasks_dir.join("QP").join(format!("{num}.yml")), yaml).unwrap();
    }
}

fn date(days_from_today: i64) -> String {
    (time::local_today() + time::days(days_from_today)).strftime("%Y-%m-%d").to_string()
}

/// Tasks covering every filter below; QP-n has modified time order n.
fn seed(fx: &Fixture) {
    let recent = time::now_rfc3339();
    fx.task(1, "Tagged estimate", "Medium", "tags: [ui]\neffort: 4h\nassignee: alice\n");
    fx.task(2, "Untagged big", "Medium", &format!("effort: 2d\ndue_date: {}\nassignee: bob\n", date(2)));
    fx.task(3, "Overdue screenshot", "Medium", &format!("tags: [bug]\ndue_date: {}\nreferences:\n- attachment: shot.png\n", date(-3)));
    fx.task(4, "Linked later", "High", &format!("due_date: {}\nreferences:\n- link: https://example.com\ncustom_fields:\n  area: billing\n", date(20)));
    fx.task(5, "Points task", "Critical", &format!("effort: 3pt\ntags: [ui, api]\ndue_date: {}\n", date(0)));
    // Recently modified (overrides the generated timestamp).
    std::fs::write(
        fx.tasks_dir.join("QP").join("6.yml"),
        format!(
            "title: Fresh\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: {recent}\nassignee: alice\ncustom_fields:\n  area: billing\n"
        ),
    )
    .unwrap();
    let sprints = fx.tasks_dir.join("@sprints");
    std::fs::create_dir_all(&sprints).unwrap();
    std::fs::write(sprints.join("1.yml"), "tasks:\n  - QP-1\n  - QP-4\n").unwrap();
    std::fs::write(sprints.join("2.yml"), "tasks:\n  - QP-5\n").unwrap();
}

fn api() -> ApiServer {
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    api
}

fn request(path: &str, query: &[(&str, &str)]) -> HttpRequest {
    HttpRequest {
        method: "GET".to_string(),
        path: path.to_string(),
        query: query.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect::<HashMap<_, _>>(),
        headers: HashMap::new(),
        body: Vec::new(),
    }
}

fn rest_ids(api: &ApiServer, query: &[(&str, &str)]) -> Result<Vec<String>, String> {
    let mut query = query.to_vec();
    query.push(("limit", "1000"));
    let resp = api.handle_request(&request("/api/tasks/list", &query));
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    if resp.status != 200 {
        return Err(body["error"]["message"].as_str().unwrap_or("").to_string());
    }
    Ok(body["data"]["tasks"].as_array().map(|tasks| tasks.iter().map(|t| t["id"].as_str().unwrap().to_string()).collect()).unwrap_or_default())
}

fn export_ids(api: &ApiServer, query: &[(&str, &str)]) -> Vec<String> {
    let resp = api.handle_request(&request("/api/tasks/export", query));
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    String::from_utf8(resp.body).unwrap().lines().skip(1).map(|line| line.split(',').next().unwrap().to_string()).collect()
}

fn mcp_ids(params: Value) -> Result<Vec<String>, String> {
    let mut params = params;
    params["limit"] = json!(200);
    let line = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 230,
        "method": "task/list",
        "params": params,
    }))
    .unwrap();
    let resp: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
    if let Some(error) = resp.get("error") {
        return Err(error.to_string());
    }
    let payload: Value = serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    Ok(payload["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect())
}

fn cli_ids(tasks_dir: &std::path::Path, args: &[&str]) -> Result<Vec<String>, String> {
    let mut cmd = common::cargo_bin_silent();
    cmd.env("LOTAR_TASKS_DIR", tasks_dir);
    cmd.current_dir(tasks_dir.parent().unwrap());
    cmd.args(["--format", "json", "list", "--page-size", "200"]);
    cmd.args(args);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string());
    }
    let payload: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    Ok(payload["tasks"].as_array().map(|tasks| tasks.iter().map(|t| t["id"].as_str().unwrap().to_string()).collect()).unwrap_or_default())
}

fn ids(nums: &[u32]) -> Vec<String> {
    nums.iter().map(|n| format!("QP-{n}")).collect()
}

struct Case<'a> {
    name: &'a str,
    cli: &'a [&'a str],
    rest: &'a [(&'a str, &'a str)],
    mcp: Value,
    expected: &'a [u32],
}

#[test]
fn every_interface_runs_the_same_query() {
    let fx = Fixture::new();
    seed(&fx);
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", fx.tasks_dir.to_string_lossy().as_ref());
    let api = api();

    // Default order is newest change first: QP-6, then 5..1.
    let cases = [
        Case { name: "has tag", cli: &["--has", "tag"], rest: &[("has", "tag")], mcp: json!({"has": ["tag"]}), expected: &[5, 3, 1] },
        Case { name: "has image and link kinds", cli: &["with:image"], rest: &[("has", "image")], mcp: json!({"has": "image"}), expected: &[3] },
        Case { name: "needs effort", cli: &["needs:effort"], rest: &[("needs", "effort")], mcp: json!({"needs": "effort"}), expected: &[6, 4, 3] },
        Case {
            name: "effort window",
            cli: &["--effort-min", "2h", "--effort-max", "1d"],
            rest: &[("effort_min", "2h"), ("effort_max", "1d")],
            mcp: json!({"effort_min": "2h", "effort_max": "1d"}),
            expected: &[1],
        },
        Case { name: "due within three days", cli: &["due_within:3"], rest: &[("due_within", "3")], mcp: json!({"due_within": 3}), expected: &[5, 2] },
        Case { name: "overdue", cli: &["due:overdue"], rest: &[("due", "overdue")], mcp: json!({"due": "overdue"}), expected: &[3] },
        Case { name: "due later bucket", cli: &["--due", "later"], rest: &[("due", "later")], mcp: json!({"due": "later"}), expected: &[4] },
        Case { name: "recent", cli: &["recent:7d"], rest: &[("recent", "7d")], mcp: json!({"recent": "7d"}), expected: &[6] },
        Case { name: "unassigned", cli: &["assignee:__none__"], rest: &[("assignee", "__none__")], mcp: json!({"assignee": "__none__"}), expected: &[5, 4, 3] },
        Case { name: "assignee", cli: &["--assignee", "alice"], rest: &[("assignee", "alice")], mcp: json!({"assignee": "alice"}), expected: &[6, 1] },
        Case { name: "sprints", cli: &["--sprint", "1,2"], rest: &[("sprints", "1,2")], mcp: json!({"sprints": [1, 2]}), expected: &[5, 4, 1] },
        Case {
            name: "custom field",
            cli: &["area=billing"],
            rest: &[("area", "billing")],
            mcp: json!({"custom_fields": {"area": "billing"}}),
            expected: &[6, 4],
        },
        Case {
            name: "priority values add up",
            cli: &["priority:high", "prio:critical"],
            rest: &[("priority", "high,critical")],
            mcp: json!({"priority": ["high", "critical"]}),
            expected: &[5, 4],
        },
        Case {
            // Configured order, highest priority first by default (DEV-234).
            name: "priority sort",
            cli: &["--sort-by", "priority"],
            rest: &[("sort_by", "priority")],
            mcp: json!({"sort_by": "priority"}),
            expected: &[5, 4, 1, 2, 3, 6],
        },
        Case {
            name: "search with filters, sorted",
            cli: &["t tag:ui", "sort_by=title", "order=asc"],
            rest: &[("q", "t"), ("tags", "ui"), ("sort_by", "title"), ("order", "asc")],
            mcp: json!({"search": "t", "tags": "ui", "sort_by": "title", "order": "asc"}),
            expected: &[5, 1],
        },
    ];

    for case in cases {
        assert_every_interface(&fx, &api, case);
    }
}

fn assert_every_interface(fx: &Fixture, api: &ApiServer, case: Case<'_>) {
    let expected = ids(case.expected);
    let cli = cli_ids(&fx.tasks_dir, case.cli).unwrap_or_else(|e| panic!("{}: cli {e}", case.name));
    let rest = rest_ids(api, case.rest).unwrap_or_else(|e| panic!("{}: rest {e}", case.name));
    let export = export_ids(api, case.rest);
    let mcp = mcp_ids(case.mcp).unwrap_or_else(|e| panic!("{}: mcp {e}", case.name));
    assert_eq!(cli, expected, "{}: cli", case.name);
    assert_eq!(rest, expected, "{}: rest", case.name);
    assert_eq!(export, expected, "{}: export", case.name);
    assert_eq!(mcp, expected, "{}: mcp", case.name);
}

/// DEV-1931: numbers sort by value, whether the YAML quotes them or not, and
/// titles ignoring letter case and accents.
#[test]
fn every_interface_sorts_number_fields_and_titles_alike() {
    let fx = Fixture::new();
    for (num, title, points) in [
        (1, "Zeta one", Some("10")),
        (2, "beta two", Some("2")),
        (3, "Ünder three", Some("'9'")),
        (4, "four", None),
        (5, "apple", Some("abc")),
        (6, "Banana", Some("'10.0'")),
    ] {
        fx.task(num, title, "Medium", &points.map(|value| format!("custom_fields:\n  Points: {value}\n")).unwrap_or_default());
    }
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", fx.tasks_dir.to_string_lossy().as_ref());
    let api = api();
    let cases = [
        Case {
            name: "number field ascending",
            cli: &["--sort-by", "field:Points", "--reverse"],
            rest: &[("sort_by", "field:Points"), ("order", "asc")],
            mcp: json!({"sort_by": "field:Points", "order": "asc"}),
            expected: &[4, 2, 3, 1, 6, 5],
        },
        Case {
            name: "number field descending",
            cli: &["--sort-by", "custom:Points"],
            rest: &[("sort_by", "custom:Points")],
            mcp: json!({"sort_by": "custom:Points"}),
            expected: &[5, 1, 6, 3, 2, 4],
        },
        Case {
            name: "title ascending",
            cli: &["--sort-by", "title", "--reverse"],
            rest: &[("sort_by", "title"), ("order", "asc")],
            mcp: json!({"sort_by": "title", "order": "asc"}),
            expected: &[5, 6, 2, 4, 3, 1],
        },
    ];
    for case in cases {
        assert_every_interface(&fx, &api, case);
    }
}

/// DEV-1950: `parent:` takes the ID in any letter case, also for a child only
/// the parent lists, and MCP has the documented `parent` parameter.
#[test]
fn every_interface_finds_children_by_a_parent_id_in_any_letter_case() {
    let fx = Fixture::new();
    fx.task(1, "Epic", "Medium", "relationships:\n  children: [QP-2, QP-3]\n");
    fx.task(2, "Named by both", "Medium", "relationships:\n  parent: QP-1\n");
    fx.task(3, "Listed by the parent only", "Medium", "");
    fx.task(4, "Names the parent only", "Medium", "relationships:\n  parent: QP-1\n");
    fx.task(5, "Other epic", "Medium", "");
    fx.task(6, "Other child", "Medium", "relationships:\n  parent: QP-5\n");
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", fx.tasks_dir.to_string_lossy().as_ref());
    let api = api();

    // (IDs, their children, all other tasks)
    let cases: [(&str, &[u32], &[u32]); 6] = [
        ("QP-1", &[4, 3, 2], &[6, 5, 1]),
        ("qp-1", &[4, 3, 2], &[6, 5, 1]),
        ("Qp-001", &[4, 3, 2], &[6, 5, 1]),
        ("qp-1,QP-5", &[6, 4, 3, 2], &[5, 1]),
        ("qp-99", &[], &[6, 5, 4, 3, 2, 1]),
        ("zz-1", &[], &[6, 5, 4, 3, 2, 1]),
    ];
    for (parents, children, others) in cases {
        let term = format!("parent:{parents}");
        let array: Vec<&str> = parents.split(',').collect();
        for (rest, mcp) in [
            (("parent", parents), json!({"parent": parents})),
            (("parent", parents), json!({"parent": array})),
            (("query", term.as_str()), json!({"query": term.as_str()})),
        ] {
            let name = format!("{term} as {mcp}");
            assert_every_interface(&fx, &api, Case { name: &name, cli: &[&term], rest: &[rest], mcp, expected: children });
        }
        let exclusion = format!("-{term}");
        let mcp = json!({"query": exclusion.as_str()});
        assert_every_interface(&fx, &api, Case { name: &exclusion, cli: &[&exclusion], rest: &[("query", &exclusion)], mcp, expected: others });
    }
}

/// DEV-2190: `tag:=ui` finds the tag `ui` only, in any letter case, and
/// `tag:ui` still finds every tag with `ui` in it.
#[test]
fn every_interface_finds_a_whole_tag_after_an_equals_sign() {
    let fx = Fixture::new();
    fx.task(1, "Whole", "Medium", "tags: [ui]\n");
    fx.task(2, "Inside", "Medium", "tags: [guide]\n");
    fx.task(3, "Upper case", "Medium", "tags: [docs, UI]\n");
    fx.task(4, "Separator", "Medium", "tags: [u-i]\n");
    fx.task(5, "Accent", "Medium", "tags: [Öl]\n");
    fx.task(6, "Untagged", "Medium", "");
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", fx.tasks_dir.to_string_lossy().as_ref());
    let api = api();

    let cases: [(&str, &[u32], &[u32]); 6] = [
        ("ui", &[4, 3, 2, 1], &[6, 5]),
        ("=ui", &[3, 1], &[6, 5, 4, 2]),
        ("=öl", &[5], &[6, 4, 3, 2, 1]),
        ("=ui,gui", &[3, 2, 1], &[6, 5, 4]),
        ("=gui", &[], &[6, 5, 4, 3, 2, 1]),
        ("=", &[], &[6, 5, 4, 3, 2, 1]),
    ];
    for (tags, expected, others) in cases {
        let term = format!("tag:{tags}");
        assert_every_interface(&fx, &api, Case { name: &term, cli: &[&term], rest: &[("tags", tags)], mcp: json!({"tags": tags}), expected });
        let exclusion = format!("-{term}");
        let mcp = json!({"query": exclusion.as_str()});
        assert_every_interface(&fx, &api, Case { name: &exclusion, cli: &[&exclusion], rest: &[("query", &exclusion)], mcp, expected: others });
    }
}

/// DEV-1961: `none` and `unassigned` mean `__none__` in the assignee filter,
/// and all three also find old tickets that hold such a word as their
/// assignee. `@none` stays the agent profile of that name.
#[test]
fn every_interface_reads_none_and_unassigned_as_no_assignee() {
    let fx = Fixture::new();
    let config = fx.tasks_dir.join("config.yml");
    let yaml = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{yaml}agents:\n  none: claude\n")).unwrap();
    fx.task(1, "Assigned", "Medium", "assignee: alice\n");
    fx.task(2, "Unassigned", "Medium", "");
    fx.task(3, "Old none", "Medium", "assignee: None\n");
    fx.task(4, "Old unassigned", "Medium", "assignee: unassigned\n");
    fx.task(5, "Agent", "Medium", "assignee: '@none'\n");
    fx.task(6, "Blank", "Medium", "assignee: ''\n");
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", fx.tasks_dir.to_string_lossy().as_ref());
    let api = api();

    for word in ["__none__", "none", "unassigned", "NONE", "Unassigned", "__NONE__"] {
        let expected: &[u32] = &[6, 4, 3, 2];
        let term = format!("assignee:{word}");
        let mcp = json!({"assignee": word});
        assert_every_interface(&fx, &api, Case { name: word, cli: &["--assignee", word], rest: &[("assignee", word)], mcp, expected });
        let mcp = json!({"query": term.as_str()});
        assert_every_interface(&fx, &api, Case { name: &term, cli: &[&term], rest: &[("query", &term)], mcp, expected });
        let exclusion = format!("-{term}");
        let mcp = json!({"query": exclusion.as_str()});
        assert_every_interface(&fx, &api, Case { name: &exclusion, cli: &["--", &exclusion], rest: &[("query", &exclusion)], mcp, expected: &[5, 1] });
    }

    let agent = cli_ids(&fx.tasks_dir, &["assignee:@none"]).unwrap();
    assert!(agent.contains(&"QP-5".to_string()), "{agent:?}");
    assert!(!agent.contains(&"QP-2".to_string()) && !agent.contains(&"QP-6".to_string()), "{agent:?}");
}

#[test]
fn every_interface_rejects_the_same_invalid_values() {
    let fx = Fixture::new();
    seed(&fx);
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", fx.tasks_dir.to_string_lossy().as_ref());
    let api = api();

    // (CLI flag, REST/MCP param, value, expected message)
    let cases = [
        ("--has", "has", "photo", "Invalid has entry"),
        ("--due", "due", "someday", "Invalid due"),
        ("--effort-min", "effort_min", "lots", "Invalid effort_min"),
        ("--recent", "recent", "30x", "Invalid recent"),
    ];
    for (flag, param, value, message) in cases {
        let rest = [(param, value)];
        let mut mcp = json!({});
        mcp[param] = json!(value);
        let cli_err = cli_ids(&fx.tasks_dir, &[flag, value]).expect_err("cli should fail");
        assert!(cli_err.contains(message), "cli: {cli_err}");
        let rest_err = rest_ids(&api, &rest).expect_err("rest should fail");
        assert!(rest_err.contains(message), "rest: {rest_err}");
        // MCP may reject an out-of-vocabulary value at its schema layer
        // first; either way it is an invalid-params error naming the param.
        let mcp_err = mcp_ids(mcp).expect_err("mcp should fail");
        assert!(mcp_err.contains("-32602") && mcp_err.contains(param), "mcp: {mcp_err}");
    }
}

/// DEV-1292: `agent:` keeps the tasks an agent job works on, the same in
/// every interface: a job another process runs on QP-3, a queued QP-5.
#[test]
fn every_interface_filters_by_agent_job_state() {
    use lotar::api_types::AgentJobCreateRequest;
    use lotar::services::agent_active_jobs::{self, ActiveJob};
    use lotar::services::agent_queue_service::AgentQueueService;

    let fx = Fixture::new();
    seed(&fx);
    let tasks_dir = fx.tasks_dir.canonicalize().unwrap();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_string_lossy().as_ref());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", fx._tmp.path().join("queue").to_string_lossy().as_ref());
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let api = api();

    let none = rest_ids(&api, &[("agent", "running,queued")]).unwrap();
    assert!(none.is_empty(), "no agent works yet: {none:?}");

    let req = AgentJobCreateRequest { ticket_id: "QP-5".into(), prompt: "go".into(), runner: Some("command".into()), ..Default::default() };
    assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
    let job = ActiveJob {
        job_id: "job-elsewhere".into(),
        ticket_id: "QP-3".into(),
        runner: "command".into(),
        agent: None,
        owner_pid: 1,
        owner_started: None,
        child_pid: 1,
        started_at: "2026-12-09T00:00:00Z".into(),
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
    };
    agent_active_jobs::register(&tasks_dir, &job);

    let cases = [
        Case { name: "running", cli: &["agent:running"], rest: &[("agent", "running")], mcp: json!({"agent": "running"}), expected: &[3] },
        Case { name: "queued", cli: &["agents:Queued"], rest: &[("agent", "queued")], mcp: json!({"agent": ["queued"]}), expected: &[5] },
        Case {
            name: "any agent work",
            cli: &["agent:running,queued"],
            rest: &[("agent", "running,queued")],
            mcp: json!({"agent": ["running", "queued"]}),
            expected: &[5, 3],
        },
        Case { name: "waiting", cli: &["agent:waiting"], rest: &[("agent", "waiting")], mcp: json!({"agent": "waiting"}), expected: &[] },
        Case {
            name: "without agent work",
            cli: &["-agent:running,queued"],
            rest: &[("query", "-agent:running,queued")],
            mcp: json!({"query": "-agent:running,queued"}),
            expected: &[6, 4, 2, 1],
        },
    ];
    let results: Vec<_> = cases
        .iter()
        .map(|case| {
            let cli = cli_ids(&tasks_dir, case.cli).unwrap_or_else(|e| format!("cli {e}").lines().map(String::from).collect());
            let rest = rest_ids(&api, case.rest).unwrap_or_else(|e| vec![format!("rest {e}")]);
            let mcp = mcp_ids(case.mcp.clone()).unwrap_or_else(|e| vec![format!("mcp {e}")]);
            (case, cli, rest, mcp)
        })
        .collect();
    agent_active_jobs::unregister(&tasks_dir, &job.job_id);
    for (case, cli, rest, mcp) in results {
        let expected = ids(case.expected);
        assert_eq!(cli, expected, "{}: cli", case.name);
        assert_eq!(rest, expected, "{}: rest", case.name);
        assert_eq!(mcp, expected, "{}: mcp", case.name);
    }

    // A job this process holds in its memory (as `lotar serve` does while its
    // slots are full) is queued for the other processes too.
    agent_active_jobs::register_queued(&tasks_dir, "job-held", "QP-1", None, "2026-12-23T00:00:00Z");
    let held = cli_ids(&tasks_dir, &["agent:queued"]);
    agent_active_jobs::unregister_queued(&tasks_dir, "job-held");
    assert_eq!(held.unwrap(), ids(&[5, 1]), "cli: held in another process's memory");

    let cli_err = cli_ids(&tasks_dir, &["agent:busy"]).expect_err("cli should fail");
    assert!(cli_err.contains("Invalid agent entry: 'busy'"), "cli: {cli_err}");
    let rest_err = rest_ids(&api, &[("agent", "busy")]).expect_err("rest should fail");
    assert!(rest_err.contains("Invalid agent entry: 'busy'"), "rest: {rest_err}");
    let mcp_err = mcp_ids(json!({"agent": "busy"})).expect_err("mcp should fail");
    assert!(mcp_err.contains("-32602") && mcp_err.contains("agent"), "mcp: {mcp_err}");
}

/// DEV-1488: `has:waiting` applies each task's own project's
/// `issue.waiting_states` (the project's list replaces the global one), so
/// a status that waits only in another project doesn't match.
#[test]
fn every_interface_filters_waiting_tickets_by_their_own_project() {
    let fx = Fixture::new();
    std::fs::write(
        fx.tasks_dir.join("config.yml"),
        "default:\n  project: QP\nissue:\n  states: [Todo, NeedsAnswer, Blocked, Done]\n  waiting_states: [NeedsAnswer]\n",
    )
    .unwrap();
    std::fs::create_dir_all(fx.tasks_dir.join("TWO")).unwrap();
    std::fs::write(fx.tasks_dir.join("TWO").join("config.yml"), "issue:\n  waiting_states: [Blocked]\n").unwrap();
    let write = |id: &str, status: &str| {
        let (project, num) = id.split_once('-').unwrap();
        let yaml =
            format!("title: {id}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-0{num}T00:00:00Z\n");
        std::fs::write(fx.tasks_dir.join(project).join(format!("{num}.yml")), yaml).unwrap();
    };
    write("QP-1", "NeedsAnswer");
    write("QP-2", "Blocked");
    write("QP-3", "Todo");
    write("TWO-4", "Blocked");
    write("TWO-5", "NeedsAnswer");
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", fx.tasks_dir.to_string_lossy().as_ref());
    let api = api();

    let cases = [
        Case { name: "waiting", cli: &["has:waiting"], rest: &[("has", "waiting")], mcp: json!({"has": ["waiting"]}), expected: &[] },
        Case { name: "not waiting", cli: &["-has:waiting"], rest: &[("query", "-has:waiting")], mcp: json!({"query": "-has:waiting"}), expected: &[] },
    ];
    let expected = [["TWO-4", "QP-1"].as_slice(), ["TWO-5", "QP-3", "QP-2"].as_slice()];
    // Two projects: the ids don't fit `Case::expected`, so they sit beside the cases.
    for (case, expected) in cases.into_iter().zip(expected) {
        let name = case.name;
        let expected: Vec<String> = expected.iter().map(ToString::to_string).collect();
        assert_eq!(cli_ids(&fx.tasks_dir, case.cli).unwrap_or_else(|e| panic!("{name}: cli {e}")), expected, "{name}: cli");
        assert_eq!(rest_ids(&api, case.rest).unwrap_or_else(|e| panic!("{name}: rest {e}")), expected, "{name}: rest");
        assert_eq!(mcp_ids(case.mcp).unwrap_or_else(|e| panic!("{name}: mcp {e}")), expected, "{name}: mcp");
    }
}

/// DEV-1891: `has:bug` applies each task's own project's `issue.bug_types`
/// (unset, `Bug`), so it lists the open bugs Insights counts, not every task
/// of a type that is a bug in some project.
#[test]
fn every_interface_filters_bugs_by_their_own_project() {
    let fx = Fixture::new();
    std::fs::write(fx.tasks_dir.join("config.yml"), "default:\n  project: QP\nissue:\n  types: [Feature, Bug, Defect]\n").unwrap();
    std::fs::create_dir_all(fx.tasks_dir.join("TWO")).unwrap();
    std::fs::write(fx.tasks_dir.join("TWO").join("config.yml"), "issue:\n  bug_types: [Defect]\n").unwrap();
    for (id, task_type) in [("QP-1", "Bug"), ("QP-2", "Defect"), ("QP-3", "Feature"), ("TWO-4", "defect"), ("TWO-5", "Bug")] {
        let (project, num) = id.split_once('-').unwrap();
        let yaml =
            format!("title: {id}\nstatus: Todo\npriority: Medium\ntype: {task_type}\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-0{num}T00:00:00Z\n");
        std::fs::write(fx.tasks_dir.join(project).join(format!("{num}.yml")), yaml).unwrap();
    }
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", fx.tasks_dir.to_string_lossy().as_ref());
    let api = api();

    let cases = [
        Case { name: "bug", cli: &["has:bug"], rest: &[("has", "bug")], mcp: json!({"has": ["bug"]}), expected: &[] },
        Case { name: "not bug", cli: &["-has:bug"], rest: &[("query", "-has:bug")], mcp: json!({"query": "-has:bug"}), expected: &[] },
    ];
    let expected = [["TWO-4", "QP-1"].as_slice(), ["TWO-5", "QP-3", "QP-2"].as_slice()];
    // Two projects: the ids don't fit `Case::expected`, so they sit beside the cases.
    for (case, expected) in cases.into_iter().zip(expected) {
        let name = case.name;
        let expected: Vec<String> = expected.iter().map(ToString::to_string).collect();
        assert_eq!(cli_ids(&fx.tasks_dir, case.cli).unwrap_or_else(|e| panic!("{name}: cli {e}")), expected, "{name}: cli");
        assert_eq!(rest_ids(&api, case.rest).unwrap_or_else(|e| panic!("{name}: rest {e}")), expected, "{name}: rest");
        assert_eq!(mcp_ids(case.mcp).unwrap_or_else(|e| panic!("{name}: mcp {e}")), expected, "{name}: mcp");
    }
    let insights: Value = serde_json::from_slice(&api.handle_request(&request("/api/insights", &[])).body).unwrap();
    let mut counted: Vec<&str> =
        insights["data"]["open"].as_array().unwrap().iter().filter(|task| task["bug"] == true).filter_map(|task| task["id"].as_str()).collect();
    counted.sort_unstable();
    assert_eq!(counted, ["QP-1", "TWO-4"], "Insights counts the tasks the filter lists");
}

/// DEV-1894: `has:open` applies each task's own project's `issue.done_states`
/// (unset, the inferred ones) and `has:on_hold` its `issue.waiting_states` and
/// `issue.blocked_states`, so a status name that means something else in
/// another project doesn't match. Insights counts the same tasks.
#[test]
fn every_interface_filters_open_and_held_tasks_by_their_own_project() {
    let fx = Fixture::new();
    std::fs::write(
        fx.tasks_dir.join("config.yml"),
        "default:\n  project: QP\nissue:\n  states: [Todo, Shipped, Asked, Parked, Done]\n  waiting_states: [Asked]\n  blocked_states: [Parked]\n",
    )
    .unwrap();
    std::fs::create_dir_all(fx.tasks_dir.join("TWO")).unwrap();
    std::fs::write(fx.tasks_dir.join("TWO").join("config.yml"), "issue:\n  done_states: [Shipped, Asked]\n  blocked_states: []\n").unwrap();
    let tasks = [
        ("QP-1", "Shipped"),
        ("QP-2", "Asked"),
        ("QP-3", "Parked"),
        ("QP-4", "Done"),
        ("TWO-5", "Shipped"),
        ("TWO-6", "Asked"),
        ("TWO-7", "Parked"),
        ("TWO-8", "Done"),
    ];
    for (id, status) in tasks {
        let (project, num) = id.split_once('-').unwrap();
        let yaml =
            format!("title: {id}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-0{num}T00:00:00Z\n");
        std::fs::write(fx.tasks_dir.join(project).join(format!("{num}.yml")), yaml).unwrap();
    }
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", fx.tasks_dir.to_string_lossy().as_ref());
    let api = api();

    let cases = [
        Case { name: "open", cli: &["has:open"], rest: &[("has", "open")], mcp: json!({"has": ["open"]}), expected: &[] },
        Case { name: "not open", cli: &["-has:open"], rest: &[("query", "-has:open")], mcp: json!({"query": "-has:open"}), expected: &[] },
        Case { name: "on hold", cli: &["has:on_hold"], rest: &[("has", "on_hold")], mcp: json!({"has": ["on_hold"]}), expected: &[] },
        Case {
            name: "open and on hold",
            cli: &["has:on_hold,open"],
            rest: &[("has", "on_hold,open")],
            mcp: json!({"has": ["on_hold", "open"]}),
            expected: &[],
        },
    ];
    let expected = [
        ["TWO-8", "TWO-7", "QP-3", "QP-2", "QP-1"].as_slice(),
        ["TWO-6", "TWO-5", "QP-4"].as_slice(),
        ["TWO-6", "QP-3", "QP-2"].as_slice(),
        ["QP-3", "QP-2"].as_slice(),
    ];
    // Two projects: the ids don't fit `Case::expected`, so they sit beside the cases.
    for (case, expected) in cases.into_iter().zip(expected) {
        let name = case.name;
        let expected: Vec<String> = expected.iter().map(ToString::to_string).collect();
        assert_eq!(cli_ids(&fx.tasks_dir, case.cli).unwrap_or_else(|e| panic!("{name}: cli {e}")), expected, "{name}: cli");
        assert_eq!(rest_ids(&api, case.rest).unwrap_or_else(|e| panic!("{name}: rest {e}")), expected, "{name}: rest");
        assert_eq!(mcp_ids(case.mcp).unwrap_or_else(|e| panic!("{name}: mcp {e}")), expected, "{name}: mcp");
    }
    let insights: Value = serde_json::from_slice(&api.handle_request(&request("/api/insights", &[])).body).unwrap();
    let counted = |waiting_only: bool| {
        let open = insights["data"]["open"].as_array().unwrap().iter();
        let mut ids: Vec<&str> = open.filter(|task| !waiting_only || task["waiting"] == true).filter_map(|task| task["id"].as_str()).collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(counted(false), ["QP-1", "QP-2", "QP-3", "TWO-7", "TWO-8"], "Insights counts the open tasks the filter lists");
    assert_eq!(counted(true), ["QP-2", "QP-3"], "Insights counts the waiting tasks the filters list");
}
