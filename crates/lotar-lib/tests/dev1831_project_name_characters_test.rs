//! DEV-1831: `--project` finds an existing project whatever characters its prefix or name has, a new name may
//! have letters of any script, and `verify` accepts the default project `lotar add` saved.

use crate::common::cli::silent_in;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use tempfile::TempDir;

struct Workspace {
    _temp: TempDir,
    root: PathBuf,
}

impl Workspace {
    /// A git folder of that name.
    fn new(name: &str) -> Self {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join(name);
        fs::create_dir_all(root.join(".git")).unwrap();
        Self { _temp: temp, root }
    }

    fn run(&self, args: &[&str]) -> Output {
        silent_in(&self.root).env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_WORKSPACE_ROOT").args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn refused(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned()
    }

    fn projects(&self) -> Vec<String> {
        folders(&self.root.join(".tasks"))
    }
}

/// The project folders, without internal ones such as `@sprints`.
fn folders(tasks: &Path) -> Vec<String> {
    let entries = fs::read_dir(tasks).into_iter().flatten().flatten().filter(|entry| entry.path().is_dir());
    let mut names: Vec<String> = entries.map(|entry| entry.file_name().into_string().unwrap()).filter(|name| !name.starts_with('@')).collect();
    names.sort();
    names
}

/// `add`, `list`, `edit` and `status` with each of `names` reach the one project, `prefix`, that has ticket 1.
fn assert_reaches(ws: &Workspace, prefix: &str, names: &[&str]) {
    let id = format!("{prefix}-1");
    for name in names {
        ws.ok(&["add", "More", "--project", name]);
        assert!(ws.ok(&["list", "--project", name]).contains(&id), "{name}");
        assert!(ws.ok(&["list", "--all-repos", "--project", name]).contains(&id), "{name}");
        ws.ok(&["edit", &id, "--title", &format!("By {name}"), "--project", name]);
        ws.ok(&["status", "1", "InProgress", "--project", name]);
        ws.ok(&["status", "1", "Todo", "--project", name]);
        assert!(ws.ok(&["show", "1", "--project", name]).contains(&format!("By {name}")));
        assert_eq!(ws.projects(), [prefix], "{name}");
    }
}

#[test]
fn a_detected_project_with_an_accent_is_found_and_verified() {
    let ws = Workspace::new("Été");
    ws.ok(&["add", "First"]);
    assert_reaches(&ws, "ÉTÉ", &["ÉTÉ", "Été", "été"]);
    ws.ok(&["verify"]);
    ws.ok(&["config", "validate"]);
}

#[test]
fn a_project_name_with_a_dot_is_found() {
    let ws = Workspace::new("app");
    ws.ok(&["init", "--project", "API v2.0"]);
    ws.ok(&["add", "First", "--project", "AV0"]);
    assert_reaches(&ws, "AV0", &["AV0", "API v2.0"]);
}

#[test]
fn list_finds_such_a_project_in_a_nested_workspace_and_another_repo() {
    let ws = Workspace::new("app");
    ws.ok(&["add", "Own", "--project", "WEB"]);
    for folder in ["app/sub", "other"] {
        let project = ws.root.parent().unwrap().join(folder).join(".tasks/AV0");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("config.yml"), "project:\n  name: API v2.0\n").unwrap();
        fs::write(project.join("1.yml"), format!("title: In {folder}\nstatus: Todo\npriority: Medium\ntype: Feature\n")).unwrap();
    }
    assert!(ws.ok(&["list", "--project", "API v2.0"]).contains("In app/sub"));

    fs::remove_dir_all(ws.root.join("sub")).unwrap();
    fs::write(ws.root.join(".tasks/config.yml"), "repos:\n  other: ../other\n").unwrap();
    assert!(ws.ok(&["list", "--all-repos", "--project", "API v2.0"]).contains("In other"));
}

#[test]
fn a_new_name_may_have_letters_of_any_script() {
    let ws = Workspace::new("app");
    ws.ok(&["add", "First", "--project", "Économie"]);
    ws.ok(&["add", "Second", "--project", "économie"]);
    ws.ok(&["init", "--project", "Проект 2"]);
    ws.ok(&["add", "First", "--project", "Проект 2"]);
    assert_eq!(ws.projects(), ["ÉCON", "П2"]);
    assert!(ws.root.join(".tasks/ÉCON/2.yml").exists());
}

#[test]
fn a_name_no_project_has_with_other_characters_is_refused() {
    let ws = Workspace::new("app");
    for name in ["a/b", "../up", "..", "New!", "@team", "v2.0"] {
        assert!(ws.refused(&["add", "First", "--project", name]).contains("Invalid project name"), "{name}");
        assert_eq!(ws.projects(), [""; 0], "{name}");
    }
    // Nor does it reach the project whose prefix the name would give.
    fs::create_dir_all(ws.root.join(".tasks/AUTH")).unwrap();
    for command in [&["add", "First"][..], &["list"], &["list", "--all-repos"]] {
        assert!(ws.refused(&[command, &["--project", "AUTH!"]].concat()).contains("Invalid project name"), "{command:?}");
    }
}

#[test]
fn verify_and_config_validate_check_the_default_project_as_a_prefix() {
    let ws = Workspace::new("app");
    ws.ok(&["add", "First", "--project", "WEB"]);
    for (prefix, valid) in [("ÉTÉ", true), ("dev-ops", true), ("A_PREFIX_LONGER_THAN_TWENTY", true), ("A B", false), ("A/B", false), ("AB!", false)] {
        fs::write(ws.root.join(".tasks/config.yml"), format!("default:\n  project: {prefix}\n")).unwrap();
        for command in [&["verify"][..], &["config", "validate"]] {
            let output = ws.run(command);
            assert_eq!(output.status.success(), valid, "{prefix} {command:?}: {output:?}");
        }
    }
}
