//! `agent queue`, `agent plan`, `agent usage` and the queue worker.

use super::*;
use crate::errors::LoTaRResult;

impl AgentHandler {
    /// `lotar agent plan` (DEV-1457): the budget planner's plan; `--start`
    /// also starts what it admits.
    pub(super) fn plan(args: &AgentPlanArgs, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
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
    pub(super) fn usage(args: AgentUsageArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        use crate::services::agent_usage_history::{UsageQuery, records_in, ticket_and_earlier_ids, usage_report};
        // A project whose folder is gone still has its jobs in the history (DEV-2535).
        let in_history = |name: &str| records_in(&resolver.path).iter().any(|job| job.project.as_deref().is_some_and(|own| own.eq_ignore_ascii_case(name)));
        let project = project
            .map(|name| {
                let name = name.trim();
                crate::utils::project::existing_project(name, &resolver.path)
                    .or_else(|unknown| if in_history(name) { Ok(name.to_string()) } else { Err(unknown) })
            })
            .transpose()?;
        let project = project.as_deref();
        let mut query = UsageQuery::parse(Some(&args.by), args.split.as_deref(), project, args.since.as_deref(), args.until.as_deref())?;
        if let Some(ticket) = args.ticket {
            query.tickets = ticket_and_earlier_ids(&resolver.path, &resolve_number(ticket, project, resolver)?);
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
        // Likewise where no job reported tokens; a reported 0 stays 0 (DEV-1999).
        let tokens = |jobs: u64, count: u64| if jobs == 0 { "-".to_string() } else { count.to_string() };
        let cells = |key: &str, split: Option<&str>, totals: &crate::api_types::AgentUsageTotals| {
            let mut row = vec![key.to_string()];
            if report.split.is_some() {
                row.push(split.unwrap_or("").to_string());
            }
            row.extend([
                totals.jobs.to_string(),
                totals.failed.to_string(),
                tokens(totals.metered_jobs, totals.input_tokens),
                tokens(totals.metered_jobs, totals.cached_input_tokens),
                tokens(totals.metered_jobs, totals.output_tokens),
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
        let (metered, agent_jobs) = (report.totals.metered_jobs, report.totals.agent_jobs);
        if metered > 0 && metered < agent_jobs {
            renderer.emit_raw_stdout(format_args!("Tokens: reported by {metered} of {agent_jobs} agent jobs."));
        }
        Ok(())
    }

    pub(super) fn queue(args: AgentQueueArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
        let tasks_dir = &resolver.path;

        match args.action {
            Some(AgentQueueAction::Flush) => {
                let count = AgentQueueService::flush(tasks_dir)?;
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
                let ticket = resolve_number(ticket, project, resolver)?;
                let removed = AgentQueueService::remove(tasks_dir, &ticket)?;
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
                    (true, _, _) if args.machine => AgentQueueMove::Machine,
                    (true, _, _) => AgentQueueMove::First,
                    (_, true, _) => AgentQueueMove::Up,
                    (_, _, true) => AgentQueueMove::Down,
                    _ => AgentQueueMove::Last,
                };
                let ticket = resolve_number(args.ticket, project, resolver)?;
                let moved = AgentQueueService::move_entry(tasks_dir, &ticket, args.agent.as_deref(), to)?;
                if matches!(renderer.format, OutputFormat::Json) {
                    // The same answer as `POST /api/agent-queue/move`.
                    let overview = AgentQueueService::overview(tasks_dir)?;
                    renderer.emit_json(&moved.to_api(&overview));
                } else {
                    renderer.emit_success(format!(
                        "Moved {} ({} {}) to place {} of {}{}.",
                        moved.entry.ticket_id,
                        moved.entry.kind(),
                        if moved.entry.agent.is_empty() { moved.entry.runner.clone().unwrap_or_default() } else { format!("@{}", moved.entry.agent) },
                        moved.position,
                        moved.total,
                        if moved.entry.machine { ", before other folders' jobs on this machine" } else { "" }
                    ));
                }
                Ok(())
            }
            Some(AgentQueueAction::Resume) => {
                let outcome = AgentQueueService::resume(tasks_dir)?;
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
                        "started_by_server": outcome.server,
                        "worker_state": state.as_str(),
                        "error": outcome.error,
                    }));
                } else if let Some(err) = &outcome.error {
                    renderer.emit_warning(format!("Cannot start the queue worker: {err}; {pending} entries wait in the queue."));
                } else if let Some(pid) = outcome.server {
                    renderer.emit_notice(format!(
                        "This command runs in macOS's background class, so `lotar serve` (pid {pid}) starts the queue worker, within 30 seconds or so; {pending} entries wait in the queue."
                    ));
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
                AgentQueueService::set_holds(tasks_dir, single.into_iter().chain(batch).collect())?;
                let overview = AgentQueueService::overview(tasks_dir)?;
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
                let overview = AgentQueueService::overview(tasks_dir)?;
                let (stats, state, reason, memory) = (&overview.stats, overview.state, &overview.reason, &overview.memory);
                let load_paused = crate::services::load_supervisor::paused();
                let queue = overview.to_api();
                let background = AgentQueueService::background_worker(tasks_dir);

                if matches!(renderer.format, OutputFormat::Json) {
                    let in_memory: Vec<_> = overview
                        .in_memory
                        .iter()
                        .map(|job| {
                            serde_json::json!({
                                "ticket_id": job.ticket_id,
                                "job_id": job.job_id,
                                "agent": job.agent.as_deref().unwrap_or_default(),
                                "queued_at": job.queued_at,
                                "owner_pid": job.owner_pid,
                                "waits_for": job.waits_for(),
                            })
                        })
                        .collect();
                    renderer.emit_json(&serde_json::json!({
                        "pending": queue.pending,
                        "queued_in_memory": in_memory,
                        "waiting_for_prerequisites": queue.waiting_for_prerequisites,
                        "worker_running": state == WorkerState::Active,
                        "worker_state": state.as_str(),
                        "worker_background": background.map(crate::services::worker_priority::BackgroundWorker::to_json),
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
                if let Some(background) = background {
                    renderer.emit_warning(format!("Priority: {}", background.reason()));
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
                    if overview.in_memory.is_empty() {
                        renderer.emit_notice("No pending entries in queue.");
                    }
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
                            } else if entry.machine {
                                "machine"
                            } else if entry.pinned {
                                "kept"
                            } else {
                                "-"
                            },
                            queued.waits_for
                        ));
                    }
                }
                if !overview.in_memory.is_empty() {
                    renderer.emit_notice("Queued in a lotar process's memory (that process starts them):");
                    renderer.emit_raw_stdout(format_args!("ticket\tjob\tagent\tqueued_at\twaits_for"));
                    for job in &overview.in_memory {
                        renderer.emit_raw_stdout(format_args!(
                            "{}\t{}\t{}\t{}\t{}",
                            job.ticket_id,
                            job.job_id,
                            job.agent.as_deref().unwrap_or_default(),
                            job.queued_at.as_deref().unwrap_or("-"),
                            job.waits_for()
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

    pub(super) fn worker(_args: AgentWorkerArgs, resolver: &TasksDirectoryResolver) -> LoTaRResult<()> {
        AgentJobService::set_orchestrator_mode(crate::services::agent_job_service::AgentOrchestratorMode::Worker);
        let tasks_dir = resolver.path.as_path();
        if AgentQueueService::run_worker_process(tasks_dir)? {
            return Ok(());
        }
        // A served folder's queue runs in its `lotar serve` instance's worker (DEV-1145).
        let folders = crate::services::instance::worker_folders(tasks_dir);
        if folders.len() > 1 {
            return Err(format!("The queue worker of the lotar serve instance of {} runs this folder's queue already", folders[0].display()).into());
        }
        Ok(())
    }
}
