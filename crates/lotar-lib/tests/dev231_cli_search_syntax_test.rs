//! DEV-231: `lotar list` takes the web search-box syntax, with values from
//! the configuration rather than hard-coded shortcut flags.

use serde_json::Value;

use crate::common::cli::{Run, silent_in};
struct Workspace {
    _tmp: tempfile::TempDir,
    tasks_dir: std::path::PathBuf,
}

fn workspace() -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("CP")).unwrap();
    std::fs::write(
        tasks_dir.join("config.yml"),
        "default:\n  project: CP\nissue:\n  priorities: [P0, P1, P2]\n  states: [Todo, In Progress, Done]\n  custom_fields: [area]\n",
    )
    .unwrap();
    let task = |num: u32, title: &str, priority: &str, status: &str, extra: &str| {
        let modified = format!("2026-01-01T00:00:0{num}Z");
        std::fs::write(
            tasks_dir.join("CP").join(format!("{num}.yml")),
            format!("title: {title}\nstatus: {status}\npriority: {priority}\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: {modified}\n{extra}"),
        )
        .unwrap();
    };
    task(1, "Login redirect loop", "P0", "In Progress", "tags: [auth]\ncustom_fields:\n  area: billing\n");
    task(2, "Billing export", "P1", "Todo", "custom_fields:\n  area: billing\n");
    task(3, "Docs title fix", "P2", "Done", "tags: [docs]\n");
    Workspace { _tmp: tmp, tasks_dir }
}

/// The IDs `lotar list args` prints, or what it printed when it failed.
fn list_ids(ws: &Workspace, args: &[&str]) -> Result<Vec<String>, String> {
    let mut cmd = silent_in(ws.tasks_dir.parent().unwrap());
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks_dir);
    cmd.args(["--format", "json", "list"]);
    let out = cmd.output_of(args);
    if !out.status.success() {
        return Err(format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)));
    }
    let payload: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    Ok(payload["tasks"].as_array().map(|tasks| tasks.iter().map(|t| t["id"].as_str().unwrap().to_string()).collect()).unwrap_or_default())
}

fn ids(nums: &[u32]) -> Vec<String> {
    nums.iter().map(|n| format!("CP-{n}")).collect()
}

#[test]
fn configured_values_work_in_the_query_and_the_flags() {
    let ws = workspace();
    // Priorities are whatever the project configures.
    assert_eq!(list_ids(&ws, &["priority:p1"]).unwrap(), ids(&[2]));
    assert_eq!(list_ids(&ws, &["prio:P0,P2"]).unwrap(), ids(&[3, 1]));
    assert_eq!(list_ids(&ws, &["--priority", "p1"]).unwrap(), ids(&[2]));
    // Statuses with spaces are quoted, as in the web UI.
    assert_eq!(list_ids(&ws, &["status:\"In Progress\""]).unwrap(), ids(&[1]));
    // A value the project does not have is an error, not an empty list.
    let err = list_ids(&ws, &["priority:high"]).unwrap_err();
    assert!(err.contains("Priority validation failed"), "{err}");
}

#[test]
fn query_mixes_filters_custom_fields_and_search_text() {
    let ws = workspace();
    assert_eq!(list_ids(&ws, &["area=billing", "status:todo"]).unwrap(), ids(&[2]));
    assert_eq!(list_ids(&ws, &["field:area=billing", "login"]).unwrap(), ids(&[1]));
    // Repeated list filters add up; flags add to the query.
    assert_eq!(list_ids(&ws, &["status:todo status:done"]).unwrap(), ids(&[3, 2]));
    assert_eq!(list_ids(&ws, &["tag:auth", "--tag", "docs"]).unwrap(), ids(&[3, 1]));
    // Unknown keys stay search text (here a title scope).
    assert_eq!(list_ids(&ws, &["title:docs"]).unwrap(), ids(&[3]));
    // Sorting in the query.
    assert_eq!(list_ids(&ws, &["sort_by=title", "order=asc"]).unwrap(), ids(&[2, 3, 1]));
}

#[test]
fn malformed_terms_and_removed_shortcuts_are_errors() {
    let ws = workspace();
    let err = list_ids(&ws, &["--stauts", "todo"]).unwrap_err();
    assert!(err.contains("a similar argument exists: '--status'"), "{err}");
    let err = list_ids(&ws, &["owner="]).unwrap_err();
    assert!(err.contains("Add a value for"), "{err}");
    let err = list_ids(&ws, &["status:\"unclosed"]).unwrap_err();
    assert!(err.contains("Unmatched quote"), "{err}");
    for removed in ["--high", "--critical", "--mine", "--overdue", "--due-soon", "--unassigned"] {
        let err = list_ids(&ws, &[removed]).unwrap_err();
        // The error names the flag (DEV-237) and says what to write instead.
        assert!(err.contains(&format!("unexpected argument '{removed}'")), "{removed}: {err}");
        assert!(err.contains("was removed; write"), "{removed}: {err}");
    }
}

/// DEV-235: REST and MCP take the same text as a `query` parameter.
#[test]
fn one_query_string_works_on_every_interface() {
    use crate::common::env_mutex::EnvVarGuard;
    use lotar::api_server::{ApiServer, HttpRequest};
    use serde_json::json;
    use std::collections::HashMap;

    let ws = workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks_dir.to_string_lossy().as_ref());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let rest = |path: &str, params: &[(&str, &str)]| {
        let resp = api.handle_request(&HttpRequest {
            method: "GET".into(),
            path: path.into(),
            query: params.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect::<HashMap<_, _>>(),
            headers: HashMap::new(),
            body: Vec::new(),
        });
        (resp.status, String::from_utf8(resp.body).unwrap())
    };
    let mcp = |params: serde_json::Value| -> serde_json::Value {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "task/list", "params": params});
        serde_json::from_str(&lotar::mcp::server::handle_json_line(&line.to_string())).unwrap()
    };

    for (text, expected) in [
        ("area=billing status:todo", ids(&[2])),
        ("prio:P0,P2 sort_by=title order=asc", ids(&[3, 1])),
        ("field:area=billing login", ids(&[1])),
        ("tag:docs", ids(&[3])),
    ] {
        assert_eq!(list_ids(&ws, &[text]).unwrap(), expected, "cli {text}");

        let (status, body) = rest("/api/tasks/list", &[("query", text)]);
        assert_eq!(status, 200, "{body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        let rest_ids: Vec<String> =
            body["data"]["tasks"].as_array().map(|t| t.iter().map(|t| t["id"].as_str().unwrap().to_string()).collect()).unwrap_or_default();
        assert_eq!(rest_ids, expected, "rest {text}");

        let (status, csv) = rest("/api/tasks/export", &[("query", text)]);
        assert_eq!(status, 200, "{csv}");
        let export_ids: Vec<String> = csv.lines().skip(1).map(|line| line.split(',').next().unwrap().to_string()).collect();
        assert_eq!(export_ids, expected, "export {text}");

        let resp = mcp(json!({"query": text}));
        let payload: Value = serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let mcp_ids: Vec<String> = payload["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(mcp_ids, expected, "mcp {text}");
    }

    // A malformed query is an error everywhere.
    let (status, _) = rest("/api/tasks/list", &[("query", "owner=")]);
    assert_eq!(status, 400);
    assert!(mcp(json!({"query": "owner="}))["error"]["code"] == -32602);
}

/// DEV-5: a leading minus excludes a filter, on every interface.
#[test]
fn excluded_filters_work_everywhere() {
    use crate::common::env_mutex::EnvVarGuard;
    use serde_json::json;

    let ws = workspace();
    // Bare exclusions work as CLI arguments, before or after flags.
    assert_eq!(list_ids(&ws, &["-status:done"]).unwrap(), ids(&[2, 1]));
    assert_eq!(list_ids(&ws, &["--page-size", "5", "-prio:P0", "-field:area=billing"]).unwrap(), ids(&[3]));
    assert_eq!(list_ids(&ws, &["-status:done", "-status:todo"]).unwrap(), ids(&[1]));
    // Short flags keep working; -word stays a search-text exclusion.
    assert_eq!(list_ids(&ws, &["-s", "Todo"]).unwrap(), ids(&[2]));
    assert_eq!(list_ids(&ws, &["billing -login"]).unwrap(), ids(&[2]));
    let err = list_ids(&ws, &["login -q=x"]).unwrap_err();
    assert!(err.contains("cannot be excluded"), "{err}");

    // The same text through REST and MCP `query`.
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks_dir.to_string_lossy().as_ref());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "GET".into(),
        path: "/api/tasks/list".into(),
        query: [("query".to_string(), "-prio:P0 -field:area=billing".to_string())].into(),
        headers: Default::default(),
        body: Vec::new(),
    });
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    let rest: Vec<String> = body["data"]["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(rest, ids(&[3]));
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "task/list", "params": {"query": "-status:done"}});
    let resp: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line.to_string())).unwrap();
    let payload: Value = serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let mcp: Vec<String> = payload["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(mcp, ids(&[2, 1]));
}

/// DEV-1441: agents guess `lotar list --search`; it takes the same query.
#[test]
fn search_flag_takes_the_query() {
    let ws = workspace();
    assert_eq!(list_ids(&ws, &["--search", "login"]).unwrap(), ids(&[1]));
    assert_eq!(list_ids(&ws, &["-q", "billing -status:done"]).unwrap(), ids(&[2]));
    assert_eq!(list_ids(&ws, &["login", "--search", "-status:done"]).unwrap(), ids(&[1]));
    assert_eq!(list_ids(&ws, &["--search=-status:done", "--search", "tag:auth"]).unwrap(), ids(&[1]));
}

/// DEV-1525: an excluded type the project doesn't have holds no task, so it
/// excludes nothing there instead of failing the list.
#[test]
fn an_excluded_type_the_project_lacks_excludes_nothing() {
    let ws = workspace();
    std::fs::write(
        ws.tasks_dir.join("config.yml"),
        "default:\n  project: CP\nissue:\n  priorities: [P0, P1, P2]\n  states: [Todo, In Progress, Done]\n  types: [Feature, Bug]\n  custom_fields: [area]\n",
    )
    .unwrap();
    assert_eq!(list_ids(&ws, &["-type:epic"]).unwrap(), ids(&[3, 2, 1]));
    assert_eq!(list_ids(&ws, &["status:todo -type:research,epic"]).unwrap(), ids(&[2]));
    // A known type next to an unknown one still excludes.
    assert_eq!(list_ids(&ws, &["-type:epic,feature"]).unwrap(), Vec::<String>::new());
    // The positive filter still refuses a type the project lacks.
    let err = list_ids(&ws, &["type:epic"]).unwrap_err();
    assert!(err.contains("is not enabled"), "{err}");
}

/// DEV-1714: `mine:` takes yes or no, on every interface.
#[test]
fn mine_takes_yes_or_no_everywhere() {
    use crate::common::env_mutex::EnvVarGuard;
    use serde_json::json;

    let ws = workspace();
    let config = ws.tasks_dir.join("config.yml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, text.replace("  project: CP\n", "  project: CP\n  reporter: alice\n")).unwrap();
    for (num, assignee) in [(1, "bob"), (2, "alice")] {
        let path = ws.tasks_dir.join("CP").join(format!("{num}.yml"));
        let task = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{task}assignee: {assignee}\n")).unwrap();
    }

    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks_dir.to_string_lossy().as_ref());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let rest = |query: &str| {
        let resp = api.handle_request(&lotar::api_server::HttpRequest {
            method: "GET".into(),
            path: "/api/tasks/list".into(),
            query: [("query".to_string(), query.to_string())].into(),
            headers: Default::default(),
            body: Vec::new(),
        });
        (resp.status, serde_json::from_slice::<Value>(&resp.body).unwrap())
    };
    let mcp = |query: &str| -> Value {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "task/list", "params": {"query": query}});
        serde_json::from_str(&lotar::mcp::server::handle_json_line(&line.to_string())).unwrap()
    };
    let found = |tasks: &Value| -> Vec<String> { tasks.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect() };

    let (own, others) = (ids(&[2]), ids(&[3, 1]));
    for (query, expected) in
        [("mine:true", &own), ("me:yes", &own), ("-mine:false", &own), ("-mine:no", &own), ("mine:false", &others), ("me:no", &others), ("-mine:true", &others)]
    {
        assert_eq!(&list_ids(&ws, &[query]).unwrap(), expected, "cli {query}");
        let (status, body) = rest(query);
        assert_eq!(status, 200, "rest {query}: {body}");
        assert_eq!(&found(&body["data"]["tasks"]), expected, "rest {query}");
        let resp = mcp(query);
        let payload: Value = serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(&found(&payload["tasks"]), expected, "mcp {query}");
    }

    for query in ["mine:banana", "me:banana", "-mine:banana", "-field:mine=banana"] {
        let message = "Invalid mine value 'banana'. Use true, yes, false or no";
        let err = list_ids(&ws, &[query]).unwrap_err();
        assert!(err.contains(message), "cli {query}: {err}");
        let (status, body) = rest(query);
        assert_eq!(status, 400, "rest {query}: {body}");
        assert!(body.to_string().contains(message), "rest {query}: {body}");
        let resp = mcp(query);
        assert_eq!(resp["error"]["code"], -32602, "mcp {query}: {resp}");
        assert!(resp.to_string().contains(message), "mcp {query}: {resp}");
    }
}
