//! DEV-1628: a finding scan can't process is reported and left alone; the
//! rest of the run goes on, the same way in the CLI and over REST.

use crate::common;
use common::TestFixtures;
use lotar::api_types::{ScanRequest, ScanResponse};
use serde_json::Value;
use std::fs;
use std::process::Output;

const SOURCE: &str = "// TODO: first thing [priority=high]\n// FIXME: bad prio [priority=zzz]\n// TODO: third thing\n";

fn workspace(config: &str) -> TestFixtures {
    let fixtures = TestFixtures::new();
    fs::write(fixtures.tasks_root.join("config.yml"), format!("default:\n  project: SC\n  reporter: tester\n{config}")).unwrap();
    fs::create_dir_all(fixtures.get_temp_path().join("src")).unwrap();
    fixtures
}

fn lotar(fixtures: &TestFixtures, args: &[&str]) -> Output {
    common::lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).args(args).output().unwrap()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| panic!("{err}: {output:?}"))
}

fn rest(fixtures: &TestFixtures, dry_run: bool) -> ScanResponse {
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(Some(fixtures.tasks_root.to_str().unwrap()), None).unwrap();
    let request =
        ScanRequest { paths: vec![fixtures.get_temp_path().join("src").display().to_string()], project: Some("SC".into()), dry_run, ..Default::default() };
    lotar::services::scan_service::ScanService::run(&resolver, request).unwrap()
}

fn titles(fixtures: &TestFixtures) -> Vec<String> {
    let mut titles: Vec<String> = fixtures.create_storage().search(&Default::default()).into_iter().map(|(_, task)| task.title).collect();
    titles.sort();
    titles
}

#[test]
fn an_invalid_line_is_reported_and_the_later_steps_still_run() {
    let fixtures = workspace("");
    let root = fixtures.get_temp_path();
    let git = |args: &[&str]| {
        let mut full = vec!["-c", "user.name=t", "-c", "user.email=t@e", "-c", "commit.gpgsign=false"];
        full.extend_from_slice(args);
        assert!(std::process::Command::new("git").current_dir(root).args(&full).output().unwrap().status.success());
    };
    git(&["init", "-q"]);
    fs::write(root.join("src/m.rs"), "// TODO: moved item\n").unwrap();
    assert!(lotar(&fixtures, &["scan"]).status.success());
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "a"]);
    git(&["mv", "src/m.rs", "src/n.rs"]);
    fs::write(root.join("src/a.rs"), SOURCE).unwrap();
    fs::write(root.join("src/z.rs"), "// see SC-1 for more\n").unwrap();

    let output = lotar(&fixtures, &["scan"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr.contains("a.rs:2: ") && stderr.contains("'zzz'"), "{stderr}");
    assert_eq!(
        fs::read_to_string(root.join("src/a.rs")).unwrap(),
        "// TODO (SC-2): first thing \n// FIXME: bad prio [priority=zzz]\n// TODO (SC-3): third thing\n"
    );
    assert_eq!(titles(&fixtures), ["first thing", "moved item", "third thing"]);
    let moved = fs::read_to_string(fixtures.tasks_root.join("SC/1.yml")).unwrap();
    assert!(moved.contains("src/n.rs#1") && !moved.contains("src/m.rs"), "the moved reference is repaired: {moved}");
    assert!(moved.contains("src/z.rs#1"), "the mention is anchored: {moved}");
}

#[test]
fn json_lists_what_was_created_and_why_a_line_failed() {
    let fixtures = workspace("");
    fs::write(fixtures.get_temp_path().join("src/a.rs"), SOURCE).unwrap();
    let output = lotar(&fixtures, &["--format", "json", "scan"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let body = json(&output);
    assert_eq!(body["status"], "partial");
    assert_eq!((&body["dry_run"], &body["count"]), (&Value::from(false), &Value::from(3)));
    assert_eq!(body["summary"], serde_json::json!({"created": 2, "updated": 0, "skipped": 0, "failed": 1}));
    let findings = body["findings"].as_array().unwrap();
    let field = |name: &str| findings.iter().map(|finding| finding[name].clone()).collect::<Vec<_>>();
    assert_eq!(field("status"), ["created", "failed", "created"]);
    assert_eq!(field("task_id"), [Value::from("SC-1"), Value::Null, Value::from("SC-2")]);
    assert_eq!(field("key"), [Value::Null, Value::Null, Value::Null]);
    assert_eq!(findings[1]["line"], 2);
    assert!(findings[1]["file"].as_str().unwrap().ends_with("a.rs"));
    assert!(findings[1]["message"].as_str().unwrap().contains("'zzz'"), "{body}");
}

#[test]
fn dry_run_reports_the_invalid_line_and_writes_nothing() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), SOURCE).unwrap();

    let text = lotar(&fixtures, &["scan", "--dry-run"]);
    assert_eq!(text.status.code(), Some(1), "{text:?}");
    assert!(String::from_utf8_lossy(&text.stderr).contains("a.rs:2: "), "{text:?}");
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("first thing") && stdout.contains("third thing") && !stdout.contains("bad prio"), "{stdout}");

    let body = json(&lotar(&fixtures, &["--format", "json", "scan", "--dry-run"]));
    assert_eq!(body["status"], "partial");
    assert_eq!(body["findings"][1]["status"], "failed");

    let response = rest(&fixtures, true);
    assert_eq!((response.status.as_str(), response.summary.created, response.summary.failed), ("partial", 2, 1));
    assert_eq!(response.entries[1].message.as_deref(), body["findings"][1]["message"].as_str());

    assert_eq!(fs::read_to_string(root.join("src/a.rs")).unwrap(), SOURCE);
    assert_eq!(fs::read_dir(&fixtures.tasks_root).unwrap().count(), 0, "a dry run writes no task or config");
}

/// Every attribute is judged and stored alike, previewed or applied.
#[test]
fn cli_and_rest_treat_each_attribute_the_same() {
    let config = "issue:\n  tags: [infra]\nmembers: [alice]\nstrict_members: true\nauto:\n  populate_members: false\n  set_reporter: false\n";
    let cases = [
        ("priority=zzz", false),
        ("type=zzz", false),
        ("effort=zzz", false),
        ("effort=1h 2pt", false),
        ("due=someday", false),
        ("tag=unknown", false),
        ("assignee=mallory", false),
        ("status=Done", false),
        ("due=2030-01-02", true),
        ("due=tomorrow", true),
        ("effort=90m", true),
        ("tag=infra", true),
        ("assignee=@alice", true),
        ("ticket=EXT-9", true),
    ];
    for (attribute, valid) in cases {
        let mut stored = Vec::new();
        for service in [false, true] {
            let fixtures = workspace(config);
            let source = fixtures.get_temp_path().join("src/a.rs");
            // `ticket=` names an external ticket: nothing to create, nothing wrong.
            let text = format!("// TODO: item [{attribute}]\n");
            fs::write(&source, &text).unwrap();
            for dry_run in [true, false] {
                let (status, failed) = if service {
                    let response = rest(&fixtures, dry_run);
                    (response.entries[0].status.clone(), response.summary.failed)
                } else {
                    let output = lotar(&fixtures, if dry_run { &["--format", "json", "scan", "--dry-run"] } else { &["--format", "json", "scan"] });
                    assert_eq!(output.status.success(), valid, "{attribute}: {output:?}");
                    let body = json(&output);
                    (body["findings"][0]["status"].as_str().unwrap().to_string(), body["summary"]["failed"].as_u64().unwrap() as usize)
                };
                assert_eq!(failed, usize::from(!valid), "{attribute} service={service} dry_run={dry_run}");
                stored.push(status);
            }
            if !valid {
                assert_eq!(fs::read_to_string(&source).unwrap(), text);
            }
            let tasks = fixtures.create_storage().search(&Default::default());
            stored.extend(tasks.iter().map(|(_, task)| format!("{:?} {:?} {:?} {:?}", task.due_date, task.effort, task.tags, task.assignee)));
        }
        let (cli, service) = stored.split_at(stored.len() / 2);
        assert_eq!(cli, service, "{attribute}");
    }
}

#[test]
fn a_read_only_file_does_not_stop_the_run() {
    let fixtures = workspace("");
    let source = |name: &str| fixtures.get_temp_path().join("src").join(name);
    fs::write(source("a.rs"), "// TODO: locked\n").unwrap();
    fs::write(source("b.rs"), "// TODO: open\n").unwrap();
    let mut permissions = fs::metadata(source("a.rs")).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(source("a.rs"), permissions).unwrap();
    let output = lotar(&fixtures, &["scan"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("a.rs:1: "), "{output:?}");
    assert_eq!(titles(&fixtures), ["open"]);
}
