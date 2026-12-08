use super::saved_job_dto;
/// DEV-1022: a takeover or stall note after progress leaves the snapshot's last message on that progress.
#[test]
fn takeover_and_stall_notes_keep_the_progress_line_as_last_message() {
    use crate::services::agent_log_service::{JobLogEntry, JobLogHeader, SavedJob};
    let event = |kind: &str, message: &str| -> JobLogEntry {
        serde_json::from_value(serde_json::json!({"kind": kind, "at": "2026-12-03T10:00:00Z", "message": message})).expect("event")
    };
    let header: JobLogHeader =
        serde_json::from_value(serde_json::json!({"job_id": "job-1", "ticket_id": "DEV-1", "runner": "claude", "created_at": "2026-12-03T10:00:00Z"}))
            .expect("header");
    let last_message = |events: Vec<JobLogEntry>| saved_job_dto(&SavedJob { header: header.clone(), events, status: None }, true).last_message;

    let progress = vec![event("agent_job_started", ""), event("agent_job_progress", "Running the tests")];
    for notes in [vec!["agent_job_orphaned"], vec!["agent_job_stalled"], vec!["agent_job_orphaned", "agent_job_stalled"]] {
        let mut events = progress.clone();
        events.extend(notes.iter().map(|kind| event(kind, "a note")));
        assert_eq!(last_message(events).as_deref(), Some("Running the tests"), "{notes:?}");
    }
    let mut events = progress;
    events.push(event("agent_job_orphaned", "a note"));
    events.push(event("agent_job_progress", "Fixing the parser"));
    assert_eq!(last_message(events).as_deref(), Some("Fixing the parser"), "progress after a takeover is the last message");
}
