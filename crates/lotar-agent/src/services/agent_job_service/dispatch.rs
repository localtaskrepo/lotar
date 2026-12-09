//! Starts pending jobs from the queue and tracks the merge slot.

use super::*;

/// Start the waiting jobs that have a free slot, in queue order.
pub(super) fn process_pending_queue() {
    // From the slot checks until the started jobs' records are saved, no
    // other start takes this Mac's slots, in any process (DEV-978). A queue
    // folder whose lock is busy waits for the next round.
    let dirs: HashSet<std::path::PathBuf> =
        JOB_REGISTRY.lock().map(|registry| registry.pending_queue.iter().map(|pending| pending.tasks_dir.clone()).collect()).unwrap_or_default();
    let locks: Vec<_> = dirs.iter().filter_map(|dir| crate::services::agent_active_jobs::lock_mac_slots(dir).map(|lock| (dir.clone(), lock))).collect();
    let locked: HashSet<&std::path::Path> = locks.iter().map(|(dir, _)| dir.as_path()).collect();
    let mut setups = Vec::new();
    let started: Vec<PendingJob> = {
        let Ok(mut registry) = JOB_REGISTRY.lock() else {
            return;
        };
        let mut started = Vec::new();
        loop {
            let merge_busy = has_dispatched_merge_job(&registry);
            // A config that can't be read keeps the job waiting.
            // Short of memory or disk, the job waits too (a merge job passes
            // the disk gate); the queue watch reads them again every 30 s
            // (DEV-623, DEV-837). The disk gate only reads here: the watch
            // removes idle builds outside this lock. A paused queue holds the
            // jobs in its scope until it ends, but one of them takes its due
            // try when no queue entry waits for it (DEV-604).
            // Whether a merge would wait for the check lock, asked once a
            // pass: the first merge asked keeps its place in the lock's line.
            let lock_looked = std::cell::Cell::new(None::<bool>);
            let next =
                registry.pending_queue.iter().enumerate().filter(|(_, pending)| locked.contains(pending.tasks_dir.as_path())).find_map(|(index, pending)| {
                    let pauses = AgentQueueService::pauses(&pending.tasks_dir);
                    let mut profile = pending.profile.clone();
                    if let Some(selection) =
                        t3_default_for_holds(&pending.tasks_dir, &profile, &pauses, pending.config.agent_provider_gate.max_parallel_jobs > 0)
                    {
                        selection.apply(&mut profile);
                    }
                    let scope = JobScope { provider: job_provider(&profile), ..pending.scope.clone() };
                    // A merge that would wait for the machine's check lock
                    // waits; one placed on an agent host below takes the
                    // host's lock instead, unless lotar's own merge runs
                    // checks here first (DEV-1137). Asked once it is placed,
                    // so only a merge nothing else holds keeps its place in
                    // the lock's line (DEV-1192).
                    if pending.is_merge_job && merge_busy {
                        return None;
                    }
                    let lock_gated = pending.is_merge_job && AgentJobService::merge_takes_check_lock(&pending.tasks_dir, &pending.ticket_id);
                    let checks_here_first = lock_gated && AgentJobService::merge_checks_here_first(&pending.tasks_dir, &pending.ticket_id);
                    let lock_waits = || {
                        let waits = lock_looked
                            .get()
                            .unwrap_or_else(|| AgentJobService::merge_waits_for_check_lock(&pending.tasks_dir, &pending.ticket_id, false, true).is_some());
                        lock_looked.set(Some(waits));
                        waits
                    };
                    // The provider's slot under the machine's ledger, so another
                    // tasks folder's worker counts it (DEV-987). Taken before the
                    // held try, which holds the ledger while it places the job.
                    // A full provider sends the job to a fallback with a free
                    // slot (DEV-1085).
                    let mut slots = crate::services::provider_gate::ProviderSlots::admit(&pending.tasks_dir, &own_providers(&registry));
                    // A `queue: first` job doesn't wait behind the claims of
                    // other `first` entries (DEV-1243).
                    slots.set_first(profile_first(&profile));
                    let choice = registry
                        .jobs
                        .get(&pending.job_id)
                        .and_then(|state| {
                            let kept_off = FallbackKeptOff::of(state.fallback_not_before.as_deref(), &state.fallback_limited);
                            let req = state.request.as_ref().filter(|_| kept_off != FallbackKeptOff::All)?;
                            Some(provider_fallback(
                                &pending.tasks_dir,
                                req,
                                &profile,
                                &scope,
                                &pauses,
                                FallbackWaits { own_wait: None, kept_off },
                                Some(&slots),
                            ))
                        })
                        .unwrap_or_default();
                    let fallback = choice.entry.map(|entry| (choice.why.unwrap_or_default(), entry));
                    let scope = fallback
                        .as_ref()
                        .map_or_else(|| scope.clone(), |(_, fallback)| JobScope { provider: fallback_provider(&profile, fallback), ..scope.clone() });
                    // A provider full on the Mac leaves the profile's agent
                    // host, whose jobs count against its `max_jobs` (DEV-1101).
                    let provider_free = slots.reserve(&pending.tasks_dir, &pending.ticket_id, &scope.provider);
                    drop(slots);
                    // A Mac held by memory or CPU starts the job only on its
                    // profile's agent host; a held disk keeps it waiting (DEV-978).
                    let place = || {
                        let light = pending.profile.light && !pending.is_merge_job;
                        let placed = if mac_held(&pending.tasks_dir, pending.is_merge_job, light) {
                            host_takes_held(&pending.tasks_dir, pending.is_merge_job, light)
                                && host_while_held(&pending.tasks_dir, &pending.ticket_id, pending.agent.as_deref(), &pending.job_id)
                        } else if !provider_free {
                            host_while_held(&pending.tasks_dir, &pending.ticket_id, pending.agent.as_deref(), &pending.job_id)
                        } else {
                            matches!(
                                host_or_wait(&registry, &pending.tasks_dir, &pending.ticket_id, pending.agent.as_deref(), &pending.job_id, light),
                                Ok(None)
                            )
                        };
                        // On this Mac, a merge waits for its check lock.
                        let on_host = crate::services::agent_hosts::job_host(&pending.job_id).is_some();
                        if placed && lock_gated && (checks_here_first || !on_host) && lock_waits() {
                            crate::services::agent_hosts::release(&pending.job_id);
                            return false;
                        }
                        placed
                    };
                    let starts = if pauses.iter().any(|pause| pause.holds(&scope)) {
                        AgentQueueService::take_held_try(
                            &pending.tasks_dir,
                            &pending.ticket_id,
                            &scope,
                            |ticket| registry.active_by_ticket.contains_key(ticket) && !registry.pending_queue.iter().any(|queued| queued.ticket_id == ticket),
                            place,
                        )
                    } else {
                        place()
                    };
                    if !starts || crate::services::agent_hosts::job_host(&pending.job_id).is_some() {
                        crate::services::provider_gate::release(&pending.tasks_dir, &pending.ticket_id, None);
                    }
                    starts.then_some((index, fallback, scope, profile))
                });
            let Some((mut pending, fallback, scope, profile)) =
                next.and_then(|(index, fallback, scope, profile)| Some((registry.pending_queue.remove(index)?, fallback, scope, profile)))
            else {
                break;
            };
            pending.profile = profile;
            if let Some((why, fallback)) = fallback {
                if let Some(state) = registry.jobs.get_mut(&pending.job_id) {
                    if state.unrouted_request.is_none() {
                        state.unrouted_request = state.request.clone();
                    }
                    state.fallback_note = Some(usage_fallback_note(pending.agent.as_deref(), &fallback, &why));
                    if let Some(req) = state.request.as_mut() {
                        AgentJobService::apply_fallback_request(req, &fallback);
                    }
                }
                pending.profile.provider = Some(fallback.provider);
                pending.profile.model = Some(fallback.model);
                pending.profile.session = Some(crate::config::types::AgentSession::Fresh);
                switch_headless_runner(&mut pending.profile);
                if let Ok(kind) = pending.profile.runner.parse::<AgentRunnerKind>() {
                    pending.runner_kind = kind;
                }
            }
            if let Some(state) = registry.jobs.get_mut(&pending.job_id) {
                state.record.runner = pending.runner_kind.as_str().to_string();
                state.record.model = pending.profile.model.clone();
                state.scope = scope;
            }
            crate::services::agent_active_jobs::unregister_queued(&pending.tasks_dir, &pending.job_id);
            registry.running_count += 1;
            setups.extend(setup_record(&registry, &pending.job_id, &pending.ticket_id).map(|record| (pending.tasks_dir.clone(), record)));
            started.push(pending);
        }
        started
    };
    for (tasks_dir, record) in &setups {
        crate::services::agent_active_jobs::register(tasks_dir, record);
    }
    drop(locks);

    // Start the jobs outside the lock
    for pending in started {
        thread::spawn(move || {
            let (prompt, user_prompt) = pending.current_prompt();
            run_job(pending.job_id, pending.runner_kind, pending.profile, pending.tasks_dir, pending.ticket_id, prompt, user_prompt, pending.config);
        });
    }
}

pub(super) static QUEUE_WATCHED: AtomicBool = AtomicBool::new(false);
pub(super) const QUEUE_WATCH_INTERVAL: Duration = Duration::from_millis(500);

/// A job of another process frees a slot without telling this one: while
/// jobs wait in this process's queue, look for a free slot (DEV-646).
pub(super) fn watch_pending_queue() {
    if QUEUE_WATCHED.swap(true, Ordering::SeqCst) {
        return;
    }
    let waiting = || JOB_REGISTRY.lock().is_ok_and(|registry| !registry.pending_queue.is_empty());
    thread::spawn(move || {
        loop {
            thread::sleep(QUEUE_WATCH_INTERVAL);
            // Idle builds go before the disk gate holds, outside the lock (DEV-837).
            let disk_gated: HashSet<std::path::PathBuf> = JOB_REGISTRY
                .lock()
                .map(|registry| registry.pending_queue.iter().filter(|pending| !pending.is_merge_job).map(|pending| pending.tasks_dir.clone()).collect())
                .unwrap_or_default();
            for tasks_dir in disk_gated {
                crate::services::disk_gate::clean(&tasks_dir);
            }
            process_pending_queue();
            if waiting() {
                continue;
            }
            QUEUE_WATCHED.store(false, Ordering::SeqCst);
            // A job queued meanwhile found the watch still running.
            if !waiting() || QUEUE_WATCHED.swap(true, Ordering::SeqCst) {
                return;
            }
        }
    });
}

/// A merge job holds the merge slot from its dispatch on, also while it
/// still sets up its worktree (status queued), except while it waits for
/// its CI run (DEV-1079).
pub(super) fn has_dispatched_merge_job(registry: &JobRegistry) -> bool {
    registry.jobs.iter().any(|(id, state)| holds_merge_slot(state) && !registry.pending_queue.iter().any(|pending| &pending.job_id == id))
}

pub(super) fn has_active_merge_job(registry: &JobRegistry) -> bool {
    registry.jobs.values().any(holds_merge_slot)
}

/// A queued or running merge job, unless it waits for its CI run.
pub(super) fn holds_merge_slot(state: &AgentJobState) -> bool {
    state.record.is_merge_job && !state.waits_on_ci && matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running)
}

/// The merge job `job_id` waits for its CI run: it frees the merge slot for
/// the next merge (DEV-1079).
pub(in crate::services) fn free_merge_slot(job_id: &str) {
    update_job(job_id, |state| state.waits_on_ci = true);
    process_pending_queue();
}

/// The merge job `job_id` takes the merge slot back after its CI run, so
/// merges land one at a time: `false` while another merge job holds it.
pub(in crate::services) fn take_merge_slot_back(job_id: &str) -> bool {
    let Ok(mut registry) = JOB_REGISTRY.lock() else {
        return true;
    };
    // Its own job doesn't count: it waits on CI.
    if has_dispatched_merge_job(&registry) {
        return false;
    }
    if let Some(state) = registry.jobs.get_mut(job_id) {
        state.waits_on_ci = false;
    }
    true
}

/// A job of profile `merge`, or one without a profile on a ticket in
/// `Merging`. Another profile's job stays its own kind on a Merging ticket:
/// a merge's `job_failed` retry assigns `@fix` and leaves the status
/// (DEV-886), and a review can run after the ticket moved on (DEV-566).
pub(super) fn is_merge_job_candidate(task: &crate::api_types::TaskDTO, agent_profile: Option<&str>) -> bool {
    match agent_profile.map(str::trim).filter(|profile| !profile.is_empty()) {
        Some(profile) => is_merge_profile(Some(profile)),
        None => task.status.as_str().eq_ignore_ascii_case("Merging"),
    }
}
