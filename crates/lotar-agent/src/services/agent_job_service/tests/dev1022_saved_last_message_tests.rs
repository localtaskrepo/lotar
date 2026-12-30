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
    let last_message = |events: Vec<JobLogEntry>| saved_job_dto(&SavedJob { header: header.clone(), events, status: None, texts_at: None }, true).last_message;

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

/// DEV-1362: the snapshot's last message and its time come from one event, the
/// one the live stream shows: a tool's completion or a thought later on
/// changes neither.
#[test]
fn a_completed_tool_or_thought_keeps_the_last_message_and_its_time() {
    use crate::services::agent_log_service::{JobLogEntry, JobLogHeader, SavedJob};
    let event = |kind: &str, at: &str, message: &str, tool: Option<&str>| -> JobLogEntry {
        let mut value = serde_json::json!({"kind": kind, "at": at, "message": message});
        if let Some(status) = tool {
            value["tool"] = serde_json::json!({"id": "t1", "title": "Read", "status": status});
        }
        serde_json::from_value(value).expect("event")
    };
    let header: JobLogHeader =
        serde_json::from_value(serde_json::json!({"job_id": "job-1", "ticket_id": "DEV-1", "runner": "claude", "created_at": "2026-12-03T10:00:00Z"}))
            .expect("header");
    let events = vec![
        event("agent_job_started", "2026-12-03T10:00:00Z", "", None),
        event("agent_job_tool", "2026-12-03T10:01:00Z", "Read src/lib.rs", Some("running")),
        event("agent_job_tool", "2026-12-03T10:12:00Z", "Read src/lib.rs (done)", Some("completed")),
        event("agent_job_thought", "2026-12-03T10:13:00Z", "Thinking", None),
        event("agent_job_stalled", "2026-12-03T10:14:00Z", "no output", None),
    ];
    let saved = SavedJob { header, events, status: None, texts_at: None };
    let job = saved_job_dto(&saved, true);
    assert_eq!(job.last_message.as_deref(), Some("Read src/lib.rs"));
    assert_eq!(job.last_message_at.as_deref(), Some("2026-12-03T10:01:00Z"));
    // The job list's shortened log keeps that event.
    let listed = saved_job_dto(&saved.clone().for_list(), true);
    assert_eq!((listed.last_message, listed.last_message_at), (job.last_message, job.last_message_at));
}
