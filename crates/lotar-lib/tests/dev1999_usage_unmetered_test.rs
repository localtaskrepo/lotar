//! DEV-1999: the text table of `lotar agent usage` shows `-`, not 0, where no job reported tokens, and says how many
//! jobs did when only some reported them.

use crate::common::cli::{Run, silent_in};
use serde_json::{Value, json};
use tempfile::TempDir;

/// A job that ended on `day` with the token and turn fields in `usage`.
fn job(number: u32, day: &str, usage: Value) -> Value {
    let mut record = json!({
        "job_id": format!("job-{number}"), "ticket_id": format!("AAA-{number}"), "project": "AAA", "round_kind": "fix",
        "runner": "t3", "outcome": "completed", "started_at": format!("{day}T10:00:00Z"), "finished_at": format!("{day}T11:00:00Z"),
    });
    record.as_object_mut().unwrap().extend(usage.as_object().unwrap().clone());
    record
}

fn workspace(jobs: &[Value]) -> TempDir {
    let temp = tempfile::tempdir().unwrap();
    let logs = temp.path().join(".tasks/@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(temp.path().join(".tasks/config.yml"), "default:\n  project: AAA\n").unwrap();
    let lines: String = jobs.iter().map(|job| format!("{job}\n")).collect();
    std::fs::write(logs.join("usage-history.jsonl"), lines).unwrap();
    temp
}

/// The printed lines, with the column padding reduced to one space.
fn table(temp: &TempDir) -> Vec<String> {
    let text = silent_in(temp.path()).stdout_ok(&["agent", "usage", "--by", "day"]);
    text.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect()
}

fn metered(number: u32, day: &str) -> Value {
    job(number, day, json!({"turns": 1, "input_tokens": 100, "cached_input_tokens": 80, "output_tokens": 7}))
}

fn unmetered(number: u32, day: &str) -> Value {
    job(number, day, json!({"turns": 2}))
}

#[test]
fn unreported_tokens_print_a_dash_and_the_coverage() {
    let temp = workspace(&[
        metered(1, "2026-12-01"),
        unmetered(2, "2026-12-01"),
        unmetered(3, "2026-12-02"),
        job(4, "2026-12-03", json!({"turns": 1, "input_tokens": 0, "cached_input_tokens": 0, "output_tokens": 0})),
        // No agent ran: not one of the agent jobs.
        job(5, "2026-12-04", json!({})),
    ]);
    assert_eq!(
        table(&temp),
        [
            "DAY JOBS FAILED TOKENS IN CACHED OUT LIST PRICE REPORTED",
            "2026-12-01 2 0 100 80 7 - -",
            "2026-12-02 1 0 - - - - -",
            "2026-12-03 1 0 0 0 0 - -",
            "2026-12-04 1 0 - - - - -",
            "TOTAL 5 0 100 80 7 - -",
            "Tokens: reported by 2 of 4 agent jobs.",
        ]
    );

    let report = silent_in(temp.path()).json_ok(&["--format", "json", "agent", "usage", "--by", "day"]);
    let unreported = &report["rows"][1];
    assert_eq!((&unreported["input_tokens"], &unreported["cached_input_tokens"], &unreported["output_tokens"]), (&json!(0), &json!(0), &json!(0)));
    assert_eq!((&report["totals"]["metered_jobs"], &report["totals"]["agent_jobs"]), (&json!(2), &json!(4)));
}

#[test]
fn full_or_no_coverage_prints_only_the_table() {
    let all = table(&workspace(&[metered(1, "2026-12-01"), job(2, "2026-12-01", json!({}))]));
    assert_eq!(all[1..], ["2026-12-01 2 0 100 80 7 - -", "TOTAL 2 0 100 80 7 - -"]);

    let none = table(&workspace(&[unmetered(1, "2026-12-01")]));
    assert_eq!(none[1..], ["2026-12-01 1 0 - - - - -", "TOTAL 1 0 - - - - -"]);
}
