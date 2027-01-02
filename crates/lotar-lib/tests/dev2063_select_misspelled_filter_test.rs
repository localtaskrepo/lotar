//! DEV-2063: a `--select` that excludes a misspelled filter leaves nothing
//! out, so commands that change tickets refuse it; one that finds nothing
//! names the misspelled filter, as `lotar list` does. DEV-2404: the same for
//! a filter without a value.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::errors::LoTaRResult;
use lotar::services::automation_service::AutomationService;
use lotar::storage::manager::Storage;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const HINT: &str = r#""asignee:" is no filter, so it was searched as text. Did you mean "assignee:"?"#;
const FIELD_HINT: &str = r#"No ticket here has a field "asignee". Did you mean "assignee:"?"#;
const EMPTY_HINT: &str = r#""tag:" has no value, so it can't filter. Write the value right after the colon."#;
const REFUSED: &str = r#"No ticket was changed. To leave out tickets with that text, quote it after the minus: -"key:value"."#;

fn lotar(tmp: &TempDir) -> assert_cmd::Command {
    let mut cmd = silent_in(tmp.path());
    cmd.env_remove("LOTAR_TASKS_DIR");
    cmd
}

/// GA-1 (bob, with the field `sttus`) to GA-3, GA-4 archived, project BEE,
/// sprint 1 holding GA-1, release 1.0.0 holding GA-1, and the rule `Mark`.
fn workspace() -> TempDir {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    for project in ["BEE", "GA"] {
        fs::create_dir_all(tasks.join(project)).unwrap();
    }
    fs::write(tasks.join("config.yml"), "default:\n  project: GA\nissue:\n  states: [Todo, Done]\ncustom:\n  fields: [prioriti, \"*\"]\n").unwrap();
    fs::write(
        tasks.join("automation.yml"),
        "automation:\n  rules:\n    - name: Mark\n      on:\n        manual:\n          add:\n            tags: [marked]\n",
    )
    .unwrap();
    fs::write(tasks.join("BEE/config.yml"), "project:\n  name: Bee\n").unwrap();
    lotar(&tmp).succeeds(&["add", "One", "--assignee", "bob", "--field", "sttus=x"]);
    for title in ["Two", "Three", "Four"] {
        lotar(&tmp).succeeds(&["add", title]);
    }
    lotar(&tmp).succeeds(&["task", "archive", "GA-4"]);
    lotar(&tmp).succeeds(&["sprint", "create", "--label", "S1"]);
    lotar(&tmp).succeeds(&["sprint", "add", "--sprint", "1", "GA-1"]);
    lotar(&tmp).succeeds(&["release", "create", "1.0.0"]);
    lotar(&tmp).succeeds(&["release", "add", "1.0.0", "GA-1"]);
    tmp
}

/// Every file under `.tasks` with its content.
fn files(tmp: &TempDir) -> BTreeMap<String, Vec<u8>> {
    fn read(dir: &Path, into: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                read(&path, into);
            } else {
                into.insert(path.display().to_string(), fs::read(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    read(&tmp.path().join(".tasks"), &mut found);
    found
}

/// Each command with `--select`, without the query.
const COMMANDS: &[&[&str]] = &[
    &["task", "edit", "--tag", "zz", "--select"],
    &["task", "edit", "--tag", "zz", "--dry-run", "--select"],
    &["task", "edit", "GA-1", "--tag", "zz", "--select"],
    &["task", "archive", "--select"],
    &["task", "archive", "--dry-run", "--select"],
    &["task", "archive", "GA-1", "--select"],
    &["-p", "GA", "task", "archive", "--select"],
    &["task", "unarchive", "--select"],
    &["task", "move", "--to", "BEE", "--select"],
    &["task", "move", "--to", "BEE", "--dry-run", "--select"],
    &["sprint", "add", "1", "--select"],
    &["sprint", "add", "1", "GA-2", "--select"],
    &["sprint", "add", "1", "--select-status", "Todo", "--select"],
    &["sprint", "move", "1", "--select"],
    &["sprint", "remove", "1", "--select"],
    &["release", "add", "1.0.0", "--select"],
    &["release", "move", "1.0.0", "--select"],
    &["release", "remove", "1.0.0", "--select"],
    &["automation", "run", "Mark", "--select"],
    &["automation", "run", "Mark", "--dry-run", "--select"],
    &["-p", "GA", "automation", "run", "Mark", "--select"],
];

#[test]
fn a_misspelled_excluded_filter_is_refused_before_the_first_change() {
    let tmp = workspace();
    let before = files(&tmp);
    for command in COMMANDS {
        for (query, hint) in [
            ("-asignee:bob", HINT.to_string()),
            ("-asignee=bob", FIELD_HINT.to_string()),
            ("-tag:", EMPTY_HINT.to_string()),
            ("-tag:\"\"", EMPTY_HINT.to_string()),
            ("-tag:,", EMPTY_HINT.to_string()),
            ("-owner:", EMPTY_HINT.replace("tag", "owner")),
            ("-tag: -asignee:bob", format!("{HINT} {EMPTY_HINT}")),
            // Finds nothing: a ticket named beside it would still change.
            ("tag:none -tag:", EMPTY_HINT.to_string()),
            ("tag:none -asignee:bob -tag:", format!("{HINT} {EMPTY_HINT}")),
        ] {
            let args = [*command, &[query]].concat();
            let out = lotar(&tmp).output_of(&args);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
            assert!(stderr.contains(&format!("{hint} {REFUSED}")), "{args:?}: {stderr}");
            assert!(out.stdout.is_empty(), "{args:?}: {}", String::from_utf8_lossy(&out.stdout));
            assert!(files(&tmp) == before, "{args:?} changed a file");
        }
    }
}

#[test]
fn the_refusal_is_a_json_error_with_format_json() {
    let tmp = workspace();
    for command in [
        &["task", "edit", "--tag", "zz"][..],
        &["task", "edit", "GA-2", "--tag", "zz", "--dry-run"],
        &["sprint", "add", "1"],
        &["sprint", "add", "1", "GA-2"],
        &["release", "add", "1.0.0"],
        &["automation", "run", "Mark"],
    ] {
        for (query, reason) in [("-asignee:bob", "Did you mean"), ("-tag:", "has no value"), ("tag:none -tag:", "has no value")] {
            let args = [&["--format", "json"], command, &["--select", query]].concat();
            let out = lotar(&tmp).output_of(&args);
            assert_eq!(out.status.code(), Some(1), "{args:?}");
            let printed = if out.stdout.is_empty() { &out.stderr } else { &out.stdout };
            let error: serde_json::Value =
                serde_json::from_slice(printed).unwrap_or_else(|err| panic!("{args:?}: {err}: {}", String::from_utf8_lossy(printed)));
            assert!(error.to_string().contains(reason), "{args:?}: {error}");
        }
    }
}

#[test]
fn correct_exclusions_and_known_fields_are_accepted() {
    let tmp = workspace();
    // Text on purpose, a filter, a field GA-1 has, a declared one, and one close to nothing.
    for query in ["-\"asignee:bob\"", "-assignee:bob", "-sttus=y", "-prioriti=high", "-zone=x", "-\"tag:\"", "-title:", "-note:"] {
        for command in COMMANDS.iter().filter(|command| command.contains(&"--dry-run")) {
            let args = [*command, &[query]].concat();
            let text = lotar(&tmp).text_ok(&args);
            assert!(text.contains("GA-2") && !text.contains("Did you mean") && !text.contains("has no value"), "{args:?}: {text}");
        }
    }
    let text = lotar(&tmp).text_ok(&["task", "edit", "--tag", "zz", "--select", "-assignee:bob"]);
    assert!(text.contains("Updated 2 task(s)") && !text.contains("GA-1"), "{text}");
}

#[test]
fn a_selection_that_finds_nothing_keeps_its_message_and_adds_the_hint() {
    let tmp = workspace();
    for (command, ok, message) in [
        (&["task", "edit", "--tag", "zz"][..], true, "No tasks match the query"),
        (&["task", "archive"], true, "No tasks match; nothing to archive."),
        (&["task", "unarchive"], true, "No tasks match; nothing to unarchive."),
        (&["task", "move", "--to", "BEE"], true, "No tasks match; nothing to move."),
        (&["sprint", "add", "1"], false, "No ticket matches the selection."),
        (&["sprint", "remove", "1"], false, "No ticket matches the selection."),
        (&["release", "add", "1.0.0"], false, "No ticket matches the selection."),
        (&["release", "remove", "1.0.0"], false, "No ticket matches the selection."),
        (&["automation", "run", "Mark"], true, "No ticket matches the selection; nothing to run."),
    ] {
        for (query, hint) in [
            ("asignee:bob", Some(HINT)),
            ("asignee=bob", Some(FIELD_HINT)),
            // Nothing found, so nothing is changed: a hint, no refusal.
            ("tag:none -asignee:bob", Some(HINT)),
            ("tag:", Some(EMPTY_HINT)),
            ("assignee:bob OR assignee:nobody", Some("\"OR\" between filters was searched as text.")),
            ("assignee:nobody", None),
        ] {
            let args = [command, &["--select", query]].concat();
            let (succeeded, text) = lotar(&tmp).text(&args);
            assert_eq!(succeeded, ok, "{args:?}: {text}");
            assert!(text.contains(message), "{args:?}: {text}");
            match hint {
                Some(hint) => assert_eq!(text.matches(hint).count(), 1, "{args:?}: {text}"),
                None => assert!(!text.contains("Did you mean"), "{args:?}: {text}"),
            }
            let json = lotar(&tmp).text(&[&["--format", "json"], &args[..]].concat()).1;
            assert!(!json.contains("Did you mean") && !json.contains("has no value"), "{args:?}: {json}");
        }
    }
    // The tickets named beside it are still changed.
    let text = lotar(&tmp).text_ok(&["task", "edit", "GA-2", "--tag", "zz", "--select", "asignee:bob"]);
    assert!(text.contains("Updated 1 task(s): GA-2") && text.contains(HINT), "{text}");
}

#[test]
fn automation_run_without_a_matching_rule_or_ticket_keeps_its_reasons() {
    let tmp = workspace();
    fs::write(tmp.path().join(".tasks/automation.yml"), "automation:\n  rules: []\n").unwrap();
    let text = lotar(&tmp).text_ok(&["automation", "run", "--select", "status:Todo"]);
    assert!(text.contains("No enabled rule has a manual action"), "{text}");

    let empty = crate::common::temp_dir();
    fs::create_dir_all(empty.path().join(".tasks")).unwrap();
    fs::write(empty.path().join(".tasks/config.yml"), "default:\n  project: GA\n").unwrap();
    let text = lotar(&empty).text_ok(&["automation", "run"]);
    assert!(text.contains("No ticket to check; nothing to run."), "{text}");
}

#[test]
fn the_backlogs_print_the_hint_and_still_list() {
    let tmp = workspace();
    for command in ["sprint", "release"] {
        for (query, hint, listed) in [
            ("-asignee:bob", Some(HINT), true),
            ("-asignee=bob", Some(FIELD_HINT), true),
            ("asignee:bob", Some(HINT), false),
            ("-tag:", Some(EMPTY_HINT), true),
            ("tag:", Some(EMPTY_HINT), false),
            ("-\"tag:\"", None, true),
            ("-\"asignee:bob\"", None, true),
            ("-sttus=y", None, true),
        ] {
            let args = [command, "backlog", "--", query];
            let text = lotar(&tmp).text_ok(&args);
            assert_eq!(text.contains("GA-2"), listed, "{args:?}: {text}");
            assert_eq!(text.matches("Did you mean").count() + text.matches("has no value").count(), usize::from(hint.is_some()), "{args:?}: {text}");
            assert!(hint.is_none_or(|hint| text.contains(hint)), "{args:?}: {text}");
            let json = lotar(&tmp).text_ok(&["--format", "json", command, "backlog", "--", query]);
            assert!(!json.contains("Did you mean") && !json.contains("has no value"), "{args:?}: {json}");
        }
    }
}

/// A ticket that starts to match between two selections (an edit, or a
/// `recent:` limit it crosses) must not be changed unchecked.
#[test]
fn automation_run_checks_the_tickets_the_rules_run_on() {
    let _env = [EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    let tmp = workspace();
    let tasks = tmp.path().join(".tasks");
    let run = |check: &mut dyn FnMut(usize) -> LoTaRResult<()>| {
        AutomationService::run_manual(&mut Storage::new(&tasks), &["Mark".to_string()], Some("status:Done -asignee:bob"), false, |found| check(found.len()))
    };

    let report = run(&mut |found| {
        assert_eq!(found, 0);
        lotar(&tmp).succeeds(&["status", "GA-1", "Done"]);
        Ok(())
    })
    .unwrap();
    assert_eq!((report.checked, report.entries.len()), (0, 0));

    let before = files(&tmp);
    let refused = run(&mut |found| {
        assert_eq!(found, 1);
        Err("refused".into())
    });
    assert!(refused.unwrap_err().to_string().contains("refused"));
    assert_eq!(files(&tmp), before);
}
