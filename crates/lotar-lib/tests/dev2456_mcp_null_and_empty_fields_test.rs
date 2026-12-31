//! DEV-2456: what `null` and an empty string do in the MCP tools `sprint_update` and `release_update`, as their
//! descriptions say: `null` clears only a sprint's capacity and actual dates, an empty string clears text and dates.

use crate::common::env_mutex::EnvVarGuard;
use crate::common::mcp::{tool_call, tool_result};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

const SPRINT: &str = "plan:\n  label: First\n  goal: Ship\n  length: 2w\n  starts_at: 2026-01-05\n  overdue_after: 12h\n  notes: Plan\n  capacity:\n    points: 10\n    hours: 20\nactual:\n  started_at: 2026-01-05T09:00:00Z\n  closed_at: 2026-01-16T09:00:00Z\n";
const RELEASE: &str = "version: 1.0.0\nlabel: Spring\nnotes: Notes\nplanned_date: 2026-01-20\nreleased_at: 2026-01-21T09:00:00Z\n";

struct Workspace {
    _tmp: TempDir,
    tasks: PathBuf,
    _env: EnvVarGuard,
}

fn workspace() -> Workspace {
    let tmp = TempDir::new().unwrap();
    let tasks = tmp.path().join(".tasks");
    fs::create_dir_all(tasks.join("@sprints")).unwrap();
    fs::create_dir_all(tasks.join("@releases")).unwrap();
    fs::write(tasks.join("config.yml"), "default:\n  project: NU\n").unwrap();
    fs::write(tasks.join("@sprints/1.yml"), SPRINT).unwrap();
    fs::write(tasks.join("@releases/1.yml"), RELEASE).unwrap();
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
    Workspace { _tmp: tmp, tasks, _env: env }
}

impl Workspace {
    fn text(&self, file: &str) -> String {
        fs::read_to_string(self.tasks.join(file)).unwrap()
    }

    fn yaml(&self, file: &str) -> Value {
        serde_yaml_ng::from_str(&self.text(file)).unwrap()
    }
}

#[test]
fn sprint_update_null_clears_capacity_and_actual_dates_only() {
    let ws = workspace();
    for field in ["label", "goal", "plan_length", "starts_at", "ends_at", "overdue_after", "notes"] {
        let answer = tool_result(1, "sprint_update", &json!({"sprint": 1, field: null}));
        assert_eq!(answer["status"], "ok", "{field}: {answer}");
        assert_eq!(ws.text("@sprints/1.yml"), SPRINT, "{field}: null keeps the file");
    }

    let nulls = json!({"sprint": 1, "capacity_points": null, "capacity_hours": null, "actual_started_at": null, "actual_closed_at": null});
    tool_result(1, "sprint_update", &nulls);
    let saved = ws.yaml("@sprints/1.yml");
    assert!(saved["plan"]["capacity"].is_null() && saved["actual"].is_null(), "{saved}");
    assert_eq!(saved["plan"]["goal"], "Ship");
}

#[test]
fn sprint_update_empty_string_clears_text_and_dates() {
    let ws = workspace();
    // A sprint keeps a length or an end, not both: set the end once the length is gone.
    for (field, path) in [
        ("label", "/plan/label"),
        ("goal", "/plan/goal"),
        ("plan_length", "/plan/length"),
        ("ends_at", "/plan/ends_at"),
        ("starts_at", "/plan/starts_at"),
        ("overdue_after", "/plan/overdue_after"),
        ("notes", "/plan/notes"),
        ("actual_closed_at", "/actual/closed_at"),
        ("actual_started_at", "/actual/started_at"),
    ] {
        if field == "ends_at" {
            tool_result(1, "sprint_update", &json!({"sprint": 1, "ends_at": "2026-01-16"}));
        }
        assert!(ws.yaml("@sprints/1.yml").pointer(path).is_some(), "{field} is set before");
        tool_result(1, "sprint_update", &json!({"sprint": 1, field: ""}));
        assert_eq!(ws.yaml("@sprints/1.yml").pointer(path), None, "{field}: an empty string clears it");
    }
    assert_eq!(ws.yaml("@sprints/1.yml")["plan"]["capacity"], json!({"points": 10, "hours": 20}));
}

#[test]
fn release_update_null_keeps_a_field_and_an_empty_string_clears_it() {
    let ws = workspace();
    let nulls = json!({"release": "1", "version": null, "label": null, "notes": null, "planned_date": null, "released_at": null});
    let answer = tool_call(1, "release_update", &nulls);
    assert!(answer.to_string().contains("Nothing to update"), "{answer}");
    assert_eq!(ws.text("@releases/1.yml"), RELEASE);

    tool_result(1, "release_update", &json!({"release": "1", "label": null, "notes": "New"}));
    let saved = ws.yaml("@releases/1.yml");
    assert_eq!((&saved["label"], &saved["notes"]), (&json!("Spring"), &json!("New")));

    for field in ["label", "notes", "planned_date", "released_at"] {
        assert!(!ws.yaml("@releases/1.yml")[field].is_null(), "{field} is set before");
        tool_result(1, "release_update", &json!({"release": "1", field: ""}));
        assert!(ws.yaml("@releases/1.yml")[field].is_null(), "{field}: an empty string clears it");
    }
    assert_eq!(ws.yaml("@releases/1.yml")["version"], "1.0.0");
}
