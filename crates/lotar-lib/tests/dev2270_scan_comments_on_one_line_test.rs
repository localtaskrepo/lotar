//! DEV-2270: every TODO comment on a line is a finding of its own, with its
//! own ticket, key and result, the same way in the CLI and over REST.

use crate::common;
use common::TestFixtures;
use lotar::api_types::{ScanRequest, ScanResponse};
use serde_json::{Value, json};
use std::fs;
use std::process::Output;

const MIXED: &str = "int x; /* TODO: alpha */ int y; // FIXME: beta\n";
const BLOCKS: &str = "f(a /* TODO: one */, b /* TODO: two */);\n";

fn workspace(name: &str, source: &str) -> TestFixtures {
    let fixtures = TestFixtures::new();
    fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TW\n  reporter: tester\n").unwrap();
    fs::create_dir_all(fixtures.get_temp_path().join("src")).unwrap();
    fs::write(fixtures.get_temp_path().join("src").join(name), source).unwrap();
    fixtures
}

fn read(fixtures: &TestFixtures, name: &str) -> String {
    fs::read_to_string(fixtures.get_temp_path().join("src").join(name)).unwrap()
}

fn lotar(fixtures: &TestFixtures, args: &[&str]) -> Output {
    common::lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).args(args).output().unwrap()
}

/// REST scan of `src`, with `targets` as a client sends them.
fn rest(fixtures: &TestFixtures, dry_run: bool, targets: Value) -> ScanResponse {
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(Some(fixtures.tasks_root.to_str().unwrap()), None).unwrap();
    let request: ScanRequest = serde_json::from_value(json!({
        "paths": [fixtures.get_temp_path().join("src")], "project": "TW", "dry_run": dry_run, "targets": targets,
    }))
    .unwrap();
    lotar::services::scan_service::ScanService::run(&resolver, request).unwrap()
}

/// Status and ticket of each finding.
fn scan(fixtures: &TestFixtures, service: bool, dry_run: bool) -> Vec<(String, Option<String>)> {
    if service {
        return rest(fixtures, dry_run, json!([])).entries.into_iter().map(|entry| (entry.status, entry.task_id)).collect();
    }
    let output = lotar(fixtures, if dry_run { &["--format", "json", "scan", "--dry-run"] } else { &["--format", "json", "scan"] });
    let body: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|err| panic!("{err}: {output:?}"));
    let text = |value: &Value| value.as_str().map(str::to_string);
    body["findings"].as_array().unwrap().iter().map(|finding| (text(&finding["status"]).unwrap(), text(&finding["task_id"]))).collect()
}

fn found(status: &str, task_id: Option<&str>) -> (String, Option<String>) {
    (status.to_string(), task_id.map(str::to_string))
}

/// Title, priority and tags of each ticket, by ID.
fn tickets(fixtures: &TestFixtures) -> Vec<(String, String, String, Vec<String>)> {
    let tasks = fixtures.create_storage().search(&Default::default());
    let mut tickets: Vec<_> = tasks.into_iter().map(|(id, task)| (id, task.title, task.priority.to_string(), task.tags)).collect();
    tickets.sort();
    tickets
}

fn titles(fixtures: &TestFixtures) -> Vec<String> {
    tickets(fixtures).into_iter().map(|(_, title, ..)| title).collect()
}

#[test]
fn each_comment_gets_its_own_ticket_and_key() {
    for service in [false, true] {
        for (name, source, keyed, expected) in [
            ("a.c", MIXED, "int x; /* TODO (TW-1): alpha */ int y; // FIXME (TW-2): beta\n", ["alpha", "beta"]),
            ("b.js", BLOCKS, "f(a /* TODO (TW-1): one */, b /* TODO (TW-2): two */);\n", ["one", "two"]),
        ] {
            let fixtures = workspace(name, source);
            assert_eq!(scan(&fixtures, service, true), [found("created", None), found("created", None)], "{name} service={service}");
            assert_eq!(read(&fixtures, name), source);
            assert_eq!(scan(&fixtures, service, false), [found("created", Some("TW-1")), found("created", Some("TW-2"))], "{name} service={service}");
            assert_eq!(read(&fixtures, name), keyed);
            assert_eq!(titles(&fixtures), expected);

            assert_eq!(scan(&fixtures, service, false), [found("skipped", Some("TW-1")), found("skipped", Some("TW-2"))], "{name} service={service}");
            assert_eq!(read(&fixtures, name), keyed);
            assert_eq!(titles(&fixtures), expected);
            let verify = lotar(&fixtures, &["verify"]);
            let text = format!("{}{}", String::from_utf8_lossy(&verify.stdout), String::from_utf8_lossy(&verify.stderr));
            assert!(!text.contains("untracked_todo"), "{text}");
        }
    }
}

#[test]
fn each_ticket_takes_the_attributes_of_its_own_comment() {
    let source = "f(/* TODO: one [priority=high] [tag=a] */ 1, /* TODO: two [priority=low] [tag=b] */ 2); // see TW-9\n";
    for service in [false, true] {
        let fixtures = workspace("b.js", source);
        scan(&fixtures, service, false);
        let ticket = |id: &str, title: &str, priority: &str, tag: &str| (id.to_string(), title.to_string(), priority.to_string(), vec![tag.to_string()]);
        assert_eq!(tickets(&fixtures), [ticket("TW-1", "one", "High", "a"), ticket("TW-2", "two", "Low", "b")], "service={service}");
        assert_eq!(read(&fixtures, "b.js"), "f(/* TODO (TW-1): one */ 1, /* TODO (TW-2): two */ 2); // see TW-9\n");
    }
}

#[test]
fn a_comment_that_fails_leaves_the_others_on_its_line_alone() {
    let bad = "/* TODO: bad [priority=zzz] */";
    for service in [false, true] {
        for (source, expected, keyed) in [
            (format!("{bad} /* TODO: good */\n"), [found("failed", None), found("created", Some("TW-1"))], format!("{bad} /* TODO (TW-1): good */\n")),
            (format!("/* TODO: good */ {bad}\n"), [found("created", Some("TW-1")), found("failed", None)], format!("/* TODO (TW-1): good */ {bad}\n")),
        ] {
            let fixtures = workspace("b.js", &source);
            let preview: Vec<_> = scan(&fixtures, service, true).into_iter().map(|(status, _)| status).collect();
            let result = scan(&fixtures, service, false);
            assert_eq!(result, expected, "service={service}");
            assert_eq!(preview, result.into_iter().map(|(status, _)| status).collect::<Vec<_>>());
            assert_eq!(read(&fixtures, "b.js"), keyed);
            assert_eq!(titles(&fixtures), ["good"]);
        }
    }
}

#[test]
fn a_comment_without_a_key_gets_a_ticket_beside_one_that_has_a_key() {
    for service in [false, true] {
        let fixtures = workspace("b.js", "f(a /* TODO: one */);\n");
        scan(&fixtures, service, false);
        // The rest of a block comment and a plain comment stand before them.
        fs::write(fixtures.get_temp_path().join("src/b.js"), "/* text\n */ /* plain */ f(a /* TODO (TW-1): one */, b /* TODO: two */);\n").unwrap();
        let result = scan(&fixtures, service, false);
        assert_eq!(result, [found("updated", Some("TW-1")), found("created", Some("TW-2"))], "service={service}");
        assert_eq!(read(&fixtures, "b.js"), "/* text\n */ /* plain */ f(a /* TODO (TW-1): one */, b /* TODO (TW-2): two */);\n");
        assert_eq!(titles(&fixtures), ["one", "two"]);
    }
}

#[test]
fn the_text_preview_shows_one_edit_per_comment() {
    let fixtures = workspace("a.c", MIXED);
    let output = lotar(&fixtures, &["scan", "--dry-run"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let edits: Vec<&str> = stdout.lines().filter_map(|line| line.trim_start().strip_prefix("+ ")).collect();
    assert_eq!(edits, ["int x; /* TODO (TW-NEW): alpha */ int y; // FIXME: beta", "int x; /* TODO: alpha */ int y; // FIXME (TW-NEW): beta"]);
}

#[test]
fn a_rest_target_applies_only_the_comment_it_names() {
    let fixtures = workspace("a.c", MIXED);
    let preview = rest(&fixtures, true, json!([])).entries;
    let edits: Vec<_> = preview.iter().map(|entry| entry.updated_line.as_deref().unwrap()).collect();
    assert_eq!(edits, ["int x; /* TODO (TW-NEW): alpha */ int y; // FIXME: beta", "int x; /* TODO: alpha */ int y; // FIXME (TW-NEW): beta"]);
    let target = |index: usize| {
        let entry = serde_json::to_value(&preview[index]).unwrap();
        json!([{ "file": entry["file"], "line": entry["line"], "comment": entry["comment"] }])
    };

    let applied = rest(&fixtures, false, target(1)).entries;
    assert_eq!(applied.iter().map(|entry| entry.title.as_str()).collect::<Vec<_>>(), ["beta"]);
    assert_eq!(read(&fixtures, "a.c"), "int x; /* TODO: alpha */ int y; // FIXME (TW-1): beta\n");
    assert_eq!(titles(&fixtures), ["beta"]);

    rest(&fixtures, false, target(0));
    assert_eq!(read(&fixtures, "a.c"), "int x; /* TODO (TW-2): alpha */ int y; // FIXME (TW-1): beta\n");
    assert_eq!(titles(&fixtures), ["beta", "alpha"]);
}

#[test]
fn a_rest_target_without_a_comment_applies_the_whole_line() {
    let fixtures = workspace("a.c", &format!("{MIXED}// TODO: other line\n"));
    let file = rest(&fixtures, true, json!([])).entries[0].file.clone();
    assert_eq!(rest(&fixtures, false, json!([{ "file": file, "line": 1 }])).entries.len(), 2);
    assert_eq!(titles(&fixtures), ["alpha", "beta"]);
}
