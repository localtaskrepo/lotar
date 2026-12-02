//! DEV-138: `lotar verify` is one read-only gate: exit 0 passes, 1 has
//! blocking findings, 2 could not verify. `--staged` judges the Git index,
//! not the working tree, and writes nothing to the repository or Git.

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

fn verify(root: &Path, args: &[&str]) -> (i32, Value, String) {
    let mut cmd = crate::common::cargo_bin_silent();
    cmd.current_dir(root)
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env_remove("LOTAR_PROJECT")
        .args(["--format", "json", "--tasks-dir"])
        .arg(root.join(".tasks"))
        .arg("verify")
        .args(args);
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let json = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
    (out.status.code().unwrap_or(-1), json, format!("{stdout}{}", String::from_utf8_lossy(&out.stderr)))
}

fn task(root: &Path, id: u32, relationships: &str) {
    let dir = root.join(".tasks/VT");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("{id}.yml")),
        format!(
            "title: Task {id}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n{relationships}"
        ),
    )
    .unwrap();
}

/// VT-1 and VT-2 related both ways: nothing to report.
fn clean_workspace(root: &Path) {
    task(root, 1, "relationships:\n  related:\n  - VT-2\n");
    task(root, 2, "relationships:\n  related:\n  - VT-1\n");
}

fn codes(report: &Value) -> Vec<(String, bool)> {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (format!("{}/{}", f["check"].as_str().unwrap(), f["code"].as_str().unwrap()), f["blocking"].as_bool().unwrap()))
        .collect()
}

/// Every file under `root` except relationship lock files, with its bytes.
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut all = BTreeMap::new();
    for entry in walk(root) {
        let rel = entry.strip_prefix(root).unwrap().to_string_lossy().to_string();
        if !rel.ends_with(".lock") {
            all.insert(rel, fs::read(&entry).unwrap());
        }
    }
    all
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { out.extend(walk(&path)) } else { out.push(path) }
    }
    out
}

#[test]
fn clean_workspace_passes() {
    let temp = crate::common::temp_dir();
    clean_workspace(temp.path());
    let (code, report, out) = verify(temp.path(), &[]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(report["passed"], true, "{out}");
    assert_eq!(report["mode"], "working_tree");
    assert_eq!(codes(&report), Vec::<(String, bool)>::new(), "{out}");
}

#[test]
fn broken_link_blocks_and_nothing_is_written() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    clean_workspace(root);
    task(root, 3, "relationships:\n  depends_on:\n  - VT-9\n");
    fs::write(root.join("main.rs"), "// TODO: no key yet\nfn main() {}\n").unwrap();
    let before = files(root);
    let (code, report, out) = verify(root, &[]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(report["passed"], false);
    let codes = codes(&report);
    assert!(codes.contains(&("relationships/missing".into(), true)), "{out}");
    assert!(codes.contains(&("scan/untracked_todo".into(), false)), "{out}");
    // No repair, no new task, no key written into the source.
    assert_eq!(files(root), before, "verify changed files");
}

#[test]
fn unreadable_task_makes_the_check_incomplete() {
    let temp = crate::common::temp_dir();
    clean_workspace(temp.path());
    fs::write(temp.path().join(".tasks/VT/3.yml"), "title: [unclosed\n  status: : :\n").unwrap();
    let (code, report, out) = verify(temp.path(), &[]);
    assert_eq!(code, 1, "{out}");
    assert!(codes(&report).contains(&("relationships/incomplete".into(), true)), "{out}");
}

#[test]
fn corrupt_global_config_blocks() {
    let temp = crate::common::temp_dir();
    clean_workspace(temp.path());
    fs::write(temp.path().join(".tasks/config.yml"), "default:\n  project: [unclosed\n").unwrap();
    let (code, report, out) = verify(temp.path(), &[]);
    assert_eq!(code, 1, "{out}");
    assert!(codes(&report).iter().any(|(code, blocking)| code.starts_with("config/") && *blocking), "{out}");
}

#[test]
fn todo_comments_warn_and_block_only_when_strict() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    clean_workspace(root);
    fs::write(root.join("lib.rs"), "// TODO: add retries\n// TODO(VT-42): gone\n// TODO(VT-1): kept\nfn f() {}\n").unwrap();
    let (code, report, out) = verify(root, &[]);
    assert_eq!(code, 0, "{out}");
    let locations: Vec<(&str, &str)> =
        report["findings"].as_array().unwrap().iter().map(|f| (f["code"].as_str().unwrap(), f["location"].as_str().unwrap())).collect();
    assert_eq!(locations, [("untracked_todo", "lib.rs:1"), ("unknown_task", "lib.rs:2")], "{out}");
    let (code, report, out) = verify(root, &["--strict"]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(report["blocking"], 2, "{out}");
}

#[test]
fn staged_outside_git_cannot_verify() {
    let temp = crate::common::temp_dir();
    clean_workspace(temp.path());
    let (code, report, out) = verify(temp.path(), &["--staged"]);
    assert_eq!(code, 2, "{out}");
    assert_eq!(report["status"], "error", "{out}");
}

#[test]
fn missing_tasks_directory_cannot_verify() {
    let temp = crate::common::temp_dir();
    let (code, _, out) = verify(temp.path(), &[]);
    assert_eq!(code, 2, "{out}");
    assert!(!temp.path().join(".tasks").exists(), "verify created the tasks directory");
}

/// Tests that need a real Git repository (see `common::require_git`).
mod git_required {
    use super::*;

    fn git(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git").current_dir(root).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    fn repo(root: &Path) {
        crate::common::require_git();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "dev@example.com"]);
        git(root, &["config", "user.name", "Dev"]);
        git(root, &["config", "commit.gpgsign", "false"]);
    }

    /// Index, Git config, HEAD, stash and status, compared before and after.
    fn git_state(root: &Path) -> (Vec<u8>, Vec<u8>, String, String, String) {
        (
            fs::read(root.join(".git/index")).unwrap(),
            fs::read(root.join(".git/config")).unwrap(),
            git(root, &["rev-parse", "HEAD"]),
            git(root, &["stash", "list"]),
            git(root, &["status", "--porcelain"]),
        )
    }

    const BROKEN: &str = "relationships:\n  related:\n  - VT-2\n  depends_on:\n  - VT-9\n";
    const CLEAN: &str = "relationships:\n  related:\n  - VT-2\n";

    #[test]
    fn staged_judges_the_index_not_the_working_tree() {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        repo(root);
        clean_workspace(root);
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "init"]);

        // Stage a broken link, then fix it only in the working tree.
        task(root, 1, BROKEN);
        git(root, &["add", ".tasks/VT/1.yml"]);
        task(root, 1, CLEAN);
        let state = git_state(root);
        let tree = files(root);
        let (code, report, out) = verify(root, &["--staged"]);
        assert_eq!(code, 1, "{out}");
        assert_eq!(report["mode"], "staged");
        assert!(codes(&report).contains(&("relationships/missing".into(), true)), "{out}");
        // --staged works on a copy: not even a lock file appears in the repository.
        assert_eq!(git_state(root), state, "verify changed the index, config, HEAD, stash or status");
        assert_eq!(files(root), tree, "verify changed files");
        // The working tree check may add the relationship check's lock files, nothing else.
        assert_eq!(verify(root, &[]).0, 0, "the working tree is clean");
        assert_eq!(files(root), tree, "verify changed files");
        assert_eq!(git_state(root).0, state.0, "verify changed the index");

        // The other way round: clean staged, broken working tree.
        git(root, &["add", ".tasks/VT/1.yml"]);
        task(root, 1, BROKEN);
        let state = git_state(root);
        assert_eq!(verify(root, &["--staged"]).0, 0);
        assert_eq!(git_state(root), state);
        assert_eq!(verify(root, &[]).0, 1);
    }

    #[test]
    fn errors_head_already_has_do_not_block_a_commit() {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        repo(root);
        clean_workspace(root);
        task(root, 1, BROKEN);
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "init"]);
        task(root, 3, "");
        fs::write(root.join("new.rs"), "// TODO: staged comment\n").unwrap();
        fs::write(root.join("unstaged.rs"), "// TODO: not staged\n").unwrap();
        git(root, &["add", ".tasks/VT/3.yml", "new.rs"]);

        let (code, report, out) = verify(root, &["--staged"]);
        assert_eq!(code, 0, "{out}");
        let missing = report["findings"].as_array().unwrap().iter().find(|f| f["code"] == "missing").unwrap();
        assert_eq!(missing["pre_existing"], true, "{out}");
        assert_eq!(missing["blocking"], false, "{out}");
        let scanned: Vec<&str> =
            report["findings"].as_array().unwrap().iter().filter(|f| f["check"] == "scan").map(|f| f["location"].as_str().unwrap()).collect();
        assert_eq!(scanned, ["new.rs:1"], "only staged source files are scanned: {out}");

        // A new broken link in the commit still blocks.
        task(root, 3, "relationships:\n  blocks:\n  - VT-8\n");
        git(root, &["add", ".tasks/VT/3.yml"]);
        assert_eq!(verify(root, &["--staged"]).0, 1);
    }

    #[test]
    fn a_config_head_already_breaks_is_pre_existing_and_named_by_its_real_path() {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        repo(root);
        clean_workspace(root);
        fs::write(root.join(".tasks/VT/config.yml"), "issue:\n  states: [unclosed\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "init"]);
        task(root, 3, "");
        git(root, &["add", ".tasks/VT/3.yml"]);

        let (code, report, out) = verify(root, &["--staged"]);
        assert_eq!(code, 0, "{out}");
        let broken = report["findings"].as_array().unwrap().iter().find(|f| f["code"] == "unparsable").expect(&out);
        assert_eq!(broken["pre_existing"], true, "{out}");
        let message = broken["message"].as_str().unwrap();
        let real = root.join(".tasks").join("VT").join("config.yml");
        assert!(message.contains(real.to_string_lossy().as_ref()), "{out}");
        assert!(!message.contains("lotar-verify-"), "the snapshot path leaked: {out}");
    }

    #[test]
    fn unmerged_paths_block() {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        repo(root);
        clean_workspace(root);
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "init"]);
        git(root, &["checkout", "-q", "-b", "other"]);
        task(root, 2, "relationships:\n  related:\n  - VT-1\nassignee: a\n");
        git(root, &["commit", "-q", "-am", "other"]);
        git(root, &["checkout", "-q", "main"]);
        task(root, 2, "relationships:\n  related:\n  - VT-1\nassignee: b\n");
        git(root, &["commit", "-q", "-am", "main"]);
        let merge = Command::new("git").current_dir(root).args(["merge", "-q", "other"]).output().unwrap();
        assert!(!merge.status.success(), "the merge should conflict");

        let (code, report, out) = verify(root, &["--staged"]);
        assert_eq!(code, 1, "{out}");
        assert!(codes(&report).contains(&("git/unmerged".into(), true)), "{out}");
    }
}
