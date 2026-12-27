//! DEV-2128: a `#` inside a word of shell code or YAML starts no comment. Scan
//! leaves it alone and finds the real comment after it, on every surface.

use crate::common;
use lotar::api_types::ScanRequest;
use std::fs;
use std::path::Path;

const SHELL: &str = "name=${1#todo }\nopen http://x/page#todo\nn=$# # TODO: real one\n";
const YAML: &str = "url: http://a/#todo\nlink: http://a/b#c # TODO: real yaml\n";

fn workspace() -> tempfile::TempDir {
    let temp = common::temp_dir();
    common::write_minimal_config(&temp.path().join(".tasks"), "AB", "");
    fs::create_dir_all(temp.path().join("s")).unwrap();
    fs::write(temp.path().join("s/a.sh"), SHELL).unwrap();
    fs::write(temp.path().join("s/b.yml"), YAML).unwrap();
    temp
}

fn lotar(root: &Path, args: &[&str]) -> serde_json::Value {
    let out = common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "--tasks-dir"]).arg(root.join(".tasks")).args(args).output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{args:?}: {err}: {out:?}"))
}

fn rest_scan(root: &Path) -> lotar::api_types::ScanResponse {
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(Some(root.join(".tasks").to_str().unwrap()), None).unwrap();
    let request = ScanRequest { paths: vec![root.join("s").display().to_string()], project: Some("AB".into()), ..Default::default() };
    lotar::services::scan_service::ScanService::run(&resolver, request).unwrap()
}

/// The two real comments carry their keys and nothing else changed.
fn assert_scanned(root: &Path) {
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    assert_eq!(read("s/a.sh"), SHELL.replace("TODO", "TODO (AB-1)"));
    assert_eq!(read("s/b.yml"), YAML.replace("TODO", "TODO (AB-2)"));
    assert!(!root.join(".tasks/AB/3.yml").exists());
}

#[test]
fn cli_scan_changes_only_the_real_comments() {
    let temp = workspace();
    let first = lotar(temp.path(), &["scan", "s"]);
    assert_eq!(first["summary"]["created"], 2, "{first}");
    assert_scanned(temp.path());
    let second = lotar(temp.path(), &["scan", "s"]);
    assert_eq!(second["summary"]["created"], 0, "{second}");
    assert_scanned(temp.path());
}

#[test]
fn rest_scan_changes_only_the_real_comments() {
    let temp = workspace();
    assert_eq!(rest_scan(temp.path()).summary.created, 2);
    assert_scanned(temp.path());
    assert_eq!(rest_scan(temp.path()).summary.created, 0);
    assert_scanned(temp.path());
}

#[test]
fn verify_reports_only_the_real_comments() {
    let temp = workspace();
    let report = lotar(temp.path(), &["verify"]);
    let findings = report["findings"].as_array().unwrap();
    let untracked: Vec<&str> =
        findings.iter().filter(|finding| finding["code"] == "untracked_todo").filter_map(|finding| finding["location"].as_str()).collect();
    assert_eq!(untracked, ["s/a.sh:3", "s/b.yml:2"], "{report}");
}
