//! DEV-138: `lotar verify` is one read-only gate: exit 0 passes, 1 has
//! blocking findings, 2 could not verify. `--staged` judges the Git index,
//! not the working tree, and writes nothing to the repository or Git.

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

fn verify(root: &Path, args: &[&str]) -> (i32, Value, String) {
    verify_tasks(root, &root.join(".tasks"), args)
}

fn verify_tasks(root: &Path, tasks_dir: &Path, args: &[&str]) -> (i32, Value, String) {
    let mut cmd = crate::common::cargo_bin_silent();
    cmd.current_dir(root)
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env_remove("LOTAR_PROJECT")
        .args(["--format", "json", "--tasks-dir"])
        .arg(tasks_dir)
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

/// A file the scanner read only in part is one warning, also when several
/// parts are unread, and never blocks (DEV-1899).
#[test]
fn a_partly_read_file_warns_and_never_blocks() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    clean_workspace(root);
    fs::write(root.join("a.js"), "const half = total / 2;\n").unwrap();
    fs::write(root.join("b.js"), "let a;\nconst r = /[/;\n").unwrap();
    fs::write(root.join("c.vue"), "<p>don't</p>\n<script>\nconst r = /[/;\n</script>\n").unwrap();
    for args in [&[][..], &["--strict"]] {
        let (code, report, out) = verify(root, args);
        assert_eq!(code, 0, "{out}");
        assert_eq!((&report["passed"], &report["warnings"], &report["blocking"]), (&true.into(), &2.into(), &0.into()), "{out}");
        assert_eq!(codes(&report), vec![("scan/partly_read".to_string(), false); 2], "{out}");
        let locations: Vec<_> = report["findings"].as_array().unwrap().iter().map(|f| f["location"].as_str().unwrap()).collect();
        assert_eq!(locations, ["b.js:2", "c.vue:1"], "{out}");
        assert!(report["findings"][1]["message"].as_str().unwrap().contains("line 1, 3"), "{out}");
    }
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

/// The messages about prefixes that are too close to each other.
fn prefix_warnings(report: &Value) -> Vec<String> {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["message"].as_str().unwrap().contains("existing prefix"))
        .map(|f| format!("{}: {}", f["location"].as_str().unwrap(), f["message"].as_str().unwrap()))
        .collect()
}

fn projects(root: &Path, global: &str, prefixes: &[&str]) {
    fs::create_dir_all(root.join(".tasks")).unwrap();
    fs::write(root.join(".tasks/config.yml"), global).unwrap();
    for prefix in prefixes {
        fs::create_dir_all(root.join(".tasks").join(prefix)).unwrap();
        fs::write(root.join(".tasks").join(prefix).join("config.yml"), format!("project.name: Project {prefix}\n")).unwrap();
    }
}

/// `config validate --project` prints the same prefix warnings as verify.
fn validate_output(root: &Path, project: &str) -> String {
    let out = crate::common::cargo_bin_silent()
        .current_dir(root)
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env_remove("LOTAR_PROJECT")
        .arg("--tasks-dir")
        .arg(root.join(".tasks"))
        .args(["config", "validate", "--project", project])
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{text}");
    text
}

/// DEV-1968: a single project has no other prefix to clash with.
#[test]
fn a_single_project_without_a_default_has_no_prefix_warning() {
    for global in ["default.reporter: sam\n", "", "default.project: AB\n"] {
        let temp = tempfile::tempdir().unwrap();
        projects(temp.path(), global, &["AB"]);

        for args in [&[][..], &["--strict"]] {
            let (code, report, out) = verify(temp.path(), args);
            assert_eq!(code, 0, "{global:?} {args:?}: {out}");
            assert_eq!(prefix_warnings(&report), Vec::<String>::new(), "{global:?} {args:?}");
        }
        let text = validate_output(temp.path(), "AB");
        assert!(!text.contains("existing prefix"), "{global:?}: {text}");
    }
}

/// DEV-1968: the project folders are compared, whatever the default project is.
#[test]
fn clashing_projects_are_reported_whatever_the_default_is() {
    for global in ["default.project: GA\n", "default.project: AB\n", "default.reporter: sam\n", ""] {
        let temp = tempfile::tempdir().unwrap();
        projects(temp.path(), global, &["AB", "ABC", "GA"]);

        let (code, report, out) = verify(temp.path(), &[]);
        assert_eq!(code, 0, "{global:?}: {out}");
        assert_eq!(
            prefix_warnings(&report),
            [
                "AB: default_project: Project prefix 'AB' conflicts with existing prefix 'ABC'",
                "ABC: default_project: Project prefix 'ABC' conflicts with existing prefix 'AB'"
            ],
            "{global:?}"
        );
        assert_eq!(verify(temp.path(), &["--strict"]).0, 1, "{global:?}");
        let text = validate_output(temp.path(), "ABC");
        assert!(text.contains("'ABC' conflicts with existing prefix 'AB'"), "{global:?}: {text}");
    }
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

/// A config or task file the process can't read (DEV-1056). Root reads a
/// chmod 000 file anyway: those tests return early there.
#[cfg(unix)]
mod unreadable {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub(super) const GLOBAL: &str = ".tasks/config.yml";
    pub(super) const PROJECT: &str = ".tasks/VT/config.yml";
    pub(super) const TASK: &str = ".tasks/VT/1.yml";

    /// Valid global and project configs beside the clean tasks.
    pub(super) fn workspace(root: &Path) {
        clean_workspace(root);
        fs::write(root.join(GLOBAL), "default:\n  project: VT\n").unwrap();
        fs::write(root.join(PROJECT), "project:\n  name: VT\n").unwrap();
    }

    /// Takes all permissions from `path`; false when the process can still read it.
    pub(super) fn lock(path: &Path) -> bool {
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        fs::read(path).is_err()
    }

    pub(super) fn unlock(path: &Path) {
        fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn assert_blocks(file: &str, expected: (&str, &str)) {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        workspace(root);
        assert_eq!(verify(root, &[]).0, 0, "the readable workspace is clean");
        if !lock(&root.join(file)) {
            return;
        }
        let (code, report, out) = verify(root, &[]);
        unlock(&root.join(file));
        assert_eq!(code, 1, "{out}");
        let found: Vec<(&str, &str, bool)> = report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["code"].as_str().unwrap(), f["location"].as_str().unwrap(), f["blocking"].as_bool().unwrap()))
            .collect();
        assert!(found.contains(&(expected.0, expected.1, true)), "{out}");
    }

    #[test]
    fn unreadable_global_config_blocks() {
        assert_blocks(GLOBAL, ("unreadable", "global"));
    }

    #[test]
    fn unreadable_project_config_blocks() {
        assert_blocks(PROJECT, ("unreadable", "VT"));
    }

    #[test]
    fn unreadable_task_makes_the_check_incomplete() {
        assert_blocks(TASK, ("incomplete", ""));
    }
}

/// Tests that need a real Git repository (see `common::require_git`).
mod git_required {
    use super::*;

    use crate::common::git::git;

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

    /// Staged mode reads the index: files the process can't read on disk
    /// don't matter when their staged versions are fine (DEV-1056).
    #[cfg(unix)]
    #[test]
    fn staged_reads_the_index_not_unreadable_files_on_disk() {
        use super::unreadable::{GLOBAL, PROJECT, TASK, lock, unlock, workspace};
        let temp = crate::common::temp_dir();
        let root = temp.path();
        repo(root);
        workspace(root);
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "init"]);
        task(root, 3, "");
        git(root, &["add", ".tasks/VT/3.yml"]);
        let state = git_state(root);

        let files = [GLOBAL, PROJECT, TASK];
        if !files.iter().all(|file| lock(&root.join(file))) {
            return;
        }
        let index = fs::read(root.join(".git/index")).unwrap();
        let (code, report, out) = verify(root, &["--staged"]);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index, "verify changed the index");
        for file in files {
            unlock(&root.join(file));
        }
        assert_eq!(code, 0, "{out}");
        assert_eq!(codes(&report), Vec::<(String, bool)>::new(), "{out}");
        // chmod changed the files' ctime, so `git status` refreshes the index:
        // the index was compared above, while the files were locked.
        let after = git_state(root);
        assert_eq!((after.1, after.2, after.3, after.4), (state.1, state.2, state.3, state.4), "verify changed the config, HEAD, stash or status");

        // The working tree check reads the disk, so the same files block it.
        files.iter().for_each(|file| assert!(lock(&root.join(file))));
        let (code, report, out) = verify(root, &[]);
        for file in files {
            unlock(&root.join(file));
        }
        assert_eq!(code, 1, "{out}");
        assert!(codes(&report).contains(&("config/unreadable".into(), true)), "{out}");
    }

    /// A source file whose staged version differs from the working tree:
    /// `--staged` scans what the commit will hold (DEV-1056).
    #[test]
    fn partially_staged_source_is_judged_by_its_staged_version() {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        repo(root);
        clean_workspace(root);
        fs::write(root.join("lib.rs"), "fn f() {}\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "init"]);
        let scanned = |report: &Value| -> Vec<(String, String)> {
            report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["check"] == "scan")
                .map(|f| (f["code"].as_str().unwrap().to_string(), f["location"].as_str().unwrap().to_string()))
                .collect()
        };
        let todo = vec![("untracked_todo".to_string(), "lib.rs:2".to_string())];

        // The TODO is staged; the working tree removed it.
        fs::write(root.join("lib.rs"), "fn f() {}\n// TODO: staged only\n").unwrap();
        git(root, &["add", "lib.rs"]);
        fs::write(root.join("lib.rs"), "fn f() {}\n").unwrap();
        let state = git_state(root);
        let (code, report, out) = verify(root, &["--staged", "--strict"]);
        assert_eq!(code, 1, "{out}");
        assert_eq!(scanned(&report), todo, "{out}");
        assert_eq!(git_state(root), state, "verify changed the index, config, HEAD, stash or status");
        let (code, report, out) = verify(root, &["--strict"]);
        assert_eq!(code, 0, "{out}");
        assert_eq!(scanned(&report), Vec::<(String, String)>::new(), "{out}");

        // The reverse: a staged change without the TODO, the TODO only in the working tree.
        fs::write(root.join("lib.rs"), "fn f() {}\nfn g() {}\n").unwrap();
        git(root, &["add", "lib.rs"]);
        fs::write(root.join("lib.rs"), "fn f() {}\n// TODO: staged only\n").unwrap();
        let state = git_state(root);
        let (code, report, out) = verify(root, &["--staged", "--strict"]);
        assert_eq!(code, 0, "{out}");
        assert_eq!(scanned(&report), Vec::<(String, String)>::new(), "{out}");
        assert_eq!(git_state(root), state, "verify changed the index, config, HEAD, stash or status");
        let (code, report, out) = verify(root, &["--strict"]);
        assert_eq!(code, 1, "{out}");
        assert_eq!(scanned(&report), todo, "{out}");
    }

    /// `--staged` reports only the staged files it read in part.
    #[test]
    fn staged_partly_read_files_never_block() {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        repo(root);
        clean_workspace(root);
        fs::write(root.join("old.js"), "const r = /[/;\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "init"]);
        fs::write(root.join("new.js"), "const r = /[/;\n").unwrap();
        git(root, &["add", "new.js"]);
        let (code, report, out) = verify(root, &["--staged", "--strict"]);
        assert_eq!(code, 0, "{out}");
        assert_eq!(codes(&report), [("scan/partly_read".to_string(), false)], "{out}");
        assert_eq!(report["findings"][0]["location"], "new.js:1", "{out}");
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

    const TODO: &str = "// TODO: something\n";

    fn write(root: &Path, path: &str, content: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// A repository with a clean workspace in `dir` and `files`, all committed.
    fn committed(root: &Path, dir: &str, files: &[(&str, &str)]) {
        repo(root);
        clean_workspace(&root.join(dir));
        for (path, content) in files {
            write(root, path, content);
        }
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "init"]);
    }

    /// The scan findings of `verify --staged` for the tasks in `dir`, which
    /// must be the same with `--strict` and must not change anything.
    fn staged_scan(root: &Path, dir: &str) -> Vec<String> {
        let (state, tree) = (git_state(root), files(root));
        let tasks = root.join(dir).join(".tasks");
        let scan = |args: &[&str]| -> (i32, Vec<String>) {
            let (code, report, out) = verify_tasks(root, &tasks, args);
            let findings = report["findings"].as_array().unwrap_or_else(|| panic!("no report: {out}"));
            let text = |f: &Value, key: &str| f[key].as_str().unwrap().to_string();
            (code, findings.iter().filter(|f| f["check"] == "scan").map(|f| format!("{} {}", text(f, "code"), text(f, "location"))).collect())
        };
        let (code, found) = scan(&["--staged"]);
        assert_eq!(code, 0, "warnings don't block: {found:?}");
        let blocks = found.iter().any(|f| f.starts_with("untracked_todo"));
        assert_eq!(scan(&["--staged", "--strict"]), (i32::from(blocks), found.clone()));
        assert_eq!(git_state(root), state, "verify changed the index, config, HEAD, stash or status");
        assert_eq!(files(root), tree, "verify changed files");
        found
    }

    /// Stages a TODO, a partly read and an unreadable file in `dir`, which
    /// must not be reported, and a TODO in `kept`, which must be.
    fn assert_skips(root: &Path, tasks: &str, dir: &str, kept: &str) {
        write(root, &format!("{dir}/a.js"), TODO);
        write(root, &format!("{dir}/partly.js"), "const r = /[/;\n");
        fs::write(root.join(dir).join("latin.js"), b"// caf\xe9\n").unwrap();
        write(root, kept, &format!("let x;\n{TODO}"));
        git(root, &["add", "-f", dir, kept]);
        assert_eq!(staged_scan(root, tasks), [format!("untracked_todo {kept}:2")]);
    }

    #[test]
    fn staged_follows_a_committed_root_lotarignore() {
        let temp = crate::common::temp_dir();
        committed(temp.path(), "", &[(".lotarignore", "vendor/\n")]);
        assert_skips(temp.path(), "", "vendor", "src/kept.js");
    }

    #[test]
    fn staged_follows_a_committed_nested_lotarignore() {
        let temp = crate::common::temp_dir();
        committed(temp.path(), "", &[("src/gen/.lotarignore", "*.js\n")]);
        assert_skips(temp.path(), "", "src/gen", "src/kept.js");
    }

    #[test]
    fn staged_follows_gitignore_without_a_lotarignore() {
        let temp = crate::common::temp_dir();
        committed(temp.path(), "", &[(".gitignore", "out/\n"), ("sub/.gitignore", "/gen/\n"), ("dot/.ignore", "*.js\n")]);
        assert_skips(temp.path(), "", "out", "src/kept.js");
        git(temp.path(), &["commit", "-q", "-m", "out"]);
        assert_skips(temp.path(), "", "sub/gen", "sub/kept.js");
        git(temp.path(), &["commit", "-q", "-m", "sub"]);
        assert_skips(temp.path(), "", "dot", "src/other.js");
    }

    #[test]
    fn staged_covers_only_the_folder_that_holds_the_tasks() {
        let temp = crate::common::temp_dir();
        committed(temp.path(), "pkg", &[]);
        assert_skips(temp.path(), "pkg", "other", "pkg/src/kept.js");
        git(temp.path(), &["commit", "-q", "-m", "other"]);
        // A name that only starts with the folder's name is outside too.
        assert_skips(temp.path(), "pkg", "pkg2", "pkg/src/more.js");
    }

    /// The repository's ignore files above the tasks' folder count as in `lotar scan`.
    #[test]
    fn staged_follows_ignore_files_above_the_tasks_folder() {
        let temp = crate::common::temp_dir();
        committed(temp.path(), "pkg", &[(".gitignore", "/pkg/out/\n"), (".lotarignore", "vendor/\n")]);
        assert_skips(temp.path(), "pkg", "pkg/out", "pkg/a.js");
        git(temp.path(), &["commit", "-q", "-m", "out"]);
        assert_skips(temp.path(), "pkg", "pkg/vendor", "pkg/b.js");
    }

    #[test]
    fn staged_uses_the_ignore_files_of_the_index() {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        committed(root, "", &[(".lotarignore", "vendor/\n")]);
        write(root, "vendor/a.js", TODO);
        write(root, "src/a.js", TODO);
        git(root, &["add", "vendor", "src"]);

        // Changed or deleted on disk only: the committed version counts.
        write(root, ".lotarignore", "src/\n");
        assert_eq!(staged_scan(root, ""), ["untracked_todo src/a.js:1"]);
        fs::remove_file(root.join(".lotarignore")).unwrap();
        assert_eq!(staged_scan(root, ""), ["untracked_todo src/a.js:1"]);

        // Staged in the same commit: the staged version counts.
        write(root, ".lotarignore", "src/\n");
        git(root, &["add", ".lotarignore"]);
        assert_eq!(staged_scan(root, ""), ["untracked_todo vendor/a.js:1"]);
        git(root, &["rm", "-q", "-f", ".lotarignore"]);
        assert_eq!(staged_scan(root, ""), ["untracked_todo src/a.js:1", "untracked_todo vendor/a.js:1"]);

        // A new ignore file that isn't staged has no effect.
        write(root, "src/.lotarignore", "*.js\n");
        assert_eq!(staged_scan(root, ""), ["untracked_todo src/a.js:1", "untracked_todo vendor/a.js:1"]);
    }

    /// "Root" is the folder that holds the tasks, not the repository's.
    #[test]
    fn a_staged_root_lotarignore_switches_off_the_gitignore_fallback() {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        committed(root, "pkg", &[(".lotarignore", "vendor/\n"), ("pkg/.gitignore", "out/\n")]);
        write(root, ".git/info/exclude", "local/\n");
        write(root, "pkg/out/o.js", TODO);
        write(root, "pkg/local/l.js", TODO);
        git(root, &["add", "-f", "pkg/out", "pkg/local"]);
        assert_eq!(staged_scan(root, "pkg"), Vec::<String>::new());

        write(root, "pkg/.lotarignore", "gen/\n");
        git(root, &["add", "pkg/.lotarignore"]);
        assert_eq!(staged_scan(root, "pkg"), ["untracked_todo pkg/local/l.js:1", "untracked_todo pkg/out/o.js:1"]);
    }

    /// `.git/info/exclude` and `core.excludesFile` count as in `lotar scan`,
    /// also in a linked worktree, whose `.git` is a file.
    #[test]
    fn staged_follows_gits_own_excludes() {
        let temp = crate::common::temp_dir();
        let root = temp.path().join("main");
        fs::create_dir(&root).unwrap();
        committed(&root, "", &[]);
        let global = temp.path().join("my \"global\" excludes");
        if fs::write(&global, "mine/\n").is_err() {
            return; // Windows allows no quotes in names.
        }
        git(&root, &["config", "core.excludesFile", global.to_str().unwrap()]);
        write(&root, ".git/info/exclude", "/local/\n");
        let linked = temp.path().join("linked");
        git(&root, &["worktree", "add", "-q", "-b", "linked", linked.to_str().unwrap()]);
        for checkout in [&root, &linked] {
            for (path, content) in [("local/l.js", TODO), ("mine/m.js", TODO), ("sub/local/kept.js", TODO)] {
                write(checkout, path, content);
            }
            git(checkout, &["add", "-f", "local", "mine", "sub"]);
            let (code, report, out) = verify(checkout, &["--staged", "--strict"]);
            assert_eq!(code, 1, "{out}");
            assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{out}");
            assert_eq!(report["findings"][0]["location"], "sub/local/kept.js:1", "{out}");
            // The working tree run finds the same.
            let (_, tree, out) = verify(checkout, &["--strict"]);
            assert_eq!(tree["findings"], report["findings"], "{out}");
        }
    }
}
