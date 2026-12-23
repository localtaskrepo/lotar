//! DEV-3: `recent:` takes any days or weeks, measured from `modified`, and
//! `-recent:<N>d` lists tasks not changed for that long (also `stats stale`).
//! DEV-13: `lotar list --sum <field>` adds totals over every matching task.
use jiff::Timestamp;
use lotar::utils::time;
use lotar::utils::time::Rfc3339;
use serde_json::Value;

use crate::common;
struct Workspace {
    _tmp: tempfile::TempDir,
    tasks_dir: std::path::PathBuf,
}

fn workspace() -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("RS")).unwrap();
    std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: RS\ncustom_fields: [estimate]\n").unwrap();
    // (number, days since modified, extra YAML)
    for (num, age, extra) in [
        (1, 2, "effort: 4h\ncustom_fields:\n  estimate: '2.5'\n"),
        (2, 10, "effort: 1d\ncustom_fields:\n  estimate: '3'\n"),
        (3, 40, "effort: 3pt\ncustom_fields:\n  estimate: lots\n"),
        (4, 60, "status: Done\n"),
    ] {
        let modified = (Timestamp::now() - time::days(age)).to_rfc3339();
        let status = if extra.contains("status:") { "" } else { "status: Todo\n" };
        std::fs::write(
            tasks_dir.join("RS").join(format!("{num}.yml")),
            format!("title: Task {num}\n{status}priority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: {modified}\n{extra}"),
        )
        .unwrap();
    }
    Workspace { _tmp: tmp, tasks_dir }
}

fn cli(ws: &Workspace, args: &[&str]) -> Result<Value, String> {
    let mut cmd = common::cargo_bin_silent();
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks_dir);
    cmd.current_dir(ws.tasks_dir.parent().unwrap());
    cmd.args(["--format", "json"]).args(args);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
}

fn ids(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn recent_takes_any_window_and_its_negation_lists_older_tasks() {
    let ws = workspace();
    let list = |args: &[&str]| {
        let mut all = vec!["list"];
        all.extend_from_slice(args);
        ids(&cli(&ws, &all).unwrap()["tasks"])
    };
    assert_eq!(list(&["recent:7d"]), ["RS-1"]);
    assert_eq!(list(&["recent:2w"]), ["RS-1", "RS-2"]);
    assert_eq!(list(&["--recent", "30d"]), ["RS-1", "RS-2"]);
    // Not changed for 30 days; with -status:done, open work only.
    assert_eq!(list(&["-recent:30d"]), ["RS-3", "RS-4"]);
    assert_eq!(list(&["-recent:30d", "-status:done"]), ["RS-3"]);
    for bad in ["recent:0d", "recent:7", "recent:7h"] {
        let err = cli(&ws, &["list", bad]).unwrap_err();
        assert!(err.contains("Invalid recent"), "{bad}: {err}");
    }

    // stats stale uses the same rule, from `modified` (no git needed).
    let stale = cli(&ws, &["stats", "stale", "--threshold", "30d", "--global"]).unwrap();
    assert_eq!(ids(&stale["items"]), ["RS-4", "RS-3"]);
    let stale_open = cli(&ws, &["stats", "stale", "--threshold", "30d", "--global", "--filter", "-status:done"]).unwrap();
    assert_eq!(ids(&stale_open["items"]), ["RS-3"]);
}

#[test]
fn sum_totals_every_matching_task() {
    let ws = workspace();
    // One task per page, but the sum covers all four matching tasks.
    let out = cli(&ws, &["list", "--page-size", "1", "--sum", "effort", "--sum", "estimate"]).unwrap();
    assert_eq!(out["tasks"].as_array().unwrap().len(), 1);
    let sums = out["sums"].as_array().unwrap();
    assert_eq!(sums[0]["field"], "effort");
    assert_eq!(sums[0]["hours"], 12.0);
    assert_eq!(sums[0]["points"], 3.0);
    assert_eq!(sums[0]["counted"], 3);
    assert_eq!(sums[0]["missing"], 1);
    assert_eq!(sums[1]["field"], "field:estimate");
    assert_eq!(sums[1]["total"], 5.5);
    assert_eq!(sums[1]["counted"], 2);
    assert_eq!(sums[1]["invalid"], 1);
    assert_eq!(sums[1]["missing"], 1);

    // Sums follow the filter.
    let open = cli(&ws, &["list", "-status:done", "recent:2w", "--sum", "effort"]).unwrap();
    assert_eq!(open["sums"][0]["hours"], 12.0);
    assert_eq!(open["sums"][0]["counted"], 2);

    // Text output prints one line per sum.
    let mut cmd = common::cargo_bin_silent();
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks_dir);
    cmd.current_dir(ws.tasks_dir.parent().unwrap());
    let text = cmd.args(["list", "--sum", "effort"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("Sum of effort: 12h + 3pt over 3 task(s) (1 without a value)"), "{stdout}");

    // Fields that are not numbers cannot be summed.
    let err = cli(&ws, &["list", "--sum", "title"]).unwrap_err();
    assert!(err.contains("Cannot sum 'title'"), "{err}");
}

/// DEV-1658: a name that is no field used to print a total of 0.
#[test]
fn sum_refuses_a_name_that_is_no_field() {
    let ws = workspace();
    let list = |args: &[&str]| cli(&ws, &[&["list"], args].concat());
    // The default `*` wildcard does not count as a declaration.
    for config in ["default:\n  project: RS\ncustom_fields: [estimate]\n", "default:\n  project: RS\n"] {
        std::fs::write(ws.tasks_dir.join("config.yml"), config).unwrap();
        let err = list(&["--sum", "efort"]).unwrap_err();
        assert!(err.contains("Invalid --sum 'efort': not a builtin key or declared custom field (use field:efort for any custom field)"), "{err}");
        // Also after a valid one, and when nothing matches.
        assert!(list(&["--sum", "effort", "--sum", "efort"]).is_err());
        assert!(list(&["nothing-has-this-word", "--sum", "efort"]).is_err());
        for empty in ["", "field:"] {
            let err = list(&["--sum", empty]).unwrap_err();
            assert!(err.contains("(use field:<name> for any custom field)"), "{err}");
        }
        assert_eq!(list(&["--sum", "field:estimate"]).unwrap()["sums"][0]["total"], 5.5);
        assert_eq!(list(&["--sum", "field:efort"]).unwrap()["sums"][0]["missing"], 4);
        assert_eq!(list(&["--sum", " Effort "]).unwrap()["sums"][0]["hours"], 12.0);
    }
    let mut cmd = common::cargo_bin_silent();
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks_dir).current_dir(ws.tasks_dir.parent().unwrap());
    let out = cmd.args(["list", "--sum", "efort"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("Sum of"), "{out:?}");
}

/// DEV-1658: `points` is declared by project `OT` alone.
#[test]
fn sum_takes_a_field_any_listed_project_declares() {
    let ws = workspace();
    std::fs::create_dir_all(ws.tasks_dir.join("OT")).unwrap();
    std::fs::write(ws.tasks_dir.join("OT/config.yml"), "custom_fields: [points]\n").unwrap();
    std::fs::write(ws.tasks_dir.join("OT/1.yml"), "title: O\nstatus: Todo\npriority: Medium\ntype: Feature\ncustom_fields:\n  points: '7'\n").unwrap();
    for args in [["list", "--sum", "points"].as_slice(), &["list", "--sum", "Points", "--project", "OT"], &["list", "project:OT", "--sum", "points"]] {
        let out = cli(&ws, args).unwrap();
        assert_eq!(out["sums"][0]["total"], 7.0, "{args:?}: {out}");
    }
    for args in [["list", "--sum", "points", "--project", "RS"].as_slice(), &["list", "project:RS", "--sum", "points"]] {
        let err = cli(&ws, args).unwrap_err();
        assert!(err.contains("Invalid --sum 'points'"), "{args:?}: {err}");
    }

    // `--all-repos`: declared by a project of another repo.
    let here = tempfile::tempdir().unwrap();
    let tasks = here.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("HE")).unwrap();
    std::fs::write(tasks.join("config.yml"), format!("default:\n  project: HE\nrepos:\n  other: {}\n", ws.tasks_dir.parent().unwrap().display())).unwrap();
    let here = Workspace { _tmp: here, tasks_dir: tasks };
    let out = cli(&here, &["list", "--all-repos", "--sum", "points"]).unwrap();
    assert_eq!(out["sums"][0]["total"], 7.0, "{out}");
    let err = cli(&here, &["list", "--all-repos", "--sum", "efort"]).unwrap_err();
    assert!(err.contains("Invalid --sum 'efort'"), "{err}");
}
