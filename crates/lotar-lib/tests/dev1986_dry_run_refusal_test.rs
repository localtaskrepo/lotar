//! DEV-1986: `--dry-run` asks the refusal rules (`updating` with `refuse`)
//! as the write does: a refused change fails with the same message and exit
//! code, in text and JSON. A preview nothing refuses prints as before,
//! writes nothing and runs no rule.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

const CONFIG: &str = "default:\n  project: QA\nissue:\n  states: [Todo, InProgress, Done]\n  priorities: [Low, Medium, High]\n";

fn rule(name: &str, when: &str) -> String {
    format!("    - name: {name}\n      when: {when}\n      on: {{ updating: {{ refuse: \"no {name} for ${{{{ticket.id}}}}\" }} }}\n")
}

fn workspace(rules: &[(&str, &str)]) -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), CONFIG).unwrap();
    set_rules(&tf, &rules.iter().map(|(name, when)| rule(name, when)).collect::<String>());
    tf
}

fn set_rules(tf: &TestFixtures, rules: &str) {
    std::fs::write(tf.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
}

fn lotar(tf: &TestFixtures) -> assert_cmd::Command {
    let mut cmd = lotar_in(tf.get_temp_path());
    cmd.env("LOTAR_DEFAULT_REPORTER", "mallox");
    cmd
}

/// Every file below the tasks folder with its content.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    found
}

/// The command is refused with `reason`, and with `--dry-run` says and
/// returns exactly the same.
fn refused_alike(tf: &TestFixtures, args: &[&str], reason: &str) {
    for format in ["text", "json"] {
        let args = [&["--format", format], args].concat();
        let real = lotar(tf).output_of(&args);
        let before = files(&tf.tasks_root);
        let preview = lotar(tf).output_of(&[args.as_slice(), &["--dry-run"]].concat());
        let stderr = String::from_utf8_lossy(&real.stderr);
        // `task move --format json` gives each task's reason on stdout.
        let said = format!("{stderr}{}", String::from_utf8_lossy(&real.stdout));
        assert!(!real.status.success() && said.contains(reason), "{args:?} should be refused: {said}");
        assert_eq!(String::from_utf8_lossy(&preview.stderr), stderr, "{args:?}");
        // Its JSON also says whether it was a preview.
        let shown = String::from_utf8_lossy(&preview.stdout).replace("\"dry_run\":true", "\"dry_run\":false");
        assert_eq!(shown, String::from_utf8_lossy(&real.stdout), "{args:?}");
        assert_eq!(preview.status.code(), real.status.code(), "{args:?}");
        assert!(files(&tf.tasks_root) == before, "{args:?} wrote something");
    }
}

/// `--dry-run` succeeds, says `text` and writes nothing.
fn previewed(tf: &TestFixtures, args: &[&str], text: &str) {
    let before = files(&tf.tasks_root);
    let shown = lotar(tf).text_ok(&[args, &["--dry-run"]].concat());
    assert!(shown.contains(text), "{args:?}: {shown}");
    assert!(files(&tf.tasks_root) == before, "{args:?} wrote something");
}

#[test]
fn a_refused_status_fails_in_the_preview_too() {
    let tf = workspace(&[("Done", "{ status: Done }")]);
    lotar(&tf).stdout_ok(&["add", "Task"]);
    refused_alike(&tf, &["status", "1", "Done"], "no Done for QA-1 (automation rule 'Done')");
    refused_alike(&tf, &["status", "1", "Done", "--assignee", "mallox"], "no Done for QA-1");
    previewed(&tf, &["status", "1", "InProgress"], "DRY RUN: Would change QA-1 status from Todo to InProgress; would set assignee = mallox");
}

/// The rule sees the assignee `lotar status` would set by itself.
#[test]
fn the_assignee_a_status_change_adds_counts() {
    let tf = workspace(&[("mallox", "{ assignee: mallox }")]);
    lotar(&tf).stdout_ok(&["add", "Task"]);
    refused_alike(&tf, &["status", "1", "InProgress"], "no mallox for QA-1");
}

#[test]
fn a_refused_edit_fails_in_the_preview_too() {
    let tf = workspace(&[("Closed", "{ title: Closed }"), ("urgent", "{ tags: { any: [urgent] } }")]);
    lotar(&tf).stdout_ok(&["add", "Task"]);
    refused_alike(&tf, &["task", "edit", "1", "--title", "Closed"], "no Closed for QA-1 (automation rule 'Closed')");
    refused_alike(&tf, &["task", "edit", "1", "--tag", "urgent"], "no urgent for QA-1");
    previewed(&tf, &["task", "edit", "1", "--title", "Other"], "Other");
}

#[test]
fn a_refused_add_fails_in_the_preview_too() {
    let tf = workspace(&[("Done", "{ status: Done }"), ("mallox", "{ assignee: mallox }"), ("finding", "{ custom_fields: { finding: { exists: true } } }")]);
    std::fs::create_dir(tf.tasks_root.join("NEW")).unwrap();
    lotar(&tf).stdout_ok(&["add", "Task", "--project", "QA"]);
    refused_alike(&tf, &["add", "Closed", "--status", "Done"], "no Done for QA-2 (automation rule 'Done')");
    refused_alike(&tf, &["add", "Mine", "--assignee", "@me"], "no mallox for QA-2");
    refused_alike(&tf, &["add", "Report", "--finding", "check:one"], "no finding for QA-2");
    refused_alike(&tf, &["add", "Report", "--finding", "check:one", "--bundle", "health"], "no finding for QA-2");
    refused_alike(&tf, &["add", "Elsewhere", "--project", "NEW", "--status", "Done"], "no Done for NEW-1");
    previewed(&tf, &["add", "Open"], "DRY RUN: Would create task in project QA with title 'Open'");
}

/// A finding an open ticket already has creates nothing, so no rule for new
/// tickets refuses it.
#[test]
fn a_finding_already_reported_is_not_refused() {
    let tf = workspace(&[]);
    std::fs::remove_file(tf.tasks_root.join("automation.yml")).unwrap();
    lotar(&tf).stdout_ok(&["add", "Report", "--finding", "check:one"]);
    set_rules(&tf, &rule("High", "{ priority: High }"));
    previewed(&tf, &["add", "Report", "--finding", "check:one", "--priority", "High"], "DRY RUN");
    refused_alike(&tf, &["add", "Report", "--finding", "check:two", "--priority", "High"], "no High for QA-2");
}

#[test]
fn the_other_field_commands_fail_in_the_preview_too() {
    let tf = workspace(&[]);
    std::fs::remove_file(tf.tasks_root.join("automation.yml")).unwrap();
    lotar(&tf).stdout_ok(&["add", "Task", "--due", "2027-01-10", "--effort", "2d", "--assignee", "sam"]);
    let changes: [(&str, &str, &[&str]); 7] = [
        ("priority", "High", &["priority", "1", "High"]),
        ("assignee", "jane", &["assignee", "1", "jane"]),
        ("assignee", "{ exists: false }", &["assignee", "1", "--clear"]),
        ("due_date", "\"2027-02-01\"", &["due-date", "1", "2027-02-01"]),
        ("due_date", "{ exists: false }", &["due-date", "1", "--clear"]),
        ("effort", "{ exists: true }", &["effort", "1", "3d"]),
        ("effort", "{ exists: false }", &["effort", "1", "--clear"]),
    ];
    for (field, to, args) in changes {
        previewed(&tf, args, "DRY RUN");
        set_rules(&tf, &rule(field, &format!("{{ changes: {{ {field}: {{ to: {to} }} }} }}")));
        refused_alike(&tf, args, &format!("no {field} for QA-1"));
        std::fs::remove_file(tf.tasks_root.join("automation.yml")).unwrap();
    }
}

/// A preview asks git when a rule depends on it, as the write does, and runs
/// no action of a rule that matches.
#[test]
fn a_preview_asks_git_and_runs_no_action() {
    common::require_git();
    let tf = workspace(&[("unlanded", "{ all: [{ status: Done }, { work: { landed: false } }] }")]);
    let root = tf.get_temp_path();
    common::git::git(root, &["init", "-q"]);
    for (key, value) in [("user.name", "Tests"), ("user.email", "tests@example.com"), ("commit.gpgsign", "false")] {
        common::git::git(root, &["config", key, value]);
    }
    std::fs::write(root.join(".gitignore"), ".tasks/\n").unwrap();
    common::git::git(root, &["add", ".gitignore"]);
    common::git::git(root, &["commit", "-qm", "Initial commit"]);
    lotar(&tf).stdout_ok(&["add", "Task"]);
    lotar(&tf).stdout_ok(&["add", "No work"]);
    common::git::git(root, &["checkout", "-qb", "agent/QA-1"]);
    std::fs::write(root.join("work.txt"), "work\n").unwrap();
    common::git::git(root, &["add", "work.txt"]);
    common::git::git(root, &["commit", "-qm", "Work"]);
    common::git::git(root, &["checkout", "-q", "-"]);
    refused_alike(&tf, &["status", "1", "Done"], "no unlanded for QA-1");
    previewed(&tf, &["status", "2", "Done"], "DRY RUN: Would change QA-2 status from Todo to Done");

    let ran = root.join("ran");
    set_rules(&tf, &format!("    - name: Run\n      when: {{ status: Done }}\n      on: {{ updated: {{ run: \"touch '{}'\" }} }}\n", ran.display()));
    previewed(&tf, &["status", "2", "Done"], "DRY RUN");
    assert!(!ran.exists(), "the preview ran a rule's action");
}

/// `task move` asks the refusal rules too (DEV-1992), and so does its preview.
#[test]
fn a_move_and_its_preview_agree() {
    let tf = workspace(&[("Done", "{ status: Done }")]);
    lotar(&tf).stdout_ok(&["add", "Task"]);
    std::fs::create_dir(tf.tasks_root.join("NEW")).unwrap();
    lotar(&tf).stdout_ok(&["add", "Other", "--project", "NEW"]);
    refused_alike(&tf, &["task", "move", "QA-1", "--to", "NEW", "--status", "Done"], "no Done for QA-1 (automation rule 'Done')");
    previewed(&tf, &["task", "move", "QA-1", "--to", "NEW", "--status", "InProgress"], "DRY RUN: Would move QA-1 to NEW-2");
}

/// A status set while someone else's job runs on the ticket is held for the
/// job's end, so no rule refuses it now, nor its preview.
#[cfg(unix)]
#[test]
fn a_status_held_for_a_running_job_is_not_refused() {
    let tf = workspace(&[("Done", "{ status: Done }")]);
    let root = tf.get_temp_path().to_path_buf();
    let go = root.join("GO");
    let agent = format!(
        "agents:\n  fix:\n    runner: command\n    command: sh\n    args: ['-c', 'while [ ! -f \"{}\" ] && {}; do sleep 0.1; done']\n",
        go.display(),
        common::while_this_test_runs()
    );
    std::fs::write(tf.tasks_root.join("config.yml"), format!("{CONFIG}{agent}")).unwrap();
    let lotar = || common::cli::queue_lotar(&root, root.join("queue"));
    assert!(lotar().args(["add", "Task"]).output().unwrap().status.success());
    let mut job = lotar().args(["agent", "run", "1", "go", "--agent", "fix", "--wait"]).stdout(std::process::Stdio::null()).spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let running = || {
        let out = lotar().args(["--format", "json", "agent", "list-running"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains("\"QA-1\"")
    };
    let mut started = running();
    while !started && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(200));
        started = running();
    }
    let preview = lotar().args(["status", "1", "Done", "--dry-run"]).output().unwrap();
    let real = lotar().args(["status", "1", "Done"]).output().unwrap();
    std::fs::write(&go, "").unwrap();
    job.wait().unwrap();
    assert!(started, "the job never showed up");
    assert!(real.status.success(), "{}", String::from_utf8_lossy(&real.stderr));
    assert!(preview.status.success(), "{}", String::from_utf8_lossy(&preview.stderr));
}
