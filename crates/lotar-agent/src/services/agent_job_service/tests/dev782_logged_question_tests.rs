use super::saved_job_dto;
/// DEV-782: a logged job another process runs reports the question its last event asks, without options when the line
/// has none (before DEV-2175);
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
        saved_job_dto(&SavedJob { header: header.clone(), events, status, texts_at: None }, running).question
    };

    let question = job(asks.clone(), None, true).expect("the job asks");
    assert_eq!(question.title, "Run ls? (Allow, Reject)");
    assert!(question.options.is_empty() && question.request.is_empty(), "the line names no options: {question:?}");

    for later in ["agent_job_progress", "agent_job_message", "agent_job_tool"] {
        let mut events = asks.clone();
        events.push(event(later, "Run ls?: allow (owner)"));
        assert!(job(events, None, true).is_none(), "{later} after the question clears it");
    }
    let ended: JobStatusLine = serde_json::from_value(serde_json::json!({"status": "completed", "at": "2026-11-22T10:01:00Z"})).expect("status");
    assert!(job(asks.clone(), Some(ended), true).is_none(), "an end status clears it");
    assert!(job(asks, None, false).is_none(), "a job no live process holds asks nothing");
}

/// DEV-2175: a line written while a question is open carries it, so other processes show its options and can answer,
/// also when another event follows the question; a line without one closes it.
#[test]
fn a_logged_question_keeps_its_request_and_options_while_it_is_open() {
    use crate::services::agent_log_service::{JobLogHeader, SavedJob};
    let header: JobLogHeader =
        serde_json::from_value(serde_json::json!({"job_id": "job-1", "ticket_id": "DEV-1", "runner": "claude", "created_at": "2026-11-22T10:00:00Z"}))
            .expect("header");
    let question = serde_json::json!({"request": "p1", "title": "Run ls?", "options": [{"id": "allow", "name": "Allow", "kind": "allow_once"}]});
    let mut events = Vec::new();
    for (kind, open) in [("agent_job_question", true), ("agent_job_input", true), ("agent_job_progress", false)] {
        let mut line = serde_json::json!({"kind": kind, "at": "2026-11-22T10:00:00Z", "message": "Run ls? (Allow)"});
        if open {
            line["question"] = question.clone();
        }
        events.push(serde_json::from_value(line).expect("event"));
        let saved = SavedJob { header: header.clone(), events: events.clone(), status: None, texts_at: None };
        let shown = saved_job_dto(&saved, true).question.map(|question| serde_json::to_value(question).expect("question"));
        assert_eq!(shown, open.then(|| question.clone()), "{kind}");
        assert!(saved_job_dto(&saved, false).question.is_none(), "a job no live process holds asks nothing");
    }
}
