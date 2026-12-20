//! ACP and T3 sessions: launching, driving turns, recording session events.

use super::*;
use crate::services::agent_runner::Open;

/// How a job's harnessmux session starts.
pub(super) struct SessionLaunch<'a> {
    pub(super) agent: &'a str,
    pub(super) runner_kind: AgentRunnerKind,
    pub(super) name: &'a str,
    /// The ticket's branch, for a handoff.
    pub(super) ticket_ref: &'a str,
    /// Continue the ticket's session instead of starting a new one.
    pub(super) resume: bool,
    pub(super) cwd: &'a std::path::Path,
    pub(super) writable_dirs: Vec<std::path::PathBuf>,
    /// The agent host the thread runs on (DEV-901).
    pub(super) hosted: Option<&'a hosted::Hosted>,
}

/// Run the job as a turn of its harnessmux session (DEV-503).
#[expect(clippy::too_many_arguments, reason = "the job's independent inputs from run_job")]
pub(super) fn run_session(
    job_id: &str,
    launch: &SessionLaunch<'_>,
    profile: &AgentProfileDetail,
    prompt: &JobPrompt,
    env: HashMap<String, String>,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    context_messages: &mut Vec<crate::services::agent_context_service::AgentContextMessage>,
) -> RunEnd {
    crate::storage::safety::check_no_storage_lock("the agent session");
    let mut session_profile = match crate::services::agent_runner::session_profile(profile, env) {
        Ok(converted) => converted,
        Err(err) => return RunEnd::Failed(err.to_string()),
    };
    let mut notes = Vec::new();
    if session_profile.permissions == harnessmux::Permissions::Workspace {
        session_profile.add_dirs = launch.writable_dirs.clone();
    }
    let mut host_prompt = None;
    if let Some(hosted) = launch.hosted {
        session_profile.environment = Some(hosted.host.t3_environment.clone());
        host_prompt = Some(host_note(&hosted.name, hosted.lotar_mcp_server().is_some()));
    }
    if profile.mcp.as_ref().is_some_and(|mcp| mcp.lotar) && launch.hosted.is_none() {
        if crate::services::agent_runner::takes_mcp_servers(launch.runner_kind) {
            let bin = current_lotar_binary().map(|bin| bin.to_string_lossy().to_string()).unwrap_or_else(|| "lotar".to_string());
            session_profile.mcp_servers.insert("lotar".to_string(), crate::services::agent_runner::lotar_mcp_server(&bin, tasks_dir));
        } else {
            notes.push(format!("The {} runner can't be given LoTaR's MCP server; the agent uses the lotar CLI instead.", launch.agent));
        }
    }
    // harnessmux starts the thread of a t3 session in a worktree there
    // (`t3_thread_launch`, DEV-657); T3 Code makes no worktree of its own.
    let mut t3_rename_to = None;
    // A continued t3 session without a thread launches one (DEV-966).
    let t3_launches = launch.runner_kind == AgentRunnerKind::T3
        && (!launch.resume
            || crate::services::agent_runner::registry()
                .load(launch.name)
                .is_ok_and(|record| crate::services::agent_runner::t3_session_without_thread(&record)));
    if launch.runner_kind == AgentRunnerKind::T3 {
        let task = Storage::try_open(tasks_dir).and_then(|storage| TaskService::get(&storage, ticket_id, None).ok());
        let title = t3_thread_title(ticket_id, task.as_ref(), profile.thread_name.as_deref());
        if !t3_launches && profile.thread_name.is_some() {
            t3_rename_to = Some(title.clone());
        }
        session_profile.title = Some(title);
        // A new thread's Claude settings (DEV-618), in the worktree lotar made.
        if t3_launches && launch.hosted.is_none() && worktree_context_at(tasks_dir, launch.cwd).worktree_path.is_some() {
            let providers = crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir));
            notes.extend(write_t3_claude_settings(&providers, launch.cwd, profile, session_profile.provider.as_deref()));
        }
    }
    let mut table = match crate::services::agent_runner::job_agent_table(launch.agent, profile) {
        Ok(table) => table,
        Err(err) => return RunEnd::Failed(err.to_string()),
    };
    // A headless agent on a host runs over ssh there (DEV-911), with the
    // profile's env but not the Mac's PATH and lotar paths.
    if let Some(hosted) = launch.hosted.filter(|hosted| !hosted.thread) {
        table = match host_agent_table(hosted, table, launch.agent, profile) {
            Ok(table) => table,
            Err(err) => return RunEnd::Failed(format!("Could not run {} on {}: {err}", launch.agent, hosted.name)),
        };
        // The lotar CLI there sees no tickets: lotar's MCP server, with or
        // without `mcp.lotar` (DEV-983).
        if let Some(server) = hosted.lotar_mcp_server() {
            session_profile.mcp_servers.insert("lotar".to_string(), server);
        }
    }
    if t3_launches {
        notes.extend(resolve_t3_effort(launch, &table, &mut session_profile));
    }
    for note in notes {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
    let t3_profile_env = session_profile.env.clone();
    // A session the agent can't resume gets a new one with a handoff (DEV-757);
    // not a t3 one, whose thread may still run in T3 Code (DEV-738).
    let fallback_profile = (launch.resume && launch.runner_kind != AgentRunnerKind::T3).then(|| session_profile.clone());
    let mut resumed = launch.resume;
    let mut prompt = std::borrow::Cow::Borrowed(prompt);
    if let Some(note) = host_prompt {
        prompt.to_mut().append("Agent host", &note);
    }
    let failed = |err: &dyn std::fmt::Display| RunEnd::Failed(format!("Could not start the {} session {}: {err}", launch.agent, launch.name));
    // A start that fails counts against its provider on this Mac: enough of
    // them hold it, so the next jobs run on their usage fallback (DEV-1177,
    // DEV-1382). A session that can only not be resumed, or LoTaR's own failure
    // (a session in use, the registry, T3 Code's thread list), says nothing about it (DEV-1383).
    let provider = launch.hosted.is_none().then(|| local_provider(job_id)).flatten();
    let note = |note: Option<String>| {
        if let Some(note) = note {
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
    };
    let start_failed = |err: &crate::services::agent_runner::OpenSessionError| {
        if let (Some(message), Some(provider)) = (err.provider_failure(), provider.as_deref()) {
            note(crate::services::provider_gate::record_failure(tasks_dir, provider, ticket_id, message));
        }
        failed(err)
    };
    // The run's inputs are recorded once the session is open, with the prompt
    // and session mode it really got (DEV-767).
    let recorded_profile = session_profile.clone();
    // A hold set during the lookups above (a new T3 Code thread's model
    // catalog) keeps the session from opening (DEV-964).
    if let Some(held) = launch_gate(job_id, tasks_dir) {
        return held;
    }
    // Until its session runs, the job shows as starting (DEV-1046).
    mark_starting(tasks_dir, job_id, true);
    let stop = || {
        if crate::services::agent_active_jobs::cancel_requested(tasks_dir, job_id) {
            let _ = AgentJobService::cancel_job(job_id);
        }
        should_stop_job(job_id)
    };
    let open = if launch.resume { Open::Resume } else { Open::New };
    let opened = crate::services::agent_runner::open_session(launch.name, launch.agent, launch.cwd, &table, session_profile, open, &stop);
    let session = match opened {
        Ok(session) => session,
        Err(crate::services::agent_runner::OpenSessionError::Stopped) => return RunEnd::Stopped,
        Err(crate::services::agent_runner::OpenSessionError::NotResumable(err)) if fallback_profile.is_some() => {
            let (record, events) = match crate::services::agent_runner::keep_session(launch.name) {
                Ok(kept) => kept,
                Err(keep_err) => return failed(&format!("{err}; keeping it for a new one failed: {keep_err}")),
            };
            let note = format!(
                "This job would have continued the session {}, but it could not be resumed ({err}), so it starts a new one with a handoff.",
                launch.name
            );
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
            let why = format!("it could not be resumed ({err})");
            prompt.to_mut().append("Handoff", &handoff_text(tasks_dir, ticket_id, launch.ticket_ref, &record, &events, &why));
            resumed = false;
            let profile = fallback_profile.unwrap_or_default();
            match crate::services::agent_runner::open_session(launch.name, launch.agent, launch.cwd, &table, profile, Open::New, &stop) {
                Ok(session) => session,
                Err(crate::services::agent_runner::OpenSessionError::Stopped) => return RunEnd::Stopped,
                Err(err) => return start_failed(&err),
            }
        }
        Err(err) => return start_failed(&err),
    };
    let opened_at = Timestamp::now();
    // A thread the last launch of a session without one made after all keeps its provider, model and effort: the job
    // shows and records those (DEV-966).
    let mut recorded_profile = recorded_profile;
    if t3_launches
        && launch.resume
        && let Ok(record) = crate::services::agent_runner::registry().load(launch.name)
        && let Some(thread) = record.agent_session.as_deref()
    {
        let note = format!(
            "The session {} found the T3 Code thread {thread} its last launch made; it continues there on {}.",
            launch.name,
            record.profile.model.as_deref().unwrap_or("its model")
        );
        update_job(job_id, |state| {
            state.record.model = record.profile.model.clone();
            state.record.effort = record.profile.effort.map(|effort| effort.as_str().to_string());
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
        recorded_profile = harnessmux::Profile { env: recorded_profile.env, mcp_servers: recorded_profile.mcp_servers, ..record.profile };
    }
    let start = run_inputs::SessionStart {
        agent: launch.agent,
        name: launch.name,
        resume: resumed,
        cwd: launch.cwd,
        agent_env: table.get(launch.agent).map(|spec| spec.env.keys().cloned().collect()).unwrap_or_default(),
    };
    run_inputs::record(
        job_id,
        run_inputs::session_inputs(&prompt, launch.runner_kind, run_inputs::agent_profile_of(job_id), profile, &recorded_profile, &start),
    );
    if !publish_session(job_id, &session) {
        end_session(job_id, &session);
        return RunEnd::Stopped;
    }
    mark_starting(tasks_dir, job_id, false);
    // Settling the earlier jobs' threads runs beside the first prompt: the
    // open session stops after its idle TTL without one, and a slow T3 Code
    // server took longer than that (DEV-1128).
    std::thread::scope(|scope| {
        if launch.runner_kind == AgentRunnerKind::T3 {
            let own = crate::services::agent_runner::registry().load(launch.name).ok().and_then(|record| record.agent_session);
            scope.spawn(move || {
                for note in kept::settle_superseded(tasks_dir, ticket_id, own.as_deref()) {
                    update_job(job_id, |state| {
                        record_and_emit(state, "agent_job_progress", Some(note.clone()));
                    });
                }
            });
        }
        if let Some(title) = t3_rename_to {
            let t3_env: Vec<(String, String)> =
                table.get(launch.agent).map(|spec| spec.env.clone()).unwrap_or_default().into_iter().chain(t3_profile_env).collect();
            let note = rename_continued_t3_thread(launch, &table, &t3_env, resolve_repo_root(tasks_dir).as_deref(), &title);
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
        let how = if resumed { "Continuing the session" } else { "Session" };
        update_job(job_id, |state| {
            let note = format!("{how} {} (`harnessmux attach {}` follows it).", launch.name, launch.name);
            record_and_emit(state, "agent_job_progress", Some(note));
        });
        let end = drive_session(job_id, tasks_dir, &session, &prompt.text, &working_dir_prefixes(launch.cwd), profile, context_messages);
        if let Some(provider) = provider.as_deref() {
            record_session_health(job_id, tasks_dir, ticket_id, provider, session.name(), opened_at, &end);
        }
        end
    })
}

/// The provider a job's scope names, the one provider health tracks on this Mac.
pub(super) fn local_provider(job_id: &str) -> Option<String> {
    JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.scope.provider.clone())).filter(|provider| !provider.is_empty())
}

/// Record a local session's outcome for `agent.provider_health` (DEV-1382, DEV-1357):
/// a fast provider error or a refused turn ([`model_never_ran`]) counts against `provider`,
/// while any other non-stopped outcome counts as a success (ending a probe's hold).
pub(super) fn record_session_health(
    job_id: &str,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    provider: &str,
    session: &str,
    opened_at: Timestamp,
    end: &RunEnd,
) {
    let fast = Timestamp::now().duration_since(opened_at) <= crate::services::provider_gate::FAIL_FAST || is_model_refused(end);
    let note = match provider_failure(job_id, session, end).filter(|_| fast) {
        Some(error) => crate::services::provider_gate::record_failure(tasks_dir, provider, ticket_id, &error),
        None if !matches!(end, RunEnd::Stopped) => crate::services::provider_gate::record_success(tasks_dir, provider, ticket_id),
        None => None,
    };
    if let Some(note) = note {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
}

fn is_model_refused(end: &RunEnd) -> bool {
    matches!(end, RunEnd::Failed(message) if message.contains(MODEL_NOT_RUN))
}

/// The provider error a job ended on (DEV-1382, DEV-1357): the runner reported
/// the provider overloaded or the connection lost, the session ended by itself,
/// or a turn ended without running the model. Not a usage limit or login (their
/// own holds), nor the job's own outcome.
pub(super) fn provider_failure(job_id: &str, session: &str, end: &RunEnd) -> Option<String> {
    let failed = match end {
        RunEnd::Failed(_) => true,
        RunEnd::Exited(code) => *code != Some(0) && *code != Some(WAITS_FOR_ANSWER),
        _ => false,
    };
    if !failed {
        return None;
    }
    let errors = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.runner_errors.clone())).unwrap_or_default();
    provider_failure_in(&errors, session, end)
}

pub(super) fn provider_failure_in(errors: &[harnessmux::Failure], session: &str, end: &RunEnd) -> Option<String> {
    let reported = errors.iter().find(|failure| matches!(failure.kind, harnessmux::FailureKind::Overloaded | harnessmux::FailureKind::Transport));
    if let Some(failure) = reported {
        return Some(failure.error.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("the provider failed").chars().take(300).collect());
    }
    match end {
        RunEnd::Failed(message) if message.starts_with(&format!("The session {session} ended: ")) => Some(message.chars().take(300).collect()),
        RunEnd::Failed(message) if message.contains(MODEL_NOT_RUN) => Some(message.chars().take(300).collect()),
        _ => None,
    }
}

/// What the failure of a turn that ended without running the model says ([`model_never_ran`]).
pub(super) const MODEL_NOT_RUN: &str = "its turn ended without running the model";

/// Agents whose every turn that ran the model reports its tokens.
const REPORTS_TOKENS: [&str; 2] = ["claude", "codex"];

/// What a refused turn's reply says in its last line (Codex: "The '<model>' model is not supported when using Codex
/// with a ChatGPT account.", Claude: "API Error: …"), lowercase.
const REFUSAL_SIGNS: [&str; 6] = ["not supported", "unsupported", "not available", "does not exist", "api error", "denied"];

/// A turn that ended normally with no tool call and no tokens on an agent that always reports them, and no reply or
/// one whose last line is an error ([`REFUSAL_SIGNS`]): the provider refused it, and the agent passed its error off as
/// the reply (DEV-1357). A reply without that sign is a turn that ran, from an ACP command that reports no tokens. The
/// job's failure, naming the reply's last line.
pub(super) fn model_never_ran(
    agent: &str,
    stop_reason: harnessmux::StopReason,
    usage: &harnessmux::Usage,
    tool_called: bool,
    reply: Option<&str>,
) -> Option<String> {
    let no_tokens = usage.input_tokens.unwrap_or(0) == 0 && usage.output_tokens.unwrap_or(0) == 0;
    if stop_reason != harnessmux::StopReason::EndTurn || tool_called || !no_tokens || !REPORTS_TOKENS.contains(&agent) {
        return None;
    }
    let said = reply.and_then(|reply| reply.lines().map(str::trim).rfind(|line| !line.is_empty())).map(|line| line.chars().take(300).collect::<String>());
    if let Some(said) = said.as_deref() {
        let said = said.to_lowercase();
        if !REFUSAL_SIGNS.iter().any(|sign| said.contains(sign)) {
            return None;
        }
    }
    // "did not start its session", like a start that timed out: the automation's start-failure retry matches it
    // (`.tasks/DEV/automation.yml`, "Review session did not start: start it once more").
    Some(format!("the {agent} agent did not start its session: {MODEL_NOT_RUN} (no tool call, no tokens); it said: {}", said.as_deref().unwrap_or("nothing")))
}

/// Pass the resolved option through harnessmux's native options because its generic T3 effort always uses `effort`.
pub(super) fn resolve_t3_effort(launch: &SessionLaunch<'_>, table: &harnessmux::AgentTable, profile: &mut harnessmux::Profile) -> Option<String> {
    let effort = profile.effort.take()?;
    let (Some(provider), Some(model)) = (&profile.provider, &profile.model) else {
        return Some(format!("T3 Code will use the project's default model and effort; skipping requested effort {effort} without a provider and model."));
    };
    let option = (|| {
        let spec = table.get(launch.agent).map_err(|err| err.to_string())?;
        let (program, args) = block_on(spec.launch_command()).map_err(|err| err.to_string())?;
        let env = spec.env.iter().chain(&profile.env).map(|(key, value)| (key.clone(), value.clone())).collect();
        let ssh = launch.hosted.map(|hosted| &hosted.ssh);
        let cli = T3Cli { program, args, env, cwd: launch.cwd.to_path_buf() };
        crate::services::t3_thread_api::effort_option(&cli, ssh, provider, model)
    })();
    match option {
        Ok(Some(id)) => {
            profile.options.insert(id, effort.to_string());
            None
        }
        Ok(None) => Some(format!("T3 Code's {provider} model {model} has no reasoning effort option; skipping requested effort {effort}.")),
        Err(err) => {
            // Without the catalog, keep harnessmux's generic `effort`: it is right for Claude, the default provider.
            let note = format!("Could not look up T3 Code's reasoning effort option for {provider}/{model}; passing effort {effort} as `effort`: {err}");
            profile.effort = Some(effort);
            Some(note)
        }
    }
}

/// Note in the job's record that other processes read whether its session is still starting (DEV-1046), so
/// `agent list-running` and `/api/status` show a start that hangs before [`agent_runner::session_start_limit`]
/// fails it.
pub(super) fn mark_starting(tasks_dir: &std::path::Path, job_id: &str, starting: bool) {
    let Some(mut record) = crate::services::agent_active_jobs::find(tasks_dir, job_id) else { return };
    record.starting_since = starting.then(time::now_rfc3339);
    crate::services::agent_active_jobs::register(tasks_dir, &record);
}

/// Note in the job's record the merge step it runs now (`None`: none), so a
/// process that takes the job over after this one died ends it (DEV-1188).
pub(super) fn mark_check(job_id: &str, check: Option<crate::services::agent_active_jobs::OwnedProcess>) {
    let Some(tasks_dir) = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.record.tasks_dir.clone())) else {
        return;
    };
    let Some(mut record) = crate::services::agent_active_jobs::find(&tasks_dir, job_id) else { return };
    record.check = check;
    crate::services::agent_active_jobs::register(&tasks_dir, &record);
}

/// Make the session the job's runtime, unless the job was cancelled meanwhile.
pub(super) fn publish_session(job_id: &str, session: &harnessmux::Session) -> bool {
    let Ok(mut registry) = JOB_REGISTRY.lock() else {
        return false;
    };
    let Some(state) = registry.jobs.get_mut(job_id).filter(|state| state.record.status != AgentJobStatus::Cancelled) else {
        return false;
    };
    state.record.session_id = Some(session.name().to_string());
    state.runtime = Some(AgentJobRuntime::Session(session.clone()));
    true
}

/// Turns one job runs at most: a rule that tells the agent about its own
/// comments would otherwise keep it going.
pub(super) const MAX_TURNS: u64 = 10;

/// The agent's reply in the running turn as it streams in (DEV-511): whole
/// paragraphs outside code blocks go to the job log as they arrive, the rest
/// when a tool starts, the agent asks or the turn ends.
#[derive(Default)]
pub(super) struct ReplyStream {
    pub(super) pending: String,
    /// Part of this turn's reply is in the job log already.
    pub(super) streamed: bool,
}

impl ReplyStream {
    pub(super) fn push(&mut self, delta: &str) -> Option<String> {
        self.pending.push_str(delta);
        let pending = &self.pending;
        let cut = pending.match_indices("\n\n").map(|(at, _)| at + 2).filter(|&end| pending[..end].matches("```").count().is_multiple_of(2)).last()?;
        let part: String = self.pending.drain(..cut).collect();
        self.part(&part)
    }

    pub(super) fn flush(&mut self) -> Option<String> {
        let part = std::mem::take(&mut self.pending);
        self.part(&part)
    }

    pub(super) fn part(&mut self, part: &str) -> Option<String> {
        let part = part.trim();
        if part.is_empty() {
            return None;
        }
        self.streamed = true;
        Some(part.to_string())
    }
}

/// What a job's agent costs (DEV-511). Agents report the session's total so
/// far (ACP `usage_update`), which starts over when the agent process starts
/// again (`session.started`).
#[derive(Default)]
pub(super) struct CostMeter {
    /// The session's total the agent reported last.
    pub(super) total: f64,
    pub(super) job: f64,
    pub(super) turn: Option<f64>,
}

impl CostMeter {
    /// Starts after what the session cost before the job: the last total in its event log since its agent started.
    pub(super) fn after(earlier: &[harnessmux::Event]) -> Self {
        let mut meter = Self::default();
        for event in earlier {
            match &event.body {
                harnessmux::EventBody::SessionStarted { .. } => meter.total = 0.0,
                harnessmux::EventBody::Usage(usage) => meter.total = usage.cost_usd.unwrap_or(meter.total),
                _ => {}
            }
        }
        meter
    }

    pub(super) fn report(&mut self, total: f64) {
        // A total below the last one is a new agent process whose start the job didn't see.
        let spent = if total >= self.total { total - self.total } else { total };
        self.total = total;
        self.job += spent;
        *self.turn.get_or_insert(0.0) += spent;
    }
}

/// Run `prompt` as the next turn of `session`, then the turns that messages
/// queue meanwhile (the message box, `harnessmux send`, DEV-384), and record
/// their events on the job. The job ends with the last of them, when its
/// cost passes the profile's budget, or when [`watch::JobWatch`] ends it.
pub(super) fn drive_session(
    job_id: &str,
    tasks_dir: &std::path::Path,
    session: &harnessmux::Session,
    prompt: &str,
    prefixes: &[String],
    profile: &AgentProfileDetail,
    context_messages: &mut Vec<crate::services::agent_context_service::AgentContextMessage>,
) -> RunEnd {
    let status = block_on(session.status()).map_err(|err| err.to_string());
    let agent = status.as_ref().map(|status| status.agent.clone()).unwrap_or_default();
    let agent_session = status.as_ref().ok().and_then(|status| status.agent_session.clone());
    let (mut events, earlier) = SessionEvents::open(status.map(|status| status.events), || session.events());
    // A resumed session starts before the job listens: its start is only in the log.
    let link = last_session_link(&earlier);
    let mut meter = CostMeter::after(&earlier);
    // A job taken over from a stopped process has cost something already.
    meter.job = AgentJobService::get_job(job_id).and_then(|job| job.usage).and_then(|usage| usage.cost_usd).unwrap_or(0.0);
    let first = match block_on(session.send(prompt.to_string())) {
        Ok(turn) => turn,
        Err(err) => return RunEnd::Failed(format!("Could not send the prompt to the session {}: {err}", session.name())),
    };
    record_transcript(job_id, &transcript_ref(session.name(), &agent, agent_session.as_deref(), first, link));
    let providers = crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir));
    let usage_source = crate::services::provider_usage::Source::of(&providers, profile);
    let settings = TurnSettings {
        first,
        prefixes,
        budget: profile.max_budget_usd,
        stall_timeout_seconds: profile.stall_timeout_seconds,
        max_runtime_minutes: profile.max_runtime_minutes,
        agent: &agent,
        agent_session: agent_session.as_deref(),
        link,
        usage_source: &usage_source,
        asks_result: matches!(profile.runner.parse(), Ok(AgentRunnerKind::T3)),
        acp: profile.runner.parse().is_ok_and(crate::services::agent_runner::is_acp),
    };
    let end = drive_turns(job_id, tasks_dir, session, &mut events, settings, meter, context_messages);
    let agy_readings = crate::services::provider_usage::record_agy_usage(&providers, &usage_source, profile, job_id);
    if providers.of_usage(&usage_source.provider).is_some_and(|spec| spec.usage_reader == crate::config::types::AgentUsageReader::Agy) {
        update_job(job_id, |state| {
            state.antigravity_usage = Some(agy_readings.clone());
        });
    }
    if matches!(end, RunEnd::Failed(_) | RunEnd::Stopped) {
        update_job(job_id, |state| state.record.incomplete_token_usage = true);
        end_session(job_id, session);
    }
    end
}

/// Ends the session of a job that failed or stopped, so its agent doesn't run on beside the next job (DEV-1195).
pub(super) fn end_session(job_id: &str, session: &harnessmux::Session) {
    if let Some(note) = crate::services::agent_runner::end_session(session) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
}

/// Whether a session event shows the agent at work, for the stall watch: usage and config reports come from the
/// runner and keep coming while the agent hangs (DEV-1207).
pub(super) fn is_agent_sign(body: &harnessmux::EventBody) -> bool {
    use harnessmux::EventBody;
    !matches!(body, EventBody::Usage(_) | EventBody::ConfigChanged { .. })
}

/// What a job's turns run with.
#[derive(Clone, Copy)]
pub(super) struct TurnSettings<'a> {
    /// The job's first turn.
    pub(super) first: u64,
    pub(super) prefixes: &'a [String],
    pub(super) budget: Option<f64>,
    /// The profile's `stall_timeout_seconds`.
    pub(super) stall_timeout_seconds: Option<u64>,
    /// The profile's `max_runtime_minutes`.
    pub(super) max_runtime_minutes: Option<u64>,
    /// The session's agent, the agent's own session and the link when the job started.
    pub(super) agent: &'a str,
    pub(super) agent_session: Option<&'a str>,
    pub(super) link: Option<&'a str>,
    /// Whom the agent's usage-limit readings are for (DEV-862).
    pub(super) usage_source: &'a crate::services::provider_usage::Source,
    /// The turns submit a `{summary}` result (t3, DEV-877) that becomes the job's last message.
    pub(super) asks_result: bool,
    /// An ACP agent: its `Message` joins every part it streamed, and the last part becomes the job's last message
    /// (DEV-1418). Amp's and T3 Code's `Message` is a final result of its own.
    pub(super) acp: bool,
}

/// What the job loop asks of a session besides its events.
pub(super) trait TurnControl {
    fn name(&self) -> &str;
    fn cancel(&self);
    /// No turn runs and none is queued.
    fn idle(&self) -> bool;
}

impl TurnControl for harnessmux::Session {
    fn name(&self) -> &str {
        harnessmux::Session::name(self)
    }

    fn cancel(&self) {
        let _ = block_on(harnessmux::Session::cancel(self));
    }

    fn idle(&self) -> bool {
        block_on(self.status()).is_ok_and(|status| status.turn.is_none() && status.queued == 0)
    }
}

/// A finished turn's token counts, with `input_tokens` the whole prompt, cache reads and writes included.
/// Claude, Codex and Antigravity report uncached input apart from the cache buckets (Antigravity: DEV-1465); other
/// agents, such as Copilot, report the whole prompt as input already (DEV-1006).
pub(super) fn turn_usage(
    providers: &crate::services::provider_registry::ProviderRegistry,
    agent: &str,
    usage: &harnessmux::Usage,
    cache_write_tokens: Option<u64>,
) -> crate::api_types::AgentJobUsage {
    let disjoint = providers.splits_cache_tokens(agent);
    crate::api_types::AgentJobUsage {
        input_tokens: match (usage.input_tokens, usage.cached_input_tokens, cache_write_tokens) {
            (None, None, None) => None,
            (input, read, written) if disjoint => Some(input.unwrap_or(0).saturating_add(read.unwrap_or(0)).saturating_add(written.unwrap_or(0))),
            (input, _, _) => input,
        },
        cached_input_tokens: usage.cached_input_tokens,
        cache_write_tokens,
        output_tokens: usage.output_tokens,
        turns: Some(1),
        ..Default::default()
    }
}

/// Record the events of turn `first` and the turns after it until the session is idle.
pub(super) fn drive_turns(
    job_id: &str,
    tasks_dir: &std::path::Path,
    session: &impl TurnControl,
    events: &mut SessionEvents,
    settings: TurnSettings<'_>,
    mut meter: CostMeter,
    context_messages: &mut Vec<crate::services::agent_context_service::AgentContextMessage>,
) -> RunEnd {
    use harnessmux::EventBody;
    let TurnSettings { first, prefixes, budget, stall_timeout_seconds, max_runtime_minutes, agent, agent_session, link, usage_source, asks_result, acp } =
        settings;
    let providers = crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir));
    // The turn's final reply and the summary its result holds (DEV-877).
    let mut final_reply: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut completed = false;
    let mut reply = ReplyStream::default();
    // The turn's last agent message: an ACP agent's `Message` is every streamed part joined, the plan first (DEV-1418).
    let mut streamed = String::new();
    let mut last_part = String::new();
    let mut part_ended = false;
    // The agent's thinking, by paragraph like its reply (DEV-766).
    let mut thought = ReplyStream::default();
    let mut tools = tools::ToolCalls::default();
    let mut tool_called = false;
    let thought_part = |part: String| {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_thought", Some(part.clone()));
        });
    };
    let tool_entry = |tool: crate::api_types::AgentJobTool| {
        update_job(job_id, |state| {
            let event = record_tool(state, tool.clone());
            // What the agent does now, as before DEV-766: a tool's start, or its failure.
            if tool.status != "completed" {
                state.record.last_message = event.message;
            }
        });
    };
    let progress = |message: String| {
        update_job(job_id, |state| {
            state.record.last_message = Some(message.clone());
            record_and_emit(state, "agent_job_progress", Some(message.clone()));
        });
    };
    let reply_part = |part: String| {
        update_job(job_id, |state| {
            state.record.last_message = Some(part.clone());
            record_and_emit(state, "agent_job_message", Some(part.clone()));
        });
    };
    let finish = |exit_code: i32, reported_cost: bool| {
        // In the log only: the job's last message, its summary, stays the agent's reply or the turn's error (DEV-704).
        if budget.is_some() && !reported_cost {
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some("The agent reported no cost, so the profile's max_budget_usd was not checked.".to_string()));
            });
        }
        RunEnd::Exited(Some(exit_code))
    };
    let mut turns = 0;
    let mut exit_code = 0;
    let mut reported_cost = false;
    let ticket_id = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.record.ticket_id.clone())).unwrap_or_default();
    let ticket_id = ticket_id.as_str();
    let mut agent_name = agent.to_string();
    let mut agent_session = agent_session.map(str::to_string);
    let mut link = link.map(str::to_string);
    if let Some(link) = link.as_deref() {
        link_session(job_id, tasks_dir, ticket_id, link);
    }
    let mut waiting = false;
    // A turn runs or was prompted: the job's first from the start.
    let mut in_turn = true;
    let mut watch = watch::JobWatch::new(job_id, tasks_dir, ticket_id, stall_timeout_seconds).with_max_runtime(max_runtime_minutes);
    loop {
        if crate::services::agent_active_jobs::cancel_requested(tasks_dir, job_id) {
            let _ = AgentJobService::cancel_job(job_id);
        }
        match watch.check() {
            Some(watch::WatchEnd::MovedOn) => {
                let _ = AgentJobService::cancel_job(job_id);
            }
            Some(watch::WatchEnd::Failed(why)) => {
                session.cancel();
                return RunEnd::Failed(why);
            }
            None => {}
        }
        if should_stop_job(job_id) {
            session.cancel();
            return RunEnd::Stopped;
        }
        let event = match events.next(Duration::from_millis(200)) {
            Ok(None) => continue,
            Err(why) => return RunEnd::Failed(format!("The session {} {why}", session.name())),
            Ok(Some(event)) => event,
        };
        if is_agent_sign(&event.body) {
            watch.activity();
        }
        if event.turn.is_some_and(|turn| turn < first) {
            continue;
        }
        let ended = event.body.ends_turn();
        if matches!(event.body, EventBody::TurnStarted { .. }) {
            in_turn = true;
        }
        // Thinking ends where the agent acts or replies.
        if !matches!(event.body, EventBody::ThoughtDelta { .. } | EventBody::Usage(_) | EventBody::ConfigChanged { .. })
            && let Some(part) = thought.flush()
        {
            thought_part(part);
        }
        if matches!(event.body, EventBody::ToolStarted { .. } | EventBody::Plan { .. } | EventBody::PermissionRequested { .. } | EventBody::ThoughtDelta { .. })
        {
            part_ended = true;
            if let Some(part) = reply.flush() {
                reply_part(part);
            }
        }
        let at = event.ts.clone();
        match event.body {
            EventBody::SessionStarted { agent, how, agent_session: started_session, link: session_link, .. } => {
                meter.total = 0.0;
                let id = started_session.as_deref().map(|id| format!(", {id}")).unwrap_or_default();
                if started_session.is_some() {
                    agent_session = started_session;
                }
                let at = session_link.as_deref().map(|link| format!(": {link}")).unwrap_or_default();
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_init", Some(format!("{agent} session {how}{id}{at}")));
                });
                if let Some(new) = session_link.filter(|new| link.as_ref() != Some(new)) {
                    link_session(job_id, tasks_dir, ticket_id, &new);
                    link = Some(new);
                }
                agent_name = agent;
            }
            EventBody::TurnStarted { prompt } if event.turn != Some(first) => {
                context_messages.push(build_user_message(&prompt));
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_input", Some(prompt.clone()));
                });
                if let Some(turn) = event.turn {
                    record_transcript(job_id, &transcript_ref(session.name(), &agent_name, agent_session.as_deref(), turn, link.as_deref()));
                }
            }
            EventBody::MessageDelta { text } => {
                if !text.trim().is_empty() && std::mem::take(&mut part_ended) {
                    last_part.clear();
                }
                last_part.push_str(&text);
                streamed.push_str(&text);
                if let Some(part) = reply.push(&text) {
                    reply_part(part);
                }
            }
            EventBody::Message { text } if !text.trim().is_empty() => {
                let text = text.trim().to_string();
                context_messages.push(build_assistant_message(&text));
                // What streamed is in the log already; the last message of the reply is the job's last message.
                let rest = if reply.streamed { reply.flush() } else { Some(text.clone()) };
                reply = ReplyStream::default();
                let last = std::mem::take(&mut last_part);
                let joined = std::mem::take(&mut streamed).trim() == text && acp;
                let text = Some(last.trim().to_string()).filter(|last| joined && !last.is_empty()).unwrap_or(text);
                update_job(job_id, |state| {
                    if let Some(rest) = rest.clone() {
                        record_and_emit(state, "agent_job_message", Some(rest));
                    }
                    state.record.last_message = Some(text.clone());
                });
                final_reply = Some(text);
            }
            EventBody::Output { output } => {
                summary = output.get("summary").and_then(serde_json::Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_string);
            }
            EventBody::Milestone { name, run, outcome, request, kind } => {
                let message = t3_state::milestone_message(&name, run.as_deref(), outcome.as_deref(), request.as_deref(), kind.as_deref());
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(message.clone()));
                });
            }
            EventBody::ThoughtDelta { text } => {
                if let Some(part) = thought.push(&text) {
                    thought_part(part);
                }
            }
            EventBody::ToolStarted { id, title, kind, input, locations } => {
                tool_called = true;
                tool_entry(tools.started(id, tools::ToolFields { title: Some(title), kind, input, locations }, at, prefixes));
            }
            EventBody::ToolUpdated { id, title, kind, input, locations } => {
                if let Some(tool) = tools.updated(id, tools::ToolFields { title, kind, input, locations }, prefixes) {
                    tool_entry(tool);
                }
            }
            EventBody::ToolFinished { id, status, title, output } => tool_entry(tools.finished(id, &status, title, output.as_deref(), at, prefixes)),
            EventBody::Plan { entries } => {
                let plan: Vec<_> = entries
                    .into_iter()
                    .map(|entry| crate::api_types::AgentJobPlanEntry { content: entry.content, status: entry.status, priority: entry.priority })
                    .collect();
                update_job(job_id, |state| {
                    record_plan(state, plan.clone());
                });
            }
            EventBody::PermissionRequested { request, title, options } => {
                let question = crate::api_types::AgentJobQuestion {
                    request,
                    title,
                    options: options
                        .into_iter()
                        .map(|option| crate::api_types::AgentJobQuestionOption { id: option.id, name: option.name, kind: option.kind })
                        .collect(),
                };
                let names = question.options.iter().map(|option| option.name.as_str()).collect::<Vec<_>>().join(", ");
                let message = format!("{} ({names})", question.title);
                update_job(job_id, |state| {
                    state.record.question = Some(question.clone());
                    record_and_emit(state, "agent_job_question", Some(message.clone()));
                });
            }
            EventBody::PermissionAnswered { request, option, by } => update_job(job_id, |state| {
                let title = state.record.question.as_ref().filter(|question| question.request == request).map(|question| question.title.clone());
                if title.is_some() {
                    state.record.question = None;
                }
                let answer = option.clone().unwrap_or_else(|| "cancelled".to_string());
                let message = format!("{}: {answer} ({by})", title.unwrap_or_else(|| format!("Permission request {request}")));
                record_and_emit(state, "agent_job_progress", Some(message));
            }),
            EventBody::Usage(usage) => {
                if let Some(limit) = &usage.rate_limit {
                    crate::services::provider_usage::record(crate::services::provider_usage::UsageReading::from_rate_limit(
                        usage_source,
                        limit,
                        job_id,
                        jiff::Timestamp::now(),
                    ));
                }
                if usage.context_used.is_some() || usage.context_size.is_some() {
                    let context = crate::api_types::AgentJobUsage { context_used: usage.context_used, context_size: usage.context_size, ..Default::default() };
                    update_job(job_id, |state| state.record.usage.get_or_insert_with(Default::default).add(&context));
                }
                if let Some(total) = usage.cost_usd {
                    reported_cost = true;
                    meter.report(total);
                }
                if let Some(budget) = budget.filter(|budget| meter.job > *budget) {
                    session.cancel();
                    let usage = crate::api_types::AgentJobUsage { cost_usd: meter.turn.take(), ..Default::default() };
                    update_job(job_id, |state| state.record.usage.get_or_insert_with(Default::default).add(&usage));
                    return RunEnd::Failed(format!(
                        "The job cost ${:.2}, more than the profile's max_budget_usd of ${budget:.2}; LoTaR cancelled the agent's turn.",
                        meter.job
                    ));
                }
            }
            EventBody::Notice { text } => progress(text),
            EventBody::TurnFinished { stop_reason, usage } => {
                let refused = model_never_ran(&agent_name, stop_reason, &usage, tool_called, final_reply.as_deref());
                // harnessmux 0.5 exposes cache writes only on the raw ACP response.
                let cache_write_tokens = event.raw.as_ref().and_then(|raw| raw.pointer("/usage/cachedWriteTokens")).and_then(serde_json::Value::as_u64);
                let complete =
                    usage.input_tokens.is_some() && usage.cached_input_tokens.is_some() && cache_write_tokens.is_some() && usage.output_tokens.is_some();
                let usage = crate::api_types::AgentJobUsage {
                    cost_usd: usage.cost_usd.or(meter.turn.take()),
                    ..turn_usage(&providers, agent, &usage, cache_write_tokens)
                };
                update_job(job_id, |state| {
                    state.record.incomplete_token_usage |= !complete;
                    let recorded = state.record.usage.get_or_insert_with(Default::default);
                    recorded.provider = Some(usage_source.provider.clone());
                    recorded.add(&usage);
                });
                if let Some(why) = refused {
                    return RunEnd::Failed(why);
                }
                waiting = stop_reason == harnessmux::StopReason::WaitingForAnswer;
                completed = stop_reason == harnessmux::StopReason::EndTurn;
                exit_code = match stop_reason {
                    harnessmux::StopReason::EndTurn => 0,
                    harnessmux::StopReason::WaitingForAnswer => WAITS_FOR_ANSWER,
                    harnessmux::StopReason::Cancelled => {
                        progress("The turn was cancelled outside LoTaR.".to_string());
                        1
                    }
                    other => {
                        progress(format!(
                            "The turn stopped: {}",
                            serde_json::to_value(other).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
                        ));
                        1
                    }
                };
            }
            EventBody::TurnFailed { error, kind, resets_at, retryable } => {
                let error = crate::services::agent_runner::naming_the_agent(session.name(), &error);
                let failure = harnessmux::Failure { error: error.clone(), kind, resets_at, retryable };
                update_job(job_id, |state| {
                    state.runner_errors.push(failure.clone());
                    state.record.incomplete_token_usage = true;
                });
                progress(error);
                exit_code = 1;
            }
            // A session idle after its last turn ended stops the agent (DEV-644): the turn's outcome stands.
            EventBody::SessionEnded { reason } if reason == "idle" && !in_turn => return finish(exit_code, reported_cost),
            EventBody::SessionEnded { reason } => {
                let reason = crate::services::agent_runner::naming_the_agent(session.name(), &reason);
                return RunEnd::Failed(format!("The session {} ended: {reason}", session.name()));
            }
            _ => {}
        }
        if !ended {
            continue;
        }
        if let Some(part) = reply.flush() {
            reply_part(part);
        }
        reply = ReplyStream::default();
        thought = ReplyStream::default();
        last_part.clear();
        streamed.clear();
        part_ended = false;
        tool_called = false;
        if asks_result && std::mem::take(&mut completed) {
            let reply = final_reply.take();
            update_job(job_id, |state| match summary.take() {
                Some(summary) => {
                    record_and_emit(state, "agent_job_progress", Some(format!("The agent's summary: {summary}")));
                    state.record.last_message = Some(summary);
                }
                None => {
                    record_and_emit(
                        state,
                        "agent_job_progress",
                        Some("The agent submitted no result with a summary (t3_submit_output); the job's last message is its final reply.".to_string()),
                    );
                    if reply.is_some() {
                        state.record.last_message.clone_from(&reply);
                    }
                }
            });
        }
        final_reply = None;
        summary = None;
        in_turn = false;
        turns += 1;
        update_job(job_id, |state| state.record.question = None);
        if waiting {
            let at = link.as_deref().map(|link| format!(": {link}")).unwrap_or_default();
            return RunEnd::WaitingForAnswer(format!("The {agent_name} session waits for an answer{at}"));
        }
        if session.idle() {
            return finish(exit_code, reported_cost);
        }
        if turns >= MAX_TURNS {
            session.cancel();
            progress(format!("The job ran {MAX_TURNS} turns; the messages still queued stay on the ticket."));
            return finish(exit_code, reported_cost);
        }
    }
}

/// A session's events in order. When the broadcast channel lags (a chatty turn
/// sends more than it holds), the missed ones come from the session's event log
/// (DEV-520), so the turn's end is never lost. harnessmux numbers events one
/// after another; a gap the log can't fill (missing, unreadable or malformed)
/// fails the job. An owner that took the session over counts on from the count
/// its predecessor last saved, so its first event can repeat a seq in the log.
/// A t3 owner that follows the thread's run sends the run's items from its
/// start again; those the log already holds are skipped (DEV-1389).
pub(super) struct SessionEvents {
    pub(super) live: tokio::sync::broadcast::Receiver<harnessmux::Event>,
    /// The log, or why lotar doesn't know where it is.
    pub(super) log: Result<harnessmux::follow::Follower, String>,
    /// Events read but not handed out yet, by seq.
    pub(super) pending: std::collections::BTreeMap<u64, harnessmux::Event>,
    /// The last event handed out, or the log's last when it opened; none while the log is unknown.
    pub(super) last_seq: Option<u64>,
    /// Before the first event, nothing read is a duplicate: everything came after the log's end.
    pub(super) handed_out: bool,
    /// The t3 activity items the log held when it opened, by [`item_key`].
    pub(super) logged_items: std::collections::HashSet<String>,
}

/// A t3 activity item's event (its T3 item id and the event it gave), the
/// same when a new owner sends that item again; none for other events.
fn item_key(event: &harnessmux::Event) -> Option<String> {
    let id = event.raw.as_ref()?.get("itemId")?.as_str()?;
    Some(format!("{id}\n{}", serde_json::to_string(&event.body).ok()?))
}

impl SessionEvents {
    /// Reads the log to its end for the last seq, then subscribes: every later
    /// event is in the log, the channel or both.
    /// Also returns the log's events so far.
    pub(super) fn open(
        log: Result<std::path::PathBuf, String>,
        subscribe: impl FnOnce() -> tokio::sync::broadcast::Receiver<harnessmux::Event>,
    ) -> (Self, Vec<harnessmux::Event>) {
        let mut earlier = Vec::new();
        let log = log.and_then(|path| {
            let mut log = harnessmux::follow::Follower::from_start(&path);
            earlier = log.read_new().map_err(|err| err.to_string())?;
            Ok(log)
        });
        let last_seq = log.is_ok().then(|| earlier.last().map_or(0, |event| event.seq));
        let logged_items = earlier.iter().filter_map(item_key).collect();
        (Self { live: subscribe(), log, pending: Default::default(), last_seq, handed_out: false, logged_items }, earlier)
    }

    /// The next event, none when nothing came within `wait`. The error ends
    /// "The session <name> …": it ended, or lotar missed events it can't read back.
    pub(super) fn next(&mut self, wait: Duration) -> Result<Option<harnessmux::Event>, String> {
        use tokio::sync::broadcast::error::RecvError;
        let mut read_log = false;
        loop {
            if let Some(entry) = self.pending.first_entry() {
                let seq = *entry.key();
                match self.last_seq {
                    Some(last) if seq <= last && self.handed_out => {
                        entry.remove();
                        continue;
                    }
                    Some(last) if seq > last + 1 => {
                        if read_log {
                            return Err(format!("sent events {} to {} lotar missed and can't read back: its event log doesn't have them", last + 1, seq - 1));
                        }
                        self.read_log(seq - last - 1)?;
                        read_log = true;
                        continue;
                    }
                    _ => {
                        self.last_seq = Some(seq);
                        self.handed_out = true;
                        let event = entry.remove();
                        if item_key(&event).is_some_and(|key| self.logged_items.contains(&key)) {
                            continue;
                        }
                        return Ok(Some(event));
                    }
                }
            }
            match block_on(async { tokio::time::timeout(wait, self.live.recv()).await }) {
                Err(_) => return Ok(None),
                Ok(Err(RecvError::Closed)) => return Err("ended before the job's turn did.".to_string()),
                // The owner appends each event to the log before it sends it.
                Ok(Err(RecvError::Lagged(missed))) => self.read_log(missed)?,
                Ok(Ok(event)) => {
                    self.pending.insert(event.seq, event);
                }
            }
        }
    }

    /// Adds the log's new events to the pending ones.
    pub(super) fn read_log(&mut self, missed: u64) -> Result<(), String> {
        let read = match &mut self.log {
            Ok(log) => log.read_new().map_err(|err| err.to_string()),
            Err(why) => Err(format!("its event log is unknown: {why}")),
        };
        let read = read.map_err(|why| format!("sent {missed} events lotar missed and can't read back: {why}"))?;
        self.pending.extend(read.into_iter().map(|event| (event.seq, event)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harnessmux::{Failure, FailureKind};

    /// DEV-1382: an overload or transport error counts against the provider;
    /// a usage limit, a login or the agent's own failure does not.
    #[test]
    fn only_provider_errors_count_as_a_provider_failure() {
        let failed = RunEnd::Failed("exit 1".into());
        let overloaded = [Failure::new("\n  529 Overloaded\nretry later", FailureKind::Overloaded)];
        assert_eq!(provider_failure_in(&overloaded, "s", &failed).as_deref(), Some("529 Overloaded"));
        assert!(provider_failure_in(&[Failure::new("connection reset", FailureKind::Transport)], "s", &failed).is_some());
        for kind in [FailureKind::RateLimited, FailureKind::Quota, FailureKind::AuthRequired, FailureKind::ContextExhausted, FailureKind::Other] {
            assert!(provider_failure_in(&[Failure::new("no", kind)], "s", &failed).is_none(), "{kind:?}");
        }
        let ended = RunEnd::Failed("The session s ended: the agent exited".into());
        assert_eq!(provider_failure_in(&[], "s", &ended).as_deref(), Some("The session s ended: the agent exited"));
        assert!(provider_failure_in(&[], "other", &ended).is_none());
        let refused = RunEnd::Failed(format!("the codex agent did not start its session: {MODEL_NOT_RUN} (no tool call, no tokens); it said: not supported"));
        assert!(provider_failure_in(&[], "s", &refused).is_some_and(|why| why.contains(MODEL_NOT_RUN)));
    }
}
