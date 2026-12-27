//! Agent profiles and providers: resolution, trust, usage fallbacks, provider accounting.

use super::*;
use crate::config::AgentConfigExt;

/// Agent profiles defined in repository config run programs the
/// repository chose; they need a trusted workspace (DEV-259). Bare
/// `--runner` jobs and home-config profiles are the user's own choice.
pub(super) fn ensure_profile_trusted(tasks_dir: &std::path::Path, req: &AgentJobCreateRequest) -> LoTaRResult<()> {
    use crate::trust::TrustService;
    let Some(name) = req.agent.as_deref() else {
        return Ok(());
    };
    let untrusted = crate::services::agent_active_jobs::untrusted_once(tasks_dir, name, || {
        (!TrustService::allows_commands(tasks_dir) && TrustService::profile_from_repository(tasks_dir, name))
            .then(|| TrustService::untrusted_message(tasks_dir, &format!("agent profile '{name}'")))
    });
    untrusted.map_or(Ok(()), |message| Err(LoTaRError::ValidationError(message)))
}

pub(super) fn resolve_profile(config: &ResolvedConfig, req: &AgentJobCreateRequest) -> LoTaRResult<AgentProfileDetail> {
    let mut profile = if let Some(name) = req.agent.as_deref() {
        config.agent().agent_profiles.get(name).ok_or_else(|| LoTaRError::ValidationError(format!("Unknown agent profile '{}'.", name)))?.clone()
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
    let providers = ProviderRegistry::of(config);
    switch_headless_runner(&providers, &mut profile);
    if let Some(session) = req.session {
        profile.session = Some(session);
    }
    if let Some(thread_name) = non_blank(req.thread_name.as_deref()) {
        profile.thread_name = Some(thread_name);
    }
    profile.model = non_blank(profile.model.as_deref());
    profile.effort = non_blank(profile.effort.as_deref());
    profile.provider = non_blank(profile.provider.as_deref());
    // The provider instance the runner runs a provider as.
    let backend = runner_backend_named(&profile.runner);
    profile.provider = profile.provider.map(|provider| backend.provider_instance(&providers, provider));
    for fallback in profile.usage_fallback.iter_mut().flat_map(|fallbacks| fallbacks.entries_mut()) {
        fallback.provider = backend.provider_instance(&providers, std::mem::take(&mut fallback.provider));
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
        if !runner_backend_named(&profile.runner).takes_usage_fallback() && headless.is_none() {
            return Err(LoTaRError::ValidationError("usage_fallback requires the t3 runner or a headless agent runner, not command".to_string()));
        }
        if fallbacks.entries().is_empty() {
            return Err(LoTaRError::ValidationError("usage_fallback lists no provider".to_string()));
        }
        for fallback in fallbacks.entries() {
            if headless.is_some() && headless_runner(providers.canonical(&fallback.provider)).is_none() {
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
        profile.model = Some(config.agent().resolve_model(model, &runner).id);
    }
    let headless = headless_runner(&runner).is_some();
    let providers = ProviderRegistry::of(config);
    for fallback in profile.usage_fallback.iter_mut().flat_map(|fallbacks| fallbacks.entries_mut()) {
        let entry_runner = if headless { providers.canonical(&fallback.provider).to_string() } else { runner.clone() };
        fallback.model = config.agent().resolve_model(&fallback.model, &entry_runner).id;
    }
}

/// A configured profile's model as its jobs run it (DEV-1368): resolved
/// through `agent.models` for the runner the job runs on, which a headless
/// profile's `provider` switches. `None` when the profile names no model.
pub fn profile_model(config: &ResolvedConfig, profile: &AgentProfileDetail) -> Option<crate::config::types::ResolvedModel> {
    let mut profile = profile.clone();
    switch_headless_runner(&ProviderRegistry::of(config), &mut profile);
    profile.model.as_deref().map(|model| config.agent().resolve_model(model, &profile.runner))
}

/// A provider as `avoid_author` and `fix_provider` compare it (DEV-1368):
/// T3 Code's `claudeAgent` is `claude`, `agy` and Antigravity on another
/// maker's model (`antigravity-3p`) are `antigravity`.
pub(in crate::services) fn author_provider(providers: &ProviderRegistry, provider: &str) -> String {
    let provider = providers.canonical(provider.trim());
    providers.find(provider).map_or_else(|| provider.to_ascii_lowercase(), |spec| spec.name.clone())
}

/// Keep a job on a profile with `avoid_author` off the provider that wrote
/// the ticket's last fix (`author`, the ticket's `fix_provider`, DEV-1368):
/// the `usage_fallback` entries on it go, and when the profile's own
/// provider is it, the job runs on the first entry left, in a fresh
/// session. Returns the job log's note when it changed the profile; fails
/// when no provider is left. A run's own provider (`run_provider`) wins.
pub(super) fn avoid_author(
    providers: &ProviderRegistry,
    profile: &mut AgentProfileDetail,
    agent: Option<&str>,
    author: Option<&str>,
    run_provider: bool,
) -> LoTaRResult<Option<String>> {
    let Some(author) = author.map(|author| author_provider(providers, author)).filter(|author| !author.is_empty()) else {
        return Ok(None);
    };
    if run_provider || !profile.avoid_author.iter().any(|avoided| author_provider(providers, avoided) == author) {
        return Ok(None);
    }
    let name = agent.map_or_else(|| "its profile".to_string(), |agent| format!("@{agent}"));
    let own = author_provider(providers, &job_provider(providers, profile));
    let mut entries: Vec<_> = profile.usage_fallback.as_ref().map(|fallbacks| fallbacks.entries().to_vec()).unwrap_or_default();
    let before = entries.len();
    entries.retain(|entry| author_provider(providers, &fallback_provider(providers, profile, entry)) != author);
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
        switch_headless_runner(providers, profile);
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
    avoid_author(&ProviderRegistry::for_tasks_dir(Some(tasks_dir)), profile, agent, author.as_deref(), run_provider)
}

/// A t3 job takes T3 Code's default (`t3_default`) first, so
/// [`avoid_ticket_author`] compares the provider the job would run on
/// (DEV-1368).
pub(super) fn route_profile(
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    profile: &mut AgentProfileDetail,
    t3_default: Option<&ModelSelection>,
    agent: Option<&str>,
    run_provider: bool,
) -> LoTaRResult<Option<String>> {
    if let Some(selection) = t3_default {
        selection.apply(profile);
    }
    avoid_ticket_author(tasks_dir, ticket_id, profile, agent, run_provider)
}

/// The profile a job of `req` on `ticket_id` runs with when `avoid_author`
/// moved it off its own provider, onto its first usage fallback entry left
/// (DEV-1839); `None` when the job runs on its own provider.
pub(super) fn author_routed(tasks_dir: &std::path::Path, config: &ResolvedConfig, ticket_id: &str, req: &AgentJobCreateRequest) -> Option<AgentProfileDetail> {
    let mut profile = resolve_profile(config, req).ok()?;
    if non_blank(req.provider.as_deref()).is_some() || !avoids_ticket_author(tasks_dir, ticket_id, &profile) {
        return None;
    }
    if let Some(selection) = runner_backend_named(&profile.runner).default_model(tasks_dir, &profile, &[], true) {
        selection.apply(&mut profile);
    }
    let providers = ProviderRegistry::of(config);
    let own = job_provider(&providers, &profile);
    avoid_ticket_author(tasks_dir, ticket_id, &mut profile, req.agent.as_deref(), false).ok()?;
    (job_provider(&providers, &profile) != own).then_some(profile)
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
    let provider = author_provider(&ProviderRegistry::for_tasks_dir(Some(tasks_dir)), provider);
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

/// A headless runner (a harnessmux agent such as `claude`, `codex` or
/// `antigravity`, whose session doesn't run on without lotar), which a
/// usage fallback can replace with another one (DEV-986, DEV-1085).
pub(super) fn headless_runner(runner: &str) -> Option<AgentRunnerKind> {
    runner.parse::<AgentRunnerKind>().ok().filter(|kind| harness_agent(*kind).is_some() && !runner_backend(*kind).runs_on())
}

/// A headless profile's runner is its provider. A provider that names
/// another headless runner, as a usage fallback sets it, runs the job on
/// that runner (DEV-986); another provider (opencode's `anthropic`) stays. The profile's
/// `command`, `args` and `options` belong to its own runner's agent: the
/// other runner starts its own harnessmux agent without them.
pub(super) fn switch_headless_runner(providers: &ProviderRegistry, profile: &mut AgentProfileDetail) {
    let Some(own) = headless_runner(&profile.runner) else {
        return;
    };
    let Some(runner) = profile.provider.as_deref().map(|provider| providers.canonical(provider)).and_then(headless_runner) else {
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
pub fn job_commits_with(config: &ResolvedConfig, profile: &AgentProfileDetail) -> bool {
    let read_only = profile.permissions == Some(crate::config::types::AgentPermissions::ReadOnly);
    config.agent().agent_worktree.enabled && !read_only
}

/// The provider a login pause names for a job: its profile's, else its
/// runner, the one that signs in (DEV-835). T3 Code's `claudeAgent` signs
/// in with Claude Code's login, so it is `claude`, as the runner is.
pub fn job_provider(providers: &ProviderRegistry, profile: &AgentProfileDetail) -> String {
    let provider = providers.canonical(profile.provider.as_deref().unwrap_or(&profile.runner));
    if providers.find(provider).is_some() { providers.usage_provider(provider, profile.model.as_deref()) } else { provider.to_string() }
}

/// The quota function a job is classified under (DEV-1010): its request's,
/// kept from when it was queued or started, else its profile's.
pub fn job_function(req: Option<&AgentJobCreateRequest>, profile: &AgentProfileDetail) -> Option<String> {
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

/// The provider and model a queued `req` would run on, as its job would
/// report them (DEV-1362), off the fix's provider when `avoid_author` moves
/// it (DEV-1843); `None` when its profile can't be resolved. The queue lists
/// every entry with it, so it doesn't ask T3 Code: a t3 profile without a
/// provider stays `t3`.
pub(crate) fn planned_provider_model(tasks_dir: &std::path::Path, config: &ResolvedConfig, req: &AgentJobCreateRequest) -> Option<(String, Option<String>)> {
    let mut profile = resolve_profile(config, req).ok()?;
    let run_provider = non_blank(req.provider.as_deref()).is_some();
    // With no entry left the job's start refuses it: its own provider stays.
    let _ = avoid_ticket_author(tasks_dir, &req.ticket_id, &mut profile, req.agent.as_deref(), run_provider);
    Some((job_provider(&ProviderRegistry::of(config), &profile), profile.model))
}

/// Whether the profile `req` runs on is `queue: first` (DEV-1243); `false`
/// when its config or profile can't be read.
pub(crate) fn profile_starts_first(tasks_dir: &std::path::Path, req: &AgentJobCreateRequest) -> bool {
    let project = crate::storage::TaskId::parse(req.ticket_id.trim()).ok().map(|id| id.project);
    crate::config::resolution::config_for_project(tasks_dir, project.as_deref())
        .ok()
        .and_then(|config| resolve_profile(&config, req).ok())
        .is_some_and(|profile| profile_rank(&profile) == QueueRank::First)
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
        .is_some_and(|config| config.agent().agent_profiles.get(agent).is_some_and(|profile| profile.light))
}

/// The rank of `profile`'s jobs: whether it is `queue: first` (DEV-1243).
pub(super) fn profile_rank(profile: &AgentProfileDetail) -> QueueRank {
    if profile.queue == Some(crate::config::types::AgentQueuePlace::First) { QueueRank::First } else { QueueRank::Normal }
}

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
pub(super) fn fallback_provider(providers: &ProviderRegistry, profile: &AgentProfileDetail, entry: &crate::config::types::AgentUsageFallback) -> String {
    job_provider(
        providers,
        &AgentProfileDetail {
            runner: profile.runner.clone(),
            provider: Some(entry.provider.clone()),
            model: Some(entry.model.clone()),
            ..AgentProfileDetail::default()
        },
    )
}

/// The first of the profile's usage fallback entries that can take the job
/// when its provider can't (DEV-986, DEV-1085): that provider is held, by a
/// usage hold or `waits.own_wait` (the usage-limit reset its queue entry waits
/// for), or has no free `slots` slot. An entry is skipped when it is the
/// job's own provider, `waits.kept_off` (the job's run on it hit its usage limit,
/// DEV-1092), a usage or login hold holds its provider (its hold of the
/// job's quota function too, DEV-1010), or that provider has no free slot.
/// A review moves at once too, however long the hold (DEV-1381): it only
/// keeps off the fix's provider, which [`avoid_author`] took out of the
/// entries before.
pub(super) fn provider_fallback(
    providers: &ProviderRegistry,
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
    // The reason names a provider whose jobs are failing (DEV-1177, DEV-1382).
    let start_failed = pauses.iter().any(|pause| pause.start_failed && pause.holds(scope));
    let full = slots.and_then(|slots| slots.full(&scope.provider));
    let why = match (held_until, &full) {
        (Some(until), _) => {
            if start_failed {
                format!("{} is failing, held until {}", scope.provider, until.to_rfc3339())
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
        let target = JobScope { provider: fallback_provider(providers, profile, entry), ..scope.clone() };
        let name = format!("{} ({})", entry.provider, entry.model);
        let blocked = if target.provider == scope.provider {
            Some("the profile's own provider".to_string())
        } else if let Some(until) = kept_off.until(&target.provider) {
            Some(format!("hit its usage limit, kept off until {until}"))
        } else if let Some(pause) = pauses.iter().find(|pause| pause.reason.of_provider() && pause.holds(&target)) {
            Some(match pause.reason {
                PauseReason::Auth => "held for a login".to_string(),
                PauseReason::Network => "held while its API can't be reached".to_string(),
                _ => format!("held until {}", pause.next_try_at),
            })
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
    if let Some(selection) = runner_backend_named(&profile.runner).default_model(
        &pending.tasks_dir,
        &profile,
        pauses,
        pending.config.agent().agent_provider_gate.max_parallel_jobs > 0,
    ) {
        selection.apply(&mut profile);
    }
    let providers = ProviderRegistry::of(&pending.config);
    let scope = JobScope { provider: job_provider(&providers, &profile), ..pending.scope.clone() };
    let slots = crate::services::provider_gate::ProviderSlots::read(&pending.tasks_dir, &own_providers(registry));
    provider_fallback(&providers, req, &profile, &scope, pauses, FallbackWaits { own_wait: None, kept_off }, Some(&slots)).skipped
}

/// The job log's note when the queue moved the job to its profile's usage
/// fallback, and `why`.
pub(super) fn usage_fallback_note(agent: Option<&str>, fallback: &crate::config::types::AgentUsageFallback, why: &str) -> String {
    let profile = agent.map_or_else(|| "its profile".to_string(), |agent| format!("@{agent}"));
    format!("Runs on {profile}'s usage fallback, {} with {}, in a fresh session with the ticket's handoff: {why}.", fallback.provider, fallback.model)
}

/// A review job: its profile's name contains `review` anywhere, also where
/// its kind is another (`fix-review`, `pre-merge-review`, DEV-1497), or its
/// ticket is in one of its project's `issue.review_states` (DEV-1495).
pub(super) fn is_review_job(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>) -> bool {
    if agent.is_some_and(|name| name.to_ascii_lowercase().contains("review")) {
        return true;
    }
    let Ok(task) = TaskService::get(&Storage::new(tasks_dir), ticket_id, None) else {
        return false;
    };
    super::worktree::ticket_config(tasks_dir, ticket_id).is_some_and(|config| config.is_review_state(task.status.as_str()))
}

/// The registry's running jobs (slot key, provider) on this machine: not those
/// it queues or runs on an agent host.
pub(super) fn own_providers(registry: &JobRegistry) -> Vec<crate::services::provider_gate::OwnJob> {
    registry
        .active_by_ticket
        .values()
        .filter(|job| !registry.pending_queue.iter().any(|pending| &pending.job_id == *job))
        .filter(|job| job_host(job).is_none())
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
    let providers = ProviderRegistry::for_tasks_dir(tasks_dir);
    if let Some(provider) = req.and_then(|req| non_blank(req.provider.as_deref())) {
        return providers.canonical(&provider).to_string();
    }
    let profile = tasks_dir.zip(req).and_then(|(tasks_dir, req)| {
        let project = crate::storage::TaskId::parse(req.ticket_id.trim()).ok().map(|id| id.project);
        let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?;
        let req = AgentJobCreateRequest { agent: req.agent.clone().or_else(|| job.agent.clone()), ..req.clone() };
        resolve_profile(&config, &req).ok()
    });
    if let Some(provider) = profile.as_ref().and_then(|profile| non_blank(profile.provider.as_deref())) {
        return providers.canonical(&provider).to_string();
    }
    let model = req.and_then(|req| non_blank(req.model.as_deref())).or_else(|| profile.as_ref().and_then(|profile| non_blank(profile.model.as_deref())));
    if let Some(maker) = model.as_deref().and_then(|model| providers.model_maker(model)) {
        return maker.to_string();
    }
    providers.canonical(&job.runner).to_string()
}
