//! DEV-2072: scan and verify recognise the keys of the workspace's projects,
//! also with a prefix the generic key pattern leaves out (`A`, `2FA`, `ÉTÉ`).

use crate::common;
use lotar::api_types::ScanRequest;
use lotar::scanner::Scanner;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PREFIXES: [&str; 6] = ["A", "2FA", "ÉTÉ", "東京", "MY_APP", "PL"];

#[derive(Clone, Copy, Debug)]
enum Surface {
    Cli,
    Rest,
}

/// A workspace whose default project is `prefix`, with one TODO comment.
fn workspace(prefix: &str) -> tempfile::TempDir {
    let temp = common::temp_dir();
    common::write_minimal_config(&temp.path().join(".tasks"), prefix, "");
    if prefix.contains('_') {
        // Without a folder this counts as a project name and gets the prefix MA.
        fs::create_dir_all(temp.path().join(".tasks").join(prefix)).unwrap();
    }
    write_source(temp.path(), "// TODO: fix thing\n");
    temp
}

fn write_source(root: &Path, source: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), source).unwrap();
}

fn source(root: &Path) -> String {
    fs::read_to_string(root.join("src/a.rs")).unwrap()
}

fn lotar(root: &Path, args: &[&str]) -> String {
    let out = common::lotar_cmd().unwrap().current_dir(root).arg("--tasks-dir").arg(root.join(".tasks")).args(args).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{args:?}: {text}");
    text
}

fn scan(surface: Surface, root: &Path, prefix: &str, reanchor: bool) {
    match surface {
        Surface::Cli if reanchor => drop(lotar(root, &["scan", "src", "--reanchor"])),
        Surface::Cli => drop(lotar(root, &["scan", "src"])),
        Surface::Rest => {
            let resolver = lotar::workspace::TasksDirectoryResolver::resolve(Some(root.join(".tasks").to_str().unwrap()), None).unwrap();
            let request = ScanRequest { paths: vec![root.join("src").display().to_string()], project: Some(prefix.into()), reanchor, ..Default::default() };
            let response = lotar::services::scan_service::ScanService::run(&resolver, request).unwrap();
            assert_eq!(response.status, "ok", "{response:?}");
        }
    }
}

/// The numbers of the project's tickets.
fn tickets(root: &Path, prefix: &str) -> Vec<String> {
    let mut numbers: Vec<String> = fs::read_dir(root.join(".tasks").join(prefix))
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().to_str().and_then(|name| name.strip_suffix(".yml")).map(str::to_string))
        .filter(|name| name.parse::<u64>().is_ok())
        .collect();
    numbers.sort();
    numbers
}

fn anchors(root: &Path, prefix: &str) -> Vec<String> {
    let storage = lotar::storage::manager::Storage::new(&root.join(".tasks"));
    storage.get(&format!("{prefix}-1"), prefix).unwrap().references.into_iter().filter_map(|reference| reference.code).collect()
}

#[test]
fn a_repeated_scan_keeps_the_ticket_and_the_source() {
    for surface in [Surface::Cli, Surface::Rest] {
        for prefix in PREFIXES {
            let temp = workspace(prefix);
            for run in 1..=3 {
                scan(surface, temp.path(), prefix, false);
                assert_eq!(source(temp.path()), format!("// TODO ({prefix}-1): fix thing\n"), "{surface:?} {prefix} run {run}");
                assert_eq!(tickets(temp.path(), prefix), ["1"], "{surface:?} {prefix} run {run}");
            }
        }
    }
}

#[test]
fn reanchor_keeps_the_ticket_and_moves_its_anchor() {
    for surface in [Surface::Cli, Surface::Rest] {
        for prefix in PREFIXES {
            let temp = workspace(prefix);
            // The run that starts the project keeps the anchor it wrote.
            scan(surface, temp.path(), prefix, true);
            let first = anchors(temp.path(), prefix);
            assert_eq!(first.len(), 1, "{surface:?} {prefix}: {first:?}");
            assert!(first[0].ends_with("src/a.rs#1"), "{surface:?} {prefix}: {first:?}");

            let moved = format!("fn f() {{}}\n\n{}", source(temp.path()));
            write_source(temp.path(), &moved);
            scan(surface, temp.path(), prefix, true);
            assert_eq!(source(temp.path()), moved, "{surface:?} {prefix}");
            assert_eq!(tickets(temp.path(), prefix), ["1"], "{surface:?} {prefix}");
            let second = anchors(temp.path(), prefix);
            assert_eq!(second.len(), 1, "{surface:?} {prefix}: {second:?}");
            assert!(second[0].ends_with("src/a.rs#3"), "{surface:?} {prefix}: {second:?}");
        }
    }
}

#[test]
fn the_ticket_attribute_takes_these_keys() {
    for surface in [Surface::Cli, Surface::Rest] {
        for prefix in PREFIXES {
            let temp = workspace(prefix);
            scan(surface, temp.path(), prefix, false);
            let keyed = format!("// TODO: fix thing [ticket={prefix}-1]\n");
            write_source(temp.path(), &keyed);
            scan(surface, temp.path(), prefix, false);
            assert_eq!(source(temp.path()), keyed, "{surface:?} {prefix}");
            assert_eq!(tickets(temp.path(), prefix), ["1"], "{surface:?} {prefix}");
        }
    }
}

#[test]
fn verify_takes_these_keys_for_tracked() {
    common::require_git();
    for prefix in PREFIXES {
        let temp = workspace(prefix);
        let root = temp.path();
        scan(Surface::Cli, root, prefix, false);
        assert!(!lotar(root, &["verify"]).contains("untracked_todo"), "{prefix}");

        let git = |args: &[&str]| assert!(Command::new("git").current_dir(root).args(args).status().unwrap().success());
        git(&["init", "-q"]);
        // The ticket itself isn't staged.
        git(&["add", "src"]);
        assert!(!lotar(root, &["verify", "--staged"]).contains("untracked_todo"), "{prefix} staged");
        git(&["add", "."]);
        assert!(!lotar(root, &["verify", "--staged"]).contains("untracked_todo"), "{prefix} staged with its ticket");
    }
}

#[test]
fn text_that_names_no_project_is_no_key() {
    let temp = workspace("2FA");
    write_source(temp.path(), "// TODO: pages 3-4\n// TODO: rule X-1\n// TODO: other [ticket=3-4]\n");
    scan(Surface::Cli, temp.path(), "2FA", false);
    assert_eq!(tickets(temp.path(), "2FA"), ["1", "2", "3"], "{}", source(temp.path()));
}

#[test]
fn a_project_key_is_whole_and_the_first_on_the_line() {
    let projects = ["A", "A-1", "2026", "A-OPS", "a.b"].map(str::to_string);
    let scanner = Scanner::new(PathBuf::from(".")).with_projects(&projects);
    for (line, key) in [
        ("TODO (A-7): x", Some("A-7")),
        ("TODO A-7 before PL-3", Some("A-7")),
        ("TODO PL-3 before A-7", Some("PL-3")),
        ("A-1-2", Some("A-1-2")),
        ("A-OPS-12", Some("A-OPS-12")),
        ("AB-A-1", Some("AB-A-1")),
        ("A-7-related", Some("A-7")),
        ("on 2026-12-27", None),
        ("x-A-7", None),
        ("BA_A-7", None),
        ("A-7b", None),
        ("a-7", None),
        ("[ticket=a-7]", Some("a-7")),
        ("axb-7", None),
        ("3-4 and X-1", None),
    ] {
        assert_eq!(scanner.extract_ticket_key_from_line(line).as_deref(), key, "{line}");
    }
}
