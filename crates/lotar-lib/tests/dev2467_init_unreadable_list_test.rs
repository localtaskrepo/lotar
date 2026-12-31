//! DEV-2467: the list flags of `config init` read a YAML/JSON list, and refuse a
//! value that starts like one but isn't readable, as `config set` does.

use crate::common::cli::{Run, lotar_in};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Output;
use tempfile::TempDir;

/// Every list flag, with the key its values are saved under.
const LIST_FLAGS: &[(&str, &str)] = &[("--states", "states"), ("--types", "types"), ("--priorities", "priorities"), ("--tags", "tags")];

fn init(dir: &Path, args: &[&str]) -> Output {
    let args = [&["config", "init", "--yes"], args].concat();
    lotar_in(dir).env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_TEST_SILENT").output_of(&args)
}

/// The `issue` section `config init --project FF` saves with `args`.
fn saved_issue(args: &[&str]) -> Value {
    let tmp = TempDir::new().unwrap();
    let out = init(tmp.path(), &[&["--project", "FF"], args].concat());
    assert!(out.status.success(), "{args:?}: {out:?}");
    let config: Value = serde_yaml_ng::from_str(&fs::read_to_string(tmp.path().join(".tasks/FF/config.yml")).unwrap()).unwrap();
    config["issue"].clone()
}

#[test]
fn an_unreadable_list_is_refused_and_nothing_is_written() {
    for (flag, _) in LIST_FLAGS {
        for value in ["[Todo,Done", "[\"ok\"", "{a: b}", " {Todo"] {
            for scope in [&["--project", "FF"][..], &["--project", "FF", "--dry-run"], &["--global"], &["--global", "--dry-run"]] {
                let tmp = TempDir::new().unwrap();
                let out = init(tmp.path(), &[scope, &[flag, value]].concat());
                let text = String::from_utf8_lossy(&out.stderr);
                assert!(!out.status.success(), "{flag} {value} {scope:?}: {out:?}");
                assert!(text.contains(&format!("{flag} must be a list such as [a, b] or a, b")), "{flag} {value} {scope:?}: {text}");
                assert!(!tmp.path().join(".tasks").exists(), "{flag} {value} {scope:?} wrote files");
            }
        }
    }
}

#[test]
fn a_readable_list_is_read_as_a_list() {
    for (flag, key) in LIST_FLAGS {
        for value in ["[High, Low]", "[\"High\",\"Low\"]"] {
            assert_eq!(saved_issue(&[flag, value])[key], json!(["High", "Low"]), "{flag} {value}");
        }
        assert_eq!(saved_issue(&[flag, "[High, Low]", flag, "Medium"])[key], json!(["High", "Low", "Medium"]), "{flag}");
    }
}

#[test]
fn comma_text_and_a_repeated_flag_work_as_before() {
    for (flag, key) in LIST_FLAGS {
        assert_eq!(saved_issue(&[flag, "High,Low"])[key], json!(["High", "Low"]), "{flag}");
        assert_eq!(saved_issue(&[flag, "High", flag, "Low,Medium"])[key], json!(["High", "Low", "Medium"]), "{flag}");
    }
}

#[test]
fn an_empty_state_type_or_priority_is_still_refused() {
    for (flag, name) in [("--states", "status"), ("--types", "type"), ("--priorities", "priority")] {
        let tmp = TempDir::new().unwrap();
        let out = init(tmp.path(), &["--project", "FF", &format!("{flag}=")]);
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{flag}: {out:?}");
        assert!(text.contains(&format!("Invalid {name} ''")), "{flag}: {text}");
    }
}

/// DEV-2489: a tag saved as `' Low'` could not be used.
#[test]
fn tags_are_trimmed_and_empty_ones_dropped_as_config_set_does() {
    for value in [" High , Low,", "High,,Low", "[' High ', Low, '']"] {
        assert_eq!(saved_issue(&["--tags", value])["tags"], json!(["High", "Low"]), "{value:?}");
    }
    assert_eq!(saved_issue(&["--tags", " High ,", "--tags", "", "--tags", " Low"])["tags"], json!(["High", "Low"]));

    let tmp = TempDir::new().unwrap();
    assert!(init(tmp.path(), &["--project", "FF", "--tags", "High, Low"]).status.success());
    let added = lotar_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").output_of(&["add", "T", "--project", "FF", "--tag", "Low"]);
    assert!(added.status.success(), "{added:?}");
}

#[test]
fn tags_without_a_name_save_what_config_set_saves() {
    for value in ["", " , ", "[]"] {
        let tmp = TempDir::new().unwrap();
        assert!(init(tmp.path(), &["--project", "FF", "--tags", "High"]).status.success());
        let set = lotar_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").output_of(&["config", "set", "issue.tags", value, "--project", "FF"]);
        assert!(set.status.success(), "{set:?}");
        let config: Value = serde_yaml_ng::from_str(&fs::read_to_string(tmp.path().join(".tasks/FF/config.yml")).unwrap()).unwrap();
        assert_eq!(saved_issue(&["--tags", value])["tags"], config["issue"]["tags"], "{value:?}");
    }
}
