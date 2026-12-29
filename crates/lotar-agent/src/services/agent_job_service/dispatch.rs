//! Starts pending jobs from the queue and tracks the merge slot.

use super::*;
use crate::config::AgentConfigExt;

/// Start the waiting jobs that have a free slot, in queue order.
pub(super) fn process_pending_queue() {
    // From the slot checks until the started jobs' records are saved, no
    // other start takes this machine's slots, in any process or tasks folder
    // (DEV-978, DEV-1267). While the lock is busy, the jobs wait for the
    // next round.
    if JOB_REGISTRY.lock().is_ok_and(|registry| registry.pending_queue.is_empty()) {
        return;
    }
    cancel_stale_pending_jobs();
    let Some(lock) = crate::services::agent_active_jobs::lock_mac_slots() else {
        return;
    };
    let mut setups = Vec::new();
    let mut unqueued = Vec::new();
    let started: Vec<PendingJob> = {
        let Ok(mut registry) = JOB_REGISTRY.lock() else {
            return;
        };
        let mut started = Vec::new();
        loop {
            // One reading of the machine's job records and configs decides
            // for all waiting jobs (DEV-1867): under the slot lock no other
            // start adds a record, and one that ends meanwhile frees its
            // slot for the next pass. Each started job begins a new reading.
            let _reads = crate::services::agent_active_jobs::read_once();
            // A config that can't be read keeps the job waiting.
            // Short of memory or disk, the job waits too (a merge job passes
            // the disk gate); the queue watch reads them again every 30 s
            // (DEV-623, DEV-837). The disk gate only reads here: the watch
            // removes idle builds outside this lock. A paused queue holds the
            // jobs in its scope until it ends, but one of them takes its due
            // try when no queue entry waits for it (DEV-604).
            // Whether a merge would wait for the check lock, asked once a
            // pass: the first merge asked keeps its place in the lock's line.
            // A running merge of its own tasks folder is asked per merge: it
            // doesn't hold another repository's.
            let lock_looked = std::cell::Cell::new(None::<bool>);
            // The profile, runner and fallbacks as the config says now, not
            // as when the job was queued (DEV-1381).
            let mut configs = HashMap::new();
            let next = registry.pending_queue.iter().enumerate().find_map(|(index, pending)| {
                let pauses = AgentQueueService::pauses(&pending.tasks_dir);
                let state = registry.jobs.get(&pending.job_id);
                let current = state
                    .and_then(|state| pending.current_profile(state.request.as_ref()?, state.queue_entry.as_ref(), &mut configs))
                    .unwrap_or_else(|| (pending.config.clone(), pending.profile.clone(), pending.runner_kind));
                let (config, mut profile, runner_kind) = current;
                if let Some(selection) = runner_backend_named(&profile.runner).default_model(
                    &pending.tasks_dir,
                    &profile,
                    &pauses,
                    config.agent().agent_provider_gate.max_parallel_jobs > 0,
                ) {
                    selection.apply(&mut profile);
                }
                let providers = ProviderRegistry::of(&config);
                let scope = JobScope {
                    commits: job_commits_with(&config, &profile),
                    provider: job_provider(&providers, &profile),
                    runner: profile.runner.clone(),
                    ..pending.scope.clone()
                };
                // A merge that would wait for the machine's check lock
                // waits; one placed on an agent host below takes the
                // host's lock instead, unless lotar's own merge runs
                // checks here first (DEV-1137). Asked once it is placed,
                // so only a merge nothing else holds keeps its place in
                // the lock's line (DEV-1192).
                if pending.is_merge_job && merge_slot_holder(&registry, &pending.tasks_dir).is_some() {
                    return None;
                }
                let lock_gated = pending.is_merge_job && AgentJobService::merge_takes_check_lock(&pending.tasks_dir, &pending.ticket_id);
                let checks_here_first = lock_gated && AgentJobService::merge_checks_here_first(&pending.tasks_dir, &pending.ticket_id);
                let lock_waits = || {
                    if AgentJobService::waits_for_folders_merge(&pending.tasks_dir).is_some() {
                        return true;
                    }
                    let waits = lock_looked
                        .get()
                        .unwrap_or_else(|| AgentJobService::waits_in_check_lock_line(&pending.tasks_dir, &pending.ticket_id, false, true).is_some());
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
                slots.set_rank(profile_rank(&profile));
                let choice = state
                    .and_then(|state| {
                        let kept_off = FallbackKeptOff::of(state.fallback_not_before.as_deref(), &state.fallback_limited);
                        let req = state.request.as_ref().filter(|_| kept_off != FallbackKeptOff::All)?;
                        Some(provider_fallback(&providers, req, &profile, &scope, &pauses, FallbackWaits { own_wait: None, kept_off }, Some(&slots)))
                    })
                    .unwrap_or_default();
                let fallback = choice.entry.map(|entry| (choice.why.unwrap_or_default(), entry));
                let scope = fallback
                    .as_ref()
                    .map_or_else(|| scope.clone(), |(_, fallback)| JobScope { provider: fallback_provider(&providers, &profile, fallback), ..scope.clone() });
                // A provider full on the Mac leaves the profile's agent
                // host, whose jobs count against its `max_jobs` (DEV-1101).
                let provider_free = slots.reserve(&pending.tasks_dir, &pending.ticket_id, &scope.provider);
                drop(slots);
                // A Mac held by memory or CPU starts the job only on its
                // profile's agent host; a held disk keeps it waiting (DEV-978).
                let place = || {
                    let light = profile.light && !pending.is_merge_job;
                    let placed = if mac_held(&pending.tasks_dir, pending.is_merge_job, light) {
                        host_takes_held(&pending.tasks_dir, pending.is_merge_job, light)
                            && host_while_held(&pending.tasks_dir, &pending.ticket_id, pending.agent.as_deref(), &pending.job_id)
                    } else if !provider_free {
                        host_while_held(&pending.tasks_dir, &pending.ticket_id, pending.agent.as_deref(), &pending.job_id)
                    } else {
                        matches!(
                            host_or_wait(
                                &registry,
                                &pending.tasks_dir,
                                &pending.ticket_id,
                                pending.agent.as_deref(),
                                &pending.job_id,
                                light,
                                profile_rank(&profile)
                            ),
                            Ok(None)
                        )
                    };
                    // On this machine, a merge waits for its check lock.
                    let on_host = job_host(&pending.job_id).is_some();
                    if placed && lock_gated && (checks_here_first || !on_host) && lock_waits() {
                        release_host(&pending.job_id);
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
                if !starts || job_host(&pending.job_id).is_some() {
                    crate::services::provider_gate::release(&pending.tasks_dir, &pending.ticket_id, None);
                }
                starts.then_some((index, fallback, scope, (config, profile, runner_kind)))
            });
            let Some((mut pending, fallback, scope, (config, profile, runner_kind))) =
                next.and_then(|(index, fallback, scope, current)| Some((registry.pending_queue.remove(index)?, fallback, scope, current)))
            else {
                break;
            };
            pending.config = config;
            pending.profile = profile;
            pending.runner_kind = runner_kind;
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
                switch_headless_runner(&ProviderRegistry::of(&pending.config), &mut pending.profile);
                if let Ok(kind) = pending.profile.runner.parse::<AgentRunnerKind>() {
                    pending.runner_kind = kind;
                }
            }
            if let Some(state) = registry.jobs.get_mut(&pending.job_id) {
                state.record.runner = pending.runner_kind.as_str().to_string();
                state.record.model = pending.profile.model.clone();
                state.record.effort = pending.profile.effort.clone();
                state.scope = scope;
            }
            unqueued.push((pending.tasks_dir.clone(), pending.job_id.clone()));
            registry.running_count += 1;
            setups.extend(setup_record(&registry, &pending.job_id, &pending.ticket_id).map(|record| (pending.tasks_dir.clone(), record)));
            started.push(pending);
        }
        started
    };
    // File work outside the job registry's lock, still under the slot
    // locks: another process counts the job as queued until it counts it
    // as running (DEV-1207).
    for (tasks_dir, record) in &setups {
        crate::services::agent_active_jobs::register(tasks_dir, record);
        if record.merge {
            crate::services::agent_active_jobs::mark_merge_slot(tasks_dir, &record.job_id, &record.ticket_id);
        }
    }
    for (tasks_dir, job_id) in &unqueued {
        crate::services::agent_active_jobs::unregister_queued(tasks_dir, job_id);
    }
    drop(lock);

    // Start the jobs outside the lock
    for pending in started {
        thread::spawn(move || {
            let (prompt, user_prompt) = pending.current_prompt();
            run_job(pending.job_id, pending.runner_kind, pending.profile, pending.tasks_dir, pending.ticket_id, prompt, user_prompt, pending.config);
        });
    }
}

/// Cancel the waiting jobs whose ticket moved on while they waited: it is
/// gone, done or an Epic, carries a blocking review for a merge, or went to
/// another agent profile, as the queue file's worker drops such entries
/// (DEV-566, DEV-843, DEV-1438). Their log and the Agents page say why.
fn cancel_stale_pending_jobs() {
    let waiting: Vec<String> =
        JOB_REGISTRY.lock().map(|registry| registry.pending_queue.iter().map(|pending| pending.job_id.clone()).collect()).unwrap_or_default();
    for job_id in waiting {
        // A cancel starts the next jobs and checks them first: this one may
        // be gone meanwhile.
        let Some((tasks_dir, entry, req, assignee_at_queue)) = JOB_REGISTRY.lock().ok().and_then(|registry| {
            let pending = registry.pending_queue.iter().find(|pending| pending.job_id == job_id)?;
            let req = registry.jobs.get(&job_id).and_then(|state| state.request.clone()).unwrap_or_else(|| pending.queued_as.request());
            Some((pending.tasks_dir.clone(), pending.queued_as.clone(), req, pending.assignee_at_queue.clone()))
        }) else {
            continue;
        };
        // One queued for the assignee goes as when an update takes it off
        // the ticket (DEV-1648): the change came from another process, or its
        // update hasn't got to its hook yet.
        if entry.for_assignee
            && let Some(text) = crate::services::agent_queue_service::unwanted_text(&tasks_dir, &entry)
        {
            crate::services::agent_queue_service::drop_for_change(&tasks_dir, &entry, &job_id, &text);
            continue;
        }
        let Some(reason) = crate::services::agent_queue_service::held_job_refusal(&tasks_dir, &entry, &req, assignee_at_queue.as_deref()) else {
            continue;
        };
        update_job(&job_id, |state| state.record.last_message = Some(reason.clone()));
        let _ = AgentJobService::cancel_job(&job_id);
    }
}

pub(super) static QUEUE_WATCHED: AtomicBool = AtomicBool::new(false);
/// A job queued while the watch runs: look at once, not after the backoff.
static QUEUE_WATCH_NUDGED: AtomicBool = AtomicBool::new(false);
pub(super) const QUEUE_WATCH_INTERVAL: Duration = Duration::from_millis(500);
/// A pass costs about 45 ms of CPU per waiting job (config, trust, provider
/// ledger), so a queue that stays blocked, say by the memory gate, is looked
/// at less often, up to this (DEV-1386).
pub(super) const QUEUE_WATCH_MAX_INTERVAL: Duration = Duration::from_secs(5);
/// The longest wait after a slow pass.
const QUEUE_WATCH_MAX_REST: Duration = Duration::from_secs(30);

/// The wait before the next pass: back to the shortest once the queue moved,
/// else twice as long, up to the longest. After a slow `pass`, as on a busy
/// machine, five times as long as it took, so the watch stays under 20 % busy
/// (DEV-1867).
pub(super) fn next_queue_watch_interval(interval: Duration, moved: bool, pass: Duration) -> Duration {
    let next = if moved { QUEUE_WATCH_INTERVAL } else { (interval * 2).min(QUEUE_WATCH_MAX_INTERVAL) };
    next.max((pass * 5).min(QUEUE_WATCH_MAX_REST))
}

/// A job of another process frees a slot without telling this one: while
/// jobs wait in this process's queue, look for a free slot (DEV-646). This
/// process's own job ends and newly queued jobs look at once.
pub(super) fn watch_pending_queue() {
    if QUEUE_WATCHED.swap(true, Ordering::SeqCst) {
        QUEUE_WATCH_NUDGED.store(true, Ordering::SeqCst);
        return;
    }
    let queued = || JOB_REGISTRY.lock().map(|registry| registry.pending_queue.len()).unwrap_or_default();
    thread::spawn(move || {
        let mut interval = QUEUE_WATCH_INTERVAL;
        let mut waited = Duration::ZERO;
        loop {
            thread::sleep(QUEUE_WATCH_INTERVAL);
            waited += QUEUE_WATCH_INTERVAL;
            let nudged = QUEUE_WATCH_NUDGED.swap(false, Ordering::SeqCst);
            if waited < interval && !nudged {
                continue;
            }
            waited = Duration::ZERO;
            let before = queued();
            let pass = std::time::Instant::now();
            // Idle builds go before the disk gate holds, outside the lock (DEV-837):
            // the launch gates free what they can (DEV-1212).
            let disk_gated: HashSet<std::path::PathBuf> = JOB_REGISTRY
                .lock()
                .map(|registry| registry.pending_queue.iter().filter(|pending| !pending.is_merge_job).map(|pending| pending.tasks_dir.clone()).collect())
                .unwrap_or_default();
            for tasks_dir in disk_gated {
                crate::services::launch_gate::relieve(&tasks_dir);
            }
            process_pending_queue();
            interval = next_queue_watch_interval(interval, nudged || queued() != before, pass.elapsed());
            if queued() > 0 {
                continue;
            }
            QUEUE_WATCHED.store(false, Ordering::SeqCst);
            // A job queued meanwhile found the watch still running.
            if queued() == 0 || QUEUE_WATCHED.swap(true, Ordering::SeqCst) {
                return;
            }
        }
    });
}

/// Whether merges of the two tasks folders share a merge slot: they land in
/// the same repository, also from two tasks folders or linked worktrees of
/// it (DEV-1671). A folder whose repository can't be determined shares
/// every slot.
pub(super) fn shares_merge_slot(tasks_dir: &std::path::Path, other: &std::path::Path) -> bool {
    tasks_dir == other || same_repository(tasks_dir, other).unwrap_or(true)
}

/// Whether the two tasks folders are in one repository; `None` when that of
/// one can't be determined.
fn same_repository(tasks_dir: &std::path::Path, other: &std::path::Path) -> Option<bool> {
    let repository = |dir: &std::path::Path| resolve_repo_root(dir).and_then(|root| crate::workspace::git_common_dir(&root));
    Some(repository(tasks_dir)? == repository(other)?)
}

/// The recorded merge slots of the repository of `tasks_dir`, whichever lotar
/// process's merge holds them. A folder whose repository can't be
/// determined shares only its own here: such a folder of another process,
/// a test's for one, must not hold back every merge on the machine.
fn recorded_merge_slots(tasks_dir: &std::path::Path) -> impl Iterator<Item = crate::services::agent_active_jobs::MergeSlot> {
    let tasks_dir = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
    crate::services::agent_active_jobs::merge_slots(&tasks_dir)
        .into_iter()
        .filter(move |slot| slot.tasks_dir == tasks_dir || same_repository(&tasks_dir, &slot.tasks_dir) == Some(true))
}

/// The ticket whose merge holds the merge slot of `tasks_dir` in another lotar
/// process: `lotar serve` and the queue worker both run merges (DEV-2205).
pub(super) fn merge_elsewhere(tasks_dir: &std::path::Path) -> Option<String> {
    recorded_merge_slots(tasks_dir).find(|slot| slot.owner_pid != std::process::id()).map(|slot| slot.ticket_id)
}

/// The ticket whose merge holds the merge slot of `tasks_dir` in any lotar
/// process, for the queue worker's choice of entries.
pub(in crate::services) fn recorded_merge(tasks_dir: &std::path::Path) -> Option<String> {
    recorded_merge_slots(tasks_dir).next().map(|slot| slot.ticket_id)
}

/// The ticket whose merge holds the merge slot of `tasks_dir`, in this
/// process or another.
pub(super) fn merge_slot_holder(registry: &JobRegistry, tasks_dir: &std::path::Path) -> Option<String> {
    dispatched_merge(registry, tasks_dir).map(|holder| holder.ticket_id.clone()).or_else(|| merge_elsewhere(tasks_dir))
}

/// The merge job that holds the merge slot a merge of `tasks_dir` needs. It
/// holds it from its dispatch on, also while it still sets up its worktree
/// (status queued), except while it waits for its CI run (DEV-1079).
pub(super) fn dispatched_merge<'a>(registry: &'a JobRegistry, tasks_dir: &std::path::Path) -> Option<&'a AgentJobRecord> {
    registry
        .jobs
        .values()
        .filter(|state| holds_merge_slot(state) && !registry.pending_queue.iter().any(|pending| pending.job_id == state.record.id))
        .map(|state| &state.record)
        .filter(|record| shares_merge_slot(tasks_dir, &record.tasks_dir))
        .min_by(|one, two| one.created_at.cmp(&two.created_at))
}

/// Whether a merge job that shares the slot of `tasks_dir` holds it or waits for it.
pub(super) fn has_active_merge_job(registry: &JobRegistry, tasks_dir: &std::path::Path) -> bool {
    registry.jobs.values().any(|state| holds_merge_slot(state) && shares_merge_slot(tasks_dir, &state.record.tasks_dir))
}

/// Which merge a queued merge job waits for: the one that holds its slot,
/// else the first one queued before it for the same slot.
pub(super) fn merge_wait_reason(registry: &JobRegistry, pending: &PendingJob) -> Option<String> {
    if let Some(ticket) = merge_slot_holder(registry, &pending.tasks_dir) {
        return Some(format!("it waits for the merge of {ticket} to end"));
    }
    registry
        .pending_queue
        .iter()
        .take_while(|queued| queued.job_id != pending.job_id)
        .find(|queued| queued.is_merge_job && shares_merge_slot(&pending.tasks_dir, &queued.tasks_dir))
        .map(|first| format!("it waits in the job queue: the merge of {} starts before it", first.ticket_id))
}

/// A queued or running merge job, unless it waits for its CI run, the network or the load.
pub(super) fn holds_merge_slot(state: &AgentJobState) -> bool {
    state.record.is_merge_job && !state.merge_slot_freed && matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running)
}

/// The merge job `job_id` waits for its CI run (DEV-1079), the network
/// (DEV-2286) or the load to fall (DEV-2312): it frees the merge slot for the next merge.
pub(in crate::services) fn free_merge_slot(job_id: &str) {
    let mut tasks_dir = None;
    update_job(job_id, |state| {
        state.merge_slot_freed = true;
        tasks_dir = Some(state.record.tasks_dir.clone());
    });
    if let Some(tasks_dir) = tasks_dir {
        crate::services::agent_active_jobs::clear_merge_slot(&tasks_dir, job_id);
    }
    process_pending_queue();
}

/// The merge job `job_id` takes the merge slot back after that wait, so
/// merges of one repository land one at a time, whichever lotar process
/// runs them (DEV-2205): the ticket of the merge that holds it while another
/// does, `None` while another start keeps this machine's slot lock.
pub(in crate::services) fn take_merge_slot_back(job_id: &str) -> Result<(), Option<String>> {
    let Some(_slots_lock) = crate::services::agent_active_jobs::lock_mac_slots() else {
        return Err(None);
    };
    let Ok(mut registry) = JOB_REGISTRY.lock() else {
        return Ok(());
    };
    let Some((tasks_dir, ticket_id)) = registry.jobs.get(job_id).map(|state| (state.record.tasks_dir.clone(), state.record.ticket_id.clone())) else {
        return Ok(());
    };
    // Its own job doesn't count: it freed the slot.
    if let Some(ticket) = merge_slot_holder(&registry, &tasks_dir) {
        return Err(Some(ticket));
    }
    if let Some(state) = registry.jobs.get_mut(job_id) {
        state.merge_slot_freed = false;
    }
    drop(registry);
    crate::services::agent_active_jobs::mark_merge_slot(&tasks_dir, job_id, &ticket_id);
    Ok(())
}

/// A job of profile `merge`, or one without a profile on a ticket in one of
/// its project's `issue.merging_states` (DEV-1495). Another profile's job
/// stays its own kind on a merging ticket: a merge's `job_failed` retry
/// assigns `@fix` and leaves the status (DEV-886), and a review can run
/// after the ticket moved on (DEV-566).
pub fn is_merge_job_candidate(tasks_dir: &std::path::Path, task: &crate::api_types::TaskDTO, agent_profile: Option<&str>) -> bool {
    match agent_profile.map(str::trim).filter(|profile| !profile.is_empty()) {
        Some(profile) => is_merge_profile(Some(profile)),
        None => super::worktree::ticket_config(tasks_dir, &task.id).is_some_and(|config| config.is_merging_state(task.status.as_str())),
    }
}
