//! DEV-1899: scan says which files it read only in part, the same in text,
//! JSON and over REST, and the exit code stays 0.

use crate::common;
use common::TestFixtures;
use lotar::api_types::ScanRequest;
use serde_json::Value;
use std::fs;

fn scan(fixtures: &TestFixtures, args: &[&str]) -> String {
    let output = common::lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).args(args).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn partly_read_files_are_reported_in_text_json_and_rest() {
    let fixtures = TestFixtures::new();
    fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: SC\n  reporter: tester\n").unwrap();
    let src = fixtures.get_temp_path().join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("read.js"), "const half = total / 2;\n").unwrap();
    assert!(!scan(&fixtures, &["scan", "src", "--dry-run", "--detailed"]).contains("in part"));

    fs::write(src.join("a.py"), "x = 1\nt = f\"{d['a']}\"\n").unwrap();
    fs::write(src.join("b.vue"), "<p>don't</p>\n<script>\nconst r = /[/;\n</script>\n").unwrap();

    let text = scan(&fixtures, &["scan", "src", "--dry-run"]);
    let last = text.lines().last().unwrap();
    assert!(last.contains("2 file(s) read only in part") && last.contains("--detailed"), "{text}");
    assert!(!text.contains("a.py"), "{text}");
    let text = scan(&fixtures, &["scan", "src", "--dry-run", "--detailed"]);
    let lines: Vec<&str> = text.lines().rev().take(3).collect();
    assert!(lines[0].contains("2 file(s) read only in part"), "{text}");
    assert!(lines[1].ends_with("b.vue:1, 3") && lines[2].ends_with("a.py:2"), "{text}");

    // Overlapping paths don't count a file twice.
    let body: Value = serde_json::from_str(&scan(&fixtures, &["--format", "json", "scan", "src", "src", "--dry-run"])).unwrap();
    assert_eq!(body["status"], "ok");
    let partial = body["partial_files"].as_array().unwrap();
    assert_eq!(partial.iter().map(|file| file["lines"].clone()).collect::<Vec<_>>(), [serde_json::json!([2]), serde_json::json!([1, 3])]);
    assert!(partial[0]["file"].as_str().unwrap().ends_with("a.py") && partial[1]["file"].as_str().unwrap().ends_with("b.vue"), "{body}");

    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(Some(fixtures.tasks_root.to_str().unwrap()), None).unwrap();
    let request = ScanRequest { paths: vec![src.display().to_string()], project: Some("SC".into()), dry_run: true, ..Default::default() };
    let response = lotar::services::scan_service::ScanService::run(&resolver, request).unwrap();
    assert_eq!(response.status, "ok");
    let rest: Vec<_> = response.partial_files.iter().map(|partial| (partial.file.rsplit('/').next().unwrap(), partial.lines.clone())).collect();
    assert_eq!(rest, [("a.py", vec![2]), ("b.vue", vec![1, 3])]);
}
