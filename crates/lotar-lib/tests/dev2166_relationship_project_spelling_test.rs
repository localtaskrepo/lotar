//! DEV-2166: relationship check, graph and repair over REST and MCP take a
//! project's prefix in any letter case, or its name, and answer as for the prefix.
//! DEV-2169: so does a project in the graph's filters, on the command line too.

use crate::common;
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::path::PathBuf;

const SPELLINGS: [&str; 5] = ["delt", "Delt", "Delta", "delta", "DELTA"];

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
    nested: PathBuf,
    api: ApiServer,
    _env: [EnvVarGuard; 3],
}

/// `DELT` named `Delta` and `OTHR`, and `NEST` named `Nested One` in a
/// workspace next to them. The first ticket of each lacks its mirror link.
fn workspace() -> Workspace {
    let tmp = common::temp_dir();
    let tasks = tmp.path().join("workspace/.tasks");
    let nested = tmp.path().join("workspace/inner/.tasks");
    let env =
        [EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let ws = Workspace { _tmp: tmp, tasks, nested, api, _env: env };
    for root in [&ws.tasks, &ws.nested] {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
    }
    write_project(&ws.tasks, "DELT", Some("Delta"));
    write_project(&ws.tasks, "OTHR", None);
    write_project(&ws.nested, "NEST", Some("Nested One"));
    ws
}

fn write_project(root: &std::path::Path, prefix: &str, name: Option<&str>) {
    let folder = root.join(prefix);
    std::fs::create_dir_all(&folder).unwrap();
    if let Some(name) = name {
        std::fs::write(folder.join("config.yml"), format!("project:\n  name: {name}\n")).unwrap();
    }
    let task = |title: &str| format!("title: {title}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-12-01T00:00:00Z\n");
    std::fs::write(folder.join("1.yml"), format!("{}relationships:\n  depends_on: [{prefix}-2]\n", task("First"))).unwrap();
    std::fs::write(folder.join("2.yml"), task("Second")).unwrap();
}

fn second(ws: &Workspace, prefix: &str) -> String {
    std::fs::read_to_string(ws.tasks.join(prefix).join("2.yml")).unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Surface {
    Rest,
    Mcp,
}

const SURFACES: [Surface; 2] = [Surface::Rest, Surface::Mcp];

/// The answer's data, or the error's text.
fn call(ws: &Workspace, surface: Surface, action: &str, arguments: &Value) -> Result<Value, String> {
    if surface == Surface::Mcp {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": format!("relationship_{action}"), "arguments": arguments}});
        let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&request.to_string())).unwrap();
        if response.get("error").is_some() || response["result"]["isError"] == true {
            return Err(response.to_string());
        }
        return Ok(serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap());
    }
    let post = action == "repair";
    let query = if post {
        Default::default()
    } else {
        arguments.as_object().unwrap().iter().map(|(key, value)| (key.clone(), value.as_str().unwrap().to_string())).collect()
    };
    let response = ws.api.handle_request(&HttpRequest {
        method: if post { "POST" } else { "GET" }.into(),
        path: format!("/api/relationships/{action}"),
        query,
        headers: Default::default(),
        body: if post { serde_json::to_vec(arguments).unwrap() } else { Vec::new() },
    });
    let mut body: Value = serde_json::from_slice(&response.body).unwrap();
    if response.status == 200 {
        Ok(body["data"].take())
    } else {
        assert_eq!(response.status, 400, "{body}");
        Err(body.to_string())
    }
}

fn assert_same_answers(ws: &Workspace, prefix: &str, spellings: &[&str]) {
    for surface in SURFACES {
        for action in ["check", "graph", "repair"] {
            let expected = call(ws, surface, action, &json!({"project": prefix})).unwrap();
            assert!(expected.to_string().contains(&format!("{prefix}-1")), "{surface:?} {action}: {expected}");
            for spelling in spellings {
                let answer = call(ws, surface, action, &json!({"project": spelling}));
                assert_eq!(answer.as_ref(), Ok(&expected), "{surface:?} {action} {spelling}");
            }
        }
    }
}

#[test]
fn every_spelling_answers_as_the_prefix() {
    assert_same_answers(&workspace(), "DELT", &SPELLINGS);
}

#[test]
fn a_project_of_a_nested_workspace_is_found() {
    assert_same_answers(&workspace(), "NEST", &["nest", "Nested One", "nested one"]);
}

#[test]
fn repair_applies_to_the_named_project_only() {
    for surface in SURFACES {
        for spelling in SPELLINGS {
            let ws = workspace();
            let other = second(&ws, "OTHR");
            // The preview's revision holds for the project, however it is spelled.
            let preview = call(&ws, surface, "repair", &json!({"project": "DELT"})).unwrap();
            let applied = call(&ws, surface, "repair", &json!({"project": spelling, "apply": true, "revision": preview["revision"]}))
                .unwrap_or_else(|error| panic!("{surface:?} {spelling}: {error}"));
            assert_eq!(applied["applied"], true);
            assert_eq!(applied["changed_tasks"], json!(["DELT-2"]), "{surface:?} {spelling}");
            assert!(second(&ws, "DELT").contains("DELT-1"));
            assert_eq!(second(&ws, "OTHR"), other);
        }
    }
}

#[test]
fn the_exact_spelling_wins_and_a_prefix_wins_over_a_name() {
    let ws = workspace();
    // A project's name that is another one's prefix, here and in the nested workspace.
    write_project(&ws.tasks, "AAA", Some("OTHR"));
    write_project(&ws.tasks, "BBB", Some("NEST"));
    assert_same_answers(&ws, "OTHR", &["othr"]);
    assert_same_answers(&ws, "NEST", &["nest"]);
    // The nested workspace keeps `delt` apart from `DELT` on every disk.
    write_project(&ws.nested, "delt", None);
    for surface in SURFACES {
        for prefix in ["DELT", "delt"] {
            let checked = call(&ws, surface, "check", &json!({"project": prefix})).unwrap();
            assert_eq!(checked["issues"][0]["tasks"], json!([format!("{prefix}-2"), format!("{prefix}-1")]), "{surface:?}: {checked}");
        }
    }
}

#[test]
fn an_unknown_project_is_an_error_and_changes_nothing() {
    let ws = workspace();
    let before = second(&ws, "DELT");
    for surface in SURFACES {
        let preview = call(&ws, surface, "repair", &json!({"project": "DELT"})).unwrap();
        // `Deltoid` would shorten to DELT.
        for unknown in ["ZZ", "Deltoid", "../DELT", ""] {
            for action in ["check", "graph", "repair"] {
                assert!(call(&ws, surface, action, &json!({"project": unknown})).is_err(), "{surface:?} {action} {unknown:?}");
            }
            let apply = json!({"project": unknown, "apply": true, "revision": preview["revision"]});
            assert!(call(&ws, surface, "repair", &apply).is_err(), "{surface:?} {unknown:?}");
        }
    }
    assert_eq!(second(&ws, "DELT"), before);
}

/// The graph over REST and MCP, with `filters` as each takes them.
fn filtered(ws: &Workspace, surface: Surface, project: Option<&str>, filters: &Value) -> Value {
    let filters = if surface == Surface::Rest { json!(filters.to_string()) } else { filters.clone() };
    let mut arguments = json!({"filters": filters});
    if let Some(project) = project {
        arguments["project"] = json!(project);
    }
    call(ws, surface, "graph", &arguments).unwrap()
}

/// A project as its own filter, and in the search syntax.
fn project_filters(spelling: &str) -> [Value; 2] {
    [json!({"project": spelling}), json!({"query": format!("project:\"{spelling}\"")})]
}

fn node_ids(graph: &Value) -> Vec<&str> {
    graph["nodes"].as_array().unwrap().iter().map(|node| node["id"].as_str().unwrap()).collect()
}

#[test]
fn a_project_in_the_filters_takes_every_spelling() {
    let ws = workspace();
    // A name that is another project's prefix: the prefix wins.
    write_project(&ws.tasks, "AAA", Some("OTHR"));
    // The nested workspace keeps `othr` apart from `OTHR` on every disk.
    write_project(&ws.nested, "othr", None);
    let cases: [(&str, &[&str]); 4] = [("DELT", &SPELLINGS), ("OTHR", &["OTHR"]), ("othr", &["othr"]), ("NEST", &["nest", "Nested One", "nested one"])];
    for surface in SURFACES {
        for (prefix, spellings) in cases {
            let ids = [format!("{prefix}-1"), format!("{prefix}-2")];
            let expected = filtered(&ws, surface, None, &json!({"project": prefix}));
            assert_eq!(node_ids(&expected), ids, "{surface:?} {prefix}");
            for filters in spellings.iter().flat_map(|spelling| project_filters(spelling)) {
                assert_eq!(filtered(&ws, surface, None, &filters), expected, "{surface:?} {filters}");
            }
        }
    }
}

#[test]
fn a_project_in_the_filters_resolves_values_in_its_own_config() {
    let ws = workspace();
    std::fs::write(ws.nested.join("config.yml"), "issue:\n  states: [Todo, Done, Parked]\n").unwrap();
    for surface in SURFACES {
        for spelling in ["NEST", "nest", "Nested One"] {
            for mut filters in project_filters(spelling) {
                filters["status"] = json!("Parked");
                assert_eq!(node_ids(&filtered(&ws, surface, None, &filters)), Vec::<&str>::new(), "{surface:?} {filters}");
            }
        }
    }
}

#[test]
fn an_unknown_project_in_the_filters_gives_an_empty_graph() {
    let ws = workspace();
    for surface in SURFACES {
        // `Deltoid` would shorten to DELT.
        for filters in ["ZZ", "Deltoid"].into_iter().flat_map(project_filters) {
            assert_eq!(node_ids(&filtered(&ws, surface, None, &filters)), Vec::<&str>::new(), "{surface:?} {filters}");
        }
    }
}

#[test]
fn the_project_parameter_wins_over_the_filters() {
    let ws = workspace();
    for surface in SURFACES {
        for filters in ["OTHR", "othr", "ZZ"].into_iter().flat_map(project_filters) {
            assert_eq!(node_ids(&filtered(&ws, surface, Some("delta"), &filters)), ["DELT-1", "DELT-2"], "{surface:?} {filters}");
        }
    }
}

#[test]
fn the_command_line_filter_takes_every_spelling() {
    let ws = workspace();
    let graph = |arguments: &[&str]| -> Value {
        let output = common::lotar_cmd()
            .unwrap()
            .args(["--tasks-dir", ws.tasks.to_str().unwrap(), "--format", "json", "task", "relationships", "graph"])
            .args(arguments)
            .output()
            .unwrap();
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{arguments:?}: {error} {output:?}"))
    };
    for spelling in SPELLINGS {
        assert_eq!(node_ids(&graph(&["--filter", &format!("project:{spelling}")])), ["DELT-1", "DELT-2"], "{spelling}");
    }
    assert_eq!(node_ids(&graph(&["--filter", "project:ZZ"])), Vec::<&str>::new());
    assert_eq!(node_ids(&graph(&["--project", "delt", "--filter", "project:OTHR"])), ["DELT-1", "DELT-2"]);
}
