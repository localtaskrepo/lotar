//! The check gate (DEV-1498): what a merge's checks wait for before they
//! run on this machine. The default build's gate is the machine's check
//! lock (`agent_job_service::check_lock`, cargo feature `machine`), which
//! shares the machine's cores across jobs, worktrees and processes. A build
//! without it has an open gate: checks run at once, still under their
//! limits (`agent_job_service::check_watch`).

use crate::errors::AgentResult;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The line a held gate answers its waiters with: who holds it, and what a
/// check's watch adds (how long it held, a stall).
#[derive(Clone)]
pub struct HolderLine {
    pub holder: String,
    pub line: Arc<Mutex<String>>,
}

impl HolderLine {
    /// Answer with the holder and `notes` from now on.
    pub fn answer(&self, notes: &[String]) {
        let holder = &self.holder;
        let note = if notes.is_empty() { format!("{holder}\n") } else { format!("{holder}, {}\n", notes.join(", ")) };
        if let Ok(mut answer) = self.line.lock() {
            *answer = note;
        }
    }
}

/// A held gate; dropping it frees the gate.
pub trait CheckHold: Send {
    /// The line it answers waiters with.
    fn line(&self) -> HolderLine;
}

/// What a merge job's wait for the gate ended with.
pub enum ForJob {
    /// The gate, and whom the job waited for and how long (`None`: it was free).
    Held(Box<dyn CheckHold>, Option<(String, Duration)>),
    /// The lotar run that started this one holds it (`LOTAR_CHECK_LOCK_HELD=1`).
    HeldAbove,
    /// The gate can't be taken here: the job goes on without it (why).
    Unavailable(String),
    Cancelled,
    /// The gate stayed held past the wait's limit (why).
    TimedOut(String),
    /// This build gates no checks.
    #[cfg(any(test, not(feature = "machine")))]
    Open,
}

/// What merge checks wait for on this machine.
pub trait CheckGate: Sync {
    /// Whether a merge job waits for this gate before it starts; the open gate doesn't.
    fn gates_merges(&self) -> bool;

    /// Take `cores` of the gate (unset: all of it) for the merge job `job_id`
    /// of `ticket_id` as `holder`; `progress` logs the wait.
    fn for_job(&self, job_id: &str, tasks_dir: &Path, ticket_id: &str, cores: Option<usize>, holder: &str, progress: &dyn Fn(&str)) -> ForJob;

    /// Run `command` under `cores` of the gate (`lotar agent check-lock`):
    /// its exit code, or why it couldn't start.
    fn run_command(&self, command: &[String], cores: Option<usize>, progress: &dyn Fn(&str)) -> AgentResult<i32>;

    /// Who holds the gate and the first run waiting for it; `None` while it is free.
    fn held(&self) -> Option<(String, Option<String>)>;

    /// Why a merge of `ticket_id` that takes `cores` would wait for the gate
    /// now; `named` asks the holder its name, `join` keeps the merge's place
    /// in line. `None` when it would take it at once.
    fn waits(&self, ticket_id: &str, cores: Option<usize>, named: bool, join: bool) -> Option<String>;

    /// Keep the place in line of the merge of `ticket_id` that the last look
    /// at the queue of `tasks_dir` found waiting only for the gate, until
    /// the next call or `still_queued` says it left the queue; `None` keeps
    /// none (DEV-1791).
    fn keep_place(&self, tasks_dir: &Path, ticket_id: Option<&str>, still_queued: fn(&Path, &str) -> bool);

    /// Give the place in line of the queue of `tasks_dir` to the merge of
    /// `ticket_id`, now the first that waits only for the gate, before it
    /// joins (DEV-1800): the place of any of `queued`, the tickets whose
    /// merges wait in that queue. The place of a merge in `started` stays
    /// its job's.
    fn pass_place(&self, tasks_dir: &Path, ticket_id: &str, queued: &[&str], started: &[String]);

    /// Whether the process `pid`, or one below it, waits in line for the
    /// gate: a push's time limit stands still meanwhile (DEV-1673).
    fn waits_below(&self, pid: u32) -> bool;

    /// What a merge agent reads about taking the gate for its checks, on
    /// this machine or the agent host `host`; `None` when it takes none.
    fn agent_note(&self, cores: Option<usize>, host: Option<&str>) -> Option<String>;
}

/// The gate of this build.
pub fn gate() -> &'static dyn CheckGate {
    #[cfg(feature = "machine")]
    {
        &crate::services::agent_job_service::MachineLock
    }
    #[cfg(not(feature = "machine"))]
    {
        &Open
    }
}

/// The open gate: checks run at once, under their limits only.
#[cfg(any(test, not(feature = "machine")))]
pub struct Open;

#[cfg(any(test, not(feature = "machine")))]
impl CheckGate for Open {
    fn gates_merges(&self) -> bool {
        false
    }

    fn for_job(&self, _job_id: &str, _tasks_dir: &Path, _ticket_id: &str, _cores: Option<usize>, _holder: &str, _progress: &dyn Fn(&str)) -> ForJob {
        ForJob::Open
    }

    fn run_command(&self, command: &[String], _cores: Option<usize>, progress: &dyn Fn(&str)) -> AgentResult<i32> {
        crate::services::agent_job_service::check_watch::catch_signals();
        crate::services::agent_job_service::check_watch::run_in(
            None,
            &[],
            command,
            crate::services::agent_job_service::check_watch::Limits::from_env(),
            progress,
        )
    }

    fn held(&self) -> Option<(String, Option<String>)> {
        None
    }

    fn waits(&self, _ticket_id: &str, _cores: Option<usize>, _named: bool, _join: bool) -> Option<String> {
        None
    }

    fn keep_place(&self, _tasks_dir: &Path, _ticket_id: Option<&str>, _still_queued: fn(&Path, &str) -> bool) {}

    fn pass_place(&self, _tasks_dir: &Path, _ticket_id: &str, _queued: &[&str], _started: &[String]) {}

    fn waits_below(&self, _pid: u32) -> bool {
        false
    }

    fn agent_note(&self, _cores: Option<usize>, _host: Option<&str>) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_open_gate_holds_nothing_and_runs_a_check_at_once() {
        assert!(!Open.gates_merges());
        assert!(matches!(Open.for_job("job", Path::new("."), "TEST-1", None, "holder", &|_| {}), ForJob::Open));
        assert_eq!(Open.held(), None);
        assert_eq!(Open.waits("TEST-1", None, true, true), None);
        assert_eq!(Open.agent_note(None, None), None);
        let command = ["sh".to_string(), "-c".to_string(), "exit 3".to_string()];
        assert_eq!(Open.run_command(&command, None, &|_| {}).unwrap(), 3);
    }
}
