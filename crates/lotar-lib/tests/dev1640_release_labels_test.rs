//! DEV-1640: a release's label names that release only. Create and update refuse a label that another release has or
//! that reads as an ID, a version or `none`; commands and the `release:` search look a name up in one order; a label
//! that several stored releases share is an error that lists them.

use super::cli_serve_features_test::{HUB_ARGS, hub_json, hub_workspace, spawn_serve};
use crate::common;
use common::env_mutex::EnvVarGuard;
use common::mcp::{tool_call, tool_result};
use lotar::services::release_service::{ReleasePatch, ReleaseService};
use lotar::storage::release::Release;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct Workspace {
    tmp: tempfile::TempDir,
    tasks_dir: PathBuf,
}

/// A workspace with these releases (`(version, label)`, numbered from 1), written as files an older lotar left, and
/// one ticket in each: REL-1 in #1, REL-2 in #2.
fn workspace(releases: &[(&str, &str)]) -> Workspace {
    let tmp = tempfile::tempdir_in(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("@releases")).unwrap();
    std::fs::create_dir_all(tasks_dir.join("REL")).unwrap();
    std::fs::write(
        tasks_dir.join("config.yml"),
        "default:\n  project: REL\nissue:\n  states: [Todo, Done]\n  types: [Feature]\n  priorities: [Low, Medium, High]\n",
    )
    .unwrap();
    for (index, (version, label)) in releases.iter().enumerate() {
        let id = index + 1;
        std::fs::write(tasks_dir.join(format!("@releases/{id}.yml")), format!("version: '{version}'\nlabel: '{label}'\n")).unwrap();
        let task = format!("title: Ticket {id}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nreleases: [{id}]\n");
        std::fs::write(tasks_dir.join(format!("REL/{id}.yml")), task).unwrap();
    }
    Workspace { tmp, tasks_dir }
}

/// Exit success, and stdout with stderr.
fn cli(ws: &Workspace, args: &[&str]) -> (bool, String) {
    let output = common::lotar_cmd().unwrap().arg("--format").arg("json").args(args).current_dir(ws.tmp.path()).output().unwrap();
    (output.status.success(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
}

/// The tickets a search finds, or its error.
fn found(ws: &Workspace, query: &str) -> Result<Vec<String>, String> {
    let (ok, text) = cli(ws, &["list", query]);
    if !ok {
        return Err(text);
    }
    let reply: Value = serde_json::from_str(&text).unwrap();
    let mut ids: Vec<String> = reply["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    Ok(ids)
}

fn rest(method: &str, path: &str, query: &[(&str, &str)], body: Value) -> (u16, String) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: method.into(),
        path: path.into(),
        query: query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        headers: Default::default(),
        body: serde_json::to_vec(&body).unwrap(),
    });
    (response.status, String::from_utf8_lossy(&response.body).into_owned())
}

fn create(tasks_dir: &Path, version: &str, label: &str) -> Result<u32, String> {
    let release = Release { version: version.into(), label: Some(label.into()), ..Release::default() };
    ReleaseService::create(tasks_dir, release).map(|record| record.id).map_err(|error| error.to_string())
}

fn relabel(tasks_dir: &Path, id: u32, label: &str) -> Result<bool, String> {
    let patch = ReleasePatch { label: Some(Some(label.into())), ..ReleasePatch::default() };
    ReleaseService::update(tasks_dir, id, &patch).map(|(_, changed)| changed).map_err(|error| error.to_string())
}

fn release_files(ws: &Workspace) -> Vec<String> {
    let mut files: Vec<_> = std::fs::read_dir(ws.tasks_dir.join("@releases")).unwrap().map(|entry| entry.unwrap().path()).collect();
    files.retain(|path| path.extension().is_some_and(|ext| ext == "yml"));
    files.sort();
    files.iter().map(|path| std::fs::read_to_string(path).unwrap()).collect()
}

#[test]
fn a_label_another_release_has_or_that_reads_as_another_name_is_refused() {
    let ws = workspace(&[("1.0.0", "Été"), ("1.1.0", "")]);
    let before = release_files(&ws);
    for (label, clash) in [
        ("été", "#1 (1.0.0)"),
        (" ÉTÉ ", "#1 (1.0.0)"),
        ("1.0.0", "a version"),
        ("v1.0.0", "a version"),
        ("2.0", "a version"),
        ("2.0.x", "a version"),
        ("v3", "a version"),
        ("0", "a version"),
        ("3", "an ID"),
        ("#3", "an ID"),
        ("None", "in no release"),
    ] {
        for refused in [create(&ws.tasks_dir, "1.2.0", label).map(|_| ()), relabel(&ws.tasks_dir, 2, label).map(|_| ())] {
            let error = refused.expect_err(label);
            assert!(error.contains(label.trim()) && error.contains(clash), "{label}: {error}");
        }
    }
    assert_eq!(release_files(&ws), before, "nothing is written");

    assert_eq!(create(&ws.tasks_dir, "1.2.0", "Spring 2.0"), Ok(3));
    assert_eq!(relabel(&ws.tasks_dir, 1, "ÉTÉ"), Ok(true), "a release may respell its own label");
}

#[test]
fn cli_rest_and_mcp_refuse_the_same_labels() {
    let ws = workspace(&[("1.0.0", "spring"), ("1.1.0", "")]);
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    for (label, clash) in [("Spring", "#1 (1.0.0)"), ("1.0.0", "a version")] {
        for args in [["release", "create", "1.2.0", "--label", label], ["release", "update", "1.1.0", "--label", label]] {
            let (ok, text) = cli(&ws, &args);
            assert!(!ok && text.contains(clash), "{args:?}: {text}");
        }
        for (path, body) in [("create", json!({"version": "1.2.0", "label": label})), ("update", json!({"release": 2, "label": label}))] {
            let (status, text) = rest("POST", &format!("/api/releases/{path}"), &[], body.clone());
            assert!(status == 400 && text.contains(clash), "{path}: {status} {text}");
            let reply = tool_call(1, &format!("release_{path}"), &body);
            assert!(reply["result"]["isError"] == true && reply.to_string().contains(clash), "{path}: {reply}");
        }
    }
    assert_eq!(ReleaseService::list(&ws.tasks_dir).unwrap().len(), 2);
}

#[test]
fn a_label_several_releases_share_is_an_error_that_changes_nothing() {
    let ws = workspace(&[("1.0.0", "spring"), ("1.1.0", "Spring")]);
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    let before = release_files(&ws);
    let lists_both = |text: &str| text.contains("#1 (1.0.0)") && text.contains("#2 (1.1.0)");
    let commands: [&[&str]; 7] = [
        &["release", "delete", "Spring", "--force"],
        &["release", "show", "Spring"],
        &["release", "update", "Spring", "--notes", "x"],
        &["release", "release", "Spring"],
        &["release", "add", "Spring", "REL-1"],
        &["release", "move", "Spring", "REL-1"],
        &["release", "remove", "Spring", "REL-1"],
    ];
    for args in commands {
        let (ok, text) = cli(&ws, args);
        assert!(!ok && lists_both(&text), "{args:?}: {text}");
    }
    assert!(found(&ws, "release:spring").is_err_and(|text| lists_both(&text)));

    let (status, text) = rest("POST", "/api/releases/delete", &[], json!({"release": "spring"}));
    assert!(status == 400 && lists_both(&text), "{status} {text}");
    let (status, text) = rest("GET", "/api/releases/get", &[("release", "spring")], Value::Null);
    assert!(status == 400 && lists_both(&text), "{status} {text}");
    let (status, text) = rest("GET", "/api/tasks/list", &[("query", "release:spring")], Value::Null);
    assert!(status == 400 && lists_both(&text), "{status} {text}");
    let reply = tool_call(1, "release_delete", &json!({"release": "spring"}));
    assert!(reply["result"]["isError"] == true && lists_both(&reply.to_string()), "{reply}");

    assert_eq!(release_files(&ws), before);
    assert_eq!(found(&ws, "release:1,2"), Ok(vec!["REL-1".into(), "REL-2".into()]), "both tickets keep their release");

    // The releases still load, are named by version, and keep the label while another field changes.
    let updated = tool_result(1, "release_update", &json!({"release": "1.1.0", "label": "Spring", "notes": "Ship"}));
    assert_eq!((&updated["release"]["label"], &updated["release"]["notes"]), (&json!("Spring"), &json!("Ship")));
    assert_eq!(relabel(&ws.tasks_dir, 2, "Autumn"), Ok(true));
    assert_eq!(found(&ws, "release:spring"), Ok(vec!["REL-1".into()]));
}

#[test]
fn commands_and_the_search_look_a_name_up_in_one_order() {
    // Labels an older lotar accepted: another release's version, a partial version, an ID.
    let ws = workspace(&[("1.0.0", "2.5"), ("1.2.0", "1.0.0"), ("2.5.1", "1"), ("0.15.0", ""), ("0.15.1", ""), ("0.16", ""), ("0.16.1", "")]);
    let shown = |reference: &str| -> Vec<String> {
        let (ok, text) = cli(&ws, &["release", "show", reference]);
        assert!(ok, "{reference}: {text}");
        let reply: Value = serde_json::from_str(&text).unwrap();
        reply["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap().to_string()).collect()
    };
    // ID before label, version before label, label before range.
    for (reference, ticket) in [("1", "REL-1"), ("1.0.0", "REL-1"), ("v1.0.0", "REL-1"), ("2.5", "REL-1"), ("0.16.1", "REL-7")] {
        assert_eq!(shown(reference), [ticket], "release show {reference}");
        assert_eq!(found(&ws, &format!("release:{reference}")), Ok(vec![ticket.into()]), "release:{reference}");
    }
    // A partial version finds every version it starts, also when a release has exactly that version.
    assert_eq!(found(&ws, "release:0.15"), Ok(vec!["REL-4".into(), "REL-5".into()]));
    assert_eq!(found(&ws, "release:0.16"), Ok(vec!["REL-6".into(), "REL-7".into()]));
}

#[test]
fn a_hub_names_the_releases_that_share_a_label_in_a_served_folder() {
    let (_temp, primary, second) = hub_workspace();
    for (root, id, version, label) in [(&primary, 1, "3.0.0", "own"), (&second, 1, "1.0.0", "spring"), (&second, 2, "1.1.0", "Spring")] {
        let dir = root.join(".tasks/@releases");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.yml")), format!("version: {version}\nlabel: {label}\n")).unwrap();
    }
    let serve = spawn_serve(&primary, HUB_ARGS);
    let refused = hub_json(&serve, "GET", "/api/releases/get?release=spring", None, 400).to_string();
    assert!(refused.contains("#1 (1.0.0)") && refused.contains("#2 (1.1.0)"), "{refused}");
}
