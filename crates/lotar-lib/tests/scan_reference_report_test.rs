//! DEV-2010: a scan says which tickets it changed. A comment whose ticket
//! already points at it is `skipped`, a moved one `updated`, the same in a dry
//! run, in the CLI and over REST; text output names what moved.

use crate::common;
use common::TestFixtures;
use lotar::api_types::{ScanRequest, ScanResponse};
use lotar::storage::task::Task;
use lotar::types::ReferenceEntry;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

const UP_TO_DATE: &str = "Reference is up to date";

/// Ticket SC-1 with code references `anchors`, and `source` in `src/a.rs`.
fn workspace(source: &str, anchors: &[&str]) -> TestFixtures {
    let fixtures = TestFixtures::new();
    fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: SC\n  reporter: tester\n").unwrap();
    // Both surfaces then name files relative to the repository.
    fs::create_dir_all(fixtures.get_temp_path().join(".git")).unwrap();
    fs::create_dir_all(fixtures.get_temp_path().join("src")).unwrap();
    fs::write(fixtures.get_temp_path().join("src/a.rs"), source).unwrap();
    assert!(lotar(&fixtures, &["add", "Known"]).1);
    edit(&fixtures, |task| task.references = anchors.iter().map(|code| ReferenceEntry { code: Some(code.to_string()), ..Default::default() }).collect());
    fixtures
}

fn task_file(fixtures: &TestFixtures) -> PathBuf {
    fixtures.tasks_root.join("SC/1.yml")
}

fn edit(fixtures: &TestFixtures, change: impl FnOnce(&mut Task)) {
    let mut task: Task = serde_yaml_ng::from_slice(&fs::read(task_file(fixtures)).unwrap()).unwrap();
    change(&mut task);
    fs::write(task_file(fixtures), serde_yaml_ng::to_string(&task).unwrap()).unwrap();
}

fn codes(fixtures: &TestFixtures) -> Vec<String> {
    let task: Task = serde_yaml_ng::from_slice(&fs::read(task_file(fixtures)).unwrap()).unwrap();
    task.references.into_iter().filter_map(|reference| reference.code).collect()
}

fn lotar(fixtures: &TestFixtures, args: &[&str]) -> (String, bool) {
    let output = common::lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).args(args).output().unwrap();
    (String::from_utf8_lossy(&output.stdout).replace('\\', "/"), output.status.success())
}

fn scan(fixtures: &TestFixtures, dry_run: bool, extra: &[&str]) -> String {
    let mut args = vec!["scan"];
    args.extend(dry_run.then_some("--dry-run"));
    args.extend(extra);
    let (stdout, ok) = lotar(fixtures, &args);
    assert!(ok, "{stdout}");
    stdout
}

fn scan_json(fixtures: &TestFixtures, dry_run: bool) -> Value {
    serde_json::from_str(&scan(fixtures, dry_run, &["--format", "json"])).unwrap()
}

fn rest(fixtures: &TestFixtures, dry_run: bool) -> ScanResponse {
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(Some(fixtures.tasks_root.to_str().unwrap()), None).unwrap();
    let request = ScanRequest { project: Some("SC".into()), dry_run, ..Default::default() };
    lotar::services::scan_service::ScanService::run(&resolver, request).unwrap()
}

/// Status, ticket and message of each comment, the preview first; the preview
/// must leave the ticket as it is.
fn both_runs<T>(fixtures: &TestFixtures, run: impl Fn(bool) -> T) -> [T; 2] {
    let before = fs::read(task_file(fixtures)).unwrap();
    let preview = run(true);
    assert_eq!(fs::read(task_file(fixtures)).unwrap(), before, "a dry run writes nothing");
    [preview, run(false)]
}

fn rest_entries(response: &ScanResponse) -> Vec<(&str, &str, Option<&str>, Option<&str>)> {
    response.entries.iter().map(|entry| (entry.status.as_str(), entry.action.as_str(), entry.task_id.as_deref(), entry.message.as_deref())).collect()
}

#[test]
fn json_skips_an_unchanged_comment_and_updates_a_moved_one() {
    let unchanged = workspace("// TODO (SC-1): fix me\n", &["src/a.rs#1"]);
    let before = fs::read(task_file(&unchanged)).unwrap();
    for body in both_runs(&unchanged, |dry_run| scan_json(&unchanged, dry_run)) {
        assert_eq!(body["summary"], json!({"created": 0, "updated": 0, "skipped": 1, "failed": 0}));
        let finding = &body["findings"][0];
        assert_eq!((&finding["status"], &finding["task_id"], &finding["message"]), (&json!("skipped"), &json!("SC-1"), &json!(UP_TO_DATE)));
    }
    assert_eq!(fs::read(task_file(&unchanged)).unwrap(), before);

    let moved = workspace("\n\n// TODO (SC-1): fix me\n", &["src/a.rs#1"]);
    let [preview, real] = both_runs(&moved, |dry_run| scan_json(&moved, dry_run));
    for body in [&preview, &real] {
        assert_eq!(body["summary"], json!({"created": 0, "updated": 1, "skipped": 0, "failed": 0}));
        assert_eq!((&body["findings"][0]["status"], &body["findings"][0]["task_id"]), (&json!("updated"), &json!("SC-1")));
    }
    assert_eq!(preview["findings"][0]["message"], "Dry run: would refresh reference");
    assert_eq!(real["findings"][0]["message"], Value::Null);
    assert_eq!(codes(&moved), ["src/a.rs#3"]);
}

#[test]
fn text_names_a_moved_reference_and_nothing_else() {
    // With and without a signal word: a plain mention moves the same way.
    for (comment, found) in [("// TODO (SC-1): fix me", "Found 1 TODO comment(s):"), ("// see SC-1", "No TODO comments found.")] {
        let fixtures = workspace(&format!("{comment}\n"), &["src/a.rs#1"]);
        for text in both_runs(&fixtures, |dry_run| scan(&fixtures, dry_run, &[])) {
            let lines: Vec<_> = text.lines().collect();
            assert!(lines.len() == 2 && lines[1].ends_with(found), "nothing moved: {text}");
        }

        fs::write(fixtures.get_temp_path().join("src/a.rs"), format!("\n\n{comment}\n")).unwrap();
        let [preview, real] = both_runs(&fixtures, |dry_run| scan(&fixtures, dry_run, &[]));
        for (text, expected) in [(preview, "Would move reference of SC-1: src/a.rs#1 → src/a.rs#3"), (real, "Moved reference of SC-1: src/a.rs#1 → src/a.rs#3")]
        {
            let lines: Vec<_> = text.lines().collect();
            assert!(lines.len() == 3 && lines[2].ends_with(expected), "{expected}: {text}");
        }
        assert_eq!(codes(&fixtures), ["src/a.rs#3"]);
    }
}

#[test]
fn rest_reports_findings_and_mentions_by_what_changed() {
    for comment in ["// TODO (SC-1): fix me", "// see SC-1"] {
        let fixtures = workspace(&format!("{comment}\n"), &["src/a.rs#1"]);
        for response in both_runs(&fixtures, |dry_run| rest(&fixtures, dry_run)) {
            assert_eq!(rest_entries(&response), [("skipped", "skip", Some("SC-1"), Some(UP_TO_DATE))], "{comment}");
            assert_eq!((response.summary.updated, response.summary.skipped), (0, 1));
        }

        fs::write(fixtures.get_temp_path().join("src/a.rs"), format!("\n\n{comment}\n")).unwrap();
        let [preview, real] = both_runs(&fixtures, |dry_run| rest(&fixtures, dry_run));
        assert_eq!(rest_entries(&preview), [("updated", "refresh", Some("SC-1"), Some("Dry run: would refresh reference"))], "{comment}");
        assert_eq!(rest_entries(&real), [("updated", "refresh", Some("SC-1"), None)], "{comment}");
        assert_eq!((real.summary.updated, real.summary.skipped), (1, 0));
        assert_eq!(codes(&fixtures), ["src/a.rs#3"]);
    }
}

/// The first comment's refresh moves both references, so the second one finds
/// its own in place: a preview has to know that too.
#[test]
fn a_dry_run_judges_later_comments_like_the_real_run() {
    let source = "\n\n// TODO (SC-1): one\n// TODO (SC-1): two\n// see SC-1\n";
    let cli = workspace(source, &["src/a.rs#1", "src/a.rs#2"]);
    let [preview, real] = both_runs(&cli, |dry_run| scan_json(&cli, dry_run));
    assert_eq!(preview["summary"], real["summary"]);
    assert_eq!(real["summary"], json!({"created": 0, "updated": 1, "skipped": 1, "failed": 0}));

    let api = workspace(source, &["src/a.rs#1", "src/a.rs#2"]);
    let [preview, real] = both_runs(&api, |dry_run| rest(&api, dry_run));
    let statuses = |response: &ScanResponse| response.entries.iter().map(|entry| entry.status.clone()).collect::<Vec<_>>();
    assert_eq!(statuses(&preview), statuses(&real));
    assert_eq!(statuses(&real), ["updated", "skipped", "updated"]);

    // Text names the same moves in both runs, each once.
    let text = workspace(source, &["src/a.rs#1", "src/a.rs#2"]);
    let [preview, real] = both_runs(&text, |dry_run| scan(&text, dry_run, &[]));
    assert_eq!(preview.replace("Would move", "Moved").replace("Would anchor", "Anchored"), real);
    assert_eq!(real.matches("Moved reference of SC-1").count(), 2, "{real}");
}

/// Comments with the ticket's old and new ID both keep their reference.
#[test]
fn an_old_id_refreshes_the_ticket_it_became() {
    let source = "\n// TODO (OLD-7): before the move\n// TODO (SC-1): after it\n";
    let fixtures = || {
        let fixtures = workspace(source, &["src/a.rs#1"]);
        edit(&fixtures, |task| task.moved_from = vec!["OLD-7".into()]);
        // What a move leaves behind under the old ID.
        fs::create_dir_all(fixtures.tasks_root.join("OLD")).unwrap();
        fs::write(fixtures.tasks_root.join("OLD/7.yml"), "title: Known\nmoved_to: SC-1\n").unwrap();
        fixtures
    };
    let cli = fixtures();
    for body in both_runs(&cli, |dry_run| scan_json(&cli, dry_run)) {
        assert_eq!(body["findings"][0]["status"], "updated", "{body}");
    }
    assert_eq!(codes(&cli), ["src/a.rs#2", "src/a.rs#3"]);
    for body in both_runs(&cli, |dry_run| scan_json(&cli, dry_run)) {
        assert_eq!(body["summary"], json!({"created": 0, "updated": 0, "skipped": 2, "failed": 0}));
    }
    let api = fixtures();
    rest(&api, false);
    assert_eq!(codes(&api), ["src/a.rs#2", "src/a.rs#3"]);
    for response in both_runs(&api, |dry_run| rest(&api, dry_run)) {
        assert_eq!(response.summary.skipped, 2);
    }
}

#[test]
fn created_and_unknown_comments_report_as_before() {
    let source = "// TODO: new\n// TODO (EXT-9): elsewhere\n";
    let external = "External ticket mention: no local task";
    let fixtures = workspace(source, &[]);
    let [preview, real] = both_runs(&fixtures, |dry_run| scan_json(&fixtures, dry_run));
    for body in [&preview, &real] {
        assert_eq!(body["summary"], json!({"created": 1, "updated": 0, "skipped": 1, "failed": 0}));
        assert_eq!((&body["findings"][1]["task_id"], &body["findings"][1]["message"]), (&Value::Null, &json!(external)));
    }
    assert_eq!((&preview["findings"][0]["task_id"], &real["findings"][0]["task_id"]), (&Value::Null, &json!("SC-2")));

    let fixtures = workspace(source, &[]);
    let [preview, real] = both_runs(&fixtures, |dry_run| rest(&fixtures, dry_run));
    assert_eq!(rest_entries(&preview), [("created", "create", None, Some("Dry run: would create task")), ("skipped", "skip", None, Some(external))]);
    assert_eq!(rest_entries(&real), [("created", "create", Some("SC-2"), None), ("skipped", "skip", None, Some(external))]);
}
