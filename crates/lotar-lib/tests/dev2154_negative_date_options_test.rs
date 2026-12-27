//! The dates of `lotar sprint` and `lotar stats` take an offset that starts
//! with a dash (DEV-2154): `--at -8d` is a date, as `--at=-8d` always was.

use crate::common::cli::{Run, silent_in};
use std::fs;
use tempfile::TempDir;

/// Sprint 1 is planned for 2030, sprint 2 started in 2020.
fn workspace() -> TempDir {
    let temp = crate::common::temp_dir();
    let sprints = temp.path().join(".tasks/@sprints");
    fs::create_dir_all(&sprints).unwrap();
    fs::write(temp.path().join(".tasks/config.yml"), "default:\n  project: AB\n").unwrap();
    fs::write(sprints.join("1.yml"), "plan:\n  starts_at: 2030-01-01\n").unwrap();
    fs::write(sprints.join("2.yml"), "actual:\n  started_at: 2020-01-01T00:00:00Z\n").unwrap();
    temp
}

/// Whether the command succeeded, and what it printed.
fn run(temp: &TempDir, args: &[&str]) -> (bool, String) {
    silent_in(temp.path()).env_remove("LOTAR_TASKS_DIR").env("TZ", "Europe/Berlin").text(args)
}

/// Every sprint file with its content.
fn sprints(temp: &TempDir) -> Vec<(String, String)> {
    let files = fs::read_dir(temp.path().join(".tasks/@sprints"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "yml"));
    let mut all: Vec<_> = files.map(|path| (path.file_name().unwrap().to_string_lossy().into_owned(), fs::read_to_string(&path).unwrap())).collect();
    all.sort();
    all
}

/// The day saved in field `name` of sprint `id`.
fn saved_day(temp: &TempDir, id: u32, name: &str) -> String {
    let text = fs::read_to_string(temp.path().join(format!(".tasks/@sprints/{id}.yml"))).unwrap();
    let line = text.lines().find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(": ")).unwrap_or_else(|| panic!("no {name}: {text}"));
    line.trim_matches(['\'', '"'])[..10].to_string()
}

/// The command, its date option, and the sprint and field it writes.
const OPTIONS: [(&[&str], &str, u32, &str); 8] = [
    (&["sprint", "create"], "--starts-at", 3, "starts_at"),
    (&["sprint", "create", "--starts-at", "2020-01-01"], "--ends-at", 3, "ends_at"),
    (&["sprint", "update", "1"], "--starts-at", 1, "starts_at"),
    (&["sprint", "update", "1", "--starts-at", "2020-01-01"], "--ends-at", 1, "ends_at"),
    (&["sprint", "update", "1"], "--actual-started-at", 1, "started_at"),
    (&["sprint", "update", "2"], "--actual-closed-at", 2, "closed_at"),
    (&["sprint", "start", "1"], "--at", 1, "started_at"),
    (&["sprint", "close", "2"], "--at", 2, "closed_at"),
];

#[test]
fn a_sprint_option_saves_the_date_a_negative_offset_means() {
    for (command, option, id, name) in OPTIONS {
        for offset in ["-8d", "-2w", "-1 day"] {
            let saved = |date: &[&str]| {
                let temp = workspace();
                let (ok, out) = run(&temp, &[command, date].concat());
                assert!(ok, "{command:?} {date:?}: {out}");
                saved_day(&temp, id, name)
            };
            let attached = format!("{option}={offset}");
            let before = saved(&[&attached]);
            let separate = saved(&[option, offset]);
            // The second try is for a midnight between the two runs.
            assert!(separate == before || separate == saved(&[&attached]), "{command:?} {option} {offset}: {separate}, not {before}");
        }
    }
}

#[test]
fn two_negative_offsets_in_one_command_are_both_dates() {
    let temp = workspace();
    let (ok, out) = run(&temp, &["sprint", "create", "--starts-at", "-2w", "--ends-at", "-1d", "--notes", "-1d"]);
    assert!(ok, "{out}");
    assert!(saved_day(&temp, 3, "starts_at") < saved_day(&temp, 3, "ends_at"));
    assert!(sprints(&temp)[2].1.contains("notes: -1d"), "{:?}", sprints(&temp)[2]);
}

#[test]
fn a_value_that_is_no_date_is_refused_and_nothing_is_saved() {
    let temp = workspace();
    let before = sprints(&temp);
    for (command, option, ..) in OPTIONS {
        let (ok, out) = run(&temp, &[command, &[option, "-1x"]].concat());
        assert!(!ok && out.contains("-1x") && !out.contains("unexpected argument"), "{command:?} {option}: {out}");
        assert_eq!(run(&temp, &[command, &[&format!("{option}=-1x")]].concat()), (ok, out));
        assert_eq!(sprints(&temp), before, "{command:?} {option}");
    }
}

#[test]
fn an_option_after_a_date_option_stays_an_option() {
    let temp = workspace();
    let before = sprints(&temp);
    for (args, error) in [
        (&["sprint", "start", "--at", "--force"][..], "a value is required for '--at"),
        (&["sprint", "start", "1", "--at", "-8d", "--froce"], "unexpected argument '--froce'"),
        (&["sprint", "start", "1", "--ta", "-8d"], "unexpected argument '--ta'"),
        (&["sprint", "start", "1", "-8d"], "unexpected argument '-8'"),
        (&["stats", "changed", "--since", "--global"], "a value is required for '--since"),
        (&["stats", "changed", "--since", "-14d", "--gloabl"], "unexpected argument '--gloabl'"),
    ] {
        let (ok, out) = run(&temp, args);
        assert!(!ok && out.contains(error), "{args:?}: {out}");
    }
    assert_eq!(sprints(&temp), before);
}

mod git_required {
    use super::*;
    use crate::common::git::{git, git_with, init_repo};

    /// One ticket that was done 10 days ago.
    #[test]
    fn a_stats_window_takes_negative_offsets() {
        crate::common::require_git();
        let temp = workspace();
        init_repo(&temp);
        fs::create_dir_all(temp.path().join(".tasks/AB")).unwrap();
        for (status, days) in [("Todo", 11), ("Done", 10)] {
            let at = (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24 * days)).to_string();
            let task = format!("title: T\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: {at}\n");
            fs::write(temp.path().join(".tasks/AB/1.yml"), task).unwrap();
            git(&temp, &["add", "."]);
            git_with(&temp, &["commit", "-qm", status], &[("GIT_AUTHOR_DATE", &at), ("GIT_COMMITTER_DATE", &at)]);
        }

        for command in [
            &["changed"][..],
            &["churn"],
            &["authors"],
            &["activity"],
            &["time-in-status"],
            &["status", "AB-1", "--time-in-status"],
            &["effort", "--transitions", "Done"],
        ] {
            let stats = |window: &[&str]| run(&temp, &[&["--format", "json", "stats"], command, window].concat());
            let (ok, found) = stats(&["--since", "-14d", "--until", "-7d"]);
            let rows: serde_json::Value = serde_json::from_str(&found).unwrap_or_else(|err| panic!("{command:?}: {err}: {found}"));
            assert!(ok && !rows["items"].as_array().unwrap().is_empty(), "{command:?}: {found}");
            assert_eq!(stats(&["--since=-14d", "--until=-7d"]), (ok, found), "{command:?}");

            for option in ["--since", "--until"] {
                let (ok, out) = stats(&[option, "-1x"]);
                assert!(!ok && out.contains(&format!("Invalid {option} value: '-1x'")), "{command:?} {option}: {out}");
            }
        }
    }
}
