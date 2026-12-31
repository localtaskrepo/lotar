//! What a job's runner does beyond harnessmux's session start, turn and stop
//! (DEV-1213). The harnessmux runners (ACP agents, Amp, a command) need
//! nothing more: [`Harness`]. T3 Code runs each session as a thread that goes
//! on in its server without lotar; that backend is crate lotar-agent-t3,
//! which lotar-lib registers at start with [`register_runner_backend`]
//! (DEV-1516). Without it a `t3` job fails at its start.

use super::*;
use crate::errors::AgentResult;

/// A runner's provider and model for a job that names none: T3 Code's
/// default for the project (DEV-987, DEV-1368).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSelection {
    pub instance_id: String,
    pub model: String,
    #[serde(default)]
    options: Vec<ModelOption>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct ModelOption {
    id: String,
    value: serde_json::Value,
}

impl ModelSelection {
    pub(crate) fn apply(&self, profile: &mut AgentProfileDetail) {
        profile.provider = Some(self.instance_id.clone());
        // A model the job names, a run's resolved `--model` too, stays (DEV-1368).
        profile.model.get_or_insert_with(|| self.model.clone());
        for option in &self.options {
            let value = match &option.value {
                serde_json::Value::String(value) => value.clone(),
                serde_json::Value::Bool(value) => value.to_string(),
                _ => continue,
            };
            profile.options.entry(option.id.clone()).or_insert(value);
        }
    }
}

/// A T3 Code thread of an earlier job that holds later jobs on its ticket.
#[derive(Debug, Clone)]
pub struct ThreadHold {
    pub thread: String,
    pub job: String,
    /// The thread's link in T3 Code, when `t3 thread show` names one.
    pub link: Option<String>,
    /// The thread waits for an answer rather than runs a turn (DEV-600).
    pub waiting: bool,
    /// How long the answer counts; then the backend asks again.
    pub until: jiff::Timestamp,
}

impl ThreadHold {
    pub(super) fn describe(&self) -> String {
        let what = if self.waiting { "waits for an answer" } else { "still runs" };
        format!("the T3 Code thread {} of the job {} {what}", self.thread, self.job)
    }
}

/// What [`RunnerBackend::prepare_launch`] decided for a session's start.
#[derive(Debug, Default)]
pub struct Launch {
    /// The session starts a new thread rather than continues one.
    pub new_thread: bool,
    /// Rename the continued thread to this before its turn (DEV-619).
    pub rename_to: Option<String>,
    /// For the job log.
    pub notes: Vec<String>,
}

/// A job's runner beyond harnessmux: its launch, a session that goes on in
/// the same thread, settling, a usage limit's pause, the provider instance a
/// job runs on, and threads that hold a ticket. Each default is what a
/// harnessmux runner does.
pub trait RunnerBackend: Sync {
    /// Before the session starts: its title and the settings the runner
    /// reads from the worktree. `Err` fails the job.
    fn prepare_launch(
        &self,
        _launch: &SessionLaunch<'_>,
        _tasks_dir: &std::path::Path,
        _ticket_id: &str,
        _profile: &AgentProfileDetail,
        _session: &mut harnessmux::Profile,
    ) -> AgentResult<Launch> {
        Ok(Launch::default())
    }

    /// Once the agent table is known: options the runner reads from its own
    /// catalog. A note for the job log.
    fn launch_options(
        &self,
        _launch: &SessionLaunch<'_>,
        _tasks_dir: &std::path::Path,
        _prepared: &Launch,
        _table: &harnessmux::AgentTable,
        _session: &mut harnessmux::Profile,
    ) -> Option<String> {
        None
    }

    /// In the open session, before its first turn. A note for the job log.
    fn before_turn(
        &self,
        _launch: &SessionLaunch<'_>,
        _tasks_dir: &std::path::Path,
        _prepared: &Launch,
        _table: &harnessmux::AgentTable,
        _env: &[(String, String)],
    ) -> Option<String> {
        None
    }

    /// Beside the first turn: the earlier jobs' sessions this one replaces.
    /// Notes for the job log.
    fn beside_turn(&self, _launch: &SessionLaunch<'_>, _tasks_dir: &std::path::Path, _ticket_id: &str) -> Vec<String> {
        Vec::new()
    }

    /// The session is a thread its server runs on without lotar: a turn goes
    /// on after lotar's process stops, and a usage limit pauses the turn
    /// until the reset (DEV-510, DEV-738, DEV-833). So a session that can't be
    /// resumed gets no second one beside it, and a job's retry after a usage
    /// limit continues the paused session.
    fn runs_on(&self) -> bool {
        false
    }

    /// Whether `error`, a line of a failure harnessmux reports, says the
    /// server the runner's jobs need doesn't run: its jobs wait for it
    /// rather than fail (DEV-1871).
    fn server_down(&self, _error: &str) -> bool {
        false
    }

    /// Whether a [`Self::server_down`] error also leaves open whether an
    /// earlier launch made a thread: the job's retry continues that session,
    /// which looks for the thread, as a new one could run beside it (DEV-1871).
    fn thread_undecided(&self, _error: &str) -> bool {
        false
    }

    /// A continued session stays on the provider it started on: a job routed
    /// to another provider (a review, a usage fallback or hold) starts a new
    /// session with a handoff.
    fn keeps_provider(&self) -> bool {
        false
    }

    /// Why the continued session `record` can't take this job's turn, beyond
    /// what every runner checks: the job log's reason and the handoff's why.
    fn refuse_continue(
        &self,
        _tasks_dir: &std::path::Path,
        _config: &ResolvedConfig,
        _record: &harnessmux::registry::SessionRecord,
    ) -> Option<(String, &'static str)> {
        None
    }

    /// The effort the continued session `record` runs on, when harnessmux
    /// doesn't record the one asked for.
    fn continued_effort(&self, _tasks_dir: &std::path::Path, _job_id: &str, _record: &harnessmux::registry::SessionRecord) -> Option<String> {
        None
    }

    /// The name a job's lotar commands record as author and reporter, if the
    /// profile's `env` sets none (DEV-853): the runner's name, none for a
    /// `command` runner, which can be any program.
    fn reporter(
        &self,
        kind: AgentRunnerKind,
        _providers: &crate::services::provider_registry::ProviderRegistry,
        _profile: &AgentProfileDetail,
    ) -> Option<String> {
        (kind != AgentRunnerKind::Command).then(|| kind.as_str().to_string())
    }

    /// What the job's notes in the prompt add for this runner's sessions;
    /// `reporter` is the job's [`Self::reporter`] or the profile's own.
    fn prompt_notes(&self, _tasks_dir: &std::path::Path, _config: &ResolvedConfig, _ticket_id: &str, _is_merge_job: bool, _reporter: Option<&str>) -> String {
        String::new()
    }

    /// A handoff's line about the earlier session's agent session `thread`.
    fn handoff_note(&self, _thread: &str) -> Option<String> {
        None
    }

    /// A turn submits a `{summary}` result that becomes the job's last message (DEV-877).
    fn asks_result(&self) -> bool {
        false
    }

    /// Whether a usage fallback may replace this runner's provider, as it
    /// may a headless runner's (DEV-986).
    fn takes_usage_fallback(&self) -> bool {
        false
    }

    /// When the agent of the job on the harnessmux session `session` started
    /// working in its worktree, if earlier than the job (DEV-1274): its
    /// thread's first job, for a session that outlives its jobs.
    fn thread_since(&self, _tasks_dir: &std::path::Path, _session: Option<&str>) -> Option<String> {
        None
    }

    /// The provider and model the runner picks for a job that names none,
    /// while a usage hold, the provider gate or `avoid_author`
    /// (`gate_limited`) needs the provider it would run on.
    fn default_model(
        &self,
        _tasks_dir: &std::path::Path,
        _profile: &AgentProfileDetail,
        _pauses: &[QueuePause],
        _gate_limited: bool,
    ) -> Option<ModelSelection> {
        None
    }

    /// The job log's names of the end work's steps for [`Self::settle`] and
    /// [`Self::settle_kept`].
    fn end_steps(&self) -> (&'static str, &'static str) {
        ("settling its thread", "settling kept threads")
    }

    /// Settle a completed job's thread, once its end rules ran.
    fn settle(&self, _job_id: &str, _config: &ResolvedConfig) {}

    /// A cancelled job's thread `thread`, which runs on without lotar.
    fn stop_cancelled(&self, _job_id: &str, _tasks_dir: &std::path::Path, _ticket_id: &str, _agent: Option<&str>, _thread: &str) {}

    /// The session and thread a usage limit paused, which goes on at the reset by itself.
    fn paused_thread(&self, _session: Option<&str>) -> Option<(harnessmux::registry::SessionRecord, String)> {
        None
    }

    /// Settle the thread a usage limit paused, so it doesn't go on at the
    /// reset beside the job's retry: whether it is settled.
    fn settle_paused(&self, _tasks_dir: &std::path::Path, _record: &harnessmux::registry::SessionRecord, _profile: &AgentProfileDetail, _thread: &str) -> bool {
        true
    }

    /// Whether a background task started the run `run` of `thread` and no
    /// person wrote in it since; `None` when that can't be read.
    fn woken_by_task(&self, _tasks_dir: &std::path::Path, _ticket_id: &str, _agent: Option<&str>, _thread: &str, _run: &str) -> Option<bool> {
        None
    }

    /// The name the runner knows `provider` by: T3 Code's provider instance
    /// (`providers.<name>.t3_instance`).
    fn provider_instance(&self, _providers: &crate::services::provider_registry::ProviderRegistry, provider: String) -> String {
        provider
    }

    /// Whether the thread `thread` of an ended job on `ticket_id`, run by the
    /// agent profile `agent`, runs or waits for an answer.
    fn thread_busy(&self, _tasks_dir: &std::path::Path, _ticket_id: &str, _agent: Option<&str>, _thread: &str) -> bool {
        false
    }

    #[cfg(feature = "machine")]
    /// Stop the thread `thread` on the agent host its id routes to.
    fn stop_host_thread(&self, thread: &str, _why: &str) -> AgentResult<()> {
        Err(format!("this runner has no thread {thread} to stop").into())
    }

    /// What an agent host needs for a job of this runner, if the runner
    /// checks it itself rather than by its programs.
    #[cfg(feature = "machine")]
    fn host_check(&self) -> Option<AgentResult<crate::services::agent_hosts::Check>> {
        None
    }

    /// The thread `thread` of a host job runs on the host `ssh` reaches:
    /// stop, settle and show go there.
    #[cfg(feature = "machine")]
    fn route_thread(&self, _thread: &str, _ssh: &crate::services::agent_hosts::Ssh) {}

    /// Learn the threads of saved host jobs, so a later process routes them too.
    fn route_saved(&self, _tasks_dir: &std::path::Path, _jobs: &[std::sync::Arc<crate::services::agent_log_service::SavedJob>]) {}

    /// An earlier job's thread on the ticket that runs or waits for an answer.
    fn thread_hold(&self, _tasks_dir: &std::path::Path, _ticket_id: &str) -> Option<ThreadHold> {
        None
    }

    /// The thread that held the ticket at its last start, as recently known; asks nothing.
    fn recent_hold(&self, _ticket_id: &str) -> Option<ThreadHold> {
        None
    }

    /// The server's periodic look: threads of ended jobs that run again (DEV-626).
    fn look(&self, _tasks_dir: &std::path::Path) {}

    /// Settle the threads earlier jobs kept active, once nothing needs them (DEV-747).
    fn settle_kept(&self, _tasks_dir: &std::path::Path) {}
}

/// A harnessmux runner: harnessmux's session is all there is.
pub(super) struct Harness;

impl RunnerBackend for Harness {}

/// A `t3` profile in a lotar that registered no T3 Code runner.
struct Unbuilt;

const UNBUILT: &str = "this lotar was built without cargo feature `t3`, so it runs no T3 Code threads";

impl RunnerBackend for Unbuilt {
    fn prepare_launch(
        &self,
        _launch: &SessionLaunch<'_>,
        _tasks_dir: &std::path::Path,
        _ticket_id: &str,
        _profile: &AgentProfileDetail,
        _session: &mut harnessmux::Profile,
    ) -> AgentResult<Launch> {
        Err(UNBUILT.to_string().into())
    }

    fn runs_on(&self) -> bool {
        true
    }

    fn takes_usage_fallback(&self) -> bool {
        true
    }

    #[cfg(feature = "machine")]
    fn host_check(&self) -> Option<AgentResult<crate::services::agent_hosts::Check>> {
        Some(Err(UNBUILT.to_string().into()))
    }
}

/// The backends registered at start, by the runner they run (DEV-1516).
static REGISTERED: std::sync::RwLock<Vec<(AgentRunnerKind, &'static dyn RunnerBackend)>> = std::sync::RwLock::new(Vec::new());

/// Run the jobs of the runner `kind` on `backend` from now on: a runner
/// whose sessions need more than harnessmux, in a crate of its own. A
/// second registration for `kind` replaces the first.
pub fn register_runner_backend(kind: AgentRunnerKind, backend: &'static dyn RunnerBackend) {
    let mut registered = REGISTERED.write().unwrap_or_else(PoisonError::into_inner);
    registered.retain(|(known, _)| *known != kind);
    registered.push((kind, backend));
}

/// Whether this lotar can run jobs of the runner `kind`: `t3` only once
/// its crate registered a backend (feature `t3`).
pub fn runner_is_built(kind: AgentRunnerKind) -> bool {
    kind != AgentRunnerKind::T3 || REGISTERED.read().unwrap_or_else(PoisonError::into_inner).iter().any(|(known, _)| *known == kind)
}

/// The backend of the runner `kind`.
pub(super) fn runner_backend(kind: AgentRunnerKind) -> &'static dyn RunnerBackend {
    let registered = REGISTERED.read().unwrap_or_else(PoisonError::into_inner);
    match registered.iter().find(|(known, _)| *known == kind) {
        Some((_, backend)) => *backend,
        None if kind == AgentRunnerKind::T3 => &Unbuilt,
        None => &Harness,
    }
}

/// The backend of the runner a job or profile names; [`Harness`] for one lotar doesn't know.
pub(super) fn runner_backend_named(runner: &str) -> &'static dyn RunnerBackend {
    runner.parse().map_or(&Harness, runner_backend)
}

#[cfg(feature = "machine")]
/// The backend of an agent host's threads: hosts run threads only in T3 Code (DEV-901).
pub(super) fn host_thread_backend() -> &'static dyn RunnerBackend {
    runner_backend(AgentRunnerKind::T3)
}

/// The backends with threads that outlive their jobs, for the looks that
/// pass every ticket: none while no such runner is registered.
pub(super) fn thread_backends() -> Vec<&'static dyn RunnerBackend> {
    let registered = REGISTERED.read().unwrap_or_else(PoisonError::into_inner);
    registered.iter().map(|(_, backend)| *backend).filter(|backend| backend.runs_on()).collect()
}

/// An earlier job's thread that holds `ticket_id`, asking each backend.
pub(super) fn thread_hold(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<ThreadHold> {
    thread_backends().iter().find_map(|backend| backend.thread_hold(tasks_dir, ticket_id))
}

/// The thread that held `ticket_id` at its last start, as recently known; asks nothing.
pub(crate) fn recent_thread_hold(ticket_id: &str) -> Option<ThreadHold> {
    thread_backends().iter().find_map(|backend| backend.recent_hold(ticket_id))
}
