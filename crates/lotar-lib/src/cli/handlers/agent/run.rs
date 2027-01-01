//! `agent run`, job status, logs, cancel and the job lists.

use super::*;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::elsewhere::ReadTarget;
use crate::errors::{LoTaRError, LoTaRResult};

impl AgentHandler {
    pub(super) fn run(args: AgentRunArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let ticket_id = resolve_number(args.ticket, project, resolver)?;
        let req = AgentJobCreateRequest {
            ticket_id,
            prompt: args.prompt,
            runner: args.runner,
            agent: args.agent,
            model: args.model,
            effort: args.effort,
            provider: args.provider,
            session: args.session,
            thread_name: None,
            quota_function: None,
        };
        let json = matches!(renderer.format, OutputFormat::Json);
        if !(args.wait || args.follow) {
            return Self::queue_run(req, resolver, renderer);
        }

        let job = AgentJobService::start_job(req, resolver)?;
        if !json {
            renderer.emit_success(format!("Job {} started", job.id));
            renderer.emit_info(format!("Ticket: {}", job.ticket_id));
            renderer.emit_info(format!("Runner: {}", job.runner));
            let settings: Vec<String> = [("model", &job.model), ("effort", &job.effort)]
                .into_iter()
                .filter_map(|(name, value)| value.as_ref().map(|value| format!("{name} {value}")))
                .collect();
            if !settings.is_empty() {
                renderer.emit_info(format!("Settings: {}", settings.join(", ")));
            }
        }

        let finished = wait_for_job_completion(&job.id, args.follow && !json, args.timeout_seconds, renderer)?;
        if json {
            renderer.emit_json(&serde_json::json!({ "job": finished }));
        }
        if finished.status.eq_ignore_ascii_case("completed") {
            Ok(())
        } else {
            Err(format!("Job '{}' ended with status {}", finished.id, finished.status).into())
        }
    }

    /// Without `--wait`, the job cannot run on a thread of this process: the
    /// command exits right away and takes the thread with it (DEV-257).
    /// Validate it here, then hand it to the detached queue worker, without
    /// a job id, as automation queues: why not through
    /// `AgentJobService::queue_job` is said there (DEV-1252).
    fn queue_run(req: AgentJobCreateRequest, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        AgentJobService::preflight(&req, &resolver.path)?;
        let ticket = crate::storage::TaskId::parse(req.ticket_id.trim()).map(|id| id.canonical()).unwrap_or_else(|_| req.ticket_id.trim().to_string());
        let who = req.agent.clone().or_else(|| req.runner.clone()).unwrap_or_default();
        let queued = AgentQueueService::enqueue(&resolver.path, req)?;

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({
                "queued": queued,
                "ticket": ticket,
                "agent": who,
            }));
            return Ok(());
        }
        if queued {
            renderer.emit_success(format!("Queued {ticket} for {who}; a background worker starts the job"));
        } else {
            renderer.emit_notice(format!("{ticket} is already queued for {who}"));
        }
        renderer.emit_info("Check progress with `lotar agent queue` and `lotar agent list-jobs`, or pass --wait to run it in this terminal.");
        Ok(())
    }

    pub(super) fn status(id: &str, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        // Try in-memory registry first
        if let Some(job) = AgentJobService::get_job(id) {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({ "job": job }));
                return Ok(());
            }
            renderer.emit_success(format!("Job {}: {}", job.id, job.status));
            if let Some(usage) = job.usage.as_ref() {
                renderer.emit_info(format!("Usage: {}", usage.describe()));
            }
            if let Some(msg) = job.last_message.as_ref() {
                renderer.emit_info(msg);
            }
            return Ok(());
        }

        // Running in another process (server, queue worker, MCP session).
        if let Some(active) = crate::services::agent_active_jobs::find(&resolver.path, id) {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({ "job": {
                    "id": active.job_id,
                    "ticket_id": active.ticket_id,
                    "runner": active.runner,
                    "agent": active.agent,
                    "status": "running",
                    "started_at": active.started_at,
                    "owner_pid": active.owner_pid,
                }}));
            } else {
                renderer.emit_success(format!("Job {}: running (in process {})", active.job_id, active.owner_pid));
                renderer.emit_info(format!("Ticket: {}", active.ticket_id));
            }
            return Ok(());
        }

        // Queued in another process's own queue (`lotar agent run --wait` with
        // no slot free): no log yet, but changes may wait for it (DEV-1299).
        if let Some(queued) = crate::services::agent_active_jobs::queued_elsewhere(&resolver.path).into_iter().find(|job| job.job_id == id) {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({ "job": {
                    "id": queued.job_id,
                    "ticket_id": queued.ticket_id,
                    "status": "queued",
                    "owner_pid": queued.owner_pid,
                }}));
            } else {
                renderer.emit_success(format!("Job {}: queued (in process {})", queued.job_id, queued.owner_pid));
                renderer.emit_info(format!("Ticket: {}", queued.ticket_id));
                renderer.emit_info(format!(
                    "It waits in that process's queue; `lotar agent cancel {}` drops it and applies the status or assignee held for it",
                    queued.job_id
                ));
            }
            return Ok(());
        }

        let workspace_root = resolver.path.parent().unwrap_or(&resolver.path);
        let dirs = agent_job_service::job_log_dirs(&resolver.path);
        if dirs.is_empty() {
            return Err(format!("Job '{id}' not found (agent logging is off)").into());
        }
        let (logs_dir, header) = dirs
            .into_iter()
            .find_map(|dir| AgentLogService::load_header(workspace_root, &dir, id).ok().flatten().map(|header| (dir, header)))
            .ok_or_else(|| format!("Job '{id}' not found"))?;

        let status = AgentLogService::load_status(workspace_root, &logs_dir, id)?;

        if matches!(renderer.format, OutputFormat::Json) {
            let job = serde_json::json!({
                "id": header.job_id,
                "ticket_id": header.ticket_id,
                "runner": header.runner,
                "created_at": header.created_at,
                "queued_at": header.queued_at,
                "status": status.as_ref().map(|s| s.status.as_str()).unwrap_or("unknown"),
                "exit_code": status.as_ref().and_then(|s| s.exit_code),
                "summary": status.as_ref().and_then(|s| s.summary.clone()),
                "worktree_path": header.worktree_path,
                "worktree_branch": header.worktree_branch,
                "model": header.model,
                "effort": header.effort,
                "usage": status.as_ref().and_then(|s| s.usage.as_ref()),
                "round_kind": status.as_ref().and_then(|s| s.round_kind.as_deref()),
            });
            renderer.emit_json(&serde_json::json!({ "job": job }));
            return Ok(());
        }

        let status_str = status.as_ref().map(|s| s.status.as_str()).unwrap_or("unknown");
        renderer.emit_success(format!("Job {}: {}", header.job_id, status_str));
        renderer.emit_info(format!("Ticket: {}", header.ticket_id));
        renderer.emit_info(format!("Runner: {}", header.runner));
        if let Some(model) = header.model.as_ref() {
            renderer.emit_info(format!("Model: {model}"));
        }
        if let Some(effort) = header.effort.as_ref() {
            renderer.emit_info(format!("Effort: {effort}"));
        }
        if let Some(usage) = status.as_ref().and_then(|s| s.usage.as_ref()) {
            renderer.emit_info(format!("Usage: {}", usage.describe()));
        }
        if let Some(ref s) = status
            && let Some(ref summary) = s.summary
        {
            renderer.emit_info(format!("Summary: {}", summary));
        }
        Ok(())
    }

    pub(super) fn logs(id: &str, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        // Try in-memory registry first
        let events = AgentJobService::events_for(id);
        if !events.is_empty() {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({ "events": events }));
                return Ok(());
            }
            for entry in events {
                if let Some(msg) = entry.message.as_ref() {
                    renderer.emit_raw_stdout(format_args!("{} [{}] {}", entry.at, entry.kind, msg));
                } else {
                    renderer.emit_raw_stdout(format_args!("{} [{}]", entry.at, entry.kind));
                }
            }
            return Ok(());
        }

        // Fall back to the persisted log, in any project's log folder
        let workspace_root = agent_job_service::workspace_root_of(&resolver.path);
        let dirs = agent_job_service::job_log_dirs(&resolver.path);
        let mut log_events = Vec::new();
        for dir in &dirs {
            log_events = AgentLogService::load_events(&workspace_root, dir, id)?;
            if !log_events.is_empty() {
                break;
            }
        }
        if log_events.is_empty() && !AgentJobService::knows_job_in(&resolver.path, id) {
            // Without logs, lotar can't tell a job that ended from one that never was.
            let off = if dirs.is_empty() { " (agent logging is off)" } else { "" };
            return Err(format!("Job '{id}' not found{off}").into());
        }

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "events": log_events }));
            return Ok(());
        }

        if log_events.is_empty() {
            renderer.emit_notice(if dirs.is_empty() { "No job events recorded (agent logging is off)." } else { "No job events recorded." });
            return Ok(());
        }

        for entry in log_events {
            if let Some(msg) = entry.message.as_ref() {
                renderer.emit_raw_stdout(format_args!("{} [{}] {}", entry.at, entry.kind, msg));
            } else {
                renderer.emit_raw_stdout(format_args!("{} [{}]", entry.at, entry.kind));
            }
        }
        Ok(())
    }

    /// `agent logs --inputs`: the prompt and settings the job's run started with (DEV-767).
    pub(super) fn run_inputs(id: &str, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let inputs = AgentJobService::run_inputs_in(&resolver.path, id).ok_or_else(|| format!("Job '{id}' not found"))?;
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "inputs": inputs }));
            return Ok(());
        }
        let Some(inputs) = inputs else {
            renderer.emit_notice("Not recorded for this job.");
            return Ok(());
        };
        let mut out = format!("Recorded {}\n\nSettings:\n", inputs.at);
        if let Ok(serde_json::Value::Object(settings)) = serde_json::to_value(&inputs.settings) {
            for (key, value) in settings {
                let value = match value {
                    serde_json::Value::String(text) => text,
                    serde_json::Value::Array(items) if items.iter().all(serde_json::Value::is_string) => {
                        items.iter().filter_map(serde_json::Value::as_str).collect::<Vec<_>>().join(", ")
                    }
                    other => other.to_string(),
                };
                let _ = writeln!(out, "  {key}: {value}");
            }
        }
        let origin = |origin: &crate::api_types::AgentJobInstructionsOrigin| match origin.path.as_deref() {
            Some(path) => format!("{} ({path})", origin.kind),
            None => origin.kind.clone(),
        };
        let source = &inputs.instructions_source;
        let _ = writeln!(out, "  instructions: {}", source.base.as_ref().map_or_else(|| "none".to_string(), origin));
        if let Some(profile) = source.profile.as_ref() {
            let _ = writeln!(out, "  profile instructions: {}", origin(profile));
        }
        let _ = writeln!(out, "  env (names only): {}", if inputs.env.is_empty() { "none".to_string() } else { inputs.env.join(", ") });
        let sections: Vec<String> = inputs.sections.iter().map(|section| format!("{} ({})", section.heading, section.length)).collect();
        let _ = write!(out, "\nPrompt ({} characters; {}):\n{}", inputs.prompt.chars().count(), sections.join(", "), inputs.prompt);
        renderer.emit_raw_stdout(format_args!("{}", out.trim_end()));
        Ok(())
    }

    pub(super) fn cancel(id: &str, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let cancelled = match cancel_through_instance(&resolver.path, id, &|note| renderer.log_info(note)) {
            // The instance may not know a job another process runs (DEV-279).
            None | Some(Ok(None)) => AgentJobService::cancel_job_in(&resolver.path, id),
            Some(answer) => answer,
        };
        let json = matches!(renderer.format, OutputFormat::Json);
        let mut job = match cancelled {
            Ok(Some(job)) => job,
            Ok(None) => return Err(LoTaRError::JobNotFound(id.to_string())),
            Err(LoTaRError::JobEnded { id, status }) => {
                if json {
                    // Only the process that ran it knows more of a job without a log.
                    let job = AgentJobService::job_with_events_in(&resolver.path, &id)
                        .map_or_else(|| serde_json::json!({ "id": id, "status": status }), |(job, _)| serde_json::json!(job));
                    renderer.emit_json(&serde_json::json!({ "job": job }));
                } else {
                    renderer.emit_notice(LoTaRError::JobEnded { id, status });
                }
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let still_running = job.status == "running";
        if still_running {
            job.status = "cancelling".to_string();
        }
        if json {
            renderer.emit_json(&serde_json::json!({ "job": job }));
        } else if still_running {
            renderer.emit_warning(format!("Asked the process running job {id} to cancel it; it has not stopped yet"));
        } else {
            renderer.emit_success(format!("Job {}: {}", job.id, job.status));
        }
        Ok(())
    }

    pub(super) fn list_running(args: &AgentListRunningArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let jobs = if args.all { list_running_jobs_everywhere() } else { list_still_running_jobs(&resolver.path) };
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "jobs": jobs }));
            return Ok(());
        }

        if jobs.is_empty() {
            renderer.emit_notice("No running agent jobs found.");
            return Ok(());
        }

        let tasks_header = if args.all { "\ttasks_dir" } else { "" };
        renderer.emit_raw_stdout(format_args!("pid\towner_pid\tjob_id\tticket\trunner\tstarted_at\tstate{tasks_header}"));
        for job in jobs {
            let tasks_dir = if args.all { format!("\t{}", job.tasks_dir.as_deref().unwrap_or("-")) } else { String::new() };
            renderer.emit_raw_stdout(format_args!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}{tasks_dir}",
                job.pid,
                job.owner_pid.map_or_else(|| "-".to_string(), |pid| if job.orphaned { format!("{pid} (exited)") } else { pid.to_string() }),
                job.job_id.as_deref().unwrap_or("-"),
                job.ticket_id.as_deref().unwrap_or("-"),
                job.runner.as_deref().unwrap_or("-"),
                job.started_at.as_deref().unwrap_or("-"),
                job_state(&job)
            ));
        }
        Ok(())
    }

    pub(super) fn list_jobs(args: &AgentListJobsArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        // A full ticket ID names its project itself: `--project` only completes a number (DEV-2535).
        let project = project.filter(|_| args.ticket.as_deref().is_none_or(|raw| crate::storage::identity::is_bare_number(raw.trim())));
        let project = project.map(|name| crate::utils::project::existing_project(name, &resolver.path)).transpose()?;
        // A ticket of another registered repo: everything below reads that repo's folder (DEV-1729).
        let target = args.ticket.as_deref().map(|raw| ReadTarget::find_unambiguous(raw.trim(), resolver)).transpose()?;
        let resolver = target.as_ref().map_or(resolver, |target| &target.resolver);
        let ticket = target.as_ref().map(|target| resolve_ticket(&target.id, project.as_deref(), resolver)).transpose()?;
        if let Some(target) = &target {
            target.announce(renderer);
        }
        // The ticket's current and earlier IDs (DEV-183).
        let ticket_ids = ticket.as_deref().map(|id| crate::services::agent_usage_history::ticket_and_earlier_ids(&resolver.path, id));
        // The project limits the list only without a ticket, whose jobs may be under an earlier ID in another project.
        let only_project = project.as_deref().filter(|_| ticket.is_none());
        // New jobs that wait for memory (DEV-623) or disk space (DEV-837) have no log yet.
        let memory_hold = crate::services::memory_gate::status(&resolver.path).hold;
        let hold_json = memory_hold.as_ref().map(crate::services::memory_gate::MemoryHold::to_json);
        let disk_hold = crate::services::disk_gate::status(&resolver.path);
        let disk_json = disk_hold.as_ref().map(crate::services::disk_gate::DiskHold::to_json);
        if !matches!(renderer.format, OutputFormat::Json) {
            if let Some(hold) = &memory_hold {
                renderer.emit_info(format_args!("Queue: new jobs wait for {}: {}", hold.gate.label(), hold.describe()));
            }
            if let Some(hold) = &disk_hold {
                renderer.emit_info(format_args!("Queue: new jobs wait for disk space: {}", hold.describe()));
            }
        }
        // A paused queue says so, each pause once (DEV-604, DEV-835).
        let pauses = AgentQueueService::pauses(&resolver.path);
        for pause in pauses.iter().filter(|_| !matches!(renderer.format, OutputFormat::Json)) {
            renderer.emit_warning(format!("The agent queue is {}.", pause.summary()));
        }
        let workspace_root = resolver.path.parent().unwrap_or(&resolver.path);
        let dirs = agent_job_service::job_log_dirs(&resolver.path);
        let mut job_ids = std::collections::BTreeMap::new();
        for dir in &dirs {
            // One project's unreadable folder leaves the other folders' jobs listed (DEV-1006).
            match AgentLogService::list_logs(workspace_root, dir) {
                Ok(ids) => ids.into_iter().for_each(|id| {
                    job_ids.entry(id).or_insert(dir);
                }),
                Err(e) => renderer.emit_warning(format!("Skipped job logs in {dir}: {e}")),
            }
        }

        if job_ids.is_empty() {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({ "jobs": [], "memory_hold": hold_json, "disk_hold": disk_json, "pauses": pauses }));
            } else if dirs.is_empty() {
                renderer.emit_notice("No job logs found (agent logging is off).");
            } else {
                renderer.emit_notice("No job logs found.");
            }
            return Ok(());
        }

        // Read after the log list and before the logs' ends: a record is written before its job's log and removed
        // after the log's end, so a job that starts or ends meanwhile isn't taken for one whose process is gone.
        let running: std::collections::HashSet<String> = crate::services::agent_active_jobs::list(&resolver.path).into_iter().map(|job| job.job_id).collect();
        let mut jobs = Vec::new();
        // Every job that matches, those over the limit too.
        let mut matching = 0;
        for (job_id, logs_dir) in job_ids.iter().rev() {
            // Without a ticket or project to match, a job over the limit counts unread.
            if ticket_ids.is_none() && only_project.is_none() && jobs.len() >= args.limit {
                matching += 1;
                continue;
            }
            let Ok(Some(header)) = AgentLogService::load_header(workspace_root, logs_dir, job_id) else { continue };
            if ticket_ids.as_ref().is_some_and(|ids| !ids.iter().any(|id| crate::storage::identity::aliases_match(id, &header.ticket_id))) {
                continue;
            }
            if only_project.is_some_and(|prefix| !crate::storage::TaskId::parse(&header.ticket_id).is_ok_and(|id| id.project.eq_ignore_ascii_case(prefix))) {
                continue;
            }
            matching += 1;
            if jobs.len() >= args.limit {
                continue;
            }
            let status = AgentLogService::load_status(workspace_root, logs_dir, job_id).ok().flatten();
            let without_end = if running.contains(job_id) { "running" } else { "unknown" };

            jobs.push(serde_json::json!({
                "id": header.job_id,
                "ticket_id": header.ticket_id,
                "runner": header.runner,
                "model": header.model,
                "effort": header.effort,
                "created_at": header.created_at,
                "queued_at": header.queued_at,
                "status": status.as_ref().map(|s| s.status.as_str()).unwrap_or(without_end),
                "exit_code": status.as_ref().and_then(|s| s.exit_code),
                "summary": status.as_ref().and_then(|s| s.summary.clone()),
                "usage": status.as_ref().and_then(|s| s.usage.as_ref()),
                "round_kind": status.as_ref().and_then(|s| s.round_kind.as_deref()),
                // A job paused on a usage limit runs again then (DEV-584).
                "resumes_at": status.as_ref().and_then(|s| s.resumes_at.clone()),
            }));
        }

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "jobs": jobs, "memory_hold": hold_json, "disk_hold": disk_json, "pauses": pauses }));
            return Ok(());
        }

        if let Some(ticket) = ticket.as_deref().filter(|_| matching == 0) {
            renderer.emit_notice(format_args!("No job logs found for {ticket}."));
            return Ok(());
        }

        if let Some(prefix) = only_project.filter(|_| matching == 0) {
            renderer.emit_notice(format_args!("No job logs found for project {prefix}."));
            return Ok(());
        }

        renderer.emit_raw_stdout(format_args!("job_id\tticket\tstatus\trunner"));
        for job in &jobs {
            renderer.emit_raw_stdout(format_args!(
                "{}\t{}\t{}\t{}",
                job["id"].as_str().unwrap_or("-"),
                job["ticket_id"].as_str().unwrap_or("-"),
                match job["resumes_at"].as_str() {
                    Some(at) => format!("{} (until {at})", job["status"].as_str().unwrap_or("-")),
                    None => job["status"].as_str().unwrap_or("-").to_string(),
                },
                job["runner"].as_str().unwrap_or("-")
            ));
        }
        // On stderr, so it also shows when the list is piped into `grep` (DEV-1544).
        if matching > jobs.len() {
            let shown = jobs.len();
            renderer.emit_raw_stderr(match (&ticket, only_project) {
                (Some(ticket), _) => format!("Showing the newest {shown} of {matching} jobs (--ticket {ticket}). -n <LIMIT> lists more."),
                (None, Some(prefix)) => format!("Showing the newest {shown} of {matching} jobs (--project {prefix}). -n <LIMIT> lists more."),
                (None, None) => format!("Showing the newest {shown} of {matching} jobs. -n <LIMIT> lists more, --ticket <ID> one ticket's jobs."),
            });
        }
        Ok(())
    }
}

/// The full ID of a ticket given as a number. Other forms stay as typed: the
/// ticket of a queue entry, a worktree or an ended job may be gone (DEV-1689).
pub(super) fn resolve_number(ticket: String, project: Option<&str>, resolver: &TasksDirectoryResolver) -> LoTaRResult<String> {
    let number = ticket.trim();
    if crate::storage::identity::is_bare_number(number) { resolve_ticket(number, project, resolver) } else { Ok(ticket) }
}

/// The ticket ID `raw` names today: a number gets its project, an ID from before a move the current one.
fn resolve_ticket(raw: &str, project: Option<&str>, resolver: &TasksDirectoryResolver) -> LoTaRResult<String> {
    let full_id = TaskCommandContext::new_read_only(resolver, project, Some(raw))?.resolve_full_task_id(raw, project)?;
    crate::storage::TaskId::parse(&full_id).map(|id| id.canonical()).map_err(|e| format!("Invalid ticket ID '{raw}': {e}").into())
}

/// `running`, or `starting 2m 05s` while its agent's session has not started (DEV-1046).
fn job_state(job: &RunningAgentJob) -> String {
    let Some(since) = job.starting_since.as_deref() else { return "running".to_string() };
    let seconds = lotar_core::utils::time::parse_rfc3339(since).map(|since| jiff::Timestamp::now().duration_since(since).as_secs()).unwrap_or_default();
    format!("starting {}", crate::cli::handlers::task::format_duration(seconds))
}

/// Cancel job `id` in the running instance when one serves the folder
/// (DEV-1171): it cancels the jobs it runs, removes a queued one and asks
/// the process that runs any other to stop it, so the job's end rules fire
/// there. `None`: no instance answers; `Ok(None)`: no such job.
pub(crate) fn cancel_through_instance(
    tasks_dir: &std::path::Path,
    id: &str,
    note: &dyn Fn(&str),
) -> Option<crate::errors::LoTaRResult<Option<crate::api_types::AgentJob>>> {
    let answer = crate::services::instance_writes::send(tasks_dir, None, note, "/api/jobs/cancel", &serde_json::json!({"id": id}))?;
    Some(match answer {
        Ok(mut answer) => {
            serde_json::from_value(answer["data"]["job"].take()).map(Some).map_err(|e| crate::errors::LoTaRError::SerializationError(e.to_string()))
        }
        Err(crate::errors::LoTaRError::JobNotFound(_)) => Ok(None),
        Err(error) => Err(error),
    })
}

/// Poll until the job is terminal and return it. Text output (follow
/// events and the final status lines) is skipped in JSON mode.
fn wait_for_job_completion(job_id: &str, follow: bool, timeout_seconds: Option<u64>, renderer: &OutputRenderer) -> LoTaRResult<crate::api_types::AgentJob> {
    let text = !matches!(renderer.format, OutputFormat::Json);
    let start = Instant::now();
    let mut last_event_count = 0usize;

    loop {
        if follow {
            let events = AgentJobService::events_for(job_id);
            if events.len() > last_event_count {
                for event in events.iter().skip(last_event_count) {
                    if let Some(message) = event.message.as_ref() {
                        renderer.emit_info(message);
                    } else {
                        renderer.emit_info(format!("{} ({})", event.kind, event.at));
                    }
                }
                last_event_count = events.len();
            }
        }

        let Some(job) = AgentJobService::get_job(job_id) else {
            return Err(format!("Job '{}' not found", job_id).into());
        };

        // Final status comes before the end automation; the worker is done
        // only after it (DEV-322).
        if job_is_terminal(job.status.as_str()) && AgentJobService::job_settled(job_id) {
            if text {
                if job.status.eq_ignore_ascii_case("completed") {
                    renderer.emit_success(format!("Job {} completed", job.id));
                } else {
                    renderer.emit_error(format!("Job {} {}", job.id, job.status));
                }
                if let Some(usage) = job.usage.as_ref() {
                    renderer.emit_info(format!("Usage: {}", usage.describe()));
                }
                if let Some(summary) = job.summary.as_ref() {
                    renderer.emit_info(summary);
                }
            }
            return Ok(job);
        }

        // Time the load supervisor kept the job paused doesn't count (DEV-1241).
        if let Some(timeout) = timeout_seconds
            && start.elapsed().saturating_sub(agent_job_service::paused_time(job_id)) > Duration::from_secs(timeout)
        {
            return Err(cancel_timed_out_job(job_id).into());
        }

        thread::sleep(Duration::from_millis(if job_is_terminal(job.status.as_str()) { 50 } else { 500 }));
    }
}

/// How long `agent run --wait` waits for a job it cancelled at its timeout
/// to end (its runner stopped, its `job_cancelled` rules run).
const TIMED_OUT_SETTLE: Duration = Duration::from_secs(60);

/// Cancel a job `agent run --wait` stops waiting for, as it runs in this
/// process and its runner would go on without an owner (DEV-1188); wait up
/// to [`TIMED_OUT_SETTLE`] for it to end. The error to exit with.
fn cancel_timed_out_job(job_id: &str) -> String {
    if let Err(err) = AgentJobService::cancel_job(job_id) {
        return format!("Timed out waiting for job '{job_id}'; cancelling it failed: {err}");
    }
    let cancelled = Instant::now();
    while !AgentJobService::job_settled(job_id) && cancelled.elapsed() < TIMED_OUT_SETTLE {
        thread::sleep(Duration::from_millis(100));
    }
    format!("Timed out waiting for job '{job_id}'; cancelled it")
}

/// Whether an agent JOB (not a task) reached a terminal state. Renamed in
/// DEV-21 to avoid conflation with the task completion policy's terminal
/// statuses; sprint lifecycle states are a third, separate notion.
fn job_is_terminal(status: &str) -> bool {
    ["completed", "failed", "cancelled", "paused"].iter().any(|end| status.eq_ignore_ascii_case(end))
}
