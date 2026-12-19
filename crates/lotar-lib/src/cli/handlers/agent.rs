use crate::api_types::{AgentJobCreateRequest, AgentQueueMove};
use crate::cli::args::{
    AgentAction, AgentCheckArgs, AgentCheckLockArgs, AgentListJobsArgs, AgentListRunningArgs, AgentPlanArgs, AgentQueueAction, AgentQueueArgs, AgentRunArgs,
    AgentUsageArgs, AgentWorkerArgs, WorktreeAction, WorktreeCleanupArgs, WorktreeRunArgs,
};
use crate::config::manager::ConfigManager;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::agent_job_service::{self, AgentJobService};
use crate::services::agent_log_service::AgentLogService;
use crate::services::agent_queue_service::{AgentQueueService, WorkerState};
use crate::services::automation_service::AutomationService;
use crate::services::task_service::TaskService;
use crate::utils::git::verified_common_dir;
use crate::workspace::TasksDirectoryResolver;
use serde::Serialize;
use std::fmt::Write as _;
use std::thread;
use std::time::{Duration, Instant};
use sysinfo::{ProcessesToUpdate, System};

/// Get the logs directory and workspace root from config.
/// Returns (workspace_root, logs_dir) where logs_dir is None when logging is off.
fn get_logs_config(resolver: &TasksDirectoryResolver) -> (std::path::PathBuf, Option<String>) {
    let workspace_root = resolver.path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| resolver.path.clone());

    let configured = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path).ok().and_then(|cfg| cfg.get_resolved_config().agent_logs_dir.clone());
    let logs_dir = crate::services::agent_log_service::effective_logs_dir(&resolver.path, configured.as_deref());

    (workspace_root, logs_dir)
}

pub struct AgentHandler;

impl AgentHandler {
    pub fn execute(action: AgentAction, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        match action {
            AgentAction::Run(args) => Self::run(args, resolver, renderer),
            AgentAction::Status { id } => Self::status(&id, resolver, renderer),
            AgentAction::Logs { id, inputs: true } => Self::run_inputs(&id, resolver, renderer),
            AgentAction::Logs { id, inputs: false } => Self::logs(&id, resolver, renderer),
            AgentAction::Cancel { id } => Self::cancel(&id, resolver, renderer),
            AgentAction::Check(args) => Self::check(&args, project, resolver, renderer),
            AgentAction::ListRunning(args) => Self::list_running(&args, resolver, renderer),
            AgentAction::ListJobs(args) => Self::list_jobs(&args, resolver, renderer),
            AgentAction::Usage(args) => Self::usage(&args, project, resolver, renderer),
            AgentAction::Plan(args) => Self::plan(&args, resolver, renderer),
            AgentAction::Queue(args) => Self::queue(args, resolver, renderer),
            AgentAction::Worktree(args) => match args.action {
                WorktreeAction::List => Self::worktree_list(resolver, renderer),
                WorktreeAction::Cleanup(cleanup_args) => Self::worktree_cleanup(&cleanup_args, resolver, renderer),
                WorktreeAction::Run(run_args) => Self::worktree_run(&run_args, resolver, renderer),
            },
            AgentAction::CheckLock(args) => Self::check_lock(&args),
            AgentAction::Worker(args) => Self::worker(args, resolver),
        }
    }

    /// `lotar agent check-lock -- <command>`: a merge agent's check holds
    /// the machine's check lock only while it runs (DEV-1077); lotar exits
    /// with the command's exit code. `--cores` takes that share of it
    /// (DEV-1078), else the current folder's `agent.merge.check_cores`
    /// (DEV-1223).
    fn check_lock(args: &AgentCheckLockArgs) -> Result<(), String> {
        match AgentJobService::run_in_check_lock(&args.command, args.cores)? {
            0 => Ok(()),
            code => std::process::exit(code),
        }
    }

    fn run(args: AgentRunArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        let req = AgentJobCreateRequest {
            ticket_id: args.ticket,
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

        let job = AgentJobService::start_job(req, resolver).map_err(|e| e.to_string())?;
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
        if finished.status.eq_ignore_ascii_case("completed") { Ok(()) } else { Err(format!("Job '{}' ended with status {}", finished.id, finished.status)) }
    }

    /// Without `--wait`, the job cannot run on a thread of this process: the
    /// command exits right away and takes the thread with it (DEV-257).
    /// Validate it here, then hand it to the detached queue worker, without
    /// a job id, as automation queues: why not through
    /// `AgentJobService::queue_job` is said there (DEV-1252).
    fn queue_run(req: AgentJobCreateRequest, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        AgentJobService::preflight(&req, &resolver.path).map_err(|e| e.to_string())?;
        let ticket = crate::storage::TaskId::parse(req.ticket_id.trim()).map(|id| id.canonical()).unwrap_or_else(|_| req.ticket_id.trim().to_string());
        let who = req.agent.clone().or_else(|| req.runner.clone()).unwrap_or_default();
        let queued = AgentQueueService::enqueue(&resolver.path, req).map_err(|e| e.to_string())?;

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

    fn status(id: &str, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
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

        // Queued in another process's own queue (`lotar serve` with its
        // slots full): no log yet, but changes may wait for it (DEV-1299).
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
            return Err(format!("Job '{id}' not found (agent logging is off)"));
        }
        let (logs_dir, header) = dirs
            .into_iter()
            .find_map(|dir| AgentLogService::load_header(workspace_root, &dir, id).ok().flatten().map(|header| (dir, header)))
            .ok_or_else(|| format!("Job '{id}' not found"))?;

        let status = AgentLogService::load_status(workspace_root, &logs_dir, id).map_err(|e| e.to_string())?;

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

    fn logs(id: &str, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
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

        // Fall back to persisted log file (if logging is enabled)
        let (workspace_root, logs_dir) = get_logs_config(resolver);
        let Some(logs_dir) = logs_dir else {
            renderer.emit_notice("No job events recorded (agent logging is off).");
            return Ok(());
        };

        let log_events = AgentLogService::load_events(&workspace_root, &logs_dir, id).map_err(|e| e.to_string())?;

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "events": log_events }));
            return Ok(());
        }

        if log_events.is_empty() {
            renderer.emit_notice("No job events recorded.");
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
    fn run_inputs(id: &str, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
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

    fn cancel(id: &str, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        let mut job = match cancel_through_instance(&resolver.path, id, &|note| renderer.log_info(note)) {
            Some(cancelled) => cancelled.map_err(|e| e.to_string())?,
            None => AgentJobService::cancel_job(id).map_err(|e| e.to_string())?,
        };
        // Jobs run by another process (server, queue worker, MCP session):
        // ask that process to cancel and wait for it to finish (DEV-279).
        if job.is_none() && crate::services::agent_active_jobs::request_cancel(&resolver.path, id) {
            let deadline = Instant::now() + Duration::from_secs(15);
            while crate::services::agent_active_jobs::find(&resolver.path, id).is_some() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(200));
            }
            let still_running = crate::services::agent_active_jobs::find(&resolver.path, id).is_some();
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({
                    "job": { "id": id, "status": if still_running { "cancelling" } else { "cancelled" } }
                }));
            } else if still_running {
                renderer.emit_warning(format!("Asked the process running job {id} to cancel it; it has not stopped yet"));
            } else {
                renderer.emit_success(format!("Job {id}: cancelled"));
            }
            return Ok(());
        }
        let _ = &mut job;
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "job": job }));
            return Ok(());
        }
        if let Some(job) = job {
            renderer.emit_success(format!("Job {}: {}", job.id, job.status));
        } else {
            renderer.emit_warning("Job not found");
        }
        Ok(())
    }

    fn list_running(args: &AgentListRunningArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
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
                job.state()
            ));
        }
        Ok(())
    }

    /// `lotar agent plan` (DEV-1457): the budget planner's plan; `--start`
    /// also starts what it admits.
    fn plan(args: &AgentPlanArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        use crate::services::budget_planner;
        let overview = if args.start {
            budget_planner::start_now(&resolver.path, args.provider.as_deref())?
        } else {
            budget_planner::plan(&resolver.path, args.provider.as_deref(), false, None)?
        };
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&overview);
            return Ok(());
        }
        if !overview.configured {
            renderer.emit_info("No budget planner is set up: add agent.planner.<provider> to the global config (see `lotar help agent`).");
            return Ok(());
        }
        if overview.providers.is_empty() {
            renderer.emit_info(format_args!("No budget planner for {}.", args.provider.as_deref().unwrap_or_default()));
            return Ok(());
        }
        let percent = |value: Option<f64>| value.map_or_else(|| "?".to_string(), |value| format!("{value:.1}%"));
        let per_hour = |value: Option<f64>| value.map_or_else(|| "?".to_string(), |value| format!("{value:.2}%/h"));
        let mut lines = Vec::new();
        for plan in &overview.providers {
            lines.push(format!("{} ({})", plan.provider, plan.window));
            if plan.used.is_none() {
                lines.push(format!("  {}", plan.why.as_deref().unwrap_or("no reading yet")));
                continue;
            }
            lines.push(format!(
                "  used {} of {}, reset {} ({:.1} h left)",
                percent(plan.used),
                percent(plan.end),
                plan.reset.as_deref().unwrap_or("?"),
                plan.hours_left.unwrap_or_default()
            ));
            lines.push(format!(
                "  rate {}, background {}, pace {}, spare {}",
                per_hour(plan.rate),
                per_hour(plan.background),
                per_hour(plan.pace),
                per_hour(plan.spare)
            ));
            let dollars = plan.dollars_per_percent.map_or_else(|| "unknown".to_string(), |value| format!("${value:.2}"));
            lines.push(format!(
                "  $ per 1%: {dollars} ({}), cost factor ${:.2} per effort unit ({}), flight {:.1} h",
                plan.dollars_per_percent_from, plan.cost_factor, plan.cost_factor_from, plan.flight_hours
            ));
            let flying: Vec<String> = plan.in_flight.iter().map(|ticket| format!("{} {}", ticket.id, percent(ticket.cost))).collect();
            lines.push(format!("  in flight: {} ({})", if flying.is_empty() { "none".to_string() } else { flying.join(", ") }, percent(plan.in_flight_cost)));
            if !plan.started.is_empty() {
                lines.push(format!("  started: {}", plan.started.join(", ")));
            } else if !plan.next.is_empty() {
                lines.push(format!("  next: {}", plan.next.join(", ")));
            }
            if let Some(why) = &plan.why {
                lines.push(format!("  waits: {why}"));
            }
            if let Some(error) = &plan.error {
                lines.push(format!("  error: {error}"));
            }
            lines.push(format!("  waiting {}, landing before the reset {}", plan.waiting, plan.landing));
            for ticket in &plan.tickets {
                let eta = ticket.eta.as_deref().unwrap_or("?");
                let risk = if ticket.due_at_risk { format!(", due {} at risk", ticket.due.as_deref().unwrap_or("?")) } else { String::new() };
                lines.push(format!("    {} {} cost {}, eta {eta}{risk}", ticket.id, ticket.title, percent(ticket.cost)));
            }
            if !plan.due_at_risk.is_empty() {
                lines.push(format!("  due at risk: {}", plan.due_at_risk.join(", ")));
            }
            match (&plan.drift, plan.projected) {
                (Some(drift), projected) => lines.push(format!("  drift: {drift} (projected {} at the reset)", percent(projected))),
                (None, Some(projected)) => lines.push(format!("  projected {} at the reset", percent(Some(projected)))),
                (None, None) => {}
            }
        }
        renderer.emit_raw_stdout(lines.join("\n"));
        Ok(())
    }

    /// `lotar agent usage` (DEV-1293): the usage history summed like `GET /api/agent-usage`.
    fn usage(args: &AgentUsageArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        use crate::services::agent_usage_history::{UsageQuery, ticket_and_earlier_ids, usage_report};
        let mut query = UsageQuery::parse(Some(&args.by), args.split.as_deref(), project, args.since.as_deref(), args.until.as_deref())?;
        if let Some(ticket) = args.ticket.as_deref() {
            query.tickets = ticket_and_earlier_ids(&resolver.path, ticket);
        }
        let report = usage_report(&resolver.path, &query);
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&report);
            return Ok(());
        }
        if report.rows.is_empty() {
            renderer.emit_info("No ended agent jobs match.");
            return Ok(());
        }
        let mut header: Vec<String> = vec![report.group.to_uppercase()];
        if let Some(split) = &report.split {
            header.push(split.to_uppercase());
        }
        header.extend(["JOBS", "FAILED", "TOKENS IN", "CACHED", "OUT", "LIST PRICE", "REPORTED"].map(str::to_string));
        // "-" where no job had a price or reported a cost, not $0.00 (DEV-1465).
        let money = |jobs: u64, usd: f64| if jobs == 0 { "-".to_string() } else { format!("${usd:.2}") };
        let cells = |key: &str, split: Option<&str>, totals: &crate::api_types::AgentUsageTotals| {
            let mut row = vec![key.to_string()];
            if report.split.is_some() {
                row.push(split.unwrap_or("").to_string());
            }
            row.extend([
                totals.jobs.to_string(),
                totals.failed.to_string(),
                totals.input_tokens.to_string(),
                totals.cached_input_tokens.to_string(),
                totals.output_tokens.to_string(),
                money(totals.priced_jobs, totals.list_price_cost_usd),
                money(totals.reported_cost_jobs, totals.cost_usd),
            ]);
            row
        };
        // A sprint or release shows its ID and name: `3 Sprint 3`, `18 0.16.5`.
        let named = |key: &str, label: Option<&str>| label.map_or_else(|| key.to_string(), |label| format!("{key} {label}"));
        let mut rows: Vec<Vec<String>> = report
            .rows
            .iter()
            .map(|row| {
                let split = row.split.as_deref().map(|split| named(split, row.split_label.as_deref()));
                cells(&named(&row.key, row.label.as_deref()), split.as_deref(), &row.totals)
            })
            .collect();
        rows.push(cells("TOTAL", None, &report.totals));
        let widths: Vec<usize> =
            (0..header.len()).map(|column| rows.iter().chain([&header]).map(|row| row[column].chars().count()).max().unwrap_or(0)).collect();
        for line in [&header].into_iter().chain(&rows) {
            let cells: Vec<String> = line.iter().zip(&widths).map(|(cell, width)| format!("{cell:<width$}")).collect();
            renderer.emit_raw_stdout(cells.join("  ").trim_end());
        }
        Ok(())
    }

    fn list_jobs(args: &AgentListJobsArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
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

        let mut jobs = Vec::new();
        for (job_id, logs_dir) in job_ids.iter().rev().take(args.limit) {
            let Ok(Some(header)) = AgentLogService::load_header(workspace_root, logs_dir, job_id) else { continue };
            let status = AgentLogService::load_status(workspace_root, logs_dir, job_id).ok().flatten();

            jobs.push(serde_json::json!({
                "id": header.job_id,
                "ticket_id": header.ticket_id,
                "runner": header.runner,
                "model": header.model,
                "effort": header.effort,
                "created_at": header.created_at,
                "queued_at": header.queued_at,
                "status": status.as_ref().map(|s| s.status.as_str()).unwrap_or("unknown"),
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
        Ok(())
    }

    fn queue(args: AgentQueueArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        let tasks_dir = &resolver.path;

        match args.action {
            Some(AgentQueueAction::Flush) => {
                let count = AgentQueueService::flush(tasks_dir).map_err(|e| e.to_string())?;
                if matches!(renderer.format, OutputFormat::Json) {
                    renderer.emit_json(&serde_json::json!({ "flushed": count }));
                } else if count > 0 {
                    renderer.emit_success(format!("Flushed {} pending entries.", count));
                } else {
                    renderer.emit_notice("Queue is already empty.");
                }
                Ok(())
            }
            Some(AgentQueueAction::Remove { ticket }) => {
                let removed = AgentQueueService::remove(tasks_dir, &ticket).map_err(|e| e.to_string())?;
                if matches!(renderer.format, OutputFormat::Json) {
                    renderer.emit_json(&serde_json::json!({
                        "ticket": ticket,
                        "removed": removed,
                    }));
                } else if removed {
                    renderer.emit_success(format!("Removed {} from queue.", ticket));
                } else {
                    renderer.emit_notice(format!("{} was not in the queue.", ticket));
                }
                Ok(())
            }
            Some(AgentQueueAction::Move(args)) => {
                let to = match (args.first, args.up, args.down) {
                    (true, _, _) => AgentQueueMove::First,
                    (_, true, _) => AgentQueueMove::Up,
                    (_, _, true) => AgentQueueMove::Down,
                    _ => AgentQueueMove::Last,
                };
                let moved = AgentQueueService::move_entry(tasks_dir, &args.ticket, args.agent.as_deref(), to).map_err(|e| e.to_string())?;
                if matches!(renderer.format, OutputFormat::Json) {
                    // The same answer as `POST /api/agent-queue/move`.
                    let overview = AgentQueueService::overview(tasks_dir).map_err(|e| e.to_string())?;
                    renderer.emit_json(&moved.to_api(&overview));
                } else {
                    renderer.emit_success(format!(
                        "Moved {} ({} {}) to place {} of {}.",
                        moved.entry.ticket_id,
                        moved.entry.kind(),
                        if moved.entry.agent.is_empty() { moved.entry.runner.clone().unwrap_or_default() } else { format!("@{}", moved.entry.agent) },
                        moved.position,
                        moved.total
                    ));
                }
                Ok(())
            }
            Some(AgentQueueAction::Resume) => {
                let outcome = AgentQueueService::resume(tasks_dir).map_err(|e| e.to_string())?;
                let pending = outcome.pending;
                let state = if outcome.started || AgentQueueService::is_worker_running(tasks_dir) {
                    WorkerState::Active
                } else if pending > 0 {
                    WorkerState::Stopped
                } else {
                    WorkerState::Idle
                };
                if matches!(renderer.format, OutputFormat::Json) {
                    renderer.emit_json(&serde_json::json!({
                        "pending": pending,
                        "started": outcome.started,
                        "worker_state": state.as_str(),
                        "error": outcome.error,
                    }));
                } else if let Some(err) = &outcome.error {
                    renderer.emit_warning(format!("Cannot start the queue worker: {err}; {pending} entries wait in the queue."));
                } else if outcome.started {
                    renderer.emit_success(format!("Started the queue worker for {pending} queued entries."));
                } else if pending == 0 {
                    renderer.emit_notice("Queue is empty; no worker started.");
                } else if state == WorkerState::Active {
                    renderer.emit_notice(format!("The queue worker already runs; {pending} entries wait in the queue."));
                } else {
                    renderer.emit_warning("Queue workers are disabled (LOTAR_AGENT_QUEUE_DISABLE_WORKER); no worker started.");
                }
                Ok(())
            }
            Some(AgentQueueAction::Hold { provider, until, function, reason, holds }) => {
                use crate::services::agent_queue_service::HoldUpdate;
                let single = provider.zip(until).map(|(provider, until)| HoldUpdate { provider, until, function, reason });
                let (pairs, _) = holds.as_chunks::<2>();
                let batch = pairs.iter().map(|[provider, until]| HoldUpdate::provider(provider, until));
                AgentQueueService::set_holds(tasks_dir, single.into_iter().chain(batch).collect()).map_err(|e| e.to_string())?;
                let overview = AgentQueueService::overview(tasks_dir).map_err(|e| e.to_string())?;
                if matches!(renderer.format, OutputFormat::Json) {
                    renderer.emit_json(&overview.to_api());
                } else {
                    for pause in overview.pauses {
                        renderer.emit_info(pause.summary());
                    }
                }
                Ok(())
            }
            Some(AgentQueueAction::Holds) => {
                let holds = crate::services::memory_gate::holds();
                if matches!(renderer.format, OutputFormat::Json) {
                    let holds: Vec<_> = holds.iter().map(crate::services::memory_gate::RecordedHold::to_json).collect();
                    renderer.emit_json(&serde_json::json!({ "holds": holds }));
                } else if holds.is_empty() {
                    renderer.emit_notice("The memory gate held no jobs.");
                } else {
                    renderer.emit_raw_stdout(format_args!("since\tuntil\tminutes\treason"));
                    for hold in holds.iter().map(crate::services::memory_gate::RecordedHold::to_json) {
                        let minutes = hold["seconds"].as_i64().map_or_else(|| "-".to_string(), |seconds| format!("{:.1}", seconds as f64 / 60.0));
                        renderer.emit_raw_stdout(format_args!(
                            "{}\t{}\t{minutes}\t{}",
                            hold["since"].as_str().unwrap_or("-"),
                            hold["until"].as_str().unwrap_or("now"),
                            hold["reason"].as_str().unwrap_or("-")
                        ));
                    }
                }
                Ok(())
            }
            None => {
                // Default: list pending entries + worker status
                let overview = AgentQueueService::overview(tasks_dir).map_err(|e| e.to_string())?;
                let (stats, state, reason, memory) = (&overview.stats, overview.state, &overview.reason, &overview.memory);
                let load_paused = crate::services::load_supervisor::paused();
                let queue = overview.to_api();

                if matches!(renderer.format, OutputFormat::Json) {
                    renderer.emit_json(&serde_json::json!({
                        "pending": queue.pending,
                        "waiting_for_prerequisites": queue.waiting_for_prerequisites,
                        "worker_running": state == WorkerState::Active,
                        "worker_state": state.as_str(),
                        "reason": reason,
                        "memory_hold": memory.hold.as_ref().map(crate::services::memory_gate::MemoryHold::to_json),
                        "memory_error": memory.error,
                        "disk_hold": overview.disk.as_ref().map(crate::services::disk_gate::DiskHold::to_json),
                        "disk_volumes": crate::services::disk_gate::volumes(tasks_dir),
                        "pauses": overview.pauses,
                        "provider_holds": queue.provider_holds,
                        "load_paused": load_paused,
                        "load_allowance": queue.load_allowance,
                        "check_lock": queue.check_lock,
                        "running_jobs": stats.running,
                        "queued_jobs": stats.queued,
                    }));
                    return Ok(());
                }

                renderer.emit_info(format_args!("Worker: {}  |  Running: {}  |  Queued: {}", state.as_str(), stats.running, stats.queued));
                if let Some(reason) = reason {
                    renderer.emit_info(format_args!("Queue: {reason}"));
                }
                let disk_volumes = crate::services::disk_gate::volumes(tasks_dir);
                if !disk_volumes.is_empty() {
                    renderer.emit_info(format_args!("Disk gate reads free space on: {}", disk_volumes.join(", ")));
                }
                for pause in overview.pauses.iter().filter(|pause| pause.reason == crate::services::agent_queue_service::PauseReason::Usage) {
                    renderer.emit_info(pause.summary());
                }
                if let Some(allowance) = &queue.load_allowance {
                    renderer.emit_info(format_args!("Load supervisor: allows {} jobs now ({})", allowance.jobs, allowance.why));
                }
                if let Some(lock) = &queue.check_lock {
                    let next = lock.next.as_ref().map(|next| format!("; next in line: {next}")).unwrap_or_default();
                    renderer.emit_info(format_args!("Check lock: held by {}{next}", lock.held_by));
                }
                for paused in &load_paused {
                    renderer.emit_info(format_args!(
                        "Paused: {} ({}) since {} by the load supervisor: {}",
                        paused.ticket_id, paused.job_id, paused.since, paused.why
                    ));
                }
                if let Some(error) = &memory.error {
                    renderer.emit_warning(format!("The memory reading failed, so the queue doesn't wait for memory or CPU: {error}"));
                }

                if overview.pending.is_empty() {
                    renderer.emit_notice("No pending entries in queue.");
                } else {
                    // In start order (DEV-786): priority, then kind, then arrival; a moved entry keeps its place.
                    renderer.emit_raw_stdout(format_args!("#\tticket\tkind\tpriority\tagent\tqueued_at\tattempts\tnot_before\tplace\twaits_for"));
                    for (index, queued) in overview.pending.iter().enumerate() {
                        let entry = &queued.entry;
                        renderer.emit_raw_stdout(format_args!(
                            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                            index + 1,
                            entry.ticket_id,
                            entry.kind(),
                            entry.priority.as_deref().unwrap_or("-"),
                            entry.agent,
                            entry.queued_at,
                            entry.attempts,
                            entry.not_before.as_deref().unwrap_or("-"),
                            if queued.starting {
                                "starting"
                            } else if entry.pinned {
                                "kept"
                            } else {
                                "-"
                            },
                            queued.waits_for
                        ));
                    }
                }
                if !overview.parked.is_empty() {
                    renderer.emit_notice("Waiting for prerequisites (they start once those are done):");
                    renderer.emit_raw_stdout(format_args!("ticket\tagent\tparked_at"));
                    for item in &overview.parked {
                        renderer.emit_raw_stdout(format_args!("{}\t{}\t{}", item.entry.ticket_id, item.entry.agent, item.entry.queued_at));
                    }
                }
                Ok(())
            }
        }
    }

    fn worker(_args: AgentWorkerArgs, resolver: &TasksDirectoryResolver) -> Result<(), String> {
        AgentJobService::set_orchestrator_mode(crate::services::agent_job_service::AgentOrchestratorMode::Worker);
        let tasks_dir = resolver.path.as_path();
        if AgentQueueService::run_worker_process(tasks_dir).map_err(|e| e.to_string())? {
            return Ok(());
        }
        // A served folder's queue runs in its `lotar serve` instance's worker (DEV-1145).
        let folders = crate::services::instance::worker_folders(tasks_dir);
        if folders.len() > 1 {
            return Err(format!("The queue worker of the lotar serve instance of {} runs this folder's queue already", folders[0].display()));
        }
        Ok(())
    }

    fn check(args: &AgentCheckArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        let config = crate::config::resolution::config_for_project(&resolver.path, project).map_err(|e| e.to_string())?;

        let statuses = if args.statuses.is_empty() {
            let derived = derive_default_statuses(resolver.path.as_path(), project, &config).map_err(|e| e.to_string())?;
            if derived.is_empty() {
                return Err("No automation status configured; pass --status to check.".to_string());
            }
            derived
        } else {
            let mut parsed = Vec::new();
            for raw in &args.statuses {
                let status = crate::types::TaskStatus::parse_with_config(raw, &config).map_err(|e| e.to_string())?;
                parsed.push(status);
            }
            parsed
        };

        let filter = crate::api_types::TaskListFilter { status: statuses.clone(), project: project.map(|p| p.to_string()), ..Default::default() };
        let storage = crate::storage::manager::Storage::new(&resolver.path.clone());
        let mut matches: Vec<crate::api_types::TaskDTO> = TaskService::list(&storage, &filter).into_iter().map(|(_, task)| task).collect();

        if let Some(target) = args.assignee.as_deref() {
            let trimmed = target.trim();
            if !trimmed.is_empty() {
                matches.retain(|task| task.assignee.as_deref().is_some_and(|val| val.eq_ignore_ascii_case(trimmed)));
            }
        }

        if matches.is_empty() {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({
                    "matches": [],
                    "count": 0,
                    "statuses": statuses,
                }));
            } else {
                renderer.emit_success("No matching tasks found.");
            }
            return Ok(());
        }

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({
                "matches": matches,
                "count": matches.len(),
                "statuses": statuses,
            }));
        } else {
            renderer.emit_warning(format!("Found {} task(s) matching the check criteria.", matches.len()));
            renderer.emit_raw_stdout(format_args!("id\tstatus\tassignee\ttitle"));
            for task in &matches {
                let mut line = String::new();
                let _ = write!(&mut line, "{}\t{}\t{}\t{}", task.id, task.status, task.assignee.as_deref().unwrap_or("-"), task.title);
                renderer.emit_raw_stdout(format_args!("{}", line));
            }
        }

        Err("Agent check failed: matching tasks found.".to_string())
    }
}

fn derive_default_statuses(
    tasks_dir: &std::path::Path,
    project: Option<&str>,
    config: &crate::config::types::ResolvedConfig,
) -> Result<Vec<crate::types::TaskStatus>, String> {
    let file = AutomationService::effective_rules(tasks_dir, project).map_err(|e| e.to_string())?;
    let mut statuses = Vec::new();
    for rule in file.automation.rules() {
        let action = rule.on.job_started.as_ref().or(rule.on.start.as_ref());
        if let Some(action) = action
            && let Some(set) = action.set.as_ref()
            && let Some(value) = set.status.as_ref()
            && let Ok(status) = crate::types::TaskStatus::parse_with_config(value, config)
            && !statuses.iter().any(|entry: &crate::types::TaskStatus| entry.eq_ignore_case(status.as_str()))
        {
            statuses.push(status);
        }
    }
    Ok(statuses)
}

/// Information about an agent worktree
#[derive(Debug, Clone, Serialize)]
struct WorktreeInfo {
    path: String,
    /// The branch it has checked out, or the one it was detached from.
    branch: String,
    /// Detached when a later T3 Code thread took over its branch (DEV-476).
    detached: bool,
    ticket_id: String,
    /// Whether the ticket is in a "done" state
    is_done: bool,
    #[serde(skip)]
    task_known: bool,
    /// Whether there's an active job for this ticket
    has_active_job: bool,
    #[serde(skip)]
    worktree: crate::services::agent_job_service::AgentWorktree,
}

impl AgentHandler {
    fn worktree_list(resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        let config_manager = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path).map_err(|e| e.to_string())?;
        let config = config_manager.get_resolved_config();

        let worktrees = list_agent_worktrees(resolver, config)?;

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "worktrees": worktrees }));
            return Ok(());
        }

        if worktrees.is_empty() {
            renderer.emit_info("No agent worktrees found");
            return Ok(());
        }

        renderer.emit_info(format!("Found {} agent worktree(s):", worktrees.len()));
        for wt in &worktrees {
            let status = if wt.has_active_job {
                " (active job)"
            } else if wt.is_done {
                " (done)"
            } else {
                ""
            };
            let detached = if wt.detached { "detached from " } else { "" };
            renderer.emit_raw_stdout(format_args!("  {} -> {}{} [{}]{}", wt.ticket_id, detached, wt.branch, wt.path, status));
        }
        Ok(())
    }

    fn worktree_cleanup(args: &WorktreeCleanupArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        let config_manager = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path).map_err(|e| e.to_string())?;
        let config = config_manager.get_resolved_config();

        let worktrees = list_agent_worktrees(resolver, config)?;
        let project_config = |ticket_id: &str| {
            ticket_id
                .rsplit_once('-')
                .and_then(|(project, _)| crate::config::resolution::config_for_project(&resolver.path, Some(project)).ok())
                .unwrap_or_else(|| config.clone())
        };
        // What removals cut off left in the build roots, the last
        // worktree's included (DEV-778): the global one and each project's
        // own (DEV-841). A project whose config can't be read is skipped.
        if !args.dry_run
            && let Some(repo_root) = crate::utils::git::find_repo_root(&resolver.path)
        {
            let projects = crate::utils::filesystem::list_visible_subdirs(&resolver.path)
                .into_iter()
                .filter(|(_, path)| path.join("config.yml").is_file())
                .filter_map(|(prefix, _)| crate::config::resolution::config_for_project(&resolver.path, Some(&prefix)).ok());
            let configs: Vec<_> = std::iter::once(config.clone()).chain(projects).collect();
            agent_job_service::sweep_build_roots(&repo_root, &configs, None);
        }

        // Filter to worktrees that should be removed
        let to_remove: Vec<_> = worktrees
            .iter()
            .filter(|wt| {
                if wt.has_active_job || !wt.task_known {
                    return false; // Never remove worktrees with active jobs
                }
                args.all || wt.is_done
            })
            .collect();

        if to_remove.is_empty() && !args.delete_branches {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({
                    "removed": [],
                    "dry_run": args.dry_run
                }));
            } else {
                renderer.emit_info("No worktrees to remove");
            }
            return Ok(());
        }

        let repo_root = crate::utils::git::find_repo_root(&resolver.path).ok_or_else(|| "Git repository not found".to_string())?;

        let mut removed = Vec::new();
        let mut deleted_branches = Vec::new();
        let mut errors = Vec::new();
        let may_clean = |ticket_id: &str| {
            let done_state = crate::services::agent_job_service::ticket_done_state(&resolver.path, ticket_id);
            done_state.is_some()
                && (args.all || done_state == Some(true))
                && !AgentJobService::has_active_job(ticket_id)
                && running_job_for_ticket(&resolver.path, ticket_id).is_none()
        };

        for wt in &to_remove {
            if !may_clean(&wt.ticket_id) {
                errors.push(format!("{}: ticket state changed or a job is active", wt.ticket_id));
                continue;
            }
            // A removal cut off left only git's entry (DEV-722); its branch
            // then goes with the idle branches below.
            let path = std::path::Path::new(&wt.path);
            if agent_job_service::missing_worktree_entry(&repo_root, path).is_some() {
                if args.dry_run {
                    renderer.emit_info(format!("Would prune missing worktree: {} ({})", wt.ticket_id, wt.path));
                    removed.push(wt.ticket_id.clone());
                    continue;
                }
                match agent_job_service::prune_missing_worktree(&repo_root, path, &project_config(&wt.ticket_id)) {
                    Ok(_) => {
                        renderer.emit_success(format!("Pruned missing worktree: {} ({})", wt.ticket_id, wt.path));
                        removed.push(wt.ticket_id.clone());
                    }
                    Err(err) => {
                        errors.push(format!("{}: {}", wt.ticket_id, err));
                        renderer.emit_warning(format!("Failed to prune missing worktree {}: {}", wt.ticket_id, err));
                    }
                }
                continue;
            }
            let wt_config = project_config(&wt.ticket_id);
            let allow_ignored = wt_config.agent_worktree.cleanup_ignored_files;
            let removal = if wt.is_done {
                agent_job_service::check_done_worktree_cleanup(&repo_root, &wt.worktree, &wt.ticket_id, allow_ignored)
            } else {
                agent_job_service::check_agent_worktree_cleanup(&repo_root, &wt.worktree, allow_ignored).map(|()| agent_job_service::Removal::Landed)
            };
            let removal = match removal {
                Ok(removal) => removal,
                Err(err) => {
                    errors.push(format!("{}: {}", wt.ticket_id, err));
                    renderer.emit_warning(format!("Preserving worktree {}: {}", wt.ticket_id, err));
                    continue;
                }
            };
            if args.dry_run {
                renderer.emit_info(format!("Would remove: {} ({})", wt.ticket_id, wt.path));
                removed.push(wt.ticket_id.clone());
                continue;
            }
            // A superseded branch kept without its worktree still holds its commit.
            if (wt.detached || args.delete_branches)
                && let Err(err) = removal.archive(&repo_root)
            {
                errors.push(format!("{}: {}", wt.ticket_id, err));
                renderer.emit_warning(format!("Preserving worktree {}: {}", wt.ticket_id, err));
                continue;
            }

            match agent_job_service::remove_worktree_dir(&repo_root, std::path::Path::new(&wt.path), &wt_config) {
                Ok(()) => {
                    renderer.emit_success(format!("Removed worktree: {} ({})", wt.ticket_id, wt.path));

                    if args.delete_branches && !wt.detached {
                        match crate::services::agent_job_service::delete_landed_branch(&repo_root, &config.agent_worktree.branch_prefix, &wt.branch) {
                            Ok(()) => {
                                renderer.emit_success(format!("Deleted branch: {}", wt.branch));
                                deleted_branches.push(wt.branch.clone());
                            }
                            Err(err) => {
                                errors.push(format!("{}: {}", wt.branch, err));
                                renderer.emit_warning(format!("Failed to delete branch {}: {}", wt.branch, err));
                            }
                        }
                    }
                    removed.push(wt.ticket_id.clone());
                }
                Err(err) => {
                    errors.push(format!("{}: {}", wt.ticket_id, err));
                    renderer.emit_error(format!("Failed to remove worktree {}: {}", wt.ticket_id, err));
                }
            }
        }

        // Branches without a worktree: T3 Code thread branches and ticket
        // branches whose worktrees are gone (DEV-476).
        if args.delete_branches {
            let prefix = &config.agent_worktree.branch_prefix;
            for (ticket_branch, branch) in agent_job_service::idle_agent_branches(&repo_root, prefix, None) {
                let ticket_id = extract_ticket_from_branch(&ticket_branch, prefix);
                if !may_clean(&ticket_id) {
                    continue;
                }
                let done = agent_job_service::ticket_done_state(&resolver.path, &ticket_id) == Some(true);
                let Some(removal) = agent_job_service::branch_removal(&repo_root, &branch, done.then_some(ticket_id.as_str())) else {
                    continue;
                };
                if args.dry_run {
                    renderer.emit_info(format!("Would delete branch: {branch}"));
                    deleted_branches.push(branch);
                    continue;
                }
                match removal.archive(&repo_root).and_then(|()| agent_job_service::delete_landed_branch(&repo_root, prefix, &branch)) {
                    Ok(()) => {
                        renderer.emit_success(format!("Deleted branch: {branch}"));
                        deleted_branches.push(branch);
                    }
                    Err(err) => {
                        renderer.emit_warning(format!("Failed to delete branch {branch}: {err}"));
                        errors.push(format!("{branch}: {err}"));
                    }
                }
            }
        }

        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({
                "removed": removed,
                "deleted_branches": deleted_branches,
                "errors": errors,
                "dry_run": args.dry_run,
                "delete_branches": args.delete_branches
            }));
        } else if !args.dry_run {
            renderer.emit_success(format!("Cleanup complete: {} worktree(s) removed", removed.len()));
        }

        if errors.is_empty() { Ok(()) } else { Err("Some worktrees were preserved because cleanup was unsafe or failed".into()) }
    }

    /// Run a command in each of the ticket's worktrees, such as
    /// `cargo clean --workspace` when the ticket starts to wait (DEV-653).
    /// Runs nothing while a job runs for the ticket: the job shares them.
    fn worktree_run(args: &WorktreeRunArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Result<(), String> {
        let config_manager = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path).map_err(|e| e.to_string())?;
        let config = config_manager.get_resolved_config();
        let ticket = args.ticket.trim();
        let (program, program_args) = args.command.split_first().ok_or("Name the command after `--`")?;
        let worktrees: Vec<WorktreeInfo> = list_agent_worktrees(resolver, config)?.into_iter().filter(|wt| wt.ticket_id.eq_ignore_ascii_case(ticket)).collect();
        let skipped = if worktrees.is_empty() {
            Some(format!("{ticket} has no agent worktree"))
        } else if AgentJobService::has_active_job(ticket) || running_job_for_ticket(&resolver.path, ticket).is_some() {
            Some(format!("a job runs for {ticket}"))
        } else {
            // A thread runs on after its job ended (DEV-713).
            AgentJobService::t3_thread_holding(&resolver.path, ticket)
        };
        if let Some(reason) = skipped {
            if matches!(renderer.format, OutputFormat::Json) {
                renderer.emit_json(&serde_json::json!({ "ran_in": [], "skipped": reason }));
            } else {
                renderer.emit_info(format!("Ran nothing: {reason}"));
            }
            return Ok(());
        }
        let mut ran_in = Vec::new();
        let mut errors = Vec::new();
        let repo_root = crate::utils::git::find_repo_root(&resolver.path);
        crate::storage::safety::check_no_storage_lock("agent.worktree.waiting_run");
        for wt in &worktrees {
            // A cleanup for one build tool skips worktrees of repos without it (DEV-1047).
            if let Some(required) = args.if_exists.as_deref()
                && !std::path::Path::new(&wt.path).join(required).exists()
            {
                renderer.emit_info(format!("Skipped {}: it has no {required}", wt.path));
                continue;
            }
            let mut command = std::process::Command::new(program);
            command.args(program_args).current_dir(&wt.path).stdin(std::process::Stdio::null()).stdout(std::io::stderr());
            crate::utils::git::clear_repository_env(&mut command);
            let build_dir = repo_root.as_deref().and_then(|root| agent_job_service::build_root_dir(root, std::path::Path::new(&wt.path)));
            let status = command.status();
            // `cargo clean` deletes a build root link, not the build (DEV-762).
            if let Some(dir) = build_dir
                && let Err(err) = agent_job_service::relink_build_root_dir(std::path::Path::new(&wt.path), &dir)
            {
                errors.push(format!("{}: emptying {} failed: {err}", wt.path, dir.display()));
            }
            match status {
                Ok(status) if status.success() => {
                    renderer.emit_success(format!("Ran `{}` in {}", args.command.join(" "), wt.path));
                    ran_in.push(wt.path.clone());
                }
                Ok(status) => errors.push(format!("{}: {status}", wt.path)),
                Err(err) => errors.push(format!("{}: {err}", wt.path)),
            }
        }
        if matches!(renderer.format, OutputFormat::Json) {
            renderer.emit_json(&serde_json::json!({ "ran_in": ran_in, "errors": errors }));
        }
        if errors.is_empty() { Ok(()) } else { Err(format!("`{}` failed in {}", args.command.join(" "), errors.join("; "))) }
    }
}

/// List all agent worktrees, detached ones and those of T3 Code thread
/// branches included (DEV-476).
fn list_agent_worktrees(resolver: &TasksDirectoryResolver, config: &crate::config::types::ResolvedConfig) -> Result<Vec<WorktreeInfo>, String> {
    let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
        Some(root) => root,
        None => return Ok(Vec::new()),
    };

    let branch_prefix = &config.agent_worktree.branch_prefix;
    verified_common_dir(&repo_root).map_err(|e| e.to_string())?;
    let worktrees = crate::services::agent_job_service::agent_worktrees(&repo_root, branch_prefix).map_err(|e| e.to_string())?;

    // Enrich with task status information
    let mut results = Vec::new();
    for worktree in worktrees {
        let ticket_id = extract_ticket_from_branch(&worktree.ticket_branch, branch_prefix);
        let done_state = crate::services::agent_job_service::ticket_done_state(&resolver.path, &ticket_id);
        let has_active_job = AgentJobService::has_active_job(&ticket_id) || running_job_for_ticket(&resolver.path, &ticket_id).is_some();

        results.push(WorktreeInfo {
            path: worktree.path.to_string_lossy().into_owned(),
            branch: worktree.branch.clone(),
            detached: worktree.detached,
            ticket_id,
            is_done: done_state == Some(true),
            task_known: done_state.is_some(),
            has_active_job,
            worktree,
        });
    }

    Ok(results)
}

/// Extract ticket ID from branch name
fn extract_ticket_from_branch(branch: &str, prefix: &str) -> String {
    branch.strip_prefix(prefix).unwrap_or(branch).trim_start_matches('/').to_string()
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RunningAgentJob {
    /// The runner process; 0 for runners that harnessmux runs.
    pub pid: u32,
    /// The lotar process that runs the job (queue worker, server, MCP
    /// session); `None` for a bare `lotar-agent-wrapper` process.
    pub owner_pid: Option<u32>,
    pub job_id: Option<String>,
    pub ticket_id: Option<String>,
    pub runner: Option<String>,
    pub started_at: Option<String>,
    /// Since when the job has been starting its agent's session, which has not answered yet (DEV-1046).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starting_since: Option<String>,
    /// The tasks folder the job belongs to (DEV-763); `None` when unknown.
    pub tasks_dir: Option<String>,
    /// Its lotar process exited, but its T3 Code thread still runs: a
    /// worker or server takes it over (DEV-944).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub orphaned: bool,
}

impl RunningAgentJob {
    fn from_record(job: crate::services::agent_active_jobs::ActiveJob, tasks_dir: Option<String>) -> Self {
        Self {
            pid: job.child_pid,
            owner_pid: Some(job.owner_pid),
            job_id: Some(job.job_id),
            ticket_id: Some(job.ticket_id),
            runner: Some(job.runner),
            started_at: Some(job.started_at),
            starting_since: job.starting_since,
            tasks_dir,
            orphaned: false,
        }
    }

    /// `running`, or `starting 2m 05s` while its agent's session has not started (DEV-1046).
    fn state(&self) -> String {
        let Some(since) = self.starting_since.as_deref() else { return "running".to_string() };
        let seconds = lotar_core::utils::time::parse_rfc3339(since).map(|since| jiff::Timestamp::now().duration_since(since).as_secs()).unwrap_or_default();
        format!("starting {}", crate::cli::handlers::task::format_duration(seconds))
    }

    /// Whether a status/assignee change for this job's ticket can wait for
    /// its end (DEV-320) or is part of its lifecycle. Only a
    /// lotar-agent-wrapper process without a job record can do neither.
    pub(crate) fn takes_ticket_changes(&self, tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
        self.job_id.as_deref().is_some_and(|job_id| {
            crate::services::agent_active_jobs::find(tasks_dir, job_id).is_some()
                || crate::services::task_service::TaskService::is_job_lifecycle(job_id, ticket_id)
        })
    }
}

/// Alias-aware match between a running job's ticket and the requested one
/// (canonical or padded spelling of the same ticket).
pub(crate) fn running_job_matches(job_ticket: &str, needle: &str) -> bool {
    crate::storage::identity::aliases_match(job_ticket, needle)
}

pub(crate) fn running_job_for_ticket(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<RunningAgentJob> {
    let needle = ticket_id.trim();
    if needle.is_empty() {
        return None;
    }
    list_running_jobs(Some(tasks_dir)).into_iter().find(|job| job.ticket_id.as_deref().is_some_and(|value| running_job_matches(value, needle)))
}

/// Running jobs: the shared records of this tasks directory (any process,
/// no wrapper needed; DEV-279) plus the `lotar-agent-wrapper` processes
/// running for it (DEV-349).
fn list_running_jobs(tasks_dir: Option<&std::path::Path>) -> Vec<RunningAgentJob> {
    let shown = tasks_dir.map(|dir| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()).to_string_lossy().into_owned());
    let jobs = tasks_dir
        .map(crate::services::agent_active_jobs::list)
        .unwrap_or_default()
        .into_iter()
        .map(|job| RunningAgentJob::from_record(job, shown.clone()))
        .collect();
    with_wrapper_processes(jobs, tasks_dir)
}

/// [`list_running_jobs`] for `agent list-running`: also a `t3` job whose
/// process exited, as its thread still runs (DEV-944).
fn list_still_running_jobs(tasks_dir: &std::path::Path) -> Vec<RunningAgentJob> {
    let shown = tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf()).to_string_lossy().into_owned();
    let jobs = crate::services::agent_active_jobs::list_still_running(tasks_dir)
        .into_iter()
        .map(|(job, orphaned)| RunningAgentJob { orphaned, ..RunningAgentJob::from_record(job, Some(shown.clone())) })
        .collect();
    with_wrapper_processes(jobs, Some(tasks_dir))
}

/// Running jobs of every tasks folder on this machine (DEV-763), with
/// [`list_still_running_jobs`]'s `t3` jobs.
fn list_running_jobs_everywhere() -> Vec<RunningAgentJob> {
    let jobs = crate::services::agent_active_jobs::list_all_still_running()
        .into_iter()
        .map(|(tasks_dir, job, orphaned)| RunningAgentJob {
            orphaned,
            ..RunningAgentJob::from_record(job, tasks_dir.map(|dir| dir.to_string_lossy().into_owned()))
        })
        .collect();
    with_wrapper_processes(jobs, None)
}

fn with_wrapper_processes(mut jobs: Vec<RunningAgentJob>, tasks_dir: Option<&std::path::Path>) -> Vec<RunningAgentJob> {
    for wrapper in list_wrapper_processes(tasks_dir) {
        let known = wrapper.job_id.is_some() && jobs.iter().any(|job| job.job_id == wrapper.job_id);
        if !known {
            jobs.push(wrapper);
        }
    }
    jobs
}

fn list_wrapper_processes(tasks_dir: Option<&std::path::Path>) -> Vec<RunningAgentJob> {
    // sysinfo 0.40 reports when the process list cannot be read; that is
    // treated as no wrapper processes, as on unsupported platforms before.
    let Ok(mut system) = System::new() else {
        return Vec::new();
    };
    // The command line is not refreshed by default; the wrapper's job and
    // ticket ids are read from it (DEV-279).
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::Always).with_exe(sysinfo::UpdateKind::OnlyIfNotSet),
    );

    system
        .processes()
        .iter()
        .filter_map(|(pid, process)| {
            if !is_wrapper_process(process) {
                return None;
            }
            if is_zombie_process(process) {
                return None;
            }
            let cmd: Vec<String> = process.cmd().iter().filter_map(|s| s.to_str().map(String::from)).collect();
            if runs_a_session_agent(&cmd) || tasks_dir.is_some_and(|dir| !wrapper_runs_in(&cmd, dir)) {
                return None;
            }
            let (job_id, ticket_id, runner) = parse_wrapper_metadata(&cmd);
            let tasks_dir = wrapper_tasks_dir(&cmd).map(|dir| dir.to_string_lossy().into_owned());
            Some(RunningAgentJob {
                pid: pid.as_u32(),
                owner_pid: None,
                job_id,
                ticket_id,
                runner,
                started_at: None,
                starting_since: None,
                tasks_dir,
                orphaned: false,
            })
        })
        .collect()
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
        // The instance answers 404 for a job it does not know.
        Err(crate::errors::LoTaRError::TaskNotFound(_)) => Ok(None),
        Err(error) => Err(error),
    })
}

/// Poll until the job is terminal and return it. Text output (follow
/// events and the final status lines) is skipped in JSON mode.
fn wait_for_job_completion(job_id: &str, follow: bool, timeout_seconds: Option<u64>, renderer: &OutputRenderer) -> Result<crate::api_types::AgentJob, String> {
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
            return Err(format!("Job '{}' not found", job_id));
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
            return Err(cancel_timed_out_job(job_id));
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

fn is_zombie_process(process: &sysinfo::Process) -> bool {
    // Avoid treating already-exited (zombie/defunct) processes as active jobs.
    // On macOS this often shows up as STAT=Z in ps output.
    matches!(process.status(), sysinfo::ProcessStatus::Zombie)
}

fn is_wrapper_process(process: &sysinfo::Process) -> bool {
    if let Some(name) = process.name().to_str()
        && is_wrapper_name(name)
    {
        return true;
    }
    if let Some(exe_name) = process.exe().and_then(|path| path.file_name()).and_then(|name| name.to_str())
        && is_wrapper_name(exe_name)
    {
        return true;
    }
    if let Some(cmd0) = process.cmd().first()
        && let Some(base) = std::path::Path::new(cmd0).file_name().and_then(|name| name.to_str())
        && is_wrapper_name(base)
    {
        return true;
    }
    false
}

fn is_wrapper_name(name: &str) -> bool {
    name == "lotar-agent-wrapper" || name == "lotar-agent-wrapper.exe"
}

/// Whether a wrapper runs a job of this tasks directory: another
/// worktree's wrapper for the same ticket ID is not this one's job. A
/// wrapper without `--tasks-dir` (an older lotar) is not counted; its job's
/// record is (DEV-367).
fn wrapper_runs_in(cmd: &[String], tasks_dir: &std::path::Path) -> bool {
    wrapper_tasks_dir(cmd).is_some_and(|dir| dir == tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf()))
}

/// Whether a wrapper runs a session's ACP agent (`--session`, DEV-1237):
/// that agent's job has its record, and the agent may outlive the job.
fn runs_a_session_agent(cmd: &[String]) -> bool {
    cmd.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--session")
}

/// The wrapper's `--tasks-dir` (before `--`), canonicalized when it
/// resolves; `None` for an older wrapper without the flag (DEV-805).
fn wrapper_tasks_dir(cmd: &[String]) -> Option<std::path::PathBuf> {
    let value = std::path::Path::new(cmd.iter().take_while(|arg| *arg != "--").skip_while(|arg| *arg != "--tasks-dir").nth(1)?);
    Some(value.canonicalize().unwrap_or_else(|_| value.to_path_buf()))
}

fn parse_wrapper_metadata(cmd: &[String]) -> (Option<String>, Option<String>, Option<String>) {
    let mut job_id = None;
    let mut ticket_id = None;
    let mut runner = None;
    let mut idx = 0;
    while idx < cmd.len() {
        let arg = &cmd[idx];
        if arg == "--" {
            break;
        }
        match arg.as_str() {
            "--job-id" => {
                job_id = cmd.get(idx + 1).cloned();
                idx += 2;
            }
            "--ticket-id" => {
                ticket_id = cmd.get(idx + 1).cloned();
                idx += 2;
            }
            "--runner" => {
                runner = cmd.get(idx + 1).cloned();
                idx += 2;
            }
            _ => {
                idx += 1;
            }
        }
    }
    (job_id, ticket_id, runner)
}

#[cfg(test)]
mod tests {
    use super::{extract_ticket_from_branch, parse_wrapper_metadata, running_job_matches, runs_a_session_agent, wrapper_runs_in, wrapper_tasks_dir};
    use std::path::Path;

    #[test]
    fn running_job_matches_accepts_padded_spellings() {
        assert!(running_job_matches("TP-1", "TP-001"));
        assert!(running_job_matches("TP-001", "TP-1"));
        assert!(!running_job_matches("TP-1", "TP-2"));
        assert!(!running_job_matches("abc", "TP-1"));
    }

    #[test]
    fn parses_wrapper_metadata() {
        let cmd = vec![
            "lotar-agent-wrapper".to_string(),
            "--job-id".to_string(),
            "job-1".to_string(),
            "--ticket-id".to_string(),
            "TEST-1".to_string(),
            "--runner".to_string(),
            "codex".to_string(),
            "--".to_string(),
            "codex".to_string(),
            "exec".to_string(),
        ];
        let (job_id, ticket_id, runner) = parse_wrapper_metadata(&cmd);
        assert_eq!(job_id.as_deref(), Some("job-1"));
        assert_eq!(ticket_id.as_deref(), Some("TEST-1"));
        assert_eq!(runner.as_deref(), Some("codex"));
    }

    #[test]
    fn wrappers_of_another_tasks_dir_are_not_counted() {
        let cmd: Vec<String> = ["lotar-agent-wrapper", "--job-id", "job-1", "--tasks-dir", "/work/a/.tasks", "--", "codex"].map(String::from).to_vec();
        assert!(wrapper_runs_in(&cmd, Path::new("/work/a/.tasks")));
        assert!(!wrapper_runs_in(&cmd, Path::new("/work/b/.tasks")));
        // A wrapper without the flag (an older lotar, such as another
        // worktree's test run) names no tasks directory and is no one's
        // job; its job's own record still counts (DEV-367).
        let legacy: Vec<String> = ["lotar-agent-wrapper", "--job-id", "job-1", "--", "codex"].map(String::from).to_vec();
        assert!(!wrapper_runs_in(&legacy, Path::new("/work/b/.tasks")));
    }

    #[test]
    fn a_session_agents_wrapper_is_no_job() {
        let session: Vec<String> = ["lotar-agent-wrapper", "--session", "lotar-DEV-1-fix", "--", "antigravity", "acp"].map(String::from).to_vec();
        assert!(runs_a_session_agent(&session));
        let job: Vec<String> = ["lotar-agent-wrapper", "--job-id", "job-1", "--", "agent", "--session", "x"].map(String::from).to_vec();
        assert!(!runs_a_session_agent(&job), "the command's own arguments after `--` don't count");
    }

    #[test]
    fn wrapper_rows_show_their_tasks_dir() {
        let cmd: Vec<String> =
            ["lotar-agent-wrapper", "--job-id", "job-1", "--tasks-dir", "/work/a/.tasks", "--", "codex", "--tasks-dir", "/x"].map(String::from).to_vec();
        assert_eq!(wrapper_tasks_dir(&cmd).as_deref(), Some(Path::new("/work/a/.tasks")));
        // An older wrapper names none (shown as `-`); the agent's own
        // arguments after `--` don't count.
        let legacy: Vec<String> = ["lotar-agent-wrapper", "--job-id", "job-1", "--", "codex", "--tasks-dir", "/x"].map(String::from).to_vec();
        assert_eq!(wrapper_tasks_dir(&legacy), None);
    }

    #[test]
    fn extracts_ticket_from_branch() {
        assert_eq!(extract_ticket_from_branch("agent/TEST-1", "agent/"), "TEST-1");
        assert_eq!(extract_ticket_from_branch("agent/PROJ-42", "agent/"), "PROJ-42");
        assert_eq!(extract_ticket_from_branch("custom-prefix/ABC-1", "custom-prefix/"), "ABC-1");
        // Edge case: no match falls back to full branch name
        assert_eq!(extract_ticket_from_branch("main", "agent/"), "main");
    }
}
