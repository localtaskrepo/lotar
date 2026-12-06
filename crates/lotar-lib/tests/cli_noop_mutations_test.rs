//! DEV-102 CLI blackbox no-op regression for tasks: a real `lotar` child
//! process in an isolated temporary workspace proves that effective no-ops
//! through the CLI task entrypoints preserve the task YAML bytes, mtime,
//! `modified`, and history. The no-op cases (validation, pending journal,
//! lifecycle, automation, assignee identity) are covered at the service
//! level in tests/task_noop_update_test.rs; sprint and config CLI no-ops
//! live in tests/dev102_sprint_noop_test.rs and
//! tests/dev102_config_noop_test.rs.

use crate::common;
use common::TestFixtures;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::SystemTime;

struct NoopCliEnv {
    fixtures: TestFixtures,
}

impl NoopCliEnv {
    fn new() -> Self {
        let fixtures = TestFixtures::new();
        let content = "default.project: NOP\ndefault.reporter: devoneoh\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug, Chore]\nissue.priorities: [Low, Medium, High]\nmembers: [devoneoh, alice, bob]\ncustom.fields: [product]\n";
        std::fs::write(lotar::utils::paths::global_config_path(&fixtures.tasks_root), content).expect("write global config");
        Self { fixtures }
    }

    fn lotar(&self) -> assert_cmd::Command {
        let mut cmd = common::lotar_cmd().expect("lotar binary");
        cmd.env("LOTAR_TEST_SILENT", "1")
            .env("LOTAR_DEFAULT_REPORTER", "devoneoh")
            .current_dir(self.fixtures.get_temp_path())
            .arg("--tasks-dir")
            .arg(&self.fixtures.tasks_root);
        cmd
    }

    fn add_task(&self, title: &str) -> String {
        let output = self.lotar().arg("add").arg(title).arg("--project=NOP").output().expect("spawn lotar add");
        assert!(output.status.success(), "lotar add failed: {}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr),);
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        common::extract_task_id_from_output(&stdout).unwrap_or_else(|| panic!("no task id in add output: {stdout}"))
    }

    fn run(&self, args: &[&str]) -> Output {
        self.lotar().args(args).output().expect("spawn lotar")
    }

    fn run_ok(&self, args: &[&str]) -> Output {
        let output = self.run(args);
        assert!(output.status.success(), "lotar {args:?} failed: {}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr),);
        output
    }

    fn combined(output: &Output) -> String {
        format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
    }

    fn task_path(&self, task_id: &str) -> PathBuf {
        let project = task_id.rsplit_once('-').map(|(p, _)| p).unwrap_or("NOP");
        let numeric = task_id.rsplit_once('-').map(|(_, n)| n).unwrap_or(task_id);
        self.fixtures.tasks_root.join(project).join(format!("{numeric}.yml"))
    }
}

struct FrozenFile {
    bytes: Vec<u8>,
    mtime: SystemTime,
}

fn freeze(path: &Path) -> FrozenFile {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
    FrozenFile { bytes, mtime }
}

fn assert_frozen(path: &Path, before: &FrozenFile, label: &str) {
    let after = freeze(path);
    assert_eq!(after.bytes, before.bytes, "{label}: task YAML bytes must be preserved");
    assert_eq!(after.mtime, before.mtime, "{label}: task YAML mtime must be untouched");
}

/// (modified, history-length) snapshot parsed from the raw task YAML.
fn yaml_snapshot(path: &Path) -> (Option<String>, usize) {
    let raw = std::fs::read_to_string(path).unwrap();
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(&raw).unwrap_or_else(|e| panic!("parse task YAML {e}: {raw}"));
    (value.get("modified").and_then(|v| v.as_str()).map(str::to_string), value.get("history").and_then(|v| v.as_sequence()).map(|s| s.len()).unwrap_or(0))
}

/// Typed live `references` entries (never history text) containing a URL.
fn live_reference_urls(path: &Path) -> Vec<String> {
    let raw = std::fs::read_to_string(path).unwrap();
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(&raw).unwrap_or_else(|e| panic!("parse task YAML {e}: {raw}"));
    value
        .get("references")
        .and_then(|v| v.as_sequence())
        .map(|entries| entries.iter().filter_map(|entry| entry.get("link").and_then(|l| l.as_str())).map(str::to_string).collect())
        .unwrap_or_default()
}

/// The CLI task entrypoints route every no-op flavor (all-None edit, same
/// scalars, normalized effort, duplicate tag merge, identical custom-field
/// map, clearing an already-absent assignee, duplicate reference add,
/// absent reference remove, same-value `assignee`) through the shared
/// effective-change boundary: exit 0, byte-identical YAML, untouched mtime,
/// `modified`, and history, with the CLI's own "no change" reports. A
/// genuine edit still writes and records exactly one history entry. The
/// no-op cases themselves are covered at the service level in
/// tests/task_noop_update_test.rs.
#[test]
fn cli_task_noops_freeze_task_state_and_report_no_change() {
    let env = NoopCliEnv::new();
    let id = env.add_task("Edit no-op target");

    // Give the task a stable populated state first (real changes).
    env.run_ok(&["task", "edit", &id, "--effort", "3h", "--due", "2031-01-15", "--tag", "svc", "--field", "product=Core", "--description", "Keep me"]);
    let yaml = std::fs::read_to_string(env.task_path(&id)).unwrap();
    assert!(yaml.contains("effort: 3.00h"), "canonical effort: {yaml}");
    let added = env.run_ok(&["task", "reference", "add", "link", &id, "https://example.com/docs"]);
    assert!(NoopCliEnv::combined(&added).contains("reference updated"), "first link add is a real change");

    let frozen = freeze(&env.task_path(&id));
    let before = yaml_snapshot(&env.task_path(&id));

    // All-None patch: no edit flags at all.
    env.run_ok(&["task", "edit", &id]);
    // Same scalars, same tag merge, same custom-field map.
    env.run_ok(&[
        "task",
        "edit",
        &id,
        "--title",
        "Edit no-op target",
        "--description",
        "Keep me",
        "--tag",
        "svc",
        "--field",
        "product=Core",
        "--due",
        "2031-01-15",
    ]);
    // Normalized effort: 180m canonicalizes to the stored 3.00h.
    env.run_ok(&["task", "edit", &id, "--effort", "180m"]);
    // Clearing an already-absent assignee (null-clear of a missing value).
    env.run_ok(&["task", "edit", &id, "--assignee", ""]);
    // Duplicate reference add reports the desired-state no-op; removing an
    // absent reference changes nothing either.
    let duplicate = env.run_ok(&["task", "reference", "add", "link", &id, "https://example.com/docs"]);
    assert!(NoopCliEnv::combined(&duplicate).contains("already in desired state"), "duplicate link add must report the desired-state no-op");
    env.run_ok(&["task", "reference", "remove", "link", &id, "https://example.com/absent"]);

    assert_frozen(&env.task_path(&id), &frozen, "no-op edit matrix");
    assert_eq!(yaml_snapshot(&env.task_path(&id)), before, "no-op edit matrix must not touch modified or history");
    assert_eq!(live_reference_urls(&env.task_path(&id)), vec!["https://example.com/docs".to_string()], "typed live link reference must be preserved verbatim");

    // Genuine change: bytes differ, modified moves, history grows by one.
    env.run_ok(&["task", "edit", &id, "--title", "Edited for real"]);
    let after = freeze(&env.task_path(&id));
    assert_ne!(after.bytes, frozen.bytes, "genuine edit must write");
    let (modified, history) = yaml_snapshot(&env.task_path(&id));
    assert_ne!(modified, before.0, "genuine edit must bump modified");
    assert_eq!(history, before.1 + 1, "genuine edit adds one history entry");

    // Same-value `assignee` (@me resolves to the configured identity) reports
    // the PropertyNoop contract: success, "unchanged", and no mutation
    // metadata in the JSON payload, without touching the file.
    env.run_ok(&["assignee", &id, "devoneoh"]);
    let frozen = freeze(&env.task_path(&id));
    let output = env.run_ok(&["-f", "json", "assignee", &id, "@me"]);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let payload: serde_json::Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("assignee noop must emit one JSON object: {e}\n{stdout}"));
    assert_eq!(payload["status"], "success", "noop payload: {payload}");
    assert_eq!(payload["task_id"], id, "noop payload: {payload}");
    assert_eq!(payload["assignee"], "devoneoh", "noop payload: {payload}");
    assert!(payload["message"].as_str().unwrap_or("").contains("unchanged"), "noop message must report unchanged: {payload}");
    assert!(!payload.as_object().unwrap().contains_key("modified"), "noop payload must carry zero mutation metadata: {payload}");
    assert_frozen(&env.task_path(&id), &frozen, "same-value assignee");
}

/// Agents hand a ticket back with `lotar assignee <id> "$LOTAR_TICKET_REPORTER"`.
/// A reporter taken from git `user.name` is not username-shaped ("Sam
/// Example"), and the ticket's own reporter must still be accepted; other
/// such values stay rejected.
#[test]
fn cli_assignee_accepts_the_tickets_own_reporter() {
    let fixtures = TestFixtures::new();
    std::fs::write(lotar::utils::paths::global_config_path(&fixtures.tasks_root), "default.project: REP\ndefault.reporter: Sam Example\n")
        .expect("write config");
    let run = |args: &[&str]| {
        common::lotar_cmd().expect("lotar cmd").current_dir(fixtures.get_temp_path()).env("LOTAR_TEST_SILENT", "1").args(args).output().expect("run lotar")
    };
    assert!(run(&["add", "Hand back"]).status.success());

    let rejected = run(&["assignee", "REP-1", "Someone Else"]);
    assert!(!rejected.status.success(), "unknown display names stay rejected");

    let accepted = run(&["assignee", "REP-1", "Sam Example"]);
    assert!(accepted.status.success(), "{}", String::from_utf8_lossy(&accepted.stderr));
    let yaml = std::fs::read_to_string(fixtures.tasks_root.join("REP/1.yml")).unwrap();
    assert!(yaml.contains("assignee: Sam Example"), "{yaml}");
}
