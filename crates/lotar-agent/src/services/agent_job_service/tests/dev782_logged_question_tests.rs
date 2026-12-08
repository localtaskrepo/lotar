use super::saved_job_dto;
/// DEV-782: a logged job another process runs reports the question its last event asks, without options;
/// a later event, an end or no live process clears it.
#[test]
fn a_logged_job_reports_the_question_its_last_event_asks() {
    use crate::services::agent_log_service::{JobLogEntry, JobLogHeader, JobStatusLine, SavedJob};
    let event = |kind: &str, message: &str| -> JobLogEntry {
        serde_json::from_value(serde_json::json!({"kind": kind, "at": "2026-11-22T10:00:00Z", "message": message})).expect("event")
    };
    let header: JobLogHeader =
        serde_json::from_value(serde_json::json!({"job_id": "job-1", "ticket_id": "DEV-1", "runner": "claude", "created_at": "2026-11-22T10:00:00Z"}))
            .expect("header");
    let asks = vec![event("agent_job_started", ""), event("agent_job_question", "Run ls? (Allow, Reject)")];
    let job = |events: Vec<JobLogEntry>, status: Option<JobStatusLine>, running: bool| {
        saved_job_dto(&SavedJob { header: header.clone(), events, status }, running).question
    };

    let question = job(asks.clone(), None, true).expect("the job asks");
    assert_eq!(question.title, "Run ls? (Allow, Reject)");
    assert!(question.options.is_empty() && question.request.is_empty(), "only the job's own process can answer: {question:?}");

    for later in ["agent_job_progress", "agent_job_message", "agent_job_tool"] {
        let mut events = asks.clone();
        events.push(event(later, "Run ls?: allow (owner)"));
        assert!(job(events, None, true).is_none(), "{later} after the question clears it");
    }
    let ended: JobStatusLine = serde_json::from_value(serde_json::json!({"status": "completed", "at": "2026-11-22T10:01:00Z"})).expect("status");
    assert!(job(asks.clone(), Some(ended), true).is_none(), "an end status clears it");
    assert!(job(asks, None, false).is_none(), "a job no live process holds asks nothing");
}
