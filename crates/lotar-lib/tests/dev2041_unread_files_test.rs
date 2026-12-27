//! DEV-2041: scan and verify report the source files they can't read (not
//! UTF-8, no read permission) instead of skipping them silently.

use crate::common;
use common::TestFixtures;
use lotar::api_types::{ScanRequest, ScanResponse};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

const LATIN1: &[u8] = b"// TODO: caf\xe9 latin1\n// SC-1\n";

fn utf16(text: &str, bom: bool) -> Vec<u8> {
    bom.then_some(0xFEFF).into_iter().chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect()
}

fn fixtures() -> (TestFixtures, PathBuf) {
    let fixtures = TestFixtures::new();
    fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: SC\n  reporter: tester\n").unwrap();
    let src = fixtures.get_temp_path().join("src");
    fs::create_dir_all(&src).unwrap();
    (fixtures, src)
}

fn lotar(fixtures: &TestFixtures, args: &[&str]) -> String {
    let output = common::lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).args(args).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn rest(fixtures: &TestFixtures, request: ScanRequest) -> ScanResponse {
    let resolver = lotar::workspace::TasksDirectoryResolver::resolve(Some(fixtures.tasks_root.to_str().unwrap()), None).unwrap();
    lotar::services::scan_service::ScanService::run(&resolver, request).unwrap()
}

#[test]
fn files_in_another_encoding_are_reported_in_text_json_rest_and_verify() {
    let (fixtures, src) = fixtures();
    fs::write(src.join("a.js"), LATIN1).unwrap();
    fs::write(src.join("b.js"), utf16("// TODO: utf16 file\n", true)).unwrap();
    fs::write(src.join("c.js"), utf16("// TODO: utf16 file\n", false)).unwrap();
    fs::write(src.join("ok.js"), "// TODO: read\n").unwrap();
    // Ignored, excluded and unsupported files are not reported.
    fs::write(src.join(".lotarignore"), "ignored.js\n").unwrap();
    for name in ["ignored.js", "excluded.py", "unsupported.bin"] {
        fs::write(src.join(name), LATIN1).unwrap();
    }

    let text = lotar(&fixtures, &["scan", "src", "--exclude", "py", "--dry-run"]);
    let last = text.lines().last().unwrap();
    assert!(last.contains("3 file(s) could not be read") && last.contains("--detailed"), "{text}");
    assert!(!text.contains("a.js"), "{text}");
    let text = lotar(&fixtures, &["scan", "src", "--exclude", "py", "--dry-run", "--detailed"]);
    let lines: Vec<&str> = text.lines().rev().take(4).collect();
    assert!(lines[0].contains("3 file(s) could not be read"), "{text}");
    assert!(lines[3].ends_with("a.js: not valid UTF-8"), "{text}");
    assert!(lines[2].ends_with("b.js: UTF-16 or binary, not UTF-8") && lines[1].ends_with("c.js: UTF-16 or binary, not UTF-8"), "{text}");

    // Overlapping paths don't count a file twice.
    let body: Value = serde_json::from_str(&lotar(&fixtures, &["--format", "json", "scan", "src", "src", "--exclude", "py", "--dry-run"])).unwrap();
    assert_eq!((&body["status"], &body["partial_files"]), (&"ok".into(), &serde_json::json!([])), "{body}");
    let unread = body["unread_files"].as_array().unwrap();
    assert_eq!(unread.len(), 3, "{body}");
    assert!(unread[0]["file"].as_str().unwrap().ends_with("a.js") && unread[0]["reason"] == "not valid UTF-8", "{body}");

    let request =
        ScanRequest { paths: vec![src.display().to_string()], exclude: vec!["py".into()], project: Some("SC".into()), dry_run: true, ..Default::default() };
    let response = rest(&fixtures, request);
    assert_eq!((response.status.as_str(), response.entries.len()), ("ok", 1));
    let names: Vec<_> = response.unread_files.iter().map(|unread| unread.file.rsplit('/').next().unwrap()).collect();
    assert_eq!(names, ["a.js", "b.js", "c.js"]);

    // The readable file's TODO blocks a strict verify, the others never do.
    fs::remove_file(src.join("ok.js")).unwrap();
    fs::remove_file(src.join("excluded.py")).unwrap();
    let report: Value = serde_json::from_str(&lotar(&fixtures, &["--format", "json", "verify", "--strict"])).unwrap();
    assert_eq!((&report["warnings"], &report["blocking"]), (&3.into(), &0.into()), "{report}");
    assert_eq!((&report["findings"][0]["code"], &report["findings"][0]["location"]), (&"unread".into(), &"src/a.js".into()), "{report}");
    assert!(report["findings"][0]["message"].as_str().unwrap().contains("not valid UTF-8"), "{report}");
}

#[test]
fn an_unread_file_and_its_code_references_stay_with_reanchor() {
    let (fixtures, src) = fixtures();
    let sources = [("a.js", LATIN1.to_vec()), ("b.js", utf16("// SC-1\n", false))];
    for (name, bytes) in &sources {
        fs::write(src.join(name), bytes).unwrap();
    }
    fs::create_dir_all(fixtures.tasks_root.join("SC")).unwrap();
    let task = fixtures.tasks_root.join("SC/1.yml");
    let before =
        "title: Known\nstatus: Todo\npriority: Medium\ntask_type: Feature\nreferences:\n- code: src/a.js#9\n- code: src/b.js#9\n- code: src/gone.js#1\n";
    fs::write(&task, before).unwrap();

    lotar(&fixtures, &["scan", "src", "--reanchor"]);
    rest(&fixtures, ScanRequest { paths: vec![src.display().to_string()], project: Some("SC".into()), reanchor: true, ..Default::default() });

    for (name, bytes) in &sources {
        assert_eq!(&fs::read(src.join(name)).unwrap(), bytes, "{name}");
    }
    let after = fs::read_to_string(&task).unwrap();
    assert!(after.contains("src/a.js#9") && after.contains("src/b.js#9"), "{after}");
    // The pass did run: the anchor of a deleted file is gone.
    assert!(!after.contains("gone.js"), "{after}");
}

#[cfg(unix)]
#[test]
fn a_file_without_read_permission_is_reported_and_keeps_its_references() {
    use std::os::unix::fs::PermissionsExt;
    let (fixtures, src) = fixtures();
    let (file, folder) = (src.join("locked.js"), src.join("folder"));
    fs::write(&file, "// TODO: hidden\n").unwrap();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("in.js"), "// SC-1\n").unwrap();
    fs::create_dir_all(fixtures.tasks_root.join("SC")).unwrap();
    let task = fixtures.tasks_root.join("SC/1.yml");
    fs::write(
        &task,
        "title: Known\nstatus: Todo\npriority: Medium\ntask_type: Feature\nreferences:\n- code: src/locked.js#1\n- code: src/folder/in.js#1\n- code: src/gone.js#1\n",
    )
    .unwrap();
    for path in [&file, &folder] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }
    // Root reads everything, so there is nothing to report.
    let readable = fs::read(&file).is_ok();
    let outputs = (!readable).then(|| (lotar(&fixtures, &["scan", "src", "--reanchor", "--detailed"]), lotar(&fixtures, &["verify", "--strict"])));
    for path in [&file, &folder] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let Some((text, verify)) = outputs else { return };

    assert!(text.contains("locked.js: Permission denied"), "{text}");
    assert!(text.lines().last().unwrap().contains("1 file(s) could not be read"), "{text}");
    assert!(verify.contains("[scan/unread] src/locked.js"), "{verify}");
    let after = fs::read_to_string(&task).unwrap();
    assert!(after.contains("src/locked.js#1") && after.contains("src/folder/in.js#1") && !after.contains("gone.js"), "{after}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "// TODO: hidden\n");
}
