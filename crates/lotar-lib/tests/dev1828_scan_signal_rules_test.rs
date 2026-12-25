//! DEV-1828: ordinary comments starting with issue-type words or compound tokens
//! (such as `// Feature flags are read once at startup.`, `// Bug-free by design.`,
//! `// TODO-list widget renders here.`, `// todo!() panics here`) are not findings,
//! leading title separators are stripped, and existing known-ID mentions keep their
//! code references across scans and `--reanchor`.

use crate::common;
use common::TestFixtures;
use lotar::api_types::{ScanRequest, ScanResponse};
use serde_json::Value;
use std::fs;
use std::process::Output;

const NON_FINDINGS: &str = "\
// Feature flags are read once at startup.
// Bug-free by design.
// TODO-list widget renders here.
// todo!() panics here
";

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

fn rest(fixtures: &TestFixtures, dry_run: bool, reanchor: bool) -> ScanResponse {
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(Some(fixtures.tasks_root.to_str().unwrap()), None).unwrap();
    let request = ScanRequest {
        paths: vec![fixtures.get_temp_path().join("src").display().to_string()],
        project: Some("SC".into()),
        dry_run,
        reanchor,
        ..Default::default()
    };
    lotar::services::scan_service::ScanService::run(&resolver, request).unwrap()
}

#[test]
fn ordinary_comments_and_compounds_are_no_findings_across_cli_and_rest() {
    let fixtures = workspace("");
    let src = fixtures.get_temp_path().join("src/lib.rs");
    fs::write(&src, NON_FINDINGS).unwrap();

    // CLI --dry-run
    let dry = lotar(&fixtures, &["--format", "json", "scan", "--dry-run"]);
    assert!(dry.status.success(), "{dry:?}");
    assert_eq!(json(&dry)["count"], 0);
    assert_eq!(fs::read_to_string(&src).unwrap(), NON_FINDINGS);

    // REST POST /api/scan/run (dry_run and apply)
    let rest_dry = rest(&fixtures, true, false);
    assert!(rest_dry.entries.is_empty(), "{rest_dry:?}");
    let rest_apply = rest(&fixtures, false, false);
    assert!(rest_apply.entries.is_empty(), "{rest_apply:?}");
    assert_eq!(fs::read_to_string(&src).unwrap(), NON_FINDINGS);

    // CLI scan (apply)
    let apply = lotar(&fixtures, &["--format", "json", "scan"]);
    assert!(apply.status.success(), "{apply:?}");
    assert_eq!(json(&apply)["count"], 0);
    assert_eq!(fs::read_to_string(&src).unwrap(), NON_FINDINGS);
    assert!(fixtures.create_storage().search(&Default::default()).is_empty());
}

#[test]
fn valid_issue_types_signal_words_and_separators_produce_clean_titles() {
    let fixtures = workspace("scan:\n  signal_words:\n    - TODO\n    - FIXME\n    - HACK\n    - BUG\n    - NOTE\n    - DEBT\n");
    let src = fixtures.get_temp_path().join("src/cases.rs");
    let contents = "\
// Feature: x
// Bug (SC-99): x
// Bug [priority=high] x
// Bug - x
// BUG x
// TODO x
// todo x
// FIXME x
// HACK x
// DEBT custom without colon
// TODO - dash
// TODO -- dash
// TODO — dash
// TODO, dash
// TODO!: dash
// TODO?: dash
// TODO(bob) - dash
// TODO: colon - inner
";
    fs::write(&src, contents).unwrap();

    let response = rest(&fixtures, false, false);
    assert_eq!(response.entries.len(), 18, "{response:?}");
    assert_eq!(response.summary.failed, 0, "{response:?}");

    let storage = fixtures.create_storage();
    let tasks = storage.search(&Default::default());
    // SC-99 is an external key (skipped), so 17 tasks are created.
    assert_eq!(tasks.len(), 17);

    let entry_titles: Vec<&str> = response.entries.iter().map(|e| e.title.as_str()).collect();
    assert_eq!(
        entry_titles,
        vec![
            "x",
            "x",
            "[priority=high] x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "x",
            "custom without colon",
            "dash",
            "dash",
            "dash",
            "dash",
            "dash",
            "dash",
            "dash",
            "colon - inner",
        ]
    );

    // Created task titles never start with a separator (and inline attrs are stripped).
    let created_titles: Vec<String> = tasks.iter().map(|(_, t)| t.title.clone()).collect();
    assert!(created_titles.iter().any(|t| t == "colon - inner"), "{created_titles:?}");
    assert!(created_titles.iter().any(|t| t == "custom without colon"), "{created_titles:?}");
    assert_eq!(created_titles.iter().filter(|t| t.as_str() == "dash").count(), 7, "{created_titles:?}");
    assert!(!created_titles.iter().any(|t| t.starts_with('-') || t.starts_with(',') || t.starts_with('!') || t.starts_with('?')), "{created_titles:?}");
}

#[test]
fn non_finding_comment_with_known_id_keeps_reference_and_survives_reanchor() {
    let fixtures = workspace("");
    // Create a known task SC-1 first.
    let add = lotar(&fixtures, &["add", "Existing task"]);
    assert!(add.status.success(), "{add:?}");

    let src = fixtures.get_temp_path().join("src/refs.rs");
    let source = "\
// Feature flags for SC-1 are read once at startup.
// Bug-free design from SC-1.
";
    fs::write(&src, source).unwrap();

    // Scan with enable_mentions on (default): zero new findings, source unchanged,
    // but both lines anchor SC-1 as bare mentions.
    let scan = lotar(&fixtures, &["--format", "json", "scan"]);
    assert!(scan.status.success(), "{scan:?}");
    assert_eq!(json(&scan)["count"], 0);
    assert_eq!(fs::read_to_string(&src).unwrap(), source);

    let task_before = fixtures.create_storage().get("SC-1", "SC").unwrap();
    let codes_before: Vec<String> = task_before.references.iter().filter_map(|r| r.code.clone()).collect();
    assert!(codes_before.iter().any(|c| c.ends_with("src/refs.rs#1")), "{codes_before:?}");
    assert!(codes_before.iter().any(|c| c.ends_with("src/refs.rs#2")), "{codes_before:?}");

    // `--reanchor` must keep both references and not prune them.
    let reanchor = lotar(&fixtures, &["scan", "--reanchor"]);
    assert!(reanchor.status.success(), "{reanchor:?}");
    let task_after = fixtures.create_storage().get("SC-1", "SC").unwrap();
    let codes_after: Vec<String> = task_after.references.iter().filter_map(|r| r.code.clone()).collect();
    assert_eq!(codes_after, codes_before);
}
