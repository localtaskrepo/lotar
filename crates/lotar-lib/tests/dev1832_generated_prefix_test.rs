//! DEV-1832: the prefix generated from a folder or project name is always
//! one a project can have, so the first `add` works in any folder.

use crate::common::cli::silent_in;
use lotar::storage::safety::is_valid_project_prefix;
use lotar::utils::project::generate_project_prefix;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// Standard output of a command that succeeds in `dir`.
fn ok(dir: &Path, args: &[&str]) -> String {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    let output = cmd.env("LOTAR_DEFAULT_REPORTER", "ann").args(args).output().unwrap();
    assert!(output.status.success(), "{args:?} in {}: {output:?}", dir.display());
    String::from_utf8(output.stdout).unwrap()
}

/// An empty git folder named `name`.
fn repo(parent: &TempDir, name: &str) -> std::path::PathBuf {
    let dir = parent.path().join(name);
    fs::create_dir_all(dir.join(".git")).unwrap();
    dir
}

fn assert_named(dir: &Path, prefix: &str, name: &str) {
    let config = fs::read_to_string(dir.join(".tasks").join(prefix).join("config.yml")).unwrap();
    let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(&config).unwrap();
    assert_eq!(parsed["project"]["name"].as_str(), Some(name), "{config}");
}

#[test]
fn signs_a_prefix_cannot_have_separate_words() {
    for (name, prefix) in [
        ("my.x", "MX"),
        ("a b", "AB"),
        ("c++", "C"),
        ("foo!bar", "FB"),
        ("My & Co", "MC"),
        ("My X", "MX"),
        ("A C", "AC"),
        ("foo!", "FOO"),
        ("+test", "TEST"),
        ("(new) web app", "NWA"),
        ("-ab", "AB"),
        ("_x", "X"),
        ("!!!!!", "PROJ"),
        ("- - -", "PROJ"),
        ("-", "PROJ"),
        ("", "PROJ"),
        // Upper case turns this letter into J and a combining mark.
        ("\u{1f0}", "J"),
        // `É` as macOS may spell it: E and a combining accent.
        ("E\u{301}te\u{301}", "ET"),
    ] {
        assert_eq!(generate_project_prefix(name), prefix, "{name:?}");
        assert!(is_valid_project_prefix(prefix));
    }
}

#[test]
fn names_with_a_valid_prefix_keep_it() {
    for (name, prefix) in [
        ("test", "TEST"),
        ("a-b", "A-B"),
        ("a_b", "A_B"),
        ("Web App", "WA"),
        ("Q 1 Plan", "Q1P"),
        ("Été", "ÉTÉ"),
        ("API v2.0", "AV0"),
        ("longname!x", "LONG"),
        ("web a&b", "WA"),
        ("hello-", "H"),
        ("a-", "A-"),
    ] {
        assert_eq!(generate_project_prefix(name), prefix, "{name:?}");
    }
}

#[test]
fn the_first_add_works_in_any_folder() {
    for (folder, prefix) in [("my.x", "MX"), ("a b", "AB"), ("c++", "C"), ("foo!bar", "FB"), ("My & Co", "MC")] {
        let parent = TempDir::new().unwrap();
        let dir = repo(&parent, folder);
        for number in 1..=2 {
            let id = format!("{prefix}-{number}");
            assert!(ok(&dir, &["add", "t"]).contains(&id), "{folder}: {id}");
        }
        assert_named(&dir, prefix, folder);
    }
}

#[test]
fn a_short_name_with_a_space_starts_a_project_with_that_name() {
    let parent = TempDir::new().unwrap();
    let dir = repo(&parent, "demo");
    assert!(ok(&dir, &["add", "x", "--project", "My X"]).contains("MX-1"));
    assert_named(&dir, "MX", "My X");
    ok(&dir, &["init", "--project", "A C"]);
    assert_named(&dir, "AC", "A C");
}

#[test]
fn names_that_give_the_same_prefix_stay_two_projects() {
    let parent = TempDir::new().unwrap();
    let dir = repo(&parent, "my.x");
    assert!(ok(&dir, &["add", "one"]).contains("MX-1"));
    for (name, prefix) in [("My X", "MX2"), ("M X", "MX3")] {
        ok(&dir, &["init", "--project", name, "--prefix", prefix]);
    }
    for (name, id) in [("My X", "MX2-1"), ("M X", "MX3-1"), ("My X", "MX2-2"), ("MX", "MX-2")] {
        assert!(ok(&dir, &["add", "next", "--project", name]).contains(id), "{name}: {id}");
    }
    assert_named(&dir, "MX", "my.x");
    assert_named(&dir, "MX2", "My X");
    assert_named(&dir, "MX3", "M X");
}
