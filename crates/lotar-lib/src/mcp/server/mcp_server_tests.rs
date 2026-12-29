use super::*;
use std::path::Path;
use std::sync::MutexGuard;
fn lock_var(var: &'static str) -> MutexGuard<'static, ()> {
    test_env::lock_var(var)
}

fn require_git_for_test() {
    static CAPABILITY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let available = *CAPABILITY.get_or_init(|| {
        let Ok(tmp) = tempfile::tempdir() else {
            return false;
        };
        let repo = tmp.path().join("repo");
        let gitconfig = tmp.path().join("gitconfig");
        if std::fs::create_dir(&repo).is_err() || std::fs::write(&gitconfig, "").is_err() {
            return false;
        }
        // Fresh child environment (DEV-79 review): an inherited absolute
        // GIT_DIR/GIT_WORK_TREE could direct `git init` outside this owned
        // probe directory before the artifact check runs. Only PATH and
        // owned HOME/config variables survive; Windows adds its bootstrap
        // variables.
        let mut command = std::process::Command::new("git");
        command
            .arg("init")
            .arg("--quiet")
            .arg(&repo)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", tmp.path())
            .env("USERPROFILE", tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path().join(".config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &gitconfig)
            .current_dir(tmp.path())
            .stdin(std::process::Stdio::null());
        #[cfg(windows)]
        for key in ["SystemRoot", "windir", "TEMP", "TMP", "COMSPEC"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command.output().map(|output| output.status.success() && repo.join(".git").exists()).unwrap_or(false)
    });
    assert!(available, "this test requires Git, but the runtime `git init` probe failed; failing closed instead of passing silently (DEV-79)");
}

fn seed_single_project_config(tasks_dir: &Path) {
    std::fs::create_dir_all(tasks_dir).unwrap();
    let config_yaml = r#"
default:
    project: MCP
members:
    - alice
    - bob
issue:
    tags:
        - cli
        - infra
custom:
    fields:
        - severity
        - impact
"#;
    std::fs::write(tasks_dir.join("config.yml"), config_yaml).unwrap();
}

fn field_hint<'a>(tool: &'a Value, field: &str) -> &'a Value {
    tool.get("hints").and_then(|h| h.get("fields")).and_then(|fields| fields.get(field)).unwrap_or_else(|| panic!("missing hint for field {field}"))
}

fn field_values(tool: &Value, field: &str) -> Vec<String> {
    field_hint(tool, field)
        .get("values")
        .and_then(|values| values.as_array())
        .unwrap_or_else(|| panic!("missing values array for field {field}"))
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect()
}

fn accepts_multiple(tool: &Value, field: &str) -> Option<bool> {
    field_hint(tool, field).get("acceptsMultiple").and_then(|flag| flag.as_bool())
}

fn tool_by_name<'a>(tools: &'a [Value], name: &str) -> &'a Value {
    tools.iter().find(|tool| tool.get("name").and_then(|v| v.as_str()) == Some(name)).unwrap_or_else(|| panic!("Missing tool {}", name))
}

fn tool_description(tool: &Value) -> &str {
    tool.get("description").and_then(|v| v.as_str()).unwrap_or_else(|| panic!("Missing description for tool"))
}

fn set_tasks_dir_env(tasks_dir: &Path) {
    test_env::set_tasks_dir(tasks_dir);
}

fn clear_tasks_dir_env() {
    test_env::clear_tasks_dir();
}

fn tool_response_payload(resp: &JsonRpcResponse) -> &Value {
    resp.result
        .as_ref()
        .unwrap_or_else(|| panic!("missing result payload"))
        .get("functionResponse")
        .and_then(|fr| fr.get("response"))
        .unwrap_or_else(|| panic!("missing functionResponse response"))
}

fn tool_content_entries(resp: &JsonRpcResponse) -> &[Value] {
    tool_response_payload(resp).get("content").and_then(|v| v.as_array()).unwrap_or_else(|| panic!("missing content array"))
}

fn first_tool_text(resp: &JsonRpcResponse) -> &str {
    tool_content_entries(resp).first().and_then(|entry| entry.get("text")).and_then(|v| v.as_str()).unwrap_or_else(|| panic!("missing text entry"))
}

fn parse_tool_payload(resp: &JsonRpcResponse) -> serde_json::Value {
    serde_json::from_str(first_tool_text(resp)).expect("tool payload should be valid json")
}

mod git_required {
    use super::*;

    #[test]
    fn tools_call_reference_add_and_remove() {
        let _lock = lock_var("LOTAR_TASKS_DIR");
        // Sandboxes that forbid creating `.git` cannot run this test; the
        // build-time cfg normally compiles it out, but cargo's TMPDIR redirect
        // can fool that probe, so require the real capability and fail closed.
        require_git_for_test();
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        seed_single_project_config(&tasks_dir);

        // Make repo root discoverable for file/code references.
        std::fs::create_dir_all(tmp.path().join(".git")).unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/example.rs"), "fn main() {}\n").unwrap();

        set_tasks_dir_env(&tasks_dir);

        // Create a task
        let create_args = json!({
            "name": "task_create",
            "arguments": { "title": "MCP References", "project": "MCP" }
        });
        let create_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(30)), method: "tools/call".into(), params: create_args };
        let create_resp = dispatch(create_req);
        assert!(create_resp.error.is_none(), "task_create failed");
        let task_json = parse_tool_payload(&create_resp);
        let id = task_json.get("task").and_then(|task| task.get("id")).and_then(|v| v.as_str()).unwrap().to_string();

        // Add link reference
        let add_link_args = json!({
            "name": "task_reference_add",
            "arguments": { "id": id, "kind": "link", "value": "https://example.com" }
        });
        let add_link_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(31)), method: "tools/call".into(), params: add_link_args };
        let add_link_resp = dispatch(add_link_req);
        assert!(add_link_resp.error.is_none(), "task_reference_add link failed");
        let payload = parse_tool_payload(&add_link_resp);
        assert!(payload.get("changed").and_then(|v| v.as_bool()).unwrap());

        // Add file reference
        let add_file_args = json!({
            "name": "task_reference_add",
            "arguments": { "id": payload.get("id").and_then(|v| v.as_str()).unwrap(), "kind": "file", "value": "src/example.rs" }
        });
        let add_file_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(32)), method: "tools/call".into(), params: add_file_args };
        let add_file_resp = dispatch(add_file_req);
        assert!(add_file_resp.error.is_none(), "task_reference_add file failed");

        // Add code reference
        let add_code_args = json!({
            "name": "task_reference_add",
            "arguments": { "id": payload.get("id").and_then(|v| v.as_str()).unwrap(), "kind": "code", "value": "src/example.rs#1" }
        });
        let add_code_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(33)), method: "tools/call".into(), params: add_code_args };
        let add_code_resp = dispatch(add_code_req);
        assert!(add_code_resp.error.is_none(), "task_reference_add code failed");
        let payload = parse_tool_payload(&add_code_resp);
        let refs = payload.get("task").and_then(|t| t.get("references")).and_then(|v| v.as_array()).cloned().unwrap_or_default();
        assert!(refs.iter().any(|r| { r.get("link").and_then(|v| v.as_str()).is_some_and(|s| s == "https://example.com") }));
        assert!(refs.iter().any(|r| { r.get("file").and_then(|v| v.as_str()).is_some_and(|s| s == "src/example.rs") }));
        assert!(refs.iter().any(|r| { r.get("code").and_then(|v| v.as_str()).is_some_and(|s| s == "src/example.rs#1") }));

        // Remove code reference
        let remove_code_args = json!({
            "name": "task_reference_remove",
            "arguments": { "id": payload.get("id").and_then(|v| v.as_str()).unwrap(), "kind": "code", "value": "src/example.rs#1" }
        });
        let remove_code_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(34)), method: "tools/call".into(), params: remove_code_args };
        let remove_code_resp = dispatch(remove_code_req);
        assert!(remove_code_resp.error.is_none(), "task_reference_remove code failed");
        let payload = parse_tool_payload(&remove_code_resp);
        let refs = payload.get("task").and_then(|t| t.get("references")).and_then(|v| v.as_array()).cloned().unwrap_or_default();
        assert!(!refs.iter().any(|r| { r.get("code").and_then(|v| v.as_str()).is_some_and(|s| s == "src/example.rs#1") }));
    }
}

#[test]
fn tools_call_update_delete_list_and_invalid_enum() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    // Set test-specific LOTAR_TASKS_DIR
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }

    // Create a task
    let create_args = json!({
        "name": "task_create",
        "arguments": { "title": "MCP Update", "project": "MCP" }
    });
    let create_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(10)), method: "tools/call".into(), params: create_args };
    let create_resp = dispatch(create_req);
    assert!(create_resp.error.is_none(), "task_create failed");
    let task_json = parse_tool_payload(&create_resp);
    let id = task_json.get("task").and_then(|task| task.get("id")).and_then(|v| v.as_str()).unwrap().to_string();

    // Update the task. `project` is not an advertised task_update argument
    // (the project is derived from the task id); the schema layer rejects it.
    let update_args = json!({
        "name": "task_update",
        "arguments": { "id": id, "patch": { "title": "Updated Title" } }
    });
    let update_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(11)), method: "tools/call".into(), params: update_args };
    let update_resp = dispatch(update_req);
    if update_resp.error.is_some() {
        // Print tree to help debug
        fn print_dir_tree<P: AsRef<std::path::Path>>(path: P, indent: usize) {
            let path = path.as_ref();
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    eprintln!("{0:indent$}{1}", "", name, indent = indent);
                    if p.is_dir() {
                        print_dir_tree(&p, indent + 2);
                    }
                }
            }
        }
        eprintln!("Update failed; .tasks tree:");
        print_dir_tree(&tasks_dir, 2);
    }
    assert!(update_resp.error.is_none(), "task_update failed: {:?}", update_resp.error);
    let updated_json = parse_tool_payload(&update_resp);
    assert_eq!(updated_json.get("title").unwrap(), "Updated Title");

    // List tasks
    let list_args = json!({ "name": "task_list", "arguments": { "project": "MCP" } });
    let list_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(12)), method: "tools/call".into(), params: list_args };
    let list_resp = dispatch(list_req);
    assert!(list_resp.error.is_none(), "task_list failed");
    let payload = parse_tool_payload(&list_resp);
    assert!(payload.get("hasMore").and_then(|v| v.as_bool()).is_some());
    let listed_tasks = payload.get("tasks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert!(listed_tasks.iter().any(|t| t.get("id").unwrap() == &serde_json::Value::String(id.clone())));

    // Delete the task (default soft delete): structured payload with
    // deleted/hard/warnings so callers can discover retained attachments
    // and incoming relationships without parsing human text.
    let delete_args = json!({ "name": "task_delete", "arguments": { "id": id, "project": "MCP" } });
    let delete_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(13)), method: "tools/call".into(), params: delete_args };
    let delete_resp = dispatch(delete_req);
    assert!(delete_resp.error.is_none(), "task_delete failed");
    let del_payload = parse_tool_payload(&delete_resp);
    assert_eq!(del_payload.get("deleted"), Some(&json!(true)));
    assert_eq!(del_payload.get("hard"), Some(&json!(false)));
    assert!(del_payload.get("warnings").and_then(|v| v.as_array()).is_some(), "task_delete payload must carry a warnings array");

    // Negative test: invalid priority
    let bad_args = json!({ "name": "task_create", "arguments": { "title": "bad", "project": "MCP", "priority": "NOT_A_PRIORITY" } });
    let bad_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(14)), method: "tools/call".into(), params: bad_args };
    let bad_resp = dispatch(bad_req);
    let error = bad_resp.error.as_ref().expect("Expected error for invalid priority");
    let msg = error.message.to_lowercase();
    assert!(msg.contains("priority"));
    let data = error.data.as_ref().expect("priority error data");
    assert_eq!(data.get("field").and_then(|v| v.as_str()), Some("priority"));
    let suggestions = data.get("suggestions").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert!(suggestions.iter().any(|val| val.as_str() == Some("Low")), "expected priority suggestions");

    // Negative test: invalid type
    let bad_type_args = json!({ "name": "task_create", "arguments": { "title": "bad", "project": "MCP", "type": "NOT_A_TYPE" } });
    let bad_type_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(15)), method: "tools/call".into(), params: bad_type_args };
    let bad_type_resp = dispatch(bad_type_req);
    let error = bad_type_resp.error.as_ref().expect("Expected error for invalid type");
    let msg = error.message.to_lowercase();
    assert!(msg.contains("type"));
    let data = error.data.as_ref().expect("type error data");
    assert_eq!(data.get("field").and_then(|v| v.as_str()), Some("type"));

    // Negative test: invalid status during task_update
    let recreate_req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(16)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": {"title": "Status repro", "project": "MCP"}
        }),
    };
    let recreate_resp = dispatch(recreate_req);
    assert!(recreate_resp.error.is_none(), "recreate task failed");
    let recreate_json = parse_tool_payload(&recreate_resp);
    let recreated_id = recreate_json.get("task").and_then(|task| task.get("id")).and_then(|v| v.as_str()).expect("recreated id");
    let bad_status_req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(17)),
        method: "task/update".into(),
        params: json!({"id": recreated_id, "patch": {"status": "NOT_A_STATUS"}}),
    };
    let bad_status_resp = dispatch(bad_status_req);
    let error = bad_status_resp.error.as_ref().expect("Expected status validation error");
    assert!(error.message.to_ascii_lowercase().contains("status"));
    let data = error.data.as_ref().expect("status error data");
    assert_eq!(data.get("field").and_then(|v| v.as_str()), Some("status"));

    clear_tasks_dir_env();
}

#[test]
fn tools_call_soft_delete_restore_and_deletion_views() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }

    let create = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(1)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": { "title": "DEV92 lifecycle", "project": "MCP" }
        }),
    });
    assert!(create.error.is_none(), "task_create failed");
    let id = parse_tool_payload(&create).get("task").and_then(|task| task.get("id")).and_then(|v| v.as_str()).unwrap().to_string();

    // Default delete is soft: structured payload, no warnings.
    let del = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(2)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_delete",
            "arguments": { "id": id, "project": "MCP" }
        }),
    });
    assert!(del.error.is_none(), "task_delete failed");
    let payload = parse_tool_payload(&del);
    assert_eq!(payload.get("deleted"), Some(&json!(true)));
    assert_eq!(payload.get("hard"), Some(&json!(false)));
    assert_eq!(payload.get("warnings").and_then(|v| v.as_array()).map(Vec::len), Some(0), "soft delete must not warn");

    // task_get excludes the soft-deleted task by default (converted
    // domain failure -> isError result, not a protocol error).
    let get_active = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(3)),
        method: "tools/call".into(),
        params: json!({ "name": "task_get", "arguments": { "id": id } }),
    });
    assert!(get_active.error.is_none());
    assert_eq!(tool_response_payload(&get_active).get("isError"), Some(&json!(true)), "deleted task must not resolve without include_deleted");

    // include_deleted resolves it and exposes deleted_at.
    let get_deleted = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(4)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_get",
            "arguments": { "id": id, "include_deleted": true }
        }),
    });
    assert!(get_deleted.error.is_none());
    let dto = parse_tool_payload(&get_deleted);
    assert!(dto.get("deleted_at").and_then(|v| v.as_str()).is_some(), "soft-deleted DTO must carry deleted_at");

    // task_list deletion views: active hides, deleted/all show.
    let listed_ids = |deletion: Option<&str>| {
        let mut arguments = json!({ "project": "MCP" });
        if let Some(value) = deletion {
            arguments["deletion"] = json!(value);
        }
        let resp = dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(5)),
            method: "tools/call".into(),
            params: json!({ "name": "task_list", "arguments": arguments }),
        });
        assert!(resp.error.is_none(), "task_list failed");
        parse_tool_payload(&resp)
            .get("tasks")
            .and_then(|v| v.as_array())
            .map(|tasks| tasks.iter().map(|t| t.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string()).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    assert!(!listed_ids(None).contains(&id), "active view hides");
    assert!(listed_ids(Some("deleted")).contains(&id), "deleted view shows");
    assert!(listed_ids(Some("all")).contains(&id), "all view shows");
    assert!(listed_ids(Some("active")).is_empty(), "active view explicit");

    // Strict enum: unknown deletion value is invalid params.
    let bogus = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(6)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_list",
            "arguments": { "project": "MCP", "deletion": "bogus" }
        }),
    });
    let error = bogus.error.expect("deletion typo must be rejected");
    assert_eq!(error.code, -32602);

    // Restore returns the DTO with deleted_at cleared and the task
    // reappears in the active view.
    let restore = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(7)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_restore",
            "arguments": { "id": id, "project": "MCP" }
        }),
    });
    assert!(restore.error.is_none(), "task_restore failed");
    let restored = parse_tool_payload(&restore);
    assert!(restored.get("deleted_at").map(|v| v.is_null()).unwrap_or(true), "restored DTO must have deleted_at null or omitted");
    assert!(listed_ids(None).contains(&id), "active view shows restored task");

    clear_tasks_dir_env();
}

#[test]
fn tools_call_hard_delete_reports_warnings_and_is_final() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }

    let create = |title: &str, req_id: i64| {
        dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(req_id)),
            method: "tools/call".into(),
            params: json!({
                "name": "task_create",
                "arguments": { "title": title, "project": "MCP" }
            }),
        })
    };
    let id_of = |resp: &JsonRpcResponse| parse_tool_payload(resp).get("task").and_then(|task| task.get("id")).and_then(|v| v.as_str()).unwrap().to_string();
    let target = id_of(&create("hard delete target", 1));
    let dependent = id_of(&create("dependent task", 2));

    // dependent -> depends_on target: hard-deleting target must surface
    // the incoming relationship as a structured warning.
    let link = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(3)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_update",
            "arguments": {
                "id": dependent,
                "patch": { "relationships": { "depends_on": [target.clone()] } }
            }
        }),
    });
    assert!(link.error.is_none(), "relationship patch failed");

    let del = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(4)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_delete",
            "arguments": { "id": target, "project": "MCP", "hard": true }
        }),
    });
    assert!(del.error.is_none(), "hard task_delete failed");
    let payload = parse_tool_payload(&del);
    assert_eq!(payload.get("deleted"), Some(&json!(true)));
    assert_eq!(payload.get("hard"), Some(&json!(true)));
    let warnings = payload.get("warnings").and_then(|v| v.as_array()).expect("hard delete payload must carry warnings");
    assert!(
        warnings.iter().any(|w| w.as_str().is_some_and(|text| text.contains(&dependent))),
        "warnings must name the incoming relationship from {dependent}: {warnings:?}"
    );

    // Hard deletion is final: no tombstone resolves even with
    // include_deleted, and restore cannot bring it back.
    let get_deleted = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(5)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_get",
            "arguments": { "id": target, "include_deleted": true }
        }),
    });
    assert!(get_deleted.error.is_none());
    assert_eq!(tool_response_payload(&get_deleted).get("isError"), Some(&json!(true)), "hard-deleted task must not resolve");
    let restore = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(6)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_restore",
            "arguments": { "id": target, "project": "MCP" }
        }),
    });
    assert!(restore.error.is_none());
    assert_eq!(tool_response_payload(&restore).get("isError"), Some(&json!(true)), "restore of a hard-deleted task must fail as a domain error");

    clear_tasks_dir_env();
}

#[test]
fn project_list_is_paginated() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    seed_single_project_config(&tasks_dir);

    // Seed multiple project dirs so ProjectService::list has something to return.
    std::fs::create_dir_all(tasks_dir.join("APP")).unwrap();
    std::fs::create_dir_all(tasks_dir.join("CORE")).unwrap();

    set_tasks_dir_env(&tasks_dir);

    // First page
    let list_req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(201)),
        method: "tools/call".into(),
        params: json!({ "name": "project_list", "arguments": { "limit": 1 } }),
    };
    let list_resp = dispatch(list_req);
    assert!(list_resp.error.is_none(), "project_list failed");
    let payload = parse_tool_payload(&list_resp);
    assert_eq!(payload.get("status").and_then(|v| v.as_str()), Some("ok"));
    assert_eq!(payload.get("total").and_then(|v| v.as_u64()), Some(2));
    assert_eq!(payload.get("count").and_then(|v| v.as_u64()), Some(1));
    assert_eq!(payload.get("limit").and_then(|v| v.as_u64()), Some(1));
    assert_eq!(payload.get("cursor").and_then(|v| v.as_u64()), Some(0));
    assert_eq!(payload.get("hasMore").and_then(|v| v.as_bool()), Some(true));

    let next_cursor = payload.get("nextCursor").and_then(|v| v.as_str()).expect("expected nextCursor");

    let first_page = payload.get("projects").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert_eq!(first_page.len(), 1);

    // Second page (use cursor)
    let list_req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(202)),
        method: "tools/call".into(),
        params: json!({ "name": "project_list", "arguments": { "limit": 1, "cursor": next_cursor } }),
    };
    let list_resp = dispatch(list_req);
    assert!(list_resp.error.is_none(), "project_list second page failed");
    let payload = parse_tool_payload(&list_resp);
    assert_eq!(payload.get("total").and_then(|v| v.as_u64()), Some(2));
    assert_eq!(payload.get("count").and_then(|v| v.as_u64()), Some(1));
    assert_eq!(payload.get("hasMore").and_then(|v| v.as_bool()), Some(false));
    assert!(payload.get("nextCursor").is_some_and(|v| v.is_null()));

    let second_page = payload.get("projects").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert_eq!(second_page.len(), 1);

    // Offset alias should behave the same as cursor.
    let list_req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(203)),
        method: "tools/call".into(),
        params: json!({ "name": "project_list", "arguments": { "limit": 1, "offset": 1 } }),
    };
    let list_resp = dispatch(list_req);
    assert!(list_resp.error.is_none(), "project_list offset alias failed");
    let payload = parse_tool_payload(&list_resp);
    assert_eq!(payload.get("cursor").and_then(|v| v.as_u64()), Some(1));
    let page = payload.get("projects").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert_eq!(page.len(), 1);

    clear_tasks_dir_env();
}

#[test]
fn task_list_pagination_includes_message_and_pages() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    seed_single_project_config(&tasks_dir);
    set_tasks_dir_env(&tasks_dir);

    // Seed 3 tasks so we can assert middle/last-page behavior with a page size of 2.
    for i in 0..3 {
        let create_req = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(900 + i)),
            method: "tools/call".into(),
            params: json!({
                "name": "task_create",
                "arguments": { "title": format!("Pagination task {i}"), "project": "MCP" }
            }),
        };
        let create_resp = dispatch(create_req);
        assert!(create_resp.error.is_none(), "task_create failed: {:?}", create_resp.error);
    }

    // First page
    let first = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(910)),
        method: "tools/call".into(),
        params: json!({ "name": "task_list", "arguments": { "project": "MCP", "limit": 2 } }),
    });
    assert!(first.error.is_none(), "task_list failed: {:?}", first.error);
    let payload = parse_tool_payload(&first);
    assert_eq!(payload.get("total").and_then(|v| v.as_u64()), Some(3));
    assert_eq!(payload.get("count").and_then(|v| v.as_u64()), Some(2));
    assert_eq!(payload.get("limit").and_then(|v| v.as_u64()), Some(2));
    assert_eq!(payload.get("cursor").and_then(|v| v.as_u64()), Some(0));
    assert_eq!(payload.get("page").and_then(|v| v.as_u64()), Some(1));
    assert_eq!(payload.get("totalPages").and_then(|v| v.as_u64()), Some(2));
    assert_eq!(payload.get("hasMore").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(payload.get("nextCursor").and_then(|v| v.as_u64()), Some(2));
    let message = payload.get("message").and_then(|v| v.as_str()).expect("message must be present");
    assert!(message.contains("page 1 of 2") && message.contains("cursor=2"), "message should call out next cursor: {message}");

    // Last page (using the returned cursor)
    let last = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(911)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_list",
            "arguments": { "project": "MCP", "limit": 2, "cursor": 2 }
        }),
    });
    assert!(last.error.is_none(), "task_list (last page) failed");
    let payload = parse_tool_payload(&last);
    assert_eq!(payload.get("count").and_then(|v| v.as_u64()), Some(1));
    assert_eq!(payload.get("page").and_then(|v| v.as_u64()), Some(2));
    assert_eq!(payload.get("totalPages").and_then(|v| v.as_u64()), Some(2));
    assert_eq!(payload.get("hasMore").and_then(|v| v.as_bool()), Some(false));
    assert!(payload.get("nextCursor").is_some_and(|v| v.is_null()));
    let message = payload.get("message").and_then(|v| v.as_str()).expect("message must be present on last page");
    assert!(message.contains("last page"), "last page message should mention it: {message}");

    // At and past the end: no tasks, and the message must not claim a range or page.
    for cursor in [3, 9] {
        let past = dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(912)),
            method: "tools/call".into(),
            params: json!({
                "name": "task_list",
                "arguments": { "project": "MCP", "limit": 2, "cursor": cursor }
            }),
        });
        assert!(past.error.is_none(), "task_list (cursor {cursor}) failed");
        let payload = parse_tool_payload(&past);
        assert_eq!(payload["message"], format!("No tasks at cursor {cursor} (total 3). Call task_list again with cursor=0 for the first page."));
        assert_eq!(payload["tasks"], json!([]));
        assert_eq!(payload["count"], 0);
        assert_eq!(payload["total"], 3);
        assert_eq!(payload["cursor"], 3);
        assert_eq!(payload["limit"], 2);
        assert_eq!(payload["page"], 2);
        assert_eq!(payload["totalPages"], 2);
        assert_eq!(payload["hasMore"], false);
        assert!(payload["nextCursor"].is_null());
    }

    clear_tasks_dir_env();
}

#[test]
fn task_list_tool_description_documents_pagination() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    seed_single_project_config(&tasks_dir);
    set_tasks_dir_env(&tasks_dir);

    let resp = dispatch(JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(1)), method: "tools/list".into(), params: json!({}) });
    assert!(resp.error.is_none(), "tools/list failed: {:?}", resp.error);
    let result = resp.result.expect("tools/list result");
    let tools = result.get("tools").and_then(|v| v.as_array()).cloned().expect("tools array");
    let task_list = tool_by_name(&tools, "task_list");
    let description = tool_description(task_list);
    assert!(description.contains("PAGINATION"), "task_list description should explain pagination, got: {description}");
    assert!(
        description.contains("hasMore") && description.contains("nextCursor"),
        "task_list description should reference hasMore + nextCursor, got: {description}"
    );

    clear_tasks_dir_env();
}

#[test]
fn task_list_has_descriptions_name_every_has_value() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    seed_single_project_config(&tasks_dir);
    set_tasks_dir_env(&tasks_dir);

    let resp = dispatch(JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(1)), method: "tools/list".into(), params: json!({}) });
    assert!(resp.error.is_none(), "tools/list failed: {:?}", resp.error);
    let result = resp.result.expect("tools/list result");
    let tools = result.get("tools").and_then(|v| v.as_array()).cloned().expect("tools array");
    let task_list = tool_by_name(&tools, "task_list");
    let has = task_list.pointer("/inputSchema/properties/has").expect("has property");
    let has_description = has.get("description").and_then(Value::as_str).expect("has description");
    let tool_csv = tool_description(task_list).split("has (CSV of ").nth(1).and_then(|rest| rest.split(')').next()).expect("tool description lists has values");
    let values: Vec<&str> = has.pointer("/items/enum").and_then(Value::as_array).expect("has enum").iter().filter_map(Value::as_str).collect();
    assert!(values.contains(&"sprint"), "has enum should offer sprint, got: {values:?}");
    for value in values {
        assert!(has_description.contains(value), "has description should name {value}, got: {has_description}");
        assert!(tool_csv.split(',').any(|listed| listed == value), "task_list description should list has value {value}, got: {tool_csv}");
    }

    clear_tasks_dir_env();
}

#[test]
fn tools_list_reports_enum_hints_with_single_project() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::create_dir_all(tasks_dir.join("MCP")).unwrap();
    let config_yaml = r#"
default:
    project: MCP
members:
    - alice
    - bob
issue:
    tags:
        - cli
        - infra
custom:
    fields:
        - severity
        - impact
"#;
    std::fs::write(tasks_dir.join("config.yml"), config_yaml).unwrap();
    set_tasks_dir_env(&tasks_dir);

    let req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(99)), method: "tools/list".into(), params: json!({}) };
    let resp = dispatch(req);
    assert!(resp.error.is_none(), "tools/list failed: {:?}", resp.error);
    let tools = resp.result.as_ref().and_then(|value| value.get("tools")).and_then(|value| value.as_array()).expect("tools array available");

    let task_create = tools.iter().find(|tool| tool.get("name").and_then(|v| v.as_str()) == Some("task_create")).expect("task_create tool present");
    assert_eq!(field_values(task_create, "priority"), vec!["Low", "Medium", "High"]);
    assert_eq!(field_values(task_create, "type"), vec!["Feature", "Bug", "Chore", "Epic"]);
    assert_eq!(field_values(task_create, "project"), vec!["MCP"]);
    assert_eq!(field_values(task_create, "reporter"), vec!["alice", "bob"]);
    assert_eq!(field_values(task_create, "assignee"), vec!["alice", "bob"]);
    assert_eq!(field_values(task_create, "tags"), vec!["cli", "infra"]);
    assert_eq!(accepts_multiple(task_create, "tags"), Some(true));
    assert_eq!(field_values(task_create, "custom_fields"), vec!["severity", "impact"]);

    let task_list = tools.iter().find(|tool| tool.get("name").and_then(|v| v.as_str()) == Some("task_list")).expect("task_list tool present");
    assert_eq!(field_values(task_list, "status"), vec!["Todo", "InProgress", "NeedsReview", "Done"]);
    assert_eq!(accepts_multiple(task_list, "status"), Some(true));
    assert_eq!(field_values(task_list, "assignee"), vec!["alice", "bob"]);
    assert_eq!(field_values(task_list, "project"), vec!["MCP"]);

    let sprint_backlog = tools.iter().find(|tool| tool.get("name").and_then(|v| v.as_str()) == Some("sprint_backlog")).expect("sprint_backlog tool present");
    assert_eq!(field_values(sprint_backlog, "assignee"), vec!["alice", "bob"]);

    let config_show = tools.iter().find(|tool| tool.get("name").and_then(|v| v.as_str()) == Some("config_show")).expect("config_show tool present");
    assert_eq!(field_values(config_show, "project"), vec!["MCP"]);

    clear_tasks_dir_env();
}

#[test]
fn tools_list_names_custom_field_types() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("MCP")).unwrap();
    let config_yaml = r#"
default:
    project: MCP
custom:
    fields:
        - severity
        - { name: affects, type: version }
"#;
    std::fs::write(tasks_dir.join("config.yml"), config_yaml).unwrap();
    set_tasks_dir_env(&tasks_dir);

    let req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(98)), method: "tools/list".into(), params: json!({}) };
    let resp = dispatch(req);
    assert!(resp.error.is_none(), "tools/list failed: {:?}", resp.error);
    let tools = resp.result.as_ref().and_then(|value| value.get("tools")).and_then(|value| value.as_array()).expect("tools array available");

    for (name, field) in [("task_create", "custom_fields"), ("task_update", "patch.custom_fields"), ("task_list", "custom_fields")] {
        let tool = tool_by_name(tools, name);
        assert_eq!(field_values(tool, field), vec!["severity", "affects"], "{name}");
        assert_eq!(field_hint(tool, field).get("types"), Some(&json!({"affects": "version"})), "{name}");
    }
    assert!(tool_description(tool_by_name(tools, "task_create")).contains("Available custom fields: severity, affects (version)."));

    clear_tasks_dir_env();
}

#[test]
fn tools_list_skips_enum_hints_with_multiple_projects() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("AAA")).unwrap();
    std::fs::create_dir_all(tasks_dir.join("BBB")).unwrap();
    set_tasks_dir_env(&tasks_dir);

    let req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(100)), method: "tools/list".into(), params: json!({}) };
    let resp = dispatch(req);
    assert!(resp.error.is_none(), "tools/list failed: {:?}", resp.error);
    let tools = resp.result.as_ref().and_then(|value| value.get("tools")).and_then(|value| value.as_array()).expect("tools array available");

    let task_create = tools.iter().find(|tool| tool.get("name").and_then(|v| v.as_str()) == Some("task_create")).expect("task_create tool present");
    assert!(task_create.get("hints").is_none(), "hints should be absent for task_create when multiple projects exist");

    let task_list = tools.iter().find(|tool| tool.get("name").and_then(|v| v.as_str()) == Some("task_list")).expect("task_list tool present");
    assert!(task_list.get("hints").is_none(), "task_list hints should be absent when multiple projects");

    clear_tasks_dir_env();
}

#[test]
fn tool_descriptions_list_available_values_when_unambiguous() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::create_dir_all(tasks_dir.join("MCP")).unwrap();
    let config_yaml = r#"
default:
  project: MCP
members:
  - alice
  - bob
issue:
  tags:
    - cli
    - infra
custom:
  fields:
    - severity
    - impact
"#;
    std::fs::write(tasks_dir.join("config.yml"), config_yaml).unwrap();
    set_tasks_dir_env(&tasks_dir);

    let req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(321)), method: "tools/list".into(), params: json!({}) };
    let resp = dispatch(req);
    assert!(resp.error.is_none(), "tools/list failed: {:?}", resp.error);
    let tools = resp.result.as_ref().and_then(|value| value.get("tools")).and_then(|value| value.as_array()).expect("tools array available");

    let task_create_desc = tool_description(tool_by_name(tools, "task_create"));
    assert!(task_create_desc.contains("Available projects: MCP."));
    assert!(task_create_desc.contains("Available priorities: Low, Medium, High."));
    assert!(task_create_desc.contains("Available members: alice, bob."));
    assert!(task_create_desc.contains("Available tags: cli, infra."));

    let task_list_desc = tool_description(tool_by_name(tools, "task_list"));
    assert!(task_list_desc.contains("Available statuses: Todo, InProgress, NeedsReview, Done."));

    let config_show_desc = tool_description(tool_by_name(tools, "config_show"));
    assert!(config_show_desc.contains("Available projects: MCP."));

    clear_tasks_dir_env();
}

#[test]
fn tool_descriptions_remain_static_with_multiple_projects() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("AAA")).unwrap();
    std::fs::create_dir_all(tasks_dir.join("BBB")).unwrap();
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }

    let req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(322)), method: "tools/list".into(), params: json!({}) };
    let resp = dispatch(req);
    assert!(resp.error.is_none(), "tools/list failed: {:?}", resp.error);
    let tools = resp.result.as_ref().and_then(|value| value.get("tools")).and_then(|value| value.as_array()).expect("tools array available");

    let task_create_desc = tool_description(tool_by_name(tools, "task_create"));
    assert!(!task_create_desc.contains("Available"));

    let project_list_desc = tool_description(tool_by_name(tools, "project_list"));
    assert!(!project_list_desc.contains("Available"));

    unsafe {
        std::env::remove_var("LOTAR_TASKS_DIR");
    }
}

#[test]
fn task_create_response_includes_metadata_and_enum_hints() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    seed_single_project_config(&tasks_dir);
    std::fs::create_dir_all(tasks_dir.join("MCP")).unwrap();
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }

    let req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(400)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": {
                "title": "Metadata",
                "project": "MCP"
            }
        }),
    };
    let resp = dispatch(req);
    assert!(resp.error.is_none(), "task_create failed: {:?}", resp.error);
    let payload = parse_tool_payload(&resp);
    let metadata = payload.get("metadata").and_then(|value| value.as_object()).expect("metadata present");
    let applied = metadata.get("appliedDefaults").and_then(|value| value.as_array()).expect("appliedDefaults array");
    let fields: Vec<&str> = applied.iter().filter_map(|entry| entry.get("field").and_then(|value| value.as_str())).collect();
    assert!(fields.contains(&"priority"));
    assert!(fields.contains(&"status"));
    assert!(fields.contains(&"type"));
    let enum_hints = metadata.get("enumHints").and_then(|value| value.as_object()).expect("enumHints present");
    let projects = enum_hints.get("projects").and_then(|value| value.as_array()).expect("projects array present");
    assert_eq!(projects[0].as_str(), Some("MCP"));

    unsafe {
        std::env::remove_var("LOTAR_TASKS_DIR");
    }
}

#[test]
fn task_list_payload_includes_enum_hints() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    seed_single_project_config(&tasks_dir);
    std::fs::create_dir_all(tasks_dir.join("MCP")).unwrap();
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }

    // Ensure storage initialized by creating one task
    let create_req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(401)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": {
                "title": "List Hints",
                "project": "MCP"
            }
        }),
    };
    let create_resp = dispatch(create_req);
    assert!(create_resp.error.is_none(), "seed create failed");

    let list_req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(402)), method: "task/list".into(), params: json!({ "project": "MCP" }) };
    let list_resp = dispatch(list_req);
    assert!(list_resp.error.is_none(), "task/list failed");
    let content = list_resp.result.as_ref().and_then(|value| value.get("content")).and_then(|value| value.as_array()).expect("content array present");
    let payload_text = content[0].get("text").and_then(|value| value.as_str()).expect("text payload available");
    let payload: serde_json::Value = serde_json::from_str(payload_text).unwrap();
    let enum_hints = payload.get("enumHints").and_then(|value| value.as_object()).expect("enumHints present");
    assert!(enum_hints.get("statuses").is_some());
    let projects = enum_hints.get("projects").and_then(|value| value.as_array()).expect("projects array present");
    assert_eq!(projects[0].as_str(), Some("MCP"));

    unsafe {
        std::env::remove_var("LOTAR_TASKS_DIR");
    }
}

#[test]
fn sprint_backlog_payload_includes_enum_hints() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    seed_single_project_config(&tasks_dir);
    std::fs::create_dir_all(tasks_dir.join("MCP")).unwrap();
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }

    let req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(403)), method: "sprint/backlog".into(), params: json!({ "project": "MCP" }) };
    let resp = dispatch(req);
    assert!(resp.error.is_none(), "sprint/backlog failed");
    let content = resp.result.as_ref().and_then(|value| value.get("content")).and_then(|value| value.as_array()).expect("content array present");
    let payload_text = content[0].get("text").and_then(|value| value.as_str()).expect("text payload available");
    let payload: serde_json::Value = serde_json::from_str(payload_text).unwrap();
    let enum_hints = payload.get("enumHints").and_then(|value| value.as_object()).expect("enumHints present");
    assert!(enum_hints.get("priorities").is_some());
    let projects = enum_hints.get("projects").and_then(|value| value.as_array()).expect("projects array present");
    assert_eq!(projects[0].as_str(), Some("MCP"));

    unsafe {
        std::env::remove_var("LOTAR_TASKS_DIR");
    }
}

#[test]
fn schema_discover_filters_tools_case_insensitively() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: Demo\n").unwrap();
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }

    let req = JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(201)), method: "schema/discover".into(), params: json!({ "tool": "TASK_CREATE" }) };
    let resp = dispatch(req);
    assert!(resp.error.is_none(), "schema/discover failed: {:?}", resp.error);
    let content = resp.result.as_ref().and_then(|value| value.get("content")).and_then(|value| value.as_array()).expect("content array present");
    let text = content[0].get("text").and_then(|value| value.as_str()).expect("text payload present");
    let payload: serde_json::Value = serde_json::from_str(text).expect("valid payload json");
    assert_eq!(payload.get("toolCount").and_then(|v| v.as_u64()), Some(1));
    let tools = payload.get("tools").and_then(|value| value.as_array()).expect("tools array present");
    assert_eq!(tools.len(), 1, "expected only filtered tool");
    assert_eq!(tools[0].get("name").and_then(|value| value.as_str()), Some("task_create"));

    unsafe {
        std::env::remove_var("LOTAR_TASKS_DIR");
    }
}

#[test]
fn normalize_method_supports_underscore_aliases() {
    assert_eq!(normalize_method("tools/call"), "tools/call");
    assert_eq!(normalize_method("tools_call"), "tools/call");
    assert_eq!(normalize_method("initialize"), "initialize");
    assert_eq!(normalize_method("task_create"), "task/create");
}

#[test]
fn event_affects_tooling_triggers_for_root_and_config() {
    let tasks_dir = std::path::PathBuf::from("/tmp/lotar/.tasks");
    let root_event = vec![tasks_dir.clone()];
    assert!(event_affects_tooling(&root_event, tasks_dir.as_path()));

    let config_event = vec![tasks_dir.join("MCP").join("config.yml")];
    assert!(event_affects_tooling(&config_event, tasks_dir.as_path()));

    let project_create = vec![tasks_dir.join("DOCS")];
    assert!(event_affects_tooling(&project_create, tasks_dir.as_path()));

    assert!(event_affects_tooling(&[], tasks_dir.as_path()));
}

#[test]
fn event_affects_tooling_ignores_nested_task_files() {
    let tasks_dir = std::path::PathBuf::from("/tmp/lotar/.tasks");
    let nested_task = vec![tasks_dir.join("MCP").join("tasks").join("123.yml")];
    assert!(!event_affects_tooling(&nested_task, tasks_dir.as_path()));
}

#[test]
fn tools_call_task_update_accepts_project_only_status() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    // Project MCP allows states that the global defaults do not include.
    let mcp_dir = tasks_dir.join("MCP");
    std::fs::create_dir_all(&mcp_dir).unwrap();
    std::fs::write(mcp_dir.join("config.yml"), "issue_states: [Queued, Active, Review, Complete]\n").unwrap();
    set_tasks_dir_env(&tasks_dir);

    let create_resp = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(60)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": { "title": "Project status", "project": "MCP", "status": "Review" }
        }),
    });
    assert!(create_resp.error.is_none(), "task_create failed");
    let created = parse_tool_payload(&create_resp);
    let id = created.get("task").and_then(|task| task.get("id")).and_then(|v| v.as_str()).unwrap().to_string();
    assert_eq!(
        created.get("task").and_then(|task| task.get("status")).and_then(|v| v.as_str()),
        Some("Review"),
        "explicit project status must be created atomically"
    );

    // The reproduced DEV-54 failure: project-only status rejected with
    // global-enum suggestions. It must now succeed.
    let update_resp = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(61)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_update",
            "arguments": { "id": id, "patch": { "status": "Active" } }
        }),
    });
    assert!(update_resp.error.is_none(), "task_update with project status failed: {:?}", update_resp.error);
    let updated = parse_tool_payload(&update_resp);
    assert_eq!(updated.get("status").and_then(|v| v.as_str()), Some("Active"));

    // A status outside the project's set is rejected with suggestions from
    // the project, not the global defaults.
    let bad_resp = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(62)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_update",
            "arguments": { "id": id, "patch": { "status": "Todo" } }
        }),
    });
    let error = bad_resp.error.as_ref().expect("expected rejection for status outside project set");
    assert_eq!(error.code, -32602);
    let data = error.data.as_ref().expect("expected enum hint data");
    let suggestions = data.get("suggestions").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert!(suggestions.iter().any(|v| v.as_str() == Some("Queued")), "expected project-scoped suggestions, got {:?}", suggestions);
    assert!(!suggestions.iter().any(|v| v.as_str() == Some("Todo")), "global-only values must not be suggested for project MCP");

    clear_tasks_dir_env();
}

#[test]
fn tools_call_task_bulk_update_reports_per_project_enum_failures() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::create_dir_all(tasks_dir.join("MCP")).unwrap();
    std::fs::write(tasks_dir.join("MCP").join("config.yml"), "issue_states: [Queued, Active, Review, Complete]\n").unwrap();
    std::fs::create_dir_all(tasks_dir.join("MCP2")).unwrap();
    std::fs::write(tasks_dir.join("MCP2").join("config.yml"), "issue_states: [Todo, InProgress, Done]\n").unwrap();
    set_tasks_dir_env(&tasks_dir);

    let make_task = |project: &str, call_id: i64| -> String {
        let resp = dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(call_id)),
            method: "tools/call".into(),
            params: json!({
                "name": "task_create",
                "arguments": { "title": "bulk target", "project": project }
            }),
        });
        assert!(resp.error.is_none(), "task_create failed");
        parse_tool_payload(&resp).get("task").and_then(|task| task.get("id")).and_then(|v| v.as_str()).unwrap().to_string()
    };

    let mcp_id = make_task("MCP", 70);
    let mcp2_id = make_task("MCP2", 71);

    let bulk_resp = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(72)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_bulk_update",
            "arguments": { "ids": [mcp_id, mcp2_id], "patch": { "status": "Review" } }
        }),
    });
    assert!(bulk_resp.error.is_none(), "bulk call failed");
    let payload = parse_tool_payload(&bulk_resp);
    let updated = payload.get("updated").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let failed = payload.get("failed").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert_eq!(updated.len(), 1, "MCP task should accept Review: {payload}");
    assert_eq!(updated[0].get("status").and_then(|v| v.as_str()), Some("Review"));
    assert_eq!(failed.len(), 1, "MCP2 task should reject Review: {payload}");
    assert!(
        failed[0].get("error").and_then(|v| v.as_str()).is_some_and(|msg| msg.contains("not enabled")),
        "failure should explain the invalid status: {payload}"
    );

    clear_tasks_dir_env();
}

#[test]
fn tools_call_task_update_null_clears_clearable_scalars() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    seed_single_project_config(&tasks_dir);
    set_tasks_dir_env(&tasks_dir);

    let created = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(80)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": {
                "title": "MCP null clears",
                "project": "MCP",
                "assignee": "alice",
                "effort": "3d",
                "due_date": "2030-01-02",
                "description": "to be cleared",
                "tags": ["cli"]
            }
        }),
    });
    assert!(created.error.is_none(), "task_create failed");
    let payload = parse_tool_payload(&created);
    let id = payload.get("task").and_then(|task| task.get("id")).and_then(|v| v.as_str()).unwrap().to_string();

    // Omitted fields stay; null or an empty string clears the clearable scalars.
    let update = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(81)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_update",
            "arguments": {
                "id": id,
                "patch": { "assignee": null, "effort": null, "due_date": "", "description": null }
            }
        }),
    });
    assert!(update.error.is_none(), "null clears failed: {:?}", update.error);
    let updated = parse_tool_payload(&update);
    assert!(updated.get("assignee").is_none() || updated["assignee"].is_null());
    assert!(updated.get("effort").is_none() || updated["effort"].is_null());
    assert!(updated.get("due_date").is_none() || updated["due_date"].is_null(), "an empty string must clear due_date: {updated}");
    assert!(updated.get("description").is_none() || updated["description"].is_null(), "null must clear description: {updated}");
    assert_eq!(updated.get("tags").and_then(|v| v.as_array()).map(|a| a.len()), Some(1), "omitted tags stay unchanged: {updated}");

    // Empty title is rejected instead of blanking the task.
    let blank = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(82)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_update",
            "arguments": { "id": id, "patch": { "title": "" } }
        }),
    });
    let error = blank.error.as_ref().expect("blank title must be rejected");
    assert_eq!(error.code, -32602);
    assert!(error.message.contains("Title cannot be empty"));

    // Invalid sprint entries are rejected rather than silently dropped.
    for bad_sprints in [json!([0]), json!(["3"]), json!(3)] {
        let bad = dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(83)),
            method: "tools/call".into(),
            params: json!({
                "name": "task_update",
                "arguments": { "id": id, "patch": { "sprints": bad_sprints } }
            }),
        });
        let error = bad.error.as_ref().expect("invalid sprints must be rejected");
        assert_eq!(error.code, -32602, "sprints payload: {bad_sprints}");
    }

    let bad_create = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(84)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": { "title": "bad sprints", "project": "MCP", "sprints": [0, 3] }
        }),
    });
    let error = bad_create.error.as_ref().expect("invalid create sprints must be rejected");
    assert_eq!(error.code, -32602, "create sprints must be strict");

    clear_tasks_dir_env();
}

#[test]
fn tools_call_task_bulk_update_null_clears() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    seed_single_project_config(&tasks_dir);
    set_tasks_dir_env(&tasks_dir);

    let created = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(85)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": {
                "title": "MCP bulk null clears",
                "project": "MCP",
                "reporter": "alice",
                "effort": "2h"
            }
        }),
    });
    assert!(created.error.is_none(), "task_create failed");
    let payload = parse_tool_payload(&created);
    let id = payload.get("task").and_then(|task| task.get("id")).and_then(|v| v.as_str()).unwrap().to_string();

    let bulk = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(86)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_bulk_update",
            "arguments": {
                "ids": [id],
                "patch": { "reporter": null, "effort": null }
            }
        }),
    });
    assert!(bulk.error.is_none(), "bulk null clears failed: {:?}", bulk.error);
    let payload = parse_tool_payload(&bulk);
    let updated = payload.get("updated").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert_eq!(updated.len(), 1, "bulk payload: {payload}");
    let task = &updated[0];
    assert!(task.get("reporter").is_none() || task["reporter"].is_null());
    assert!(task.get("effort").is_none() || task["effort"].is_null());

    clear_tasks_dir_env();
}

#[test]
fn tools_call_task_create_membership_error_keeps_operation_envelope() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: MCP\nmembers:\n  - alice\nstrict_members: true\nauto:\n  populate_members: false\n")
        .unwrap();
    set_tasks_dir_env(&tasks_dir);

    let resp = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(90)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": {
                "title": "Membership envelope",
                "project": "MCP",
                "reporter": "alice",
                "assignee": "intruder"
            }
        }),
    });
    // Recoverable tool/domain failures are successful JSON-RPC responses with
    // result.isError = true; the strict-member violation must not surface as
    // a bare protocol error.
    assert!(resp.error.is_none(), "domain failure must convert to isError: {:?}", resp.error);
    let result = resp.result.as_ref().expect("isError result present");
    assert_eq!(result.get("isError"), Some(&json!(true)));
    let text =
        result.get("content").and_then(|content| content.get(0)).and_then(|entry| entry.get("text")).and_then(|v| v.as_str()).expect("isError content text");
    assert!(text.contains("Assignee 'intruder' is not in configured members"), "unexpected detail: {text}");
    let function_response = result.get("functionResponse").and_then(|fr| fr.get("response")).expect("structured functionResponse for isError");
    assert_eq!(function_response.get("isError"), Some(&json!(true)), "functionResponse carries the error flag");
    assert_eq!(function_response.get("message").and_then(|v| v.as_str()), Some("Task create failed"), "structured message keeps the operation envelope");
    assert!(
        function_response
            .get("data")
            .and_then(|data| data.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .contains("Assignee 'intruder' is not in configured members"),
        "structured data must carry the domain detail"
    );

    // Enum failures keep the invalid-params code with suggestions.
    let enum_resp = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(91)),
        method: "tools/call".into(),
        params: json!({
            "name": "task_create",
            "arguments": { "title": "Enum envelope", "project": "MCP", "status": "Bogus" }
        }),
    });
    let error = enum_resp.error.as_ref().expect("invalid status must fail");
    assert_eq!(error.code, -32602, "enum failures use invalid-params code");
    assert!(error.message.contains("Status validation failed"), "unexpected message: {}", error.message);

    clear_tasks_dir_env();
}

#[test]
fn dev64_backlog_empty_pages_keep_pagination_contract() {
    let _guard = test_env::lock_tasks_dir();
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    set_tasks_dir_env(&tasks_dir);

    for (name, rows) in [("sprint_backlog", "tasks"), ("task_list", "tasks"), ("sprint_list", "sprints"), ("project_list", "projects")] {
        let response = dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(1)),
            method: "tools/call".into(),
            params: json!({"name": name, "arguments": {"limit": 3, "cursor": 7}}),
        });
        assert!(response.error.is_none(), "{name}: {:?}", response.error);
        let payload = parse_tool_payload(&response);
        assert_eq!(payload[rows], json!([]), "{name}: {payload}");
        assert_eq!(payload["count"], 0, "{name}: {payload}");
        assert_eq!(payload["total"], 0, "{name}: {payload}");
        assert_eq!(payload["limit"], 3, "{name}: {payload}");
        assert_eq!(payload["cursor"], 0, "{name}: {payload}");
        assert_eq!(payload["hasMore"], false, "{name}: {payload}");
        assert_eq!(payload.get("nextCursor"), Some(&Value::Null), "{name}: {payload}");
    }
}

#[test]
fn dev64_backlog_empty_storage_still_validates_pagination() {
    let _guard = test_env::lock_tasks_dir();
    let tmp = tempfile::tempdir().unwrap();
    set_tasks_dir_env(&tmp.path().join(".tasks"));
    for arguments in [json!({"limit": 0}), json!({"cursor": "invalid"})] {
        let response = dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(1)),
            method: "tools/call".into(),
            params: json!({"name": "sprint_backlog", "arguments": arguments}),
        });
        assert_eq!(response.error.as_ref().map(|error| error.code), Some(-32602));
    }
}

#[test]
fn dev64_backlog_project_validation_and_hints_refresh_together() {
    let _guard = test_env::lock_tasks_dir();
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    seed_single_project_config(&tasks_dir);
    std::fs::create_dir_all(tasks_dir.join("MCP")).unwrap();
    let config_path = tasks_dir.join("MCP/config.yml");
    std::fs::write(&config_path, "issue.states: [Ready, Closed]\nissue.priorities: [Urgent]\n").unwrap();
    std::fs::write(tasks_dir.join("MCP/1.yml"), "title: Project task\nstatus: Ready\npriority: Urgent\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n")
        .unwrap();
    set_tasks_dir_env(&tasks_dir);

    let call = |arguments| {
        dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(1)),
            method: "tools/call".into(),
            params: json!({"name": "sprint_backlog", "arguments": arguments}),
        })
    };
    let response = call(json!({"project": "MCP", "status": "ready", "limit": 1}));
    assert!(response.error.is_none(), "{:?}", response.error);
    let payload = parse_tool_payload(&response);
    assert_eq!(payload["count"], 1);
    assert_eq!(payload["limit"], 1);
    assert_eq!(payload["tasks"][0]["id"], "MCP-1");
    assert_eq!(payload["enumHints"]["statuses"], json!(["Ready", "Closed"]));
    assert_eq!(payload["enumHints"]["priorities"], json!(["Urgent"]));

    let invalid = call(json!({"project": "MCP", "status": "Bogus"}));
    let error = invalid.error.as_ref().expect("invalid status must fail");
    assert_eq!(error.code, -32602);
    assert_eq!(error.data.as_ref().unwrap()["suggestions"], json!(["Ready", "Closed"]));

    std::fs::write(&config_path, "issue.states: [Ready, Reviewing, Closed]\nissue.priorities: [Immediate]\n").unwrap();
    let refreshed = call(json!({"project": "MCP"}));
    let payload = parse_tool_payload(&refreshed);
    assert_eq!(payload["enumHints"]["statuses"], json!(["Ready", "Reviewing", "Closed"]));
    assert_eq!(payload["enumHints"]["priorities"], json!(["Immediate"]));
}

#[test]
fn dev64_nullable_cursor_does_not_mask_offset_alias() {
    let _guard = test_env::lock_tasks_dir();
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    seed_single_project_config(&tasks_dir);
    for prefix in ["MCP", "OTHER"] {
        std::fs::create_dir_all(tasks_dir.join(prefix)).unwrap();
        std::fs::write(tasks_dir.join(prefix).join("1.yml"), "title: Task\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n")
            .unwrap();
    }
    std::fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    for id in [1, 2] {
        std::fs::write(tasks_dir.join("@sprints").join(format!("{id}.yml")), "created: 2026-01-01T00:00:00Z\n").unwrap();
    }
    set_tasks_dir_env(&tasks_dir);
    for name in ["sprint_backlog", "sprint_list", "project_list", "task_list"] {
        let response = dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(1)),
            method: "tools/call".into(),
            params: json!({"name": name, "arguments": {"limit": 1, "cursor": null, "offset": 1}}),
        });
        assert!(response.error.is_none(), "{name}: {:?}", response.error);
        let payload = parse_tool_payload(&response);
        assert_eq!(payload["cursor"], 1, "{name}: {payload}");
        assert_eq!(payload["count"], 1, "{name}: {payload}");
        assert_eq!(payload["hasMore"], false, "{name}: {payload}");
    }
}

#[test]
fn dev64_nullable_force_single_does_not_mask_force_alias() {
    let _guard = test_env::lock_tasks_dir();
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    seed_single_project_config(&tasks_dir);
    std::fs::create_dir_all(tasks_dir.join("MCP")).unwrap();
    std::fs::write(tasks_dir.join("MCP/1.yml"), "title: Task\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n").unwrap();
    std::fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    std::fs::write(tasks_dir.join("@sprints/1.yml"), "created: 2026-01-01T00:00:00Z\ntasks:\n  - id: MCP-1\n").unwrap();
    std::fs::write(tasks_dir.join("@sprints/2.yml"), "created: 2026-01-01T00:00:00Z\n").unwrap();
    set_tasks_dir_env(&tasks_dir);
    let response = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(1)),
        method: "tools/call".into(),
        params: json!({"name": "sprint_add", "arguments": {"tasks": "MCP-1", "sprint_id": 2, "force_single": null, "force": true}}),
    });
    assert!(response.error.is_none(), "{:?}", response.error);
    assert_ne!(response.result.as_ref().unwrap()["isError"], json!(true));
    let storage = crate::storage::manager::Storage::try_open(&tasks_dir).unwrap();
    let records = crate::services::sprint_service::SprintService::list(&storage).unwrap();
    assert!(records.iter().find(|r| r.id == 1).unwrap().sprint.tasks.is_empty());
    assert_eq!(records.iter().find(|r| r.id == 2).unwrap().sprint.tasks[0].id, "MCP-1");
}

/// DEV-208: agent jobs start `lotar mcp` with LOTAR_MCP_TOOLS so an agent can
/// update its ticket but not reach other tools such as agent_run.
#[test]
fn tool_allowlist_limits_listing_and_calls() {
    let _lock = lock_var("LOTAR_MCP_TOOLS");
    // SAFETY: the variable is guarded by the test env lock above.
    unsafe { std::env::set_var("LOTAR_MCP_TOOLS", "task_get, task_comment_add") };
    let list = dispatch(JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(1)), method: "tools/list".into(), params: json!({}) });
    let names: Vec<String> = list.result.as_ref().unwrap()["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap().to_string()).collect();
    let call = dispatch(JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(2)),
        method: "tools/call".into(),
        params: json!({ "name": "agent_run", "arguments": {} }),
    });
    // SAFETY: still under the lock.
    unsafe { std::env::remove_var("LOTAR_MCP_TOOLS") };
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(sorted, ["task_comment_add", "task_get"], "{names:?}");
    let error = call.error.expect("agent_run refused");
    assert!(error.message.contains("not available"), "{}", error.message);
}

/// DEV-277: the allow-list also covers direct method calls, aliases and
/// schema/discover, and a restricted session can't start agents by
/// assigning a ticket to an agent profile.
#[test]
fn tool_allowlist_covers_every_entry_point() {
    let _tasks_lock = lock_var("LOTAR_TASKS_DIR");
    let _lock = lock_var("LOTAR_MCP_TOOLS");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: MCP\nagents:\n  helper:\n    runner: command\n    command: 'true'\n").unwrap();
    // SAFETY: both variables are guarded by the test env locks above.
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }
    let call = |method: &str, params: Value| dispatch(JsonRpcRequest { jsonrpc: "2.0".into(), id: Some(json!(1)), method: method.into(), params });
    let created = call("tools/call", json!({"name": "task_create", "arguments": {"title": "Guarded", "project": "MCP"}}));
    assert!(created.error.is_none(), "{:?}", created.error);

    unsafe { std::env::set_var("LOTAR_MCP_TOOLS", "task_get,task_update") };
    let direct = call("task/delete", json!({"id": "MCP-1"}));
    let alias = call("tools/call", json!({"name": "task/get", "arguments": {"id": "MCP-1"}}));
    let discover = call("schema/discover", json!({}));
    let assign = call("tools/call", json!({"name": "task_update", "arguments": {"id": "MCP-1", "patch": {"assignee": "@helper"}}}));
    let assign_person = call("tools/call", json!({"name": "task_update", "arguments": {"id": "MCP-1", "patch": {"assignee": "alice"}}}));
    unsafe {
        std::env::remove_var("LOTAR_MCP_TOOLS");
        std::env::remove_var("LOTAR_TASKS_DIR");
    }

    let error = direct.error.expect("direct task/delete refused");
    assert!(error.message.contains("not available"), "{}", error.message);
    let stored = std::fs::read_to_string(tasks_dir.join("MCP").join("1.yml")).unwrap();
    assert!(!stored.contains("deleted_at"), "task must not be deleted");
    assert!(alias.error.is_none(), "alias of an allowed tool works: {:?}", alias.error);
    let text = discover.result.as_ref().unwrap()["content"][0]["text"].as_str().unwrap().to_string();
    let payload: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(payload["toolCount"], 2, "{payload}");
    let error = assign.error.expect("agent assignment refused");
    assert!(error.message.contains("@helper"), "{}", error.message);
    assert!(assign_person.error.is_none(), "{:?}", assign_person.error);
}

/// DEV-373: version custom fields over MCP: writes are checked and stored as
/// strings, and `query` takes version ranges.
#[test]
fn version_fields_are_checked_and_queryable() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: MCP\ncustom:\n  fields: [{ name: affects, type: version }]\n").unwrap();
    set_tasks_dir_env(&tasks_dir);

    let call = |id: i64, name: &str, arguments: serde_json::Value| {
        dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: "tools/call".into(),
            params: json!({"name": name, "arguments": arguments}),
        })
    };
    for (id, title, affects) in [(1, "old", json!("0.12.1")), (2, "list", json!(["v0.13.2", "0.14.0"]))] {
        let resp = call(id, "task_create", json!({"title": title, "project": "MCP", "custom_fields": {"affects": affects}}));
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_ne!(resp.result.as_ref().and_then(|r| r.get("isError")), Some(&json!(true)), "{:?}", resp.result);
    }
    let file = std::fs::read_to_string(tasks_dir.join("MCP/2.yml")).unwrap();
    assert!(file.contains("- 0.13.2") && !file.contains("v0.13.2"), "{file}");

    let bad = call(3, "task_create", json!({"title": "bad", "project": "MCP", "custom_fields": {"affects": "soon"}}));
    let rejected = bad.error.is_some() || bad.result.as_ref().and_then(|r| r.get("isError")) == Some(&json!(true));
    assert!(rejected, "a value that is not a version is refused: {:?}", bad.result);

    let resp = call(4, "task_list", json!({"query": "affects>=0.13"}));
    assert!(resp.error.is_none(), "{:?}", resp.error);
    let payload = parse_tool_payload(&resp);
    let titles: Vec<&str> = payload["tasks"].as_array().unwrap().iter().filter_map(|t| t["title"].as_str()).collect();
    assert_eq!(titles, vec!["list"]);

    clear_tasks_dir_env();
}

#[test]
fn task_timeline_lists_comments_and_saved_jobs_with_threads_on_request() {
    let _lock = lock_var("LOTAR_TASKS_DIR");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    unsafe {
        std::env::set_var("LOTAR_TASKS_DIR", &tasks_dir);
    }
    let call = |id: i64, name: &str, arguments: Value| {
        dispatch(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: "tools/call".into(),
            params: json!({"name": name, "arguments": arguments}),
        })
    };
    let created = parse_tool_payload(&call(1, "task_create", json!({"title": "Timeline", "project": "MCP"})));
    let id = created["task"]["id"].as_str().unwrap().to_string();
    assert!(call(2, "task_comment_add", json!({"id": id, "text": "Started"})).error.is_none());
    // A job of an earlier server run: only its log is left (DEV-518).
    let logs = tasks_dir.join("@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let log = [
        json!({"type": "header", "job_id": "job-20990101T000000.000Z-1", "ticket_id": id, "runner": "claude", "created_at": "2099-01-01T00:00:00Z", "agent_profile": "fix", "model": "sonnet"}),
        json!({"type": "event", "kind": "agent_job_started", "at": "2099-01-01T00:00:01Z"}),
        json!({"type": "event", "kind": "agent_job_message", "at": "2099-01-01T00:00:02Z", "message": "I fixed it"}),
        json!({"type": "status", "status": "completed", "at": "2099-01-01T00:01:00Z", "exit_code": 0, "summary": "Fixed", "usage": {"cost_usd": 0.25}}),
    ]
    .map(|line| line.to_string())
    .join("\n");
    std::fs::write(logs.join("job-20990101T000000.000Z-1.jsonl"), log).unwrap();

    let compact = parse_tool_payload(&call(3, "task_timeline", json!({"id": id})));
    let entries = compact["entries"].as_array().unwrap();
    let kinds: Vec<&str> = entries.iter().map(|entry| entry["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"comment"), "{kinds:?}");
    assert!(!entries.iter().any(|entry| entry["changes"].as_array().is_some_and(|c| c.iter().any(|c| c["field"] == "comment_added"))));
    let job = entries.last().unwrap();
    assert_eq!(job["kind"], "job", "the job is the newest entry");
    assert_eq!(job["job"]["status"], "completed");
    assert_eq!(job["job"]["summary"], "Fixed");
    assert_eq!(job["job"]["agent"], "fix");
    assert_eq!(job["job"]["started_at"], "2099-01-01T00:00:01Z");
    assert!(job.get("thread").is_none(), "threads only on request");

    let full = parse_tool_payload(&call(4, "task_timeline", json!({"id": id, "threads": true})));
    let thread = full["entries"].as_array().unwrap().last().unwrap()["thread"].as_array().unwrap().clone();
    assert_eq!(thread.len(), 2);
    assert_eq!(thread[1]["message"], "I fixed it");
    assert_eq!(thread[1]["sequence"], 2);

    let missing = call(5, "task_timeline", json!({"id": "MCP-999"}));
    assert_eq!(tool_response_payload(&missing).get("isError"), Some(&json!(true)));
}
