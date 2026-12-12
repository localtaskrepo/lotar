//! Agent profiles and providers: resolution, trust, usage fallbacks, provider accounting.

use super::*;

/// Agent profiles defined in repository config run programs the
/// repository chose; they need a trusted workspace (DEV-259). Bare
/// `--runner` jobs and home-config profiles are the user's own choice.
pub(super) fn ensure_profile_trusted(tasks_dir: &std::path::Path, req: &AgentJobCreateRequest) -> LoTaRResult<()> {
    use crate::config::trust::TrustService;
    let Some(name) = req.agent.as_deref() else {
        return Ok(());
    };
    if TrustService::profile_from_repository(tasks_dir, name) && !TrustService::allows_commands(tasks_dir) {
        return Err(LoTaRError::ValidationError(TrustService::untrusted_message(tasks_dir, &format!("agent profile '{name}'"))));
    }
    Ok(())
}

pub(super) fn resolve_profile(config: &ResolvedConfig, req: &AgentJobCreateRequest) -> LoTaRResult<AgentProfileDetail> {
    let mut profile = if let Some(name) = req.agent.as_deref() {
        config.agent_profiles.get(name).ok_or_else(|| LoTaRError::ValidationError(format!("Unknown agent profile '{}'.", name)))?.clone()
    } else if let Some(runner) = req.runner.as_deref() {
        AgentProfileDetail { runner: runner.to_string(), ..Default::default() }
    } else {
        return Err(LoTaRError::ValidationError("Either agent or runner must be provided".to_string()));
    };

    // A run's own model and effort win over the profile's (DEV-213).
    let run_model = non_blank(req.model.as_deref());
    let run_effort = non_blank(req.effort.as_deref());
    if let Some(model) = run_model {
        profile.model = Some(model);
    }
    if let Some(effort) = run_effort {
        profile.effort = Some(effort);
    }
    if let Some(provider) = non_blank(req.provider.as_deref()) {
        profile.provider = Some(provider);
    }
    switch_headless_runner(&mut profile);
    if let Some(session) = req.session {
        profile.session = Some(session);
    }
    if let Some(thread_name) = non_blank(req.thread_name.as_deref()) {
        profile.thread_name = Some(thread_name);
    }
    profile.model = non_blank(profile.model.as_deref());
    profile.effort = non_blank(profile.effort.as_deref());
    profile.provider = non_blank(profile.provider.as_deref());
    if profile.runner.parse::<AgentRunnerKind>() == Ok(AgentRunnerKind::T3) {
        profile.provider = profile.provider.map(t3_provider_instance);
        for fallback in profile.usage_fallback.iter_mut().flat_map(|fallbacks| fallbacks.entries_mut()) {
            fallback.provider = t3_provider_instance(std::mem::take(&mut fallback.provider));
        }
    }
    resolve_model_names(config, &mut profile);
    if let Some(provider) = profile.provider.as_deref() {
        crate::services::agent_runner::validate_run_setting("provider", provider)?;
    }
    if let Some(model) = profile.model.as_deref() {
        crate::services::agent_runner::validate_run_setting("model", model)?;
    }
    if let Some(effort) = profile.effort.as_deref() {
        crate::services::agent_runner::validate_run_setting("effort", effort)?;
    }
    if let Ok(kind) = profile.runner.parse::<AgentRunnerKind>() {
        crate::services::agent_runner::check_agent_profile(kind, &profile)?;
    }
    if let Some(fallbacks) = &profile.usage_fallback {
        let headless = headless_runner(&profile.runner);
        if profile.runner.parse::<AgentRunnerKind>() != Ok(AgentRunnerKind::T3) && headless.is_none() {
            return Err(LoTaRError::ValidationError("usage_fallback requires the t3 runner or a headless agent runner, not command".to_string()));
        }
        if fallbacks.entries().is_empty() {
            return Err(LoTaRError::ValidationError("usage_fallback lists no provider".to_string()));
        }
        for fallback in fallbacks.entries() {
            if headless.is_some() && headless_runner(canonical_provider(&fallback.provider)).is_none() {
                return Err(LoTaRError::ValidationError(format!(
                    "usage_fallback on a headless profile names a headless runner such as claude, codex or antigravity, not '{}'",
                    fallback.provider
                )));
            }
            crate::services::agent_runner::validate_run_setting("provider", &fallback.provider)?;
            crate::services::agent_runner::validate_run_setting("model", &fallback.model)?;
        }
    }
    Ok(profile)
}

/// [`resolve_profile`] for a job the queue worker starts: a usage fallback
/// the queue picked carries its model ID, resolved when it was picked, not
/// a name to resolve again (DEV-1368).
pub(super) fn resolve_queued_profile(
    config: &ResolvedConfig,
    req: &AgentJobCreateRequest,
    queued: Option<&AgentQueueEntry>,
) -> LoTaRResult<AgentProfileDetail> {
    let mut profile = resolve_profile(config, req)?;
    if let Some(fallback) = queued.and_then(|entry| entry.fallback.as_ref())
        && req.model.as_deref() == Some(fallback.model.as_str())
    {
        profile.model = Some(fallback.model.clone());
    }
    Ok(profile)
}

/// The profile's `model` and its `usage_fallback` entries' models as model
/// IDs: a name in `agent.models` resolves for the runner the job or entry
/// runs on (DEV-1368). A headless entry runs on its own runner.
pub(super) fn resolve_model_names(config: &ResolvedConfig, profile: &mut AgentProfileDetail) {
    let runner = profile.runner.clone();
    if let Some(model) = profile.model.as_deref() {
        profile.model = Some(config.resolve_model(model, &runner).id);
    }
    let headless = headless_runner(&runner).is_some();
    for fallback in profile.usage_fallback.iter_mut().flat_map(|fallbacks| fallbacks.entries_mut()) {
        let entry_runner = if headless { canonical_provider(&fallback.provider).to_string() } else { runner.clone() };
        fallback.model = config.resolve_model(&fallback.model, &entry_runner).id;
    }
}

/// A configured profile's model as its jobs run it (DEV-1368): resolved
/// through `agent.models` for the runner the job runs on, which a headless
/// profile's `provider` switches. `None` when the profile names no model.
pub fn profile_model(config: &ResolvedConfig, profile: &AgentProfileDetail) -> Option<crate::config::types::ResolvedModel> {
    let mut profile = profile.clone();
    switch_headless_runner(&mut profile);
    profile.model.as_deref().map(|model| config.resolve_model(model, &profile.runner))
}

/// A provider as `avoid_author` and `fix_provider` compare it (DEV-1368):
/// T3 Code's `claudeAgent` is `claude`, `agy` and Antigravity on another
/// maker's model (`antigravity-3p`) are `antigravity`.
pub(in crate::services) fn author_provider(provider: &str) -> String {
    let provider = canonical_provider(provider.trim());
    match provider {
        "agy" | "antigravity-3p" => "antigravity".to_string(),
        other => other.to_ascii_lowercase(),
    }
}

/// Keep a job on a profile with `avoid_author` off the provider that wrote
/// the ticket's last fix (`author`, the ticket's `fix_provider`, DEV-1368):
/// the `usage_fallback` entries on it go, and when the profile's own
/// provider is it, the job runs on the first entry left, in a fresh
/// session. Returns the job log's note when it changed the profile; fails
/// when no provider is left. A run's own provider (`run_provider`) wins.
pub(super) fn avoid_author(profile: &mut AgentProfileDetail, agent: Option<&str>, author: Option<&str>, run_provider: bool) -> LoTaRResult<Option<String>> {
    let Some(author) = author.map(author_provider).filter(|author| !author.is_empty()) else {
        return Ok(None);
    };
    if run_provider || !profile.avoid_author.iter().any(|avoided| author_provider(avoided) == author) {
        return Ok(None);
    }
    let name = agent.map_or_else(|| "its profile".to_string(), |agent| format!("@{agent}"));
    let own = author_provider(&job_provider(profile));
    let mut entries: Vec<_> = profile.usage_fallback.as_ref().map(|fallbacks| fallbacks.entries().to_vec()).unwrap_or_default();
    let before = entries.len();
    entries.retain(|entry| author_provider(&fallback_provider(profile, entry)) != author);
    let dropped = before - entries.len();
    let note = if own == author {
        if entries.is_empty() {
            return Err(LoTaRError::ValidationError(format!(
                "{name} doesn't review a fix written on {author} (avoid_author), and it has no usage_fallback entry on another provider"
            )));
        }
        let entry = entries.remove(0);
        let note = format!(
            "Runs on {name}'s usage fallback, {} with {}, not on {author}: the ticket's last fix ran on {author}, which {name} doesn't review (avoid_author).",
            entry.provider, entry.model
        );
        profile.provider = Some(entry.provider);
        profile.model = Some(entry.model);
        profile.session = Some(crate::config::types::AgentSession::Fresh);
        switch_headless_runner(profile);
        note
    } else if dropped > 0 {
        format!("{name}'s usage fallback skips {author}: the ticket's last fix ran there, which {name} doesn't review (avoid_author).")
    } else {
        return Ok(None);
    };
    profile.usage_fallback = (!entries.is_empty()).then_some(crate::config::types::AgentUsageFallbacks::List(entries));
    Ok(Some(note))
}

/// [`avoid_author`] for a job on `ticket_id`, with the ticket's
/// `fix_provider`. Every path that picks a job's provider applies it
/// first: a job's start, its preflight and the queue's route, before a
/// hold or a full slot moves it to a usage fallback (DEV-1368).
/// `run_provider`: the caller asked for a provider, not the queue.
pub(super) fn avoid_ticket_author(
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    profile: &mut AgentProfileDetail,
    agent: Option<&str>,
    run_provider: bool,
) -> LoTaRResult<Option<String>> {
    if profile.avoid_author.is_empty() {
        return Ok(None);
    }
    let author = fix_provider(&Storage::new(tasks_dir), ticket_id);
    avoid_author(profile, agent, author.as_deref(), run_provider)
}

/// A t3 job takes T3 Code's default (`t3_default`) first, so
/// [`avoid_ticket_author`] compares the provider the job would run on
/// (DEV-1368).
pub(super) fn route_profile(
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    profile: &mut AgentProfileDetail,
    t3_default: Option<&crate::services::t3_thread_api::ModelSelection>,
    agent: Option<&str>,
    run_provider: bool,
) -> LoTaRResult<Option<String>> {
    if let Some(selection) = t3_default {
        selection.apply(profile);
    }
    avoid_ticket_author(tasks_dir, ticket_id, profile, agent, run_provider)
}

/// Whether `avoid_author` may move a job on `ticket_id` off its provider:
/// a t3 job then needs T3 Code's default provider to compare (DEV-1368).
pub(super) fn avoids_ticket_author(tasks_dir: &std::path::Path, ticket_id: &str, profile: &AgentProfileDetail) -> bool {
    !profile.avoid_author.is_empty() && fix_provider(&Storage::new(tasks_dir), ticket_id).is_some()
}

/// The ticket's `fix_provider` (DEV-1368), which the API leaves out.
pub(super) fn fix_provider(storage: &Storage, ticket_id: &str) -> Option<String> {
    let id = crate::storage::TaskId::parse(ticket_id).ok()?;
    storage.get(&id.canonical(), &id.project)?.fix_provider
}

/// Write the provider a fix job ran on to its ticket's `fix_provider`
/// (DEV-1368), before the job's end rules start its review. `provider` is
/// the job's gate provider; one lotar can't tell (`t3`, empty) clears it.
pub(super) fn record_fix_provider(tasks_dir: &std::path::Path, ticket_id: &str, provider: &str) -> LoTaRResult<()> {
    let provider = author_provider(provider);
    let provider = (!provider.is_empty() && provider != "t3").then_some(provider);
    let mut storage = Storage::new(tasks_dir);
    storage
        .mutate_task(ticket_id, |task| {
            if task.fix_provider == provider {
                return Ok(false);
            }
            task.fix_provider = provider;
            Ok(true)
        })
        .map(|_| ())
}

/// The T3 Code provider instance a t3 job's provider names: `claude` is
/// T3 Code's `claudeAgent`, which T3 Code refuses under the other name
/// (DEV-966); another name as it is.
pub(super) fn t3_provider_instance(provider: String) -> String {
    if provider.eq_ignore_ascii_case("claude") { "claudeAgent".to_string() } else { provider }
}

/// A headless runner (a harnessmux agent such as `claude`, `codex` or
/// `antigravity`), which a usage fallback can replace with another one
/// (DEV-986, DEV-1085).
pub(super) fn headless_runner(runner: &str) -> Option<AgentRunnerKind> {
    runner.parse::<AgentRunnerKind>().ok().filter(|kind| !matches!(kind, AgentRunnerKind::T3 | AgentRunnerKind::Command))
}

/// A headless profile's runner is its provider. A provider that names
/// another headless runner, as a usage fallback sets it, runs the job on
/// that runner (DEV-986); another provider (opencode's `anthropic`) stays. The profile's
/// `command`, `args` and `options` belong to its own runner's agent: the
/// other runner starts its own harnessmux agent without them.
pub(super) fn switch_headless_runner(profile: &mut AgentProfileDetail) {
    let Some(own) = headless_runner(&profile.runner) else {
        return;
    };
    let Some(runner) = profile.provider.as_deref().map(canonical_provider).and_then(headless_runner) else {
        return;
    };
    profile.provider = None;
    if runner != own {
        profile.runner = runner.as_str().to_string();
        profile.command = None;
        profile.args.clear();
        profile.options.clear();
    }
}

/// Whether a job commits, so a signing pause holds it: it runs in an agent
/// worktree, and its agent may write there.
pub(super) fn job_commits_with(config: &ResolvedConfig, profile: &AgentProfileDetail) -> bool {
    let read_only = profile.permissions == Some(crate::config::types::AgentPermissions::ReadOnly);
    config.agent_worktree.enabled && !read_only
}

/// The provider a login pause names for a job: its profile's, else its
/// runner, the one that signs in (DEV-835). T3 Code's `claudeAgent` signs
/// in with Claude Code's login, so it is `claude`, as the runner is.
pub(super) fn job_provider(profile: &AgentProfileDetail) -> String {
    let provider = canonical_provider(profile.provider.as_deref().unwrap_or(&profile.runner));
    if (provider == "antigravity" || provider == "agy") && crate::services::provider_usage::is_antigravity_3p_model(profile.model.as_deref()) {
        "antigravity-3p".to_string()
    } else if provider == "agy" {
        "antigravity".to_string()
    } else {
        provider.to_string()
    }
}

/// The quota function a job is classified under (DEV-1010): its request's,
/// kept from when it was queued or started, else its profile's.
pub(super) fn job_function(req: Option<&AgentJobCreateRequest>, profile: &AgentProfileDetail) -> Option<String> {
    use crate::services::agent_queue_service::quota_function_of;
    quota_function_of(req.and_then(|req| req.quota_function.as_deref())).or_else(|| quota_function_of(profile.quota_function.as_deref()))
}

/// The quota function of the profile `req` runs on, read when its entry is
/// queued (DEV-1010); `None` when the profile names none or can't be read.
pub(crate) fn profile_quota_function(tasks_dir: &std::path::Path, req: &AgentJobCreateRequest) -> Option<String> {
    let project = crate::storage::TaskId::parse(req.ticket_id.trim()).ok().map(|id| id.project);
    let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?;
    job_function(Some(req), &resolve_profile(&config, req).ok()?)
}

/// Whether the profile `req` runs on is `queue: first` (DEV-1243); `false`
/// when its config or profile can't be read.
pub(crate) fn profile_starts_first(tasks_dir: &std::path::Path, req: &AgentJobCreateRequest) -> bool {
    let project = crate::storage::TaskId::parse(req.ticket_id.trim()).ok().map(|id| id.project);
    crate::config::resolution::config_for_project(tasks_dir, project.as_deref())
        .ok()
        .and_then(|config| resolve_profile(&config, req).ok())
        .is_some_and(|profile| profile_first(&profile))
}

/// Whether the profile named `agent` is `light` for the ticket's project
/// (DEV-1266): the memory gate's CPU load hold and the load supervisor
/// don't hold its jobs. `false` without a profile, for a merge job, or when
/// its config can't be read.
pub(crate) fn profile_light(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, is_merge_job: bool) -> bool {
    let Some(agent) = agent.map(str::trim).filter(|agent| !agent.is_empty() && !is_merge_job) else {
        return false;
    };
    let project = crate::storage::TaskId::parse(ticket_id.trim()).ok().map(|id| id.project);
    crate::config::resolution::config_for_project(tasks_dir, project.as_deref())
        .ok()
        .is_some_and(|config| config.agent_profiles.get(agent).is_some_and(|profile| profile.light))
}

/// Whether `profile` is `queue: first` (DEV-1243).
pub(super) fn profile_first(profile: &AgentProfileDetail) -> bool {
    profile.queue == Some(crate::config::types::AgentQueuePlace::First)
}

pub(in crate::services) fn canonical_provider(provider: &str) -> &str {
    if provider == "claudeAgent" { "claude" } else { provider }
}

/// How long a review waits for its own provider's usage hold before it
/// runs on its profile's usage fallback: a shorter hold keeps the review on
/// the model it was meant for (DEV-986); a longer one doesn't pile reviews
/// up for the hold's last hours (DEV-1371).
pub(super) const REVIEW_FALLBACK_AFTER: SignedDuration = SignedDuration::from_hours(2);

/// The usage fallback entry a job moves to, and why (DEV-1085).
#[derive(Debug, Default)]
pub(in crate::services) struct FallbackChoice {
    pub entry: Option<crate::config::types::AgentUsageFallback>,
    /// Why the job leaves its provider, and the entries skipped before
    /// `entry`.
    pub why: Option<String>,
    /// The entries that can't take the job, each with why.
    pub skipped: Vec<String>,
}

/// What keeps a job off its provider or a usage fallback entry besides
/// holds and slots.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct FallbackWaits<'a> {
    /// The usage-limit reset the job's queue entry waits for.
    pub(super) own_wait: Option<Timestamp>,
    /// The fallback providers whose usage limits the job hit (DEV-1092).
    pub(super) kept_off: FallbackKeptOff<'a>,
}

/// The provider a job on the usage fallback `entry` runs on, as the gate
/// counts it.
pub(super) fn fallback_provider(profile: &AgentProfileDetail, entry: &crate::config::types::AgentUsageFallback) -> String {
    job_provider(&AgentProfileDetail {
        runner: profile.runner.clone(),
        provider: Some(entry.provider.clone()),
        model: Some(entry.model.clone()),
        ..AgentProfileDetail::default()
    })
}

/// The first of the profile's usage fallback entries that can take the job
/// when its provider can't (DEV-986, DEV-1085): that provider is held, by a
/// usage hold or `waits.own_wait` (the usage-limit reset its queue entry waits
/// for), or has no free `slots` slot. An entry is skipped when it is the
/// job's own provider, `waits.kept_off` (the job's run on it hit its usage limit,
/// DEV-1092), a usage or login hold holds its provider (its hold of the
/// job's quota function too, DEV-1010), or that provider has no free slot.
/// A review moves off a hold only when it ends more than
/// `REVIEW_FALLBACK_AFTER` from now, or its agent didn't start its session (DEV-1177); off a full
/// provider at once.
pub(super) fn provider_fallback(
    tasks_dir: &std::path::Path,
    req: &AgentJobCreateRequest,
    profile: &AgentProfileDetail,
    scope: &JobScope,
    pauses: &[QueuePause],
    waits: FallbackWaits<'_>,
    slots: Option<&crate::services::provider_gate::ProviderSlots>,
) -> FallbackChoice {
    let FallbackWaits { own_wait, kept_off } = waits;
    let Some(fallbacks) = profile.usage_fallback.as_ref() else {
        return FallbackChoice::default();
    };
    if scope.provider == "t3" || non_blank(req.provider.as_deref()).is_some() {
        return FallbackChoice::default();
    }
    let held_until = pauses
        .iter()
        .filter(|pause| pause.reason == PauseReason::Usage && pause.holds(scope))
        .map(|pause| time::parse_rfc3339(&pause.next_try_at).unwrap_or(Timestamp::MAX))
        .chain(own_wait)
        .max();
    // A provider whose agent didn't start its session fails a review too (DEV-1177).
    let start_failed = pauses.iter().any(|pause| pause.start_failed && pause.holds(scope));
    let full = slots.and_then(|slots| slots.full(&scope.provider));
    let why = match (held_until, &full) {
        (Some(until), _) => {
            // If the ticket cannot be read, its stage cannot authorize fallback.
            let Ok(task) = TaskService::get(&Storage::new(tasks_dir), &req.ticket_id, None) else {
                return FallbackChoice::default();
            };
            let review = review_stage_or_profile(task.status.as_str(), req.agent.as_deref());
            if review && !start_failed && until.duration_since(Timestamp::now()) <= REVIEW_FALLBACK_AFTER {
                return FallbackChoice::default();
            }
            if start_failed {
                format!("{} didn't start its session, held until {}", scope.provider, until.to_rfc3339())
            } else if until == Timestamp::MAX {
                format!("{} is held", scope.provider)
            } else {
                format!("{} is held until {}", scope.provider, until.to_rfc3339())
            }
        }
        (None, Some(full)) => format!("{} has {full}", scope.provider),
        (None, None) => return FallbackChoice::default(),
    };
    let mut skipped = Vec::new();
    for entry in fallbacks.entries() {
        // The fallback must pass the gate for its destination.
        let target = JobScope { provider: fallback_provider(profile, entry), ..scope.clone() };
        let name = format!("{} ({})", entry.provider, entry.model);
        let blocked = if target.provider == scope.provider {
            Some("the profile's own provider".to_string())
        } else if let Some(until) = kept_off.until(&target.provider) {
            Some(format!("hit its usage limit, kept off until {until}"))
        } else if let Some(pause) = pauses.iter().find(|pause| matches!(pause.reason, PauseReason::Usage | PauseReason::Auth) && pause.holds(&target)) {
            Some(if pause.reason == PauseReason::Auth { "held for a login".to_string() } else { format!("held until {}", pause.next_try_at) })
        } else {
            slots.and_then(|slots| slots.full(&target.provider)).map(|full| format!("has {full}"))
        };
        match blocked {
            Some(blocked) => skipped.push(format!("{name} {blocked}")),
            None => {
                let why = if skipped.is_empty() { why } else { format!("{why}; skipped {}", skipped.join(", ")) };
                return FallbackChoice { entry: Some(entry.clone()), why: Some(why), skipped };
            }
        }
    }
    FallbackChoice { entry: None, why: None, skipped }
}

/// The usage fallback entries that can't take the job waiting in this
/// process's queue, each with why, as its dispatch reads them (DEV-1091).
pub(super) fn skipped_fallbacks(registry: &JobRegistry, job_id: &str, pauses: &[QueuePause]) -> Vec<String> {
    let Some((pending, state)) = registry.pending_queue.iter().find(|pending| pending.job_id == job_id).zip(registry.jobs.get(job_id)) else {
        return Vec::new();
    };
    let kept_off = FallbackKeptOff::of(state.fallback_not_before.as_deref(), &state.fallback_limited);
    let Some(req) = state.request.as_ref().filter(|_| kept_off != FallbackKeptOff::All) else {
        return Vec::new();
    };
    let mut profile = pending.profile.clone();
    if let Some(selection) = t3_default_for_holds(&pending.tasks_dir, &profile, pauses, pending.config.agent_provider_gate.max_parallel_jobs > 0) {
        selection.apply(&mut profile);
    }
    let scope = JobScope { provider: job_provider(&profile), ..pending.scope.clone() };
    let slots = crate::services::provider_gate::ProviderSlots::read(&pending.tasks_dir, &own_providers(registry));
    provider_fallback(&pending.tasks_dir, req, &profile, &scope, pauses, FallbackWaits { own_wait: None, kept_off }, Some(&slots)).skipped
}

/// The job log's note when the queue moved the job to its profile's usage
/// fallback, and `why`.
pub(super) fn usage_fallback_note(agent: Option<&str>, fallback: &crate::config::types::AgentUsageFallback, why: &str) -> String {
    let profile = agent.map_or_else(|| "its profile".to_string(), |agent| format!("@{agent}"));
    format!("Runs on {profile}'s usage fallback, {} with {}, in a fresh session with the ticket's handoff: {why}.", fallback.provider, fallback.model)
}

pub(super) fn is_review_job(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>) -> bool {
    let task = TaskService::get(&Storage::new(tasks_dir), ticket_id, None).ok();
    review_stage_or_profile(task.as_ref().map_or("", |task| task.status.as_str()), agent)
}

pub(super) fn review_stage_or_profile(stage: &str, agent: Option<&str>) -> bool {
    stage.eq_ignore_ascii_case("review") || stage.eq_ignore_ascii_case("reviewing") || agent.is_some_and(|name| name.to_ascii_lowercase().contains("review"))
}

/// T3 Code's default provider and model for a T3 job that names none,
/// while a usage hold, `agent.provider_gate.max_parallel_jobs` or
/// `avoid_author` (`gate_limited`, DEV-987, DEV-1368) needs the provider it
/// would run on.
pub(super) fn t3_default_for_holds(
    tasks_dir: &std::path::Path,
    profile: &AgentProfileDetail,
    pauses: &[QueuePause],
    gate_limited: bool,
) -> Option<crate::services::t3_thread_api::ModelSelection> {
    if profile.runner.parse::<AgentRunnerKind>() != Ok(AgentRunnerKind::T3)
        || profile.provider.is_some()
        || !(gate_limited || pauses.iter().any(|pause| pause.reason == PauseReason::Usage))
    {
        return None;
    }
    let table = crate::services::agent_runner::job_agent_table("t3", profile).ok()?;
    let spec = table.get("t3").ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    let env = spec.env.iter().chain(&profile.env).map(|(key, value)| (key.clone(), value.clone())).collect();
    let project = crate::services::agent_runner::session_project(tasks_dir);
    let cli = T3Cli { program, args, env, cwd: project.clone() };
    crate::services::t3_thread_api::project_default(&cli, &project).ok()
}

/// The registry's running jobs (slot key, provider) on this Mac: not those
/// it queues or runs on an agent host.
pub(super) fn own_providers(registry: &JobRegistry) -> Vec<crate::services::provider_gate::OwnJob> {
    registry
        .active_by_ticket
        .values()
        .filter(|job| !registry.pending_queue.iter().any(|pending| &pending.job_id == *job))
        .filter(|job| crate::services::agent_hosts::job_host(job).is_none())
        .filter_map(|job| {
            let state = registry.jobs.get(job)?;
            Some((crate::services::provider_gate::slot_key(&state.record.tasks_dir, &state.record.ticket_id), state.scope.provider.clone()))
        })
        .collect()
}

/// The provider an older job record ran on, which it didn't save (DEV-987):
/// its request's, else its profile's in its tasks folder, else its model's
/// maker, else its runner.
pub(crate) fn recorded_provider(tasks_dir: Option<&std::path::Path>, job: &crate::services::agent_active_jobs::ActiveJob) -> String {
    let req = job.request.as_ref();
    if let Some(provider) = req.and_then(|req| non_blank(req.provider.as_deref())) {
        return canonical_provider(&provider).to_string();
    }
    let profile = tasks_dir.zip(req).and_then(|(tasks_dir, req)| {
        let project = crate::storage::TaskId::parse(req.ticket_id.trim()).ok().map(|id| id.project);
        let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?;
        let req = AgentJobCreateRequest { agent: req.agent.clone().or_else(|| job.agent.clone()), ..req.clone() };
        resolve_profile(&config, &req).ok()
    });
    if let Some(provider) = profile.as_ref().and_then(|profile| non_blank(profile.provider.as_deref())) {
        return canonical_provider(&provider).to_string();
    }
    let model = req.and_then(|req| non_blank(req.model.as_deref())).or_else(|| profile.as_ref().and_then(|profile| non_blank(profile.model.as_deref())));
    if let Some(maker) = model.as_deref().and_then(model_maker) {
        return maker.to_string();
    }
    canonical_provider(&job.runner).to_string()
}

/// The provider whose model this is, by its name.
pub(super) fn model_maker(model: &str) -> Option<&'static str> {
    let model = model.to_ascii_lowercase();
    if model.starts_with("gpt") || model.contains("codex") {
        Some("codex")
    } else if ["claude", "opus", "sonnet", "haiku", "fable"].iter().any(|name| model.contains(name)) {
        Some("claude")
    } else {
        None
    }
}
