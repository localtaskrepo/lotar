//! DEV-1842: sprint tables measure text in characters, so letters such as `ü` (two bytes) neither
//! cut a text that fits nor widen its column.

use crate::common::{TestFixtures, cargo_bin_in};

const LABEL_39: &str = "Überprüfung der Größenänderung für Köln";

fn write_sprint(fixtures: &TestFixtures, id: u32, label: &str, goal: &str) {
    let dir = fixtures.tasks_root.join("@sprints");
    std::fs::create_dir_all(&dir).unwrap();
    let yaml = format!(
        "plan:\n  label: {label}\n  goal: {goal}\n  starts_at: 2025-09-01\n  ends_at: 2025-09-12\nactual:\n  started_at: 2025-09-01T09:00:00Z\n  closed_at: 2025-09-12T17:00:00Z\n"
    );
    std::fs::write(dir.join(format!("{id}.yml")), yaml).unwrap();
}

fn stdout(fixtures: &TestFixtures, args: &[&str], columns: Option<&str>) -> String {
    let mut cmd = cargo_bin_in(fixtures);
    match columns {
        Some(columns) => cmd.env("COLUMNS", columns),
        None => cmd.env_remove("COLUMNS"),
    };
    let output = cmd.args(args).assert().success().get_output().stdout.clone();
    String::from_utf8(output).unwrap()
}

/// The widths of the label, window and goal columns, the total and the rows of a `sprint list` table.
fn list_table(fixtures: &TestFixtures, columns: Option<&str>) -> ([usize; 3], usize, Vec<String>) {
    let out = stdout(fixtures, &["sprint", "list"], columns);
    let mut lines = out.lines().skip_while(|line| !line.contains("Label"));
    let header = lines.next().expect("table header");
    let total = lines.next().expect("separator").len();
    let [label, window, goal] = ["Label", "Window", "Goal"].map(|name| header.find(name).expect("column"));
    ([window - label - 1, goal - window - 1, total - goal], total, lines.map(str::to_string).collect())
}

#[test]
fn list_prints_a_label_with_umlauts_that_fits_in_full() {
    let fixtures = TestFixtures::new();
    write_sprint(&fixtures, 1, LABEL_39, "Prüfen");
    let (widths, total, rows) = list_table(&fixtures, None);
    assert!(rows[0].contains(&format!(" {LABEL_39} ")), "{rows:?}");
    assert_eq!(widths, [39, 28, 24], "the label column is as wide as its text");
    assert_eq!(rows[0].chars().count(), total, "the row lines up with the separator");
}

#[test]
fn list_cuts_plain_and_accented_text_at_the_same_length() {
    let fixtures = TestFixtures::new();
    write_sprint(&fixtures, 1, &"ü".repeat(40), &"ö".repeat(48));
    write_sprint(&fixtures, 2, &"ü".repeat(41), &"ö".repeat(49));
    write_sprint(&fixtures, 3, &"u".repeat(40), &"o".repeat(48));
    write_sprint(&fixtures, 4, &"u".repeat(41), &"o".repeat(49));
    let (widths, _, rows) = list_table(&fixtures, None);
    assert_eq!(widths, [40, 28, 48]);
    let row = |id: u32| rows.iter().find(|row| row.trim_start().starts_with(&format!("#{id} "))).expect("row");
    assert!(row(1).contains(&"ü".repeat(40)) && row(1).ends_with(&"ö".repeat(48)), "{rows:?}");
    for (accented, plain) in [(1, 3), (2, 4)] {
        assert_eq!(row(accented).replace('ü', "u").replace('ö', "o").replace(&format!("#{accented} "), &format!("#{plain} ")), *row(plain));
    }
    assert!(row(4).contains(&format!(" {}... ", "u".repeat(37))) && row(4).ends_with(&format!("{}...", "o".repeat(45))), "{rows:?}");
}

#[test]
fn list_narrows_and_widens_with_the_terminal() {
    let fixtures = TestFixtures::new();
    write_sprint(&fixtures, 1, &"ü".repeat(40), &"ö".repeat(48));
    let (widths, total, rows) = list_table(&fixtures, Some("100"));
    assert_eq!((widths, total), ([29, 28, 24], 100), "the goal shrinks first, then the label");
    assert!(rows[0].contains(&format!(" {}... ", "ü".repeat(26))), "{rows:?}");
    assert!(rows[0].ends_with(&format!(" {}...", "ö".repeat(21))), "{rows:?}");
    let (widths, total, _) = list_table(&fixtures, Some("60"));
    assert_eq!((widths, total), ([40, 28, 48], 135), "a terminal below the smallest table leaves the widths alone");

    write_sprint(&fixtures, 1, "Köln", "Prüfen");
    assert_eq!(list_table(&fixtures, None).0, [18, 28, 24]);
    let (widths, total, rows) = list_table(&fixtures, Some("120"));
    assert_eq!((widths, total), ([40, 28, 33], 120), "the label grows first, then the goal");
    assert_eq!(rows[0].chars().count(), 120);
    assert_eq!(list_table(&fixtures, Some("300")).0, [40, 42, 48], "every column stops at its cap");
}

#[test]
fn calendar_velocity_and_backlog_cut_by_characters() {
    let fixtures = TestFixtures::new();
    write_sprint(&fixtures, 1, &"ü".repeat(20), "Ship");
    write_sprint(&fixtures, 2, &"ö".repeat(21), "Ship");
    for args in [&["sprint", "calendar", "--include-complete"][..], &["sprint", "velocity"]] {
        let out = stdout(&fixtures, args, None);
        assert!(out.contains(&format!(" {} ", "ü".repeat(20))), "{args:?}: {out}");
        assert!(out.contains(&format!(" {}... ", "ö".repeat(17))), "{args:?}: {out}");
    }

    for title in ["ü".repeat(30), "ö".repeat(31)] {
        stdout(&fixtures, &["add", &title, "--project", "TEST"], None);
    }
    let out = stdout(&fixtures, &["sprint", "backlog", "--project", "TEST"], None);
    assert!(out.contains(&format!(" {} ", "ü".repeat(30))), "{out}");
    assert!(out.contains(&format!(" {}... ", "ö".repeat(27))), "{out}");
}
