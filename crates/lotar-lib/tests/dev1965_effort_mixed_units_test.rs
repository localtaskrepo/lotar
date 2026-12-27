//! DEV-1965: a group with both time and points says so in the text output of
//! `stats effort`, which shows only one of them as its value.

use crate::common::cli::{Run, silent_in};
use std::fs;
use tempfile::TempDir;

fn workspace(efforts: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let project = tmp.path().join(".tasks/DEMO");
    fs::create_dir_all(&project).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: DEMO\n").unwrap();
    for (index, (assignee, effort)) in efforts.iter().enumerate() {
        let task = format!("title: T\nstatus: Todo\npriority: Medium\ntype: Feature\nassignee: {assignee}\neffort: {effort}\n");
        fs::write(project.join(format!("{}.yml", index + 1)), task).unwrap();
    }
    tmp
}

fn lines(tmp: &TempDir, unit: &str) -> Vec<String> {
    let text = silent_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").stdout_ok(&["stats", "effort", "--unit", unit]);
    text.lines().map(str::to_string).collect()
}

/// `mia` has both kinds, `bob` only time, `pat` only points.
#[test]
fn a_group_names_its_effort_in_the_other_kind() {
    let tmp = workspace(&[("mia", "2h"), ("mia", "3pt"), ("bob", "8h"), ("pat", "1.5pt")]);
    assert_eq!(lines(&tmp, "hours"), ["    8.00h  bob", "    2.00h  mia  (+3pt)", "    0.00h  pat  (+1.50pt)"]);
    assert_eq!(lines(&tmp, "days"), ["    1.00d  bob", "    0.25d  mia  (+3pt)", "    0.00d  pat  (+1.50pt)"]);
    assert_eq!(lines(&tmp, "weeks"), ["    0.20w  bob", "    0.05w  mia  (+3pt)", "    0.00w  pat  (+1.50pt)"]);
    assert_eq!(lines(&tmp, "points"), ["       3pt  mia  (+2.00h)", "     1.5pt  pat", "       0pt  bob  (+8.00h)"]);
    assert_eq!(lines(&tmp, "auto"), ["    8.00h  bob", "    2.00h  mia  (+3pt)", "    1.50pt  pat"]);
}

#[test]
fn the_capped_note_stays_with_the_total_it_belongs_to() {
    let huge = format!("1{}pt", "0".repeat(308));
    let tmp = workspace(&[("mia", "2h"), ("mia", &huge), ("mia", &huge)]);
    let hours = lines(&tmp, "hours");
    assert!(hours[0].starts_with("    2.00h  mia  (+1797"), "{hours:?}");
    assert!(hours[0].ends_with("pt, too large, capped)"), "{hours:?}");
    let points = lines(&tmp, "points");
    assert!(points[0].ends_with("pt  mia (too large, capped)  (+2.00h)"), "{points:?}");
}
