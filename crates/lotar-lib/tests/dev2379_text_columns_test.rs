//! DEV-2379: the text tables of `release show`, `release backlog`, `sprint backlog`,
//! `sprint calendar` and `sprint velocity` line up.

use crate::common::{TestFixtures, cargo_bin_in, extract_task_id_from_output};
use lotar::types::{Priority, TaskStatus, TaskType};

const STATES: &str = "issue:\n  states: [Todo, InProgress, WaitingForReview, Done]\n";

fn stdout(fixtures: &TestFixtures, args: &[&str]) -> String {
    let output = cargo_bin_in(fixtures).args(args).assert().success().get_output().stdout.clone();
    String::from_utf8(output).unwrap()
}

fn add(fixtures: &TestFixtures, title: &str, status: &str, more: &[&str]) -> String {
    let id = extract_task_id_from_output(&stdout(fixtures, &[&["add", title, "--project", "TEST"], more].concat())).expect("task id");
    if status != "Todo" {
        stdout(fixtures, &["status", &id, status]);
    }
    id
}

fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, STATES);
    fixtures
}

fn write_sprints(fixtures: &TestFixtures, ids: [u32; 2]) {
    let dir = fixtures.tasks_root.join("@sprints");
    std::fs::create_dir_all(&dir).unwrap();
    for (id, label) in ids.into_iter().zip(["Alpha", "A label of 20 chars."]) {
        let yaml = format!(
            "plan:\n  label: {label}\n  starts_at: 2025-09-01\n  ends_at: 2025-09-12\nactual:\n  started_at: 2025-09-01T09:00:00Z\n  closed_at: 2025-09-12T17:00:00Z\n"
        );
        std::fs::write(dir.join(format!("{id}.yml")), yaml).unwrap();
    }
}

/// Every row has a value that starts below each `left` header and one that ends below each `right` header.
fn assert_table(out: &str, left: &[&str], right: &[&str]) {
    let mut lines = out.lines().skip_while(|line| !line.trim_start().starts_with("ID "));
    let header = lines.next().expect("header");
    let separator = lines.next().expect("separator");
    assert!(separator.chars().all(|c| c == '-') && separator.len() >= header.len(), "separator:\n{out}");
    let rows: Vec<Vec<char>> = lines.take(2).map(|line| line.chars().collect()).collect();
    assert_eq!(rows.len(), 2, "{out}");
    for row in &rows {
        for name in left {
            let start = header.find(name).expect("left header");
            assert!(row[start] != ' ' && (start == 0 || row[start - 1] == ' '), "{name} starts elsewhere:\n{out}");
        }
        for name in right {
            let end = header.find(name).expect("right header") + name.len();
            assert!(row[end - 1] != ' ' && row[end] == ' ', "{name} ends elsewhere:\n{out}");
        }
    }
}

/// The table lines up with short and long sprint ids (DEV-2383), and ids up to 999 keep a column of four characters.
fn assert_sprint_table(args: &[&str], left: &[&str], right: &[&str]) {
    for (ids, prefixes) in [
        ([1, 999], ["  ID Label", "#  1 Alpha", "#999 A label"]),
        ([1, 1000], ["   ID Label", "#   1 Alpha", "#1000 A label"]),
        ([1, u32::MAX], ["         ID Label", "#         1 Alpha", "#4294967295 A label"]),
    ] {
        let fixtures = workspace();
        write_sprints(&fixtures, ids);
        let out = stdout(&fixtures, args);
        assert_table(&out, left, right);
        for prefix in prefixes {
            assert!(out.lines().any(|line| line.starts_with(prefix)), "no line starts with {prefix:?}:\n{out}");
        }
    }
}

/// The three tickets' titles start at one column, except after a status wider than its column.
fn assert_titles(out: &str) {
    let line = |title: &str| out.lines().find(|line| line.ends_with(title)).unwrap_or_else(|| panic!("{title} is missing:\n{out}"));
    let column = |title: &str| line(title).find(title);
    assert_eq!(column("First"), column("Second"), "{out}");
    assert!(line("Third").ends_with(" WaitingForReview Third"), "{out}");
}

fn add_release_tickets(fixtures: &TestFixtures) -> [String; 3] {
    [("First", "Todo"), ("Second", "InProgress"), ("Third", "WaitingForReview")].map(|(title, status)| add(fixtures, title, status, &[]))
}

#[test]
fn release_backlog_lines_up_the_titles() {
    let fixtures = workspace();
    add_release_tickets(&fixtures);
    assert_titles(&stdout(&fixtures, &["release", "backlog"]));
}

#[test]
fn release_show_lines_up_the_titles() {
    let fixtures = workspace();
    let [first, second, third] = add_release_tickets(&fixtures);
    stdout(&fixtures, &["release", "create", "1.0.0"]);
    stdout(&fixtures, &["release", "add", "1.0.0", &first, &second, &third]);
    assert_titles(&stdout(&fixtures, &["release", "show", "1.0.0"]));
}

#[test]
fn sprint_backlog_headers_stand_above_their_values() {
    let fixtures = workspace();
    add(&fixtures, "First", "Todo", &["--due", "2030-12-31"]);
    add(&fixtures, "A title that fills all of its column", "InProgress", &["--assignee", "somebody"]);
    write_sprints(&fixtures, [1, 12]);
    assert_table(&stdout(&fixtures, &["sprint", "backlog"]), &["ID", "Title", "Status", "Assignee", "Priority", "Due"], &[]);
}

#[test]
fn sprint_calendar_headers_stand_above_their_values() {
    assert_sprint_table(&["sprint", "calendar", "--include-complete"], &["Label", "Status", "Window", "Relative"], &["ID"]);
}

#[test]
fn sprint_velocity_headers_stand_above_their_values() {
    assert_sprint_table(&["sprint", "velocity"], &["Label", "Closed", "Relative"], &["ID", "Committed", "Completed", "% Done", "Capacity"]);
}

#[test]
fn status_type_and_priority_honor_a_width_and_print_plain_without_one() {
    let (status, kind, priority) = (TaskStatus::new("Todo"), TaskType::new("Bug"), Priority::new("High"));
    assert_eq!(format!("{status}|{kind}|{priority}"), "Todo|Bug|High");
    assert_eq!(format!("{status:<6}|{kind:<6}|{priority:>6}|{status:<2}"), "Todo  |Bug   |  High|Todo");
}
