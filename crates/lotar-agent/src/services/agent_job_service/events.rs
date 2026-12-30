//! Job events: recording, logging and emitting them.

use super::*;

pub(super) fn should_stop_job(job_id: &str) -> bool {
    if let Ok(registry) = JOB_REGISTRY.lock()
        && let Some(state) = registry.jobs.get(job_id)
    {
        return state.record.status == AgentJobStatus::Cancelled;
    }
    false
}

pub(super) fn push_event(state: &mut AgentJobState, kind: &str, message: Option<String>) -> AgentJobEvent {
    push_entry(state, AgentJobEvent { kind: kind.to_string(), message, ..AgentJobEvent::default() })
}

/// [`push_event`] with an entry's tool call (DEV-766) or plan (DEV-774); its sequence and time are set here.
pub(super) fn push_entry(state: &mut AgentJobState, event: AgentJobEvent) -> AgentJobEvent {
    let at = time::now_rfc3339();
    state.next_sequence = state.next_sequence.saturating_add(1);
    let event = AgentJobEvent { sequence: state.next_sequence, at: at.clone(), ..event };
    if event.message.is_some() && crate::services::agent_log_service::shows_as_last_message(&event.kind, event.tool.as_ref()) {
        state.record.last_message_at = Some(at.clone());
    }
    state.events.push(event.clone());
    if state.events.len() > EVENT_LOG_LIMIT {
        let start = state.events.len().saturating_sub(EVENT_LOG_LIMIT);
        state.events = state.events[start..].to_vec();
    }

    // Also append to persistent log file (if logging is enabled), once the
    // caller has released the registry: see `flush_event_log`.
    if let Ok(mut queue) = EVENT_LOG_QUEUE.lock() {
        queue.push_back(QueuedLogEvent {
            workspace_root: state.record.workspace_root.clone(),
            logs_dir: state.record.agent_logs_dir.clone(),
            job_id: state.record.id.clone(),
            entry: crate::services::agent_log_service::JobLogEntry {
                kind: event.kind.clone(),
                at: event.at.clone(),
                message: event.message.clone(),
                sequence: Some(event.sequence),
                tool: event.tool.clone().map(Box::new),
                plan: event.plan.clone(),
                transcript: event.transcript.clone().map(Box::new),
                question: state.record.question.clone().filter(|_| state.record.status == AgentJobStatus::Running).map(Box::new),
            },
        });
    }
    event
}

/// Write the event log lines `push_event` queued. Call it after releasing
/// `JOB_REGISTRY`; the lines are written by the time it returns.
pub(super) fn flush_event_log() {
    let Ok(_writer) = EVENT_LOG_WRITER.lock() else {
        return;
    };
    loop {
        let Some(entry) = EVENT_LOG_QUEUE.lock().ok().and_then(|mut queue| queue.pop_front()) else {
            return;
        };
        let _ = AgentLogService::append_event(&entry.workspace_root, entry.logs_dir.as_deref(), &entry.job_id, entry.entry);
    }
}

pub(super) fn emit_job_event(event: &AgentJobEvent, record: &AgentJobRecord) {
    crate::api_events::emit(&crate::api_events::ApiEvent { kind: event.kind.clone(), data: job_event_payload(&record.to_dto(), event) });
}

/// What an `agent_job_*` event carries: the job as it is now and the event.
pub(super) fn job_event_payload(job: &AgentJob, event: &AgentJobEvent) -> serde_json::Value {
    json!({
        "id": job.id,
        "ticket_id": job.ticket_id,
        "project": job.project,
        "runner": job.runner,
        "agent": job.agent,
        "status": job.status,
        "created_at": job.created_at,
        "started_at": job.started_at,
        "finished_at": job.finished_at,
        "exit_code": job.exit_code,
        "sequence": event.sequence,
        "at": event.at,
        "message": event.message,
        "tool": event.tool,
        "plan": event.plan,
        "transcript": event.transcript,
        "worktree_path": job.worktree_path,
        "worktree_branch": job.worktree_branch,
        "model": job.model,
        "effort": job.effort,
        "usage": job.usage,
        "question": job.question,
    })
}

/// Finished jobs stay in memory for a day (status, events for the UI) and
/// at most `MAX_FINISHED_JOBS` of them, so a long-running server doesn't
/// grow without bound (DEV-279). Their logs stay on disk.
pub(super) const MAX_FINISHED_JOBS: usize = 500;

pub fn prune_finished_jobs(registry: &mut JobRegistry) {
    let cutoff = Timestamp::now() - SignedDuration::from_hours(24);
    let finished_at = |state: &AgentJobState| state.record.finished_at.as_deref().and_then(|at| time::parse_rfc3339(at).ok());
    let mut finished: Vec<(Timestamp, String)> = registry
        .jobs
        .iter()
        .filter(|(_, state)| {
            matches!(state.record.status, AgentJobStatus::Completed | AgentJobStatus::Failed | AgentJobStatus::Cancelled | AgentJobStatus::Paused)
                && state.runtime.is_none()
        })
        .filter_map(|(id, state)| finished_at(state).map(|at| (at, id.clone())))
        .collect();
    finished.sort();
    let over = finished.len().saturating_sub(MAX_FINISHED_JOBS);
    for (index, (at, id)) in finished.into_iter().enumerate() {
        if index < over || at < cutoff {
            registry.jobs.remove(&id);
            super::load_pause::forget_paused_time(&id);
        }
    }
}

/// Record an event and stream it to the UI (SSE), as a reload of the job's
/// log would show it.
pub fn record_and_emit(state: &mut AgentJobState, kind: &str, message: Option<String>) -> AgentJobEvent {
    let event = push_event(state, kind, message);
    emit_job_event(&event, &state.record);
    event
}

/// Record a tool call's entry and stream it (DEV-766).
pub(super) fn record_tool(state: &mut AgentJobState, tool: crate::api_types::AgentJobTool) -> AgentJobEvent {
    let message = Some(tools::tool_line(&tool));
    let event = push_entry(state, AgentJobEvent { kind: "agent_job_tool".to_string(), message, tool: Some(tool), ..AgentJobEvent::default() });
    emit_job_event(&event, &state.record);
    event
}

/// The reference to a turn the job sent to its harnessmux session (DEV-909).
pub(super) fn transcript_ref(
    session: &str,
    agent: &str,
    agent_session: Option<&str>,
    turn: u64,
    link: Option<&str>,
) -> crate::api_types::AgentJobTranscriptRef {
    crate::api_types::AgentJobTranscriptRef {
        source: "harnessmux".to_string(),
        session: session.to_string(),
        agent: agent.to_string(),
        agent_session: agent_session.map(str::to_string),
        turn,
        format: transcript::REFERENCE_FORMAT,
        link: link.map(str::to_string),
    }
}

/// Record where a turn's conversation is (DEV-909): an `agent_job_transcript` entry in the job's log.
pub(super) fn record_transcript(job_id: &str, transcript: &crate::api_types::AgentJobTranscriptRef) {
    update_job(job_id, |state| {
        let message = Some(format!("Turn {} of the harnessmux session {}.", transcript.turn, transcript.session));
        let event = push_entry(
            state,
            AgentJobEvent { kind: "agent_job_transcript".to_string(), message, transcript: Some(transcript.clone()), ..AgentJobEvent::default() },
        );
        emit_job_event(&event, &state.record);
    });
}

/// Record the agent's plan and stream it (DEV-774).
pub(super) fn record_plan(state: &mut AgentJobState, plan: Vec<crate::api_types::AgentJobPlanEntry>) -> AgentJobEvent {
    let message = Some(tools::plan_text(&plan));
    let event = push_entry(state, AgentJobEvent { kind: "agent_job_plan".to_string(), message, plan: Some(plan), ..AgentJobEvent::default() });
    emit_job_event(&event, &state.record);
    event
}
