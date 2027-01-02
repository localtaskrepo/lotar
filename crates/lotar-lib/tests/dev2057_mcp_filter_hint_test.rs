//! DEV-2057: the MCP lists name a misspelled filter in `query`, as
//! `lotar list` does, so it doesn't look like a real "nothing found".

use crate::common::env_mutex::EnvVarGuard;
use crate::common::mcp::{tool_call, tool_result};
use serde_json::{Value, json};

const TEXT: &str = r#""asignee:" is no filter, so it was searched as text. Did you mean "assignee:"?"#;
const FIELD: &str = r#"No ticket here has a field "asignee". Did you mean "assignee:"?"#;
const EMPTY_HINT: &str = r#""tag:" has no value, so it can't filter. Write the value right after the colon."#;
const OPERATOR: &str = r#""OR" between filters was searched as text. Filters are combined already: a ticket must match them all. Write several values of one filter in one: tag:a,b."#;
const PARENTHESES: &str = "Parentheses don't group filters: they are read as part of the words and values. Filters are combined already: a ticket must match them all. Write several values of one filter in one: tag:a,b.";
const BACKLOGS: [&str; 2] = ["sprint_backlog", "release_backlog"];

/// `CP` declares `iteration`, `OP` declares `wave`; `area` is on a listed
/// ticket, `zone` on an archived one and `room` on a deleted one.
fn workspace() -> (tempfile::TempDir, EnvVarGuard) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("CP")).unwrap();
    std::fs::create_dir_all(tasks.join("OP/@archive")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: CP\nissue:\n  states: [Todo, Done]\ncustom:\n  fields: [iteration, \"*\"]\n").unwrap();
    std::fs::write(tasks.join("OP/config.yml"), "custom:\n  fields: [wave, \"*\"]\n").unwrap();
    for (file, more) in [
        ("CP/1", "assignee: bob\ncustom_fields:\n  area: billing\n"),
        ("CP/2", "assignee: alice\n"),
        ("CP/3", "deleted_at: 2026-01-02T00:00:00Z\ncustom_fields:\n  room: x\n"),
        ("OP/1", "assignee: bob\n"),
        ("OP/@archive/2", "custom_fields:\n  zone: x\n"),
    ] {
        let ticket =
            format!("title: Hub page\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n{more}");
        std::fs::write(tasks.join(format!("{file}.yml")), ticket).unwrap();
    }
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap());
    (tmp, env)
}

fn list(tool: &str, query: &str) -> Value {
    tool_result(1, tool, &json!({"query": query}))
}

#[test]
fn an_empty_list_names_the_misspelled_filter() {
    let _ws = workspace();
    for (query, hint) in [
        ("asignee:bob", TEXT),
        ("asignee=bob", FIELD),
        ("created:>2026-01-01", r#""created:" is no filter, so it was searched as text. See the filters: lotar help list"#),
        ("floor=x", r#"No ticket here has a field "floor". See the filters: lotar help list"#),
        // Only a ticket of another project has it.
        ("area=billing project:OP", r#"No ticket here has a field "area". See the filters: lotar help list"#),
        ("tag:", EMPTY_HINT),
        ("status: todo", r#""status:" has no value, so it can't filter. Write the value right after the colon."#),
        ("assignee:bob OR assignee:alice", OPERATOR),
        ("(assignee:bob OR assignee:alice)", PARENTHESES),
        ("asignee:bob asignee=bob", &format!("{TEXT} {FIELD}")),
    ] {
        let found = list("task_list", query);
        assert_eq!((&found["total"], &found["message"]), (&json!(0), &json!(format!("No tasks match the filters. {hint}"))), "{query}");
        for tool in BACKLOGS {
            let found = list(tool, query);
            assert_eq!((&found["total"], &found["message"]), (&json!(0), &json!(hint)), "{tool} {query}");
        }
    }
}

#[test]
fn an_excluded_misspelled_filter_is_named_also_when_tickets_are_listed() {
    let _ws = workspace();
    for (query, hint) in [("-asignee:bob", TEXT), ("-asignee=bob", FIELD), ("-tag:", EMPTY_HINT)] {
        let found = list("task_list", query);
        assert_eq!((&found["total"], &found["message"]), (&json!(3), &json!(format!("Showing all 3 matching task(s). {hint}"))), "{query}");
        for tool in BACKLOGS {
            let found = tool_result(1, tool, &json!({"query": query, "limit": 1}));
            assert_eq!((&found["total"], &found["count"], &found["nextCursor"]), (&json!(3), &json!(1), &json!(1)), "{tool} {query}");
            assert_eq!(found["message"], json!(hint), "{tool} {query}");
        }
    }
}

#[test]
fn a_right_query_has_no_hint() {
    let _ws = workspace();
    for (query, message) in [
        ("assignee:carol", "No tasks match the filters."),
        ("giraffe", "No tasks match the filters."),
        // Declared, the second one by another project than the default one.
        ("iteration=w2", "No tasks match the filters."),
        ("wave=w2", "No tasks match the filters."),
        // On a listed, an archived and a deleted ticket.
        ("area=other", "No tasks match the filters."),
        ("zone=other", "No tasks match the filters."),
        ("room=other", "No tasks match the filters."),
        // Not close to a filter.
        ("-\"tag:\"", "Showing all 3 matching task(s)."),
        ("-error:42", "Showing all 3 matching task(s)."),
        ("", "Showing all 3 matching task(s)."),
    ] {
        assert_eq!(list("task_list", query)["message"], json!(message), "{query}");
        for tool in BACKLOGS {
            let found = list(tool, query);
            assert!(found.get("message").is_none(), "{tool} {query}: {found}");
        }
    }
    // `search` is plain search text.
    assert_eq!(tool_result(1, "task_list", &json!({"search": "asignee:bob"}))["message"], json!("No tasks match the filters."));
}

#[test]
fn the_list_stands_when_the_hint_cannot_be_worked_out() {
    let (tmp, _env) = workspace();
    // A done state the project doesn't have: its configuration is refused.
    std::fs::write(tmp.path().join(".tasks/OP/config.yml"), "issue:\n  done_states: [Nowhere]\n").unwrap();
    for tool in ["task_list", "sprint_backlog", "release_backlog"] {
        let answer = tool_call(1, tool, &json!({"query": "-asignee=bob project:OP"}));
        assert!(answer.get("error").is_none(), "{tool}: {answer}");
        let found: Value = serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(found["total"], 1, "{tool}: {found}");
        assert!(!found["message"].to_string().contains("No ticket here"), "{tool}: {found}");
    }
}

#[test]
fn a_missing_workspace_still_names_the_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().join(".tasks").to_str().unwrap());
    assert_eq!(list("sprint_backlog", "asignee:bob")["message"], json!(TEXT));
}
