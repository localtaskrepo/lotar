use crate::api_types::{
    AgentJobCreateRequest, AgentParkedTicket, AgentProviderHold, AgentQueueMove as QueueMove, AgentQueueMoveResponse, AgentQueueOverview, AgentQueueStats,
    AgentQueuedTicket,
};
use crate::config::AgentConfigExt;
use crate::config::manager::ConfigManager;
use crate::config::types::AgentUsageFallback;
use crate::errors::AgentResult;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::agent_active_jobs::QueuedJob;
use crate::services::agent_job_service::{AgentJobService, QueueRoute};
use crate::services::launch_gate::{Hold, JobKind};
#[cfg(feature = "machine")]
use crate::services::provider_gate::kept_from;
use crate::services::provider_gate::{KeptPlace, ProviderSlots, QueueRank};
use crate::services::worker_priority;
use crate::utils::time::{self, Rfc3339};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const QUEUE_VERSION: u32 = 1;
const WORKER_POLL_MS: u64 = 300;
/// Retries of an entry whose start failed, after the first try.
const MAX_ATTEMPTS: u32 = 3;
/// How long a paused queue waits before it tries one held job again (DEV-604).
const PAUSE_RETRY_SECONDS: i64 = 600;
/// How long an update waits for another process's worker to drop the entry it
/// took just before (DEV-1692).
const WORKER_DROP_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AgentQueueState {
    version: u32,
    tasks_dir: String,
    updated_at: String,
    pending: Vec<AgentQueueEntry>,
    /// Entries a worker took and has not registered a job for yet: a worker
    /// that dies before that leaves them here for the next one (DEV-661).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    taken: Vec<AgentQueueEntry>,
    /// The open pauses: at most one for commit signing or a full disk, and
    /// one login and one network pause per provider. Usage holds are stored in a sidecar.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pauses: Vec<QueuePause>,
    /// The one pause an older build kept, read into `pauses`.
    #[serde(default, skip_serializing)]
    pause: Option<QueuePause>,
    /// Jobs the dependency check held back (DEV-530): each starts as it was
    /// once its ticket's prerequisites are done.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parked: Vec<ParkedEntry>,
    /// The latest entries a worker dropped for a ticket's change, for the
    /// update that made it, mostly in another process (DEV-1692).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dropped: Vec<ChangeDrop>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum QueueSidecar {
    Holds(Vec<QueuePause>),
    HoldsAndJobs {
        holds: Vec<QueuePause>,
        // Ticket ID, then enqueue time: v0.16.3 preserves both on a move.
        job_ids: BTreeMap<String, BTreeMap<String, String>>,
        /// Quota function holds (DEV-1010), apart from `holds`: a build
        /// before them would read one as its whole provider's hold.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        function_holds: Vec<QueuePause>,
    },
}

/// Why the queue holds jobs back (DEV-604).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    /// Commits can't be signed: the jobs that commit wait.
    Signing,
    /// The disk is full: every job waits.
    Disk,
    /// A provider's login fails (expired, signed out): the jobs on that
    /// provider wait (DEV-835).
    Auth,
    /// A provider's API can't be reached (no network, no DNS): the jobs on
    /// that provider wait (DEV-1862).
    Network,
    /// The server a runner's jobs need doesn't run (T3 Code's): the jobs on
    /// that runner wait (DEV-1871).
    Runner,
    /// An operator set a deadline for this provider's usage hold.
    Usage,
}

impl PauseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Signing => "signing",
            Self::Disk => "disk",
            Self::Auth => "auth",
            Self::Network => "network",
            Self::Runner => "runner",
            Self::Usage => "usage",
        }
    }

    /// Whether the pause is its provider's: a job on it hit the pause, and
    /// other providers' jobs run.
    pub fn of_provider(self) -> bool {
        matches!(self, Self::Auth | Self::Network | Self::Usage)
    }

    /// Whether the pause is the queue's: neither its provider's nor its
    /// runner's.
    pub fn of_queue(self) -> bool {
        matches!(self, Self::Signing | Self::Disk)
    }

    /// Whether a pause for this reason (and `of`, its provider or runner)
    /// joins the `open` one: signing and disk share one pause, a provider's
    /// or runner's joins its own kind.
    fn joins(self, of: Option<&str>, open: &QueuePause) -> bool {
        (self.of_queue() && open.reason.of_queue()) || (self == open.reason && open.runner.as_deref().or(open.provider.as_deref()) == of)
    }
}

/// What decides whether a pause holds a job: whether it commits (signing),
/// its provider (a login or network pause, DEV-835) and its runner (one
/// whose server doesn't run, DEV-1871).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobScope {
    pub commits: bool,
    /// The profile's provider, else its runner.
    pub provider: String,
    /// The profile's runner, also for a job on an agent host: it goes
    /// through this machine's server (DEV-1892).
    pub runner: String,
    /// The quota function the job spends its provider's limit for
    /// (DEV-1010): only a hold for it, or its provider's, holds the job.
    pub function: Option<String>,
}

/// A pause of the queue: a job failed on something every job like it
/// would fail on, so they wait, and one of them tries again at
/// `next_try_at` (DEV-604).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuePause {
    pub reason: PauseReason,
    /// The provider of an `auth`, `network` or `usage` pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The runner of a `runner` pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    /// The output line that showed it.
    pub message: String,
    pub since: String,
    pub next_try_at: String,
    /// The job that paused the queue, and its ticket.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub job_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ticket_id: String,
    /// The ticket whose job paused the queue or took the last try. While
    /// that job runs, also to its end after the pause, no try is due: it
    /// can outlast the interval (DEV-742).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trying: Option<String>,
    /// A usage hold `agent.provider_gate` derives from a usage reading
    /// (DEV-987): never saved, read again with each look at the queue.
    #[serde(skip)]
    pub gate: bool,
    /// A gate's hold of a provider whose jobs failed to start or failed fast
    /// (DEV-1177, DEV-1382): reviews move off it to their usage fallback at
    /// once, and one held job may try it as the probe from `recheck_at`.
    #[serde(skip)]
    pub start_failed: bool,
    /// When one held job may next try a saved usage hold's provider, so a
    /// reset before the deadline is found (DEV-987); unset, `since` plus
    /// [`USAGE_RECHECK`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recheck_at: Option<String>,
    /// The reading at the limit a saved usage hold waits for: a newer
    /// reading for its account and window with room lifts it (DEV-987).
    /// Unset when no reading showed the limit: only the deadline ends it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<HoldLimit>,
    /// The hold looked for its limit when it was saved (DEV-987): without
    /// one it is deliberate, and only its deadline ends it. A hold saved
    /// before holds looked lifts on any newer reading with room while no
    /// reading shows the limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub limit_read: bool,
    /// The quota function a usage hold applies to (DEV-1010): it holds
    /// only the jobs of that function on its provider, until its deadline
    /// or its release. Unset: every job on the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
}

/// The reading a saved usage hold waits for: its account, window and time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldLimit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    pub read_at: String,
}

/// How often a saved usage hold lets one held job try its provider
/// (DEV-987): a hand reset, or a reset the hold's deadline missed, is found
/// within this.
pub(crate) const USAGE_RECHECK: jiff::SignedDuration = jiff::SignedDuration::from_hours(3);

impl QueuePause {
    /// A saved usage hold's try is due at its recheck; a gate's hold, read
    /// again from each reading, has none.
    pub fn retry_due(&self) -> bool {
        let now = jiff::Timestamp::now();
        // A failing provider's hold lets its probe start at `recheck_at` (DEV-1382).
        if self.gate && self.start_failed {
            return self.recheck_at.as_deref().and_then(|at| time::parse_rfc3339(at).ok()).is_some_and(|at| at <= now);
        }
        if self.reason == PauseReason::Usage {
            let recheck = self
                .recheck_at
                .as_deref()
                .and_then(|at| time::parse_rfc3339(at).ok())
                .or_else(|| time::parse_rfc3339(&self.since).ok().and_then(|since| since.checked_add(USAGE_RECHECK).ok()));
            return !self.gate && self.function.is_none() && recheck.is_some_and(|at| at <= now);
        }
        time::parse_rfc3339(&self.next_try_at).ok().is_none_or(|at| at <= now)
    }

    /// The ticket's job takes the try: the next is due an interval later. A
    /// usage hold keeps its deadline (DEV-987).
    fn mark_try(&mut self, ticket_id: &str) {
        if self.reason == PauseReason::Usage {
            self.recheck_at = jiff::Timestamp::now().checked_add(USAGE_RECHECK).ok().map(|at| at.to_rfc3339());
        } else {
            self.next_try_at = next_try_at();
        }
        self.trying = Some(ticket_id.to_string());
    }

    fn expired(&self) -> bool {
        self.reason == PauseReason::Usage && time::parse_rfc3339(&self.next_try_at).is_ok_and(|at| at <= jiff::Timestamp::now())
    }

    /// The pause as `GET /api/jobs` lists it (DEV-1326).
    pub fn to_api(&self) -> crate::api_types::AgentQueuePause {
        let some = |value: &String| Some(value.clone()).filter(|value| !value.is_empty());
        crate::api_types::AgentQueuePause {
            reason: self.reason.as_str().to_string(),
            provider: self.provider.clone(),
            runner: self.runner.clone(),
            function: self.function.clone(),
            message: self.message.clone(),
            since: self.since.clone(),
            next_try_at: self.next_try_at.clone(),
            job_id: some(&self.job_id),
            ticket_id: some(&self.ticket_id),
        }
    }

    fn provider_hold(&self) -> Option<AgentProviderHold> {
        if self.reason != PauseReason::Usage {
            return None;
        }
        Some(AgentProviderHold {
            provider: self.provider.clone()?,
            function: self.function.clone(),
            reason: ((!self.gate || self.start_failed) && !self.message.is_empty()).then(|| self.message.clone()),
            since: self.since.clone(),
            until: self.next_try_at.clone(),
        })
    }

    pub fn waits_for(&self) -> String {
        if let Some(hold) = self.provider_hold() {
            if let Some(function) = &hold.function {
                return format!("waiting for the {} {function} quota hold until {}: {}", hold.provider, hold.until, self.message);
            }
            if self.start_failed {
                return format!("waiting for the {} hold until {}: {}", hold.provider, hold.until, self.message);
            }
            let why = if self.gate { format!(": {}", self.message) } else { String::new() };
            return format!("waiting for the {} usage hold until {}{why}", hold.provider, hold.until);
        }
        format!("waiting for the paused queue: {} since {}; one held job tries again at {}", self.describe(), self.since, self.next_try_at)
    }

    pub(super) fn waits_for_scope(&self, scope: &JobScope) -> String {
        if self.reason == PauseReason::Usage && scope.provider == "t3" {
            return "waiting to resolve T3 Code's default provider while a usage hold is active".to_string();
        }
        self.waits_for()
    }

    /// What failed, for notes and `waits_for`.
    pub fn describe(&self) -> String {
        match self.reason {
            PauseReason::Usage => self.message.clone(),
            PauseReason::Signing => "commit signing fails".to_string(),
            PauseReason::Disk => "the disk is full".to_string(),
            PauseReason::Auth => format!("the {} login fails", self.provider.as_deref().unwrap_or("provider")),
            PauseReason::Network => format!("the {} API can't be reached", self.provider.as_deref().unwrap_or("provider's")),
            PauseReason::Runner => format!("the {} runner's server doesn't run", self.runner.as_deref().unwrap_or("job's")),
        }
    }

    /// The jobs the pause holds, for notes.
    pub fn scope(&self) -> String {
        match self.reason {
            PauseReason::Signing => "the jobs that commit".to_string(),
            PauseReason::Disk => "every job".to_string(),
            PauseReason::Usage if self.function.is_some() => {
                format!("the {} jobs on {}", self.function.as_deref().unwrap_or_default(), self.provider.as_deref().unwrap_or("its provider"))
            }
            PauseReason::Runner => format!("the jobs on the {} runner", self.runner.as_deref().unwrap_or("job's")),
            PauseReason::Auth | PauseReason::Network | PauseReason::Usage => format!("the jobs on {}", self.provider.as_deref().unwrap_or("its provider")),
        }
    }

    /// Whether the pause holds a job of `scope` back.
    pub fn holds(&self, scope: &JobScope) -> bool {
        match self.reason {
            PauseReason::Disk => true,
            PauseReason::Signing => scope.commits,
            PauseReason::Auth | PauseReason::Network => self.provider.as_deref() == Some(scope.provider.as_str()),
            PauseReason::Runner => self.runner.as_deref() == Some(scope.runner.as_str()),
            PauseReason::Usage => {
                !self.expired()
                    && (self.provider.as_deref() == Some(scope.provider.as_str()) || scope.provider == "t3")
                    && self.function.as_ref().is_none_or(|function| scope.function.as_ref() == Some(function))
            }
        }
    }

    /// Whether the pause holds the queue entry back: a disk pause holds
    /// every entry, without reading its profile.
    fn holds_entry(&self, tasks_dir: &Path, entry: &AgentQueueEntry, pauses: &[QueuePause]) -> bool {
        self.reason == PauseReason::Disk || self.holds(&entry_route(tasks_dir, entry, pauses, None).scope)
    }

    /// One line for `agent queue` and `agent list-jobs`.
    pub fn summary(&self) -> String {
        if let Some(hold) = self.provider_hold() {
            if let Some(function) = &hold.function {
                return format!("holding {} for quota function {function} until {} (since {}): {}", hold.provider, hold.until, hold.since, self.message);
            }
            if self.start_failed {
                return format!("holding {} until {} (since {}): {}", hold.provider, hold.until, hold.since, self.message);
            }
            return format!("holding {} for usage until {} (since {})", hold.provider, hold.until, hold.since);
        }
        format!(
            "paused since {} because {} (job {} on {}: {}); one held job tries again at {}",
            self.since,
            self.describe(),
            self.job_id,
            self.ticket_id,
            self.message,
            self.next_try_at
        )
    }

    /// The try's due and no job runs one: not `trying`'s, unless `ticket`
    /// asks (its job ended), nor one `running` says runs in this process.
    fn try_free(&self, tasks_dir: &Path, ticket: Option<&str>, running: impl Fn(&str) -> bool) -> bool {
        if !self.retry_due() {
            return false;
        }
        let Some(trying) = self.trying.as_deref().filter(|trying| Some(*trying) != ticket) else {
            return true;
        };
        !running(trying) && !crate::services::agent_active_jobs::list(tasks_dir).iter().any(|job| job.ticket_id == trying)
    }
}

/// What a job that ended on a commit it couldn't make retries: only that
/// commit, in the worktree that holds the work (DEV-604).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRetry {
    /// The job whose commit failed.
    pub job_id: String,
    pub worktree_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    /// When the paused job's first run started: a merge job's retry counts
    /// the check reports since then (DEV-793).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks_since: Option<String>,
    /// The main checkout's commit when that run started, so the retry
    /// still sees the commits it landed (DEV-411).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_head_at_start: Option<String>,
}

/// The status and assignee change a paused job recorded (DEV-320), carried
/// to its retry, with the ticket's status and assignee at the pause: a
/// field the ticket changed in since stays as it is (DEV-604).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarriedOutcome {
    pub outcome: crate::api_types::JobOutcome,
    pub status_at_pause: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_at_pause: Option<String>,
}

/// A job the dependency check held back (DEV-530).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParkedEntry {
    #[serde(flatten)]
    pub entry: AgentQueueEntry,
    /// The ticket's status before it was set to Blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQueueEntry {
    pub ticket_id: String,
    /// Agent profile name; empty when the entry names a bare runner.
    #[serde(default)]
    pub agent: String,
    /// Runner for entries queued without a profile (`agent run --runner`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    pub prompt: String,
    pub queued_at: String,
    pub attempts: u32,
    /// Identity returned to the caller of POST /api/jobs before dispatch.
    /// Read inline IDs saved before they moved to the sidecar.
    #[serde(default, skip_serializing)]
    pub(crate) job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<crate::config::types::AgentSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_name: Option<String>,
    /// The T3 Code thread the entry waits for, once its ticket has a comment
    /// that says so (DEV-600).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<String>,
    /// Until when the worker goes by T3 Code's answer that `held_by` holds the
    /// entry (RFC 3339): then it tries the entry again (DEV-2507).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by_until: Option<String>,
    /// Set on a paused job's retry that only makes its commit (DEV-604).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_retry: Option<CommitRetry>,
    /// What the paused job recorded for its ticket, applied when its retry ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried_outcome: Option<CarriedOutcome>,
    /// The entry starts no earlier than this (RFC 3339): a job paused on a
    /// provider's usage limit runs again after the reset (DEV-584).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_before: Option<String>,
    /// The entry goes to its profile's usage fallback no earlier than this
    /// (RFC 3339): its job ran on the fallback and hit that provider's usage
    /// limit, which resets then (DEV-963). With `fallback_limited` it is the
    /// latest of those resets and only says when an older lotar lets the
    /// entry back on; a retry saved without that list keeps off every entry
    /// until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_not_before: Option<String>,
    /// The usage fallback providers whose limits the job hit, each kept off
    /// until its own reset; the other entries still take the job (DEV-1092).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_limited: Vec<FallbackLimit>,
    /// Its last start failed: the next try waits until `retry_at` (DEV-1207).
    /// Apart from `not_before`, which is a usage-limit reset and sends the
    /// entry to its usage fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_start: Option<FailedStart>,
    /// The ticket's priority when the entry was queued: the queue starts the
    /// higher ones first (DEV-786).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// Moved by hand, or a paused job's retry put first: the entry keeps its
    /// place, and new entries are placed among the others (DEV-786).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// The entries before and after one a worker took: one whose job doesn't
    /// launch goes back where it was among the ones still queued (DEV-964).
    #[serde(skip)]
    taken_between: (Vec<EntryKey>, Vec<EntryKey>),
    /// The process whose worker took the entry. It stays taken until its
    /// job's runner launches or it goes back, so a worker that finds it
    /// taken by a process that is gone queues it again (DEV-964).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) taken_by: Option<u32>,
    /// When the process `taken_by` names started: a live process under that
    /// pid that started at another time reused it, and the worker is gone
    /// (DEV-1052).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) taken_started: Option<u64>,
    /// The route chosen when the worker took the entry. The stored entry
    /// keeps its original settings so a failed start can be tried again.
    #[serde(skip)]
    pub(crate) fallback: Option<AgentUsageFallback>,
    /// Why the entry runs on `fallback`, for its job log (DEV-1085).
    #[serde(skip)]
    pub(crate) fallback_why: Option<String>,
    #[serde(skip)]
    pub(crate) t3_default: Option<super::agent_job_service::ModelSelection>,
    /// When the entry's ticket was created: a ticket deleted and re-created
    /// under the same ID is another ticket, whose entry this is not (DEV-843).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_created: Option<String>,
    /// Its ticket was done already when it was queued: an explicit
    /// follow-up, which that completion doesn't stop (DEV-961). Holds when
    /// the ticket went done, so a later closure stops it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_on_done: Option<String>,
    /// The quota function the entry was classified under when it was
    /// queued (DEV-1010), kept across restarts, retries and a move to its
    /// usage fallback. An entry without one, also one an older lotar
    /// queued, takes its profile's `quota_function` at dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_function: Option<String>,
    /// Its profile is `queue: first` (DEV-1243), read as it is placed: it
    /// starts before every entry that isn't, and claims the machine's next
    /// free place while its provider or the load supervisor's allowance is full.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first: bool,
    /// Moved before every tasks folder's entries on this machine (DEV-2143):
    /// it claims the next free place before `queue: first` entries do. A
    /// later move without `--machine` ends it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub machine: bool,
    /// Queued for the ticket's assignee, with no other job at work on it: the
    /// entry leaves the queue once the ticket is unassigned or someone
    /// else's (DEV-1648). Not set for a job someone started for another
    /// profile, a follow-up to a running job, or a paused job's retry, except
    /// of one cut off in its worktree setup (DEV-1835).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_assignee: bool,
}

/// A moved entry and its place in the queue, from 1.
#[derive(Debug, Clone)]
pub struct MovedEntry {
    pub entry: AgentQueueEntry,
    pub position: usize,
    pub total: usize,
}

impl MovedEntry {
    /// The answer of `POST /api/agent-queue/move` and `agent queue move`
    /// in JSON, with the queue as `overview` lists it after the move.
    pub fn to_api(&self, overview: &QueueOverview) -> AgentQueueMoveResponse {
        let queue = overview.to_api();
        let entry = overview
            .pending
            .iter()
            .find(|queued| same_entry(&queued.entry, &self.entry))
            .map_or_else(|| self.entry.to_api(String::new(), false, None), QueuedEntry::to_api);
        AgentQueueMoveResponse { entry, position: self.position, total: self.total, queue }
    }
}

impl AgentQueueEntry {
    /// What the entry does, from its profile's name (`ProfileKind`):
    /// `release`, `merge`, `review`, `fix` (also `fix-retry`), `triage`, the
    /// profile's own name for other profiles, and `run` for a bare runner
    /// (DEV-786).
    pub fn kind(&self) -> String {
        let name = self.agent.to_lowercase();
        if name.is_empty() {
            return "run".to_string();
        }
        crate::services::profile_kind::ProfileKind::of(&name).map_or(name.clone(), |kind| kind.as_str().to_string())
    }

    /// The entry as `lotar agent queue` and the Agents page list it.
    pub fn to_api(&self, waits_for: String, starting: bool, held_until: Option<String>) -> AgentQueuedTicket {
        AgentQueuedTicket {
            project: ticket_project(&self.ticket_id),
            ticket_id: self.ticket_id.clone(),
            agent: self.agent.clone(),
            runner: self.runner.clone(),
            kind: self.kind(),
            priority: self.priority.clone(),
            queued_at: self.queued_at.clone(),
            attempts: self.attempts,
            not_before: self.not_before.clone(),
            pinned: self.pinned,
            machine: self.machine,
            starting,
            waits_for,
            held_until,
            provider: self.provider.clone(),
            model: self.model.clone(),
        }
    }

    /// Releases, merges and reviews finish work, so they go before fixes and
    /// other jobs of the same priority.
    fn kind_rank(&self) -> u8 {
        use crate::services::profile_kind::ProfileKind;
        ProfileKind::of(&self.kind()).map_or(3, ProfileKind::start_rank)
    }

    /// Whose claims on the machine's next free place it waits behind.
    fn rank(&self) -> QueueRank {
        match (self.machine, self.first) {
            (true, _) => QueueRank::Machine,
            (_, true) => QueueRank::First,
            _ => QueueRank::Normal,
        }
    }

    /// When the entry still waits for its `not_before` time, that time.
    pub fn waiting_until(&self) -> Option<&str> {
        self.not_before.as_deref().filter(|at| time::parse_rfc3339(at).is_ok_and(|at| at > jiff::Timestamp::now()))
    }

    /// The failed start whose retry time hasn't come yet (DEV-1207).
    fn retry_waits(&self) -> Option<&FailedStart> {
        self.failed_start.as_ref().filter(|failed| time::parse_rfc3339(&failed.retry_at).is_ok_and(|at| at > jiff::Timestamp::now()))
    }

    /// The T3 Code thread that holds the entry, while the worker goes by T3
    /// Code's last answer (DEV-2507).
    fn thread_waits(&self) -> Option<&str> {
        self.held_by_until.as_deref().filter(|at| time::parse_rfc3339(at).is_ok_and(|at| at > jiff::Timestamp::now()))?;
        self.held_by.as_deref()
    }

    /// The entry that runs `req` again; `commit_retry` makes it retry only the commit.
    pub fn retry_of(req: &AgentJobCreateRequest, commit_retry: Option<CommitRetry>, carried_outcome: Option<CarriedOutcome>) -> Self {
        Self {
            ticket_id: req.ticket_id.clone(),
            agent: req.agent.clone().unwrap_or_default(),
            runner: req.runner.clone().filter(|_| req.agent.is_none()),
            prompt: req.prompt.clone(),
            queued_at: time::now_rfc3339(),
            attempts: 0,
            job_id: None,
            model: req.model.clone(),
            effort: req.effort.clone(),
            provider: req.provider.clone(),
            session: req.session,
            thread_name: req.thread_name.clone(),
            held_by: None,
            held_by_until: None,
            commit_retry,
            carried_outcome,
            not_before: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            failed_start: None,
            priority: None,
            pinned: false,
            taken_between: (Vec::new(), Vec::new()),
            taken_by: None,
            taken_started: None,
            fallback: None,
            fallback_why: None,
            t3_default: None,
            ticket_created: None,
            queued_on_done: None,
            quota_function: quota_function_of(req.quota_function.as_deref()),
            first: false,
            machine: false,
            for_assignee: false,
        }
    }

    /// The entry's own request when the worker moved it to its usage
    /// fallback: a pause of its job retries this one (DEV-963).
    pub(crate) fn unrouted_request(&self) -> Option<AgentJobCreateRequest> {
        self.fallback.is_some().then(|| self.request())
    }

    /// Whether its job would start as a merge job, which the disk gate lets pass (DEV-837).
    fn starts_as_merge_job(&self, tasks_dir: &Path) -> bool {
        AgentJobService::starts_as_merge_job(tasks_dir, &self.ticket_id, (!self.agent.is_empty()).then_some(self.agent.as_str()))
    }

    /// Whether its merge can join the run of one that starts before it
    /// (DEV-2243): nothing of its own keeps it from starting.
    pub(crate) fn merges_next(&self, tasks_dir: &Path) -> bool {
        self.held_by.is_none()
            && self.commit_retry.is_none()
            && self.waiting_until().is_none()
            && self.retry_waits().is_none()
            && self.starts_as_merge_job(tasks_dir)
    }

    /// Whether its profile is `light` and its job no merge (DEV-1266): the
    /// CPU load hold and the load supervisor don't hold it.
    fn light(&self, tasks_dir: &Path) -> bool {
        crate::services::agent_job_service::profile_light(tasks_dir, &self.ticket_id, Some(&self.agent), false) && !self.starts_as_merge_job(tasks_dir)
    }

    /// Whether its job is a merge that takes the machine's check lock: not
    /// one whose checks run on GitHub Actions (DEV-1079).
    fn takes_check_lock(&self, tasks_dir: &Path) -> bool {
        self.starts_as_merge_job(tasks_dir) && AgentJobService::merge_takes_check_lock(tasks_dir, &self.ticket_id)
    }

    /// Whether its merge, one that [takes the check lock](Self::takes_check_lock),
    /// waits for this machine's also when an agent host takes its agent:
    /// lotar's own merge runs checks here first (DEV-1137). Else only a merge
    /// that runs on this machine waits for it.
    fn waits_for_lock_anywhere(&self, tasks_dir: &Path) -> bool {
        AgentJobService::merge_checks_here_first(tasks_dir, &self.ticket_id)
    }

    pub fn request(&self) -> AgentJobCreateRequest {
        AgentJobCreateRequest {
            ticket_id: self.ticket_id.clone(),
            prompt: self.prompt.clone(),
            runner: self.runner.clone(),
            agent: (!self.agent.is_empty()).then(|| self.agent.clone()),
            model: self.model.clone(),
            effort: self.effort.clone(),
            provider: self.provider.clone(),
            session: self.session,
            thread_name: self.thread_name.clone(),
            quota_function: self.quota_function.clone(),
        }
    }
}

/// One update of [`AgentQueueService::set_holds`]: hold `provider`, or only
/// its jobs of quota `function` (DEV-1010), until `until` (RFC 3339); a
/// current or past deadline releases the hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoldUpdate {
    pub provider: String,
    pub function: Option<String>,
    pub until: String,
    pub reason: Option<String>,
}

impl HoldUpdate {
    pub fn provider(provider: &str, until: &str) -> Self {
        Self { provider: provider.to_string(), until: until.to_string(), ..Self::default() }
    }
}

/// A quota function's name, trimmed and lowercase: letters, digits, `-`,
/// `_` and `.`, at most 64 characters (DEV-1010).
pub fn validate_quota_function(function: &str) -> LoTaRResult<String> {
    let function = function.trim();
    if function.is_empty() || function.len() > 64 || !function.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err(LoTaRError::ValidationError(format!("Invalid quota function '{function}': use 1 to 64 letters, digits, '-', '_' or '.'")));
    }
    Ok(function.to_ascii_lowercase())
}

/// A profile's or request's quota function as holds compare it: trimmed and
/// lowercase; blank is none (DEV-1010).
pub(crate) fn quota_function_of(function: Option<&str>) -> Option<String> {
    function.map(str::trim).filter(|function| !function.is_empty()).map(str::to_ascii_lowercase)
}

pub struct AgentQueueService;

/// What [`AgentQueueService::resume`] found and did.
#[derive(Debug, Clone)]
pub struct ResumeOutcome {
    pub pending: usize,
    /// A worker process was started.
    pub started: bool,
    /// The server that starts the worker, as this process is in macOS's background class (DEV-1753).
    pub server: Option<u32>,
    /// Why no worker could start for the pending entries.
    pub error: Option<String>,
}

/// What the queue worker of a tasks directory does (DEV-592).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState {
    /// A worker process runs.
    Active,
    /// Entries are queued but no worker process runs.
    Stopped,
    /// No entries and no worker.
    Idle,
}

impl WorkerState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Stopped => "stopped",
            Self::Idle => "idle",
        }
    }
}

impl AgentQueueService {
    #[expect(clippy::needless_pass_by_value, reason = "the caller hands this value over and does not use it afterwards")]
    pub fn enqueue(tasks_dir: &Path, req: AgentJobCreateRequest) -> LoTaRResult<bool> {
        Self::enqueue_entry(tasks_dir, mark_for_assignee(tasks_dir, queue_entry(&req)?))
    }

    pub(crate) fn enqueue_job(tasks_dir: &Path, req: &AgentJobCreateRequest, id: &str, queued_at: &str) -> LoTaRResult<bool> {
        let mut entry = mark_for_assignee(tasks_dir, queue_entry(req)?);
        entry.job_id = Some(id.to_string());
        entry.queued_at = queued_at.to_string();
        Self::enqueue_entry(tasks_dir, entry)
    }

    /// Queue a job an exiting process held in its own queue (DEV-1454), as
    /// any other entry: the next worker starts it.
    pub(crate) fn hand_back(tasks_dir: &Path, entry: AgentQueueEntry) -> LoTaRResult<bool> {
        Self::enqueue_entry(tasks_dir, entry)
    }

    fn enqueue_entry(tasks_dir: &Path, mut entry: AgentQueueEntry) -> LoTaRResult<bool> {
        entry.priority = ticket_priority(tasks_dir, &entry.ticket_id);
        entry.ticket_created = ticket_created(tasks_dir, &entry.ticket_id);
        entry.queued_on_done = ticket_done(tasks_dir, &entry.ticket_id).map(|done| done.since);
        let (ticket_id, agent, runner) = (entry.ticket_id.clone(), entry.agent.clone(), entry.runner.clone());

        let mut inserted = false;
        with_locked_queue(tasks_dir, |state| {
            // Alias-aware duplicate check: legacy padded entries already in
            // the persisted queue denote the same ticket.
            let same =
                |item: &AgentQueueEntry| crate::storage::identity::aliases_match(&item.ticket_id, &ticket_id) && item.agent == agent && item.runner == runner;
            // An entry left by a deleted ticket whose ID this one reuses
            // gives way to this one (DEV-843).
            state.pending.retain(|item| !(same(item) && is_other_ticket(item, entry.ticket_created.as_deref())));
            // Now queued for the assignee, whoever asked for it first.
            if entry.for_assignee {
                state.pending.iter_mut().filter(|item| same(item)).for_each(|item| item.for_assignee = true);
            }
            // Asked again on a done ticket: the waiting entry is now that
            // deliberate follow-up, which the done status doesn't stop (DEV-961).
            // It runs the new request, not the one queued before (DEV-961).
            if entry.queued_on_done.is_some() {
                for item in state.pending.iter_mut().filter(|item| same(item)) {
                    item.prompt.clone_from(&entry.prompt);
                    item.model.clone_from(&entry.model);
                    item.effort.clone_from(&entry.effort);
                    item.provider.clone_from(&entry.provider);
                    item.session = entry.session;
                    item.thread_name.clone_from(&entry.thread_name);
                    item.queued_on_done.clone_from(&entry.queued_on_done);
                }
            }
            if state.pending.iter().any(same)
                || (entry.job_id.is_some()
                    && state.pending.iter().chain(&state.taken).any(|item| {
                        crate::storage::identity::aliases_match(&item.ticket_id, &ticket_id)
                            && (item.job_id.is_some() || same(item))
                            && !is_other_ticket(item, entry.ticket_created.as_deref())
                    }))
            {
                return;
            }
            place(tasks_dir, &mut state.pending, entry.clone());
            inserted = true;
        })?;

        if inserted {
            Self::ensure_worker(tasks_dir)?;
        }

        Ok(inserted)
    }

    /// Keep a job the dependency check held back (DEV-530), replacing one
    /// parked earlier for the ticket. The entry keeps what a retry carries
    /// (thread name, commit retry, carried outcome). `status` is the ticket's
    /// status before it was blocked; `None` keeps the one parked before.
    pub fn park(tasks_dir: &Path, entry: &AgentQueueEntry, status: Option<&str>) -> LoTaRResult<()> {
        let entry = AgentQueueEntry {
            queued_at: time::now_rfc3339(),
            attempts: 0,
            failed_start: None,
            held_by: None,
            held_by_until: None,
            ..with_ticket_created(tasks_dir, entry)
        };
        with_locked_queue(tasks_dir, |state| {
            let earlier = state.parked.iter().position(|item| crate::storage::identity::aliases_match(&item.entry.ticket_id, &entry.ticket_id));
            let earlier = earlier.map(|index| state.parked.remove(index));
            let status = status.map(str::to_string).or_else(|| earlier.and_then(|item| item.status));
            state.parked.push(ParkedEntry { entry: entry.clone(), status });
        })
    }

    /// Move the job parked for `ticket_id` to the queue under one lock
    /// (DEV-530), so a worker that parks it again meanwhile isn't undone.
    /// `Ok(false)`: nothing is parked. A job the queue refuses stays parked.
    pub fn unpark(tasks_dir: &Path, ticket_id: &str) -> LoTaRResult<bool> {
        if !queue_file_path(tasks_dir).exists() {
            return Ok(false);
        }
        let mut moved = Ok(false);
        with_locked_queue(tasks_dir, |state| {
            let Some(index) = state.parked.iter().position(|item| crate::storage::identity::aliases_match(&item.entry.ticket_id, ticket_id)) else {
                return;
            };
            let parked = &state.parked[index].entry;
            let (commit_retry, carried_outcome, ticket_created) = (parked.commit_retry.clone(), parked.carried_outcome.clone(), parked.ticket_created.clone());
            let queued_on_done = parked.queued_on_done.clone();
            // A retry kept off its usage fallback stays off it until the fallback resets (DEV-1020).
            let (fallback_not_before, fallback_limited) = (parked.fallback_not_before.clone(), parked.fallback_limited.clone());
            let priority = ticket_priority(tasks_dir, &parked.ticket_id);
            // Only a ticket still its agent's gets its parked job back.
            let for_assignee = commit_retry.is_none() && carried_outcome.is_none() && !parked.agent.is_empty();
            moved = queue_entry(&parked.request()).map(|entry| {
                let entry = AgentQueueEntry {
                    commit_retry,
                    carried_outcome,
                    fallback_not_before,
                    fallback_limited,
                    priority,
                    ticket_created,
                    queued_on_done,
                    for_assignee,
                    ..entry
                };
                state.parked.remove(index);
                if !state.pending.iter().any(|item| {
                    crate::storage::identity::aliases_match(&item.ticket_id, &entry.ticket_id) && item.agent == entry.agent && item.runner == entry.runner
                }) {
                    place(tasks_dir, &mut state.pending, entry);
                }
                true
            });
        })?;
        if moved.as_ref().is_ok_and(|moved| *moved) {
            Self::ensure_worker(tasks_dir)?;
        }
        moved
    }

    /// Take the job parked for `ticket_id` out of the parked list.
    pub fn take_parked(tasks_dir: &Path, ticket_id: &str) -> LoTaRResult<Option<ParkedEntry>> {
        if !queue_file_path(tasks_dir).exists() {
            return Ok(None);
        }
        let mut taken = None;
        with_locked_queue(tasks_dir, |state| {
            if let Some(index) = state.parked.iter().position(|item| crate::storage::identity::aliases_match(&item.entry.ticket_id, ticket_id)) {
                taken = Some(state.parked.remove(index));
            }
        })?;
        Ok(taken)
    }

    /// The jobs waiting for their tickets' prerequisites.
    pub fn list_parked(tasks_dir: &Path) -> LoTaRResult<Vec<ParkedEntry>> {
        Ok(read_queue(tasks_dir)?.map(|state| state.parked).unwrap_or_default())
    }

    /// List all pending entries, also those a worker took and has not
    /// started yet, without modifying the queue.
    pub fn list_pending(tasks_dir: &Path) -> LoTaRResult<Vec<AgentQueueEntry>> {
        Ok(read_queue(tasks_dir)?.map(|state| state.taken.into_iter().chain(state.pending).collect()).unwrap_or_default())
    }

    /// Whether a job of the agent profile for the ticket waits in the queue file.
    pub(crate) fn has_waiting(tasks_dir: &Path, ticket_id: &str, agent: &str) -> bool {
        Self::list_pending(tasks_dir)
            .is_ok_and(|pending| pending.iter().any(|entry| entry.agent == agent && crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id)))
    }

    pub(crate) fn remove_job(tasks_dir: &Path, id: &str) -> LoTaRResult<Option<AgentQueueEntry>> {
        if !queue_file_path(tasks_dir).exists() {
            return Ok(None);
        }
        let mut removed = None;
        with_locked_queue(tasks_dir, |state| {
            if let Some(index) = state.pending.iter().position(|entry| entry.job_id.as_deref() == Some(id)) {
                removed = Some(state.pending.remove(index));
            }
        })?;
        Ok(removed)
    }

    /// Take every job that waits to start out of the queue.
    pub(crate) fn take_waiting_jobs(tasks_dir: &Path) -> LoTaRResult<Vec<AgentQueueEntry>> {
        if !queue_file_path(tasks_dir).exists() {
            return Ok(Vec::new());
        }
        let mut waiting = Vec::new();
        with_locked_queue(tasks_dir, |state| {
            waiting = state.taken.drain(..).chain(state.pending.drain(..)).collect();
        })?;
        Ok(waiting)
    }

    /// Drop the ticket's jobs that wait to start, in the queue file or this
    /// process, once it is done or no longer their agent's, and say so on
    /// the ticket (DEV-1648). A job queued for another reason than the
    /// assignment goes only from this process's queue, and only when
    /// `assignee_changed` to another agent: while it waits there, that agent
    /// gets no job of its own.
    pub(crate) fn drop_unwanted(tasks_dir: &Path, ticket_id: &str, assignee_changed: bool) -> Option<crate::api_types::DroppedJob> {
        let mut dropped = Vec::new();
        let mut drops = CHANGE_DROPS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut already: Vec<_> = drops
            .get_mut(&canonical_tasks_dir(tasks_dir))
            .filter(|drops| has_drop(drops, ticket_id))
            .and_then(|drops| take_drop(drops, ticket_id, latest_change(tasks_dir, ticket_id).as_deref()))
            .into_iter()
            .collect();
        for (job_id, entry) in AgentJobService::waiting_jobs_on(tasks_dir, ticket_id) {
            let text =
                if entry.for_assignee { unwanted_text(tasks_dir, &entry) } else { assignee_changed.then(|| other_agent_text(tasks_dir, &entry)).flatten() };
            if let Some(text) = text
                && AgentJobService::drop_waiting_job(&job_id, &text)
            {
                dropped.push((entry, Some(job_id), text));
            }
        }
        // Not over the comments: their rules may update a ticket.
        drop(drops);
        let deadline = Instant::now() + WORKER_DROP_WAIT;
        while let Ok(Some(state)) = read_queue(tasks_dir) {
            let by_worker = has_drop(&state.dropped, ticket_id).then(|| take_worker_drop(tasks_dir, ticket_id)).flatten();
            // A worker of another process took the entry and drops it at its
            // start check, or takes it between this look and the next.
            let mut in_start_check = by_worker.is_none() && entry_in_start_check(tasks_dir, &state, ticket_id);
            already.extend(by_worker);
            for entry in state.pending.into_iter().filter(|entry| entry.for_assignee && crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id)) {
                if let Some(text) = unwanted_text(tasks_dir, &entry) {
                    if take_waiting(tasks_dir, &entry) {
                        dropped.push((entry.clone(), entry.job_id, text));
                    } else {
                        in_start_check = true;
                    }
                }
            }
            if !in_start_check || Instant::now() >= deadline {
                break;
            }
            crate::storage::safety::check_no_storage_lock("waiting for the queue worker's start check");
            thread::sleep(Duration::from_millis(20));
        }
        for (entry, _, text) in &dropped {
            let _ = comment_entry_ticket(tasks_dir, entry, text);
        }
        let jobs: Vec<_> =
            already.into_iter().chain(dropped.into_iter().map(|(_, job_id, message)| crate::api_types::DroppedJob { job_id, message })).collect();
        let message = jobs.iter().map(|job| job.message.as_str()).collect::<Vec<_>>().join(" ");
        let job_id = jobs.iter().find_map(|job| job.job_id.clone());
        (!jobs.is_empty()).then_some(crate::api_types::DroppedJob { job_id, message })
    }

    /// Remove all pending entries from the queue. Returns the number removed.
    pub fn flush(tasks_dir: &Path) -> LoTaRResult<usize> {
        let queue_path = queue_file_path(tasks_dir);
        if !queue_path.exists() {
            return Ok(0);
        }
        let mut count = 0;
        with_locked_queue(tasks_dir, |state| {
            count = state.pending.len() + state.taken.len() + state.parked.len();
            state.pending.clear();
            state.taken.clear();
            state.parked.clear();
        })?;
        Ok(count)
    }

    /// Remove a specific pending entry by ticket ID. Returns true if removed.
    pub fn remove(tasks_dir: &Path, ticket_id: &str) -> LoTaRResult<bool> {
        let mut removed = false;
        with_locked_queue(tasks_dir, |state| {
            let before = state.pending.len() + state.taken.len() + state.parked.len();
            let other = |entry: &AgentQueueEntry| !(entry.ticket_id == ticket_id || crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id));
            state.pending.retain(other);
            state.taken.retain(other);
            state.parked.retain(|parked| other(&parked.entry));
            removed = state.pending.len() + state.taken.len() + state.parked.len() < before;
        })?;
        Ok(removed)
    }

    /// Move the queued entry of `ticket_id` (of the profile `agent`, needed
    /// when the ticket has entries for several) to the front, one up, one
    /// down or to the back (DEV-786). It keeps its prompt and settings, and
    /// its place: new entries are placed among the entries not moved.
    /// [`QueueMove::Machine`]: to the front, also before the entries of the
    /// machine's other tasks folders (DEV-2143); any later move ends that.
    pub fn move_entry(tasks_dir: &Path, ticket_id: &str, agent: Option<&str>, to: QueueMove) -> LoTaRResult<MovedEntry> {
        let mut moved = Err(LoTaRError::ValidationError(format!("{ticket_id} is not in the queue")));
        with_locked_queue(tasks_dir, |state| {
            let matches = |entry: &AgentQueueEntry| {
                crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id) && agent.is_none_or(|agent| entry.agent == agent.trim_start_matches('@'))
            };
            let found: Vec<usize> = state.pending.iter().enumerate().filter(|(_, entry)| matches(entry)).map(|(index, _)| index).collect();
            let index = match found.as_slice() {
                [index] => *index,
                [] if state.taken.iter().any(matches) => {
                    moved = Err(LoTaRError::ValidationError(format!("{ticket_id}'s job is starting; it can't be moved")));
                    return;
                }
                [] => return,
                _ => {
                    let profiles: Vec<String> = found.iter().map(|index| entry_label(&state.pending[*index])).collect();
                    moved = Err(LoTaRError::ValidationError(format!("{ticket_id} is queued for {}: pass the profile to move (--agent)", profiles.join(", "))));
                    return;
                }
            };
            let mut entry = state.pending.remove(index);
            entry.pinned = true;
            entry.machine = to == QueueMove::Machine;
            let target = match to {
                QueueMove::First | QueueMove::Machine => 0,
                QueueMove::Up => index.saturating_sub(1),
                QueueMove::Down => (index + 1).min(state.pending.len()),
                QueueMove::Last => state.pending.len(),
            };
            state.pending.insert(target, entry.clone());
            // Entries a worker took start first, so they count ahead.
            let total = state.taken.len() + state.pending.len();
            moved = Ok(MovedEntry { entry, position: state.taken.len() + target + 1, total });
        })?;
        moved
    }

    /// Move every waiting entry of `ticket_id` to the front, in their order
    /// (DEV-2335). A job that starts, runs or is parked doesn't move, and
    /// nothing is kept for a later one.
    pub(crate) fn move_waiting_first(tasks_dir: &Path, ticket_id: &str, machine: bool) -> LoTaRResult<()> {
        if !queue_file_path(tasks_dir).exists() {
            return Ok(());
        }
        with_locked_queue(tasks_dir, |state| {
            let (mut first, rest): (Vec<_>, Vec<_>) =
                std::mem::take(&mut state.pending).into_iter().partition(|entry| crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id));
            for entry in &mut first {
                entry.pinned = true;
                entry.machine = machine;
            }
            first.extend(rest);
            state.pending = first;
        })
    }

    /// Check if the worker process is running.
    pub fn is_worker_running(tasks_dir: &Path) -> bool {
        let Some(lock_path) = worker_lock_path(tasks_dir) else {
            return false;
        };
        if !lock_path.exists() {
            return false;
        }
        let Ok(file) = OpenOptions::new().read(true).open(&lock_path) else {
            return false;
        };
        // If we can acquire exclusive lock, worker is NOT running
        if file.try_lock_exclusive().is_ok() {
            let _ = file.unlock();
            return false;
        }
        true
    }

    /// The running worker when it is in macOS's background class (DEV-1753).
    pub fn background_worker(tasks_dir: &Path) -> Option<worker_priority::BackgroundWorker> {
        if !Self::is_worker_running(tasks_dir) {
            return None;
        }
        worker_priority::background_worker(&worker_lock_path(tasks_dir)?)
    }

    /// Start the worker for entries already queued, as `lotar serve` starts
    /// and for `agent queue resume` (DEV-592): a worker that was killed (a
    /// restarted launch agent) leaves its entries behind. `Err` only when the
    /// queue can't be read; a worker that can't start is in the outcome.
    pub fn resume(tasks_dir: &Path) -> LoTaRResult<ResumeOutcome> {
        let pending = Self::list_pending(tasks_dir)?.len();
        let mut outcome = ResumeOutcome { pending, started: false, server: None, error: None };
        if pending == 0 {
            return Ok(outcome);
        }
        match worker_slot_free(tasks_dir).and_then(|free| if free { spawn_worker(tasks_dir).map(|()| true) } else { Ok(false) }) {
            Ok(true) => {
                outcome.server = worker_priority::starting_server(tasks_dir);
                outcome.started = outcome.server.is_none();
            }
            Ok(false) => {}
            Err(err) => outcome.error = Some(err.to_string()),
        }
        Ok(outcome)
    }

    /// The worker's state and, with entries queued, what they wait for.
    /// `holds` are the launch gates' holds from the caller's one reading of
    /// them, so the reason and the holds it shows beside it agree (DEV-681).
    fn worker_state(tasks_dir: &Path, pending: &[AgentQueueEntry], pauses: &[QueuePause], holds: &[Hold]) -> (WorkerState, Option<String>) {
        // The last worker failed: one that runs again clears it (DEV-1074).
        if !pending.is_empty()
            && let Some(err) = Self::worker_error(tasks_dir)
        {
            return (WorkerState::Stopped, Some(format!("the queue worker stopped: {err}; fix that, then start one with `lotar agent queue resume`")));
        }
        if !Self::is_worker_running(tasks_dir) {
            if pending.is_empty() {
                return (WorkerState::Idle, held_in_memory(tasks_dir));
            }
            return (WorkerState::Stopped, Some("no worker process runs; start one with `lotar agent queue resume`".to_string()));
        }
        if pending.is_empty() {
            return (WorkerState::Active, held_in_memory(tasks_dir));
        }
        let summaries: Vec<String> = pauses.iter().filter(|pause| pause.reason != PauseReason::Usage).map(QueuePause::summary).collect();
        if !summaries.is_empty() {
            return (WorkerState::Active, Some(format!("the queue is {}", summaries.join("; and "))));
        }
        if let Some(hold) = holds.first() {
            return (WorkerState::Active, Some(waiting_text(hold)));
        }
        if let Some(at) = pending.iter().map(AgentQueueEntry::waiting_until).collect::<Option<Vec<_>>>().and_then(|times| times.into_iter().min()) {
            return (WorkerState::Active, Some(format!("waiting for a provider's usage limit to reset; the next job runs at {at}")));
        }
        let reason = job_slots(tasks_dir, pending, &AgentJobService::jobs_in_slots())
            .ok()
            .and_then(|mut slots| {
                pending.iter().find_map(|entry| {
                    slots.set_rank(entry.rank());
                    slots.wait_reason(entry_project(entry).as_deref(), false)
                })
            })
            .unwrap_or_else(|| "waiting for the running jobs of their tickets to end".to_string());
        (WorkerState::Active, Some(reason))
    }

    /// The jobs running and queued for the tasks directory in every process:
    /// this one's, the records of the others (DEV-279, DEV-871) and the queue file's
    /// `pending` entries (DEV-522), less the taken ones whose jobs still start
    /// (DEV-1051). Without a limit in this process's
    /// registry, the configured global limit (DEV-771).
    pub fn queue_stats(tasks_dir: &Path, pending: &[AgentQueueEntry]) -> AgentQueueStats {
        let taken = read_state(tasks_dir).map(|state| state.taken).unwrap_or_default();
        Self::folder_queue_stats(tasks_dir, pending, &taken, AgentJobService::folder_queue_stats(tasks_dir), Self::queued_in_memory(tasks_dir).len())
    }

    /// `in_memory` counts [`Self::queued_in_memory`], this process's queued
    /// jobs included: they left the queue file (DEV-871).
    fn folder_queue_stats(
        tasks_dir: &Path,
        pending: &[AgentQueueEntry],
        taken: &[AgentQueueEntry],
        mut own: AgentQueueStats,
        in_memory: usize,
    ) -> AgentQueueStats {
        own.queued = in_memory;
        // A taken entry a live job holds counts as that job's running slot,
        // not as queued (DEV-1051).
        let queued = pending.iter().filter(|entry| !taken.iter().any(|item| same_entry(item, entry) && !stranded(item))).count();
        let mut stats = combined_stats(own, crate::services::agent_active_jobs::list(tasks_dir).len(), queued);
        if stats.max_parallel.is_none() {
            stats.max_parallel = ConfigManager::new_manager_with_tasks_dir_readonly(&crate::services::instance::worker_folder(tasks_dir))
                .ok()
                .and_then(|config| config.get_resolved_config().agent().agent_worktree.max_parallel_jobs);
        }
        stats
    }

    /// The queue as `lotar agent queue`, `GET /api/jobs` and the Agents page
    /// show it, with what each waiting ticket waits for (DEV-771).
    pub fn overview(tasks_dir: &Path) -> LoTaRResult<QueueOverview> {
        let mut overview = Self::overview_with(tasks_dir, AgentJobService::folder_queue_stats(tasks_dir), true)?;
        overview.machine = Some(MachineState {
            #[cfg(feature = "machine")]
            load_allowance: crate::services::load_supervisor::current(),
            #[cfg(feature = "machine")]
            load_paused: crate::services::load_supervisor::paused(),
            check_lock: AgentJobService::check_lock_holder(),
        });
        Ok(overview)
    }

    /// The folder's jobs queued in a lotar process's memory: this one's in start
    /// order, then the other processes' by the time they were queued. They
    /// left the queue file (DEV-871).
    pub fn queued_in_memory(tasks_dir: &Path) -> Vec<QueuedJob> {
        let mut jobs = AgentJobService::folder_queued_jobs(tasks_dir);
        let mut elsewhere = crate::services::agent_active_jobs::queued_elsewhere(tasks_dir);
        elsewhere.sort_by(|a, b| (&a.queued_at, &a.job_id).cmp(&(&b.queued_at, &b.job_id)));
        jobs.extend(elsewhere);
        jobs
    }

    /// The status poll reports local slot limits without asking or waking hosts.
    pub fn status_overview(tasks_dir: &Path) -> LoTaRResult<QueueOverview> {
        Self::overview_with(tasks_dir, AgentJobService::folder_queue_stats(tasks_dir), false)
    }

    /// Read the queue of another folder a hub serves. Its limit is the one
    /// in the config, and the hub asks or wakes no hosts for it.
    pub fn external_overview(tasks_dir: &Path) -> LoTaRResult<QueueOverview> {
        Self::overview_with(tasks_dir, AgentQueueStats { max_parallel: None, ..AgentJobService::folder_queue_stats(tasks_dir) }, false)
    }

    fn overview_with(tasks_dir: &Path, own: AgentQueueStats, check_hosts: bool) -> LoTaRResult<QueueOverview> {
        let _read_once = crate::services::agent_active_jobs::read_once();
        let (waiting, taken, parked, pauses) =
            read_queue_unlocked(tasks_dir)?.map(|state| (state.pending, state.taken, state.parked, state.pauses)).unwrap_or_default();
        let pending: Vec<AgentQueueEntry> = taken.iter().cloned().chain(waiting).collect();
        // One reading of the memory and disk gates gives the holds and the
        // overview's fields, so they agree (DEV-681, DEV-1514); only the
        // gates of this build show holds (DEV-1499).
        #[cfg(feature = "machine")]
        let memory = crate::services::memory_gate::status(tasks_dir);
        #[cfg(feature = "machine")]
        let disk = crate::services::disk_gate::status(tasks_dir);
        #[cfg(feature = "machine")]
        let holds = gate_holds(&memory, disk.as_ref());
        #[cfg(not(feature = "machine"))]
        let holds: Vec<Hold> = Vec::new();
        let pauses = with_gate_holds(tasks_dir, pauses);
        let (state, reason) = Self::worker_state(tasks_dir, &pending, &pauses, &holds);
        let waits_for = entries_waits(tasks_dir, state, &pending, &taken, &pauses, &holds, check_hosts);
        let planned = planned_runs(tasks_dir, &pending);
        let in_memory = Self::queued_in_memory(tasks_dir);
        Ok(QueueOverview {
            stats: Self::folder_queue_stats(tasks_dir, &pending, &taken, own, in_memory.len()),
            state,
            reason,
            pending: pending
                .into_iter()
                .zip(waits_for)
                .zip(planned)
                .map(|((entry, (waits_for, held_until)), planned)| QueuedEntry {
                    starting: taken.iter().any(|item| same_entry(item, &entry)),
                    entry,
                    waits_for,
                    held_until,
                    planned,
                })
                .collect(),
            in_memory,
            parked,
            #[cfg(feature = "machine")]
            memory,
            #[cfg(feature = "machine")]
            disk,
            pauses: one_hold_per_provider(pauses),
            machine: None,
        })
    }

    /// Why a job for the ticket must wait for a free slot under
    /// `agent.worktree.max_parallel_jobs` (the global limit for all jobs
    /// together, its project's for that project's), or `None` when it may
    /// start. `own_jobs` are this process's jobs (ticket, job id); the
    /// records of the other processes are added (DEV-630). A `light` job's
    /// passes the load supervisor (DEV-1266), any other waits behind the
    /// claims ranked over `rank` (DEV-2143).
    pub fn slot_wait_reason(tasks_dir: &Path, ticket_id: &str, own_jobs: &[(String, String)], light: bool, rank: QueueRank) -> LoTaRResult<Option<String>> {
        let project = ticket_project(ticket_id);
        let mut slots = job_slots_for(tasks_dir, project.iter().cloned(), own_jobs, None)?;
        slots.set_rank(rank);
        Ok(slots.wait_reason(project.as_deref(), light))
    }

    /// Run the load supervisor's step for the folder when one is due
    /// (DEV-1241): a running job's loop calls it, so jobs pause and resume
    /// while nothing waits in the queue.
    pub fn supervise_load(tasks_dir: &Path) {
        let _ = job_slots_for(tasks_dir, std::iter::empty(), &[], None);
    }

    /// Why a job that already holds its record waits for a slot on the Mac:
    /// a job its agent host couldn't take (DEV-901), itself not counted.
    pub fn mac_slot_wait_reason(tasks_dir: &Path, ticket_id: &str, job_id: &str, own_jobs: &[(String, String)], light: bool) -> LoTaRResult<Option<String>> {
        let project = ticket_project(ticket_id);
        let slots = job_slots_for(tasks_dir, project.iter().cloned(), own_jobs, Some(job_id))?;
        Ok(slots.wait_reason(project.as_deref(), light))
    }

    /// Pause the queue because a job failed on `reason` (of the provider or
    /// runner `of`), and put that job's retry first in the queue (DEV-604,
    /// DEV-835). An open disk pause stays one: it holds every job, a
    /// signing pause only those that commit. A login or network pause is its
    /// provider's, a runner pause its runner's, beside the others. An open pause keeps its start; its
    /// next try moves to an interval from now, and waits for the job to end.
    /// Also whether the job opened the pause: none was open for `reason`
    /// (DEV-835), so the owner hears of it once, not from every job it holds.
    pub fn pause(
        tasks_dir: &Path,
        reason: PauseReason,
        of: Option<&str>,
        message: &str,
        job_id: &str,
        retry: &AgentQueueEntry,
    ) -> LoTaRResult<(QueuePause, bool)> {
        let now = jiff::Timestamp::now();
        let next_try_at = next_try_at_from(now);
        let priority = retry.priority.clone().or_else(|| ticket_priority(tasks_dir, &retry.ticket_id));
        let mut paused = None;
        let retry = &with_ticket_created(tasks_dir, retry);
        with_locked_queue(tasks_dir, |state| {
            let open = state.pauses.iter().position(|open| reason.joins(of, open)).map(|index| state.pauses.remove(index));
            let opened = open.as_ref().is_none_or(|open| open.reason != reason && open.reason != PauseReason::Disk);
            let pause = match open {
                Some(mut open) if open.reason == PauseReason::Disk && reason == PauseReason::Signing => {
                    open.next_try_at = next_try_at.clone();
                    open.trying = Some(retry.ticket_id.clone());
                    open
                }
                open => QueuePause {
                    reason,
                    provider: of.filter(|_| reason != PauseReason::Runner).map(str::to_string),
                    runner: of.filter(|_| reason == PauseReason::Runner).map(str::to_string),
                    message: message.to_string(),
                    since: open.map_or_else(|| now.to_rfc3339(), |open| open.since),
                    next_try_at: next_try_at.clone(),
                    job_id: job_id.to_string(),
                    ticket_id: retry.ticket_id.clone(),
                    trying: Some(retry.ticket_id.clone()),
                    gate: false,
                    start_failed: false,
                    recheck_at: None,
                    limit: None,
                    limit_read: false,
                    function: None,
                },
            };
            state.pending.retain(|item| !same_entry(item, retry));
            state.pending.insert(0, AgentQueueEntry { pinned: true, priority: priority.clone(), ..retry.clone() });
            paused = Some((pause.clone(), opened));
            state.pauses.push(pause);
        })?;
        Self::ensure_worker(tasks_dir)?;
        paused.ok_or_else(|| LoTaRError::ValidationError("The queue could not be paused".to_string()))
    }

    /// Set or release a single provider's usage hold.
    pub fn hold_provider(tasks_dir: &Path, provider: &str, until: &str) -> LoTaRResult<()> {
        Self::hold_providers(tasks_dir, [(provider, until)])
    }

    /// Set or release all the supplied usage holds in one queue transaction.
    pub fn hold_providers<'a>(tasks_dir: &Path, updates: impl IntoIterator<Item = (&'a str, &'a str)>) -> LoTaRResult<()> {
        Self::set_holds(tasks_dir, updates.into_iter().map(|(provider, until)| HoldUpdate::provider(provider, until)).collect())
    }

    /// Set, replace or release usage holds in one queue transaction: a
    /// provider's, or one quota function's on a provider (DEV-1010). Each
    /// provider and function is one hold, apart from the others. Nothing is
    /// written unless every update is valid, so a failed update leaves the
    /// holds as they were.
    pub fn set_holds(tasks_dir: &Path, updates: Vec<HoldUpdate>) -> LoTaRResult<()> {
        let providers = crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir));
        let mut deadlines = BTreeMap::new();
        for update in updates {
            let provider = update.provider.trim();
            crate::services::agent_runner::validate_run_setting("provider", provider)?;
            let provider = providers.canonical(provider).to_string();
            let function = update.function.as_deref().map(validate_quota_function).transpose()?;
            let until = time::parse_rfc3339(update.until.trim())
                .map_err(|_| LoTaRError::ValidationError("The hold deadline must be an RFC 3339 timestamp".to_string()))?;
            let reason = update.reason.as_deref().map(str::trim).filter(|reason| !reason.is_empty()).map(str::to_string);
            if reason.as_ref().is_some_and(|reason| reason.chars().count() > 300) {
                return Err(LoTaRError::ValidationError("The hold reason must be at most 300 characters".to_string()));
            }
            let key = (provider, function);
            if deadlines.insert(key.clone(), (until, reason)).is_some() {
                return Err(LoTaRError::ValidationError(match key {
                    (provider, Some(function)) => format!("Duplicate quota function in hold request: {provider} {function}"),
                    (provider, None) => format!("Duplicate provider in hold request: {provider}"),
                }));
            }
        }
        if deadlines.is_empty() {
            return Err(LoTaRError::ValidationError("Supply at least one provider usage hold".to_string()));
        }

        // The reading each provider's hold waits for, read before the
        // queue's lock. A function hold is the operator's: only its
        // deadline or its release ends it.
        let limits: HashMap<&str, Option<HoldLimit>> = deadlines
            .keys()
            .filter(|(_, function)| function.is_none())
            .map(|(provider, _)| (provider.as_str(), crate::services::provider_gate::hold_limit(tasks_dir, provider)))
            .collect();
        let pending = {
            let (mut file, queue_path) = lock_queue(tasks_dir)?;
            let mut state = load_state(&mut file, tasks_dir)?;
            let now = jiff::Timestamp::now();
            for ((provider, function), (until, reason)) in &deadlines {
                let open = state
                    .pauses
                    .iter()
                    .position(|pause| pause.reason == PauseReason::Usage && pause.provider.as_ref() == Some(provider) && &pause.function == function)
                    .map(|index| state.pauses.remove(index));
                if *until > now {
                    // A held job's try that hit the limit again keeps the
                    // hold's next recheck (DEV-987).
                    let (since, trying, recheck_at, open_limit, open_message) = open.map_or_else(
                        || (now.to_rfc3339(), None, None, None, None),
                        |pause| (pause.since, pause.trying, pause.recheck_at, pause.limit, Some(pause.message)),
                    );
                    let message = reason.clone().or(open_message).unwrap_or_else(|| match function {
                        Some(function) => format!("{provider} {function} quota hold"),
                        None => format!("{provider} usage hold"),
                    });
                    state.pauses.push(QueuePause {
                        reason: PauseReason::Usage,
                        provider: Some(provider.clone()),
                        runner: None,
                        message,
                        since,
                        next_try_at: until.to_rfc3339(),
                        job_id: String::new(),
                        ticket_id: String::new(),
                        trying,
                        gate: false,
                        start_failed: false,
                        recheck_at: recheck_at.filter(|_| function.is_none()),
                        limit: if function.is_some() { None } else { limits.get(provider.as_str()).cloned().flatten().or(open_limit) },
                        limit_read: true,
                        function: function.clone(),
                    });
                }
            }
            // The sidecar is the only write. A failure cannot publish part of
            // the batch or leave an error after the holds were published.
            save_sidecar(&state, &queue_path)?;
            !state.pending.is_empty()
        };
        if pending {
            let _ = Self::ensure_worker(tasks_dir);
        }
        Ok(())
    }

    /// Queue the retry of a job first: one that stopped on a provider's
    /// usage limit starts at its `not_before` time (DEV-584), and other jobs
    /// run meanwhile; the queue itself stays open. A taken-over job whose
    /// session can't be resumed starts next (DEV-734).
    pub fn requeue_first(tasks_dir: &Path, retry: &AgentQueueEntry) -> LoTaRResult<()> {
        let priority = retry.priority.clone().or_else(|| ticket_priority(tasks_dir, &retry.ticket_id));
        let retry = &with_ticket_created(tasks_dir, retry);
        with_locked_queue(tasks_dir, |state| {
            state.pending.retain(|item| !same_entry(item, retry));
            state.pending.insert(0, AgentQueueEntry { pinned: true, priority: priority.clone(), ..retry.clone() });
        })?;
        Self::ensure_worker(tasks_dir)
    }

    /// The ticket's retry after a usage limit ([`AgentQueueEntry::not_before`]).
    pub(crate) fn limit_retry(tasks_dir: &Path, ticket_id: &str) -> Option<AgentQueueEntry> {
        Self::list_pending(tasks_dir).ok()?.into_iter().find(|entry| is_limit_retry(entry, ticket_id))
    }

    /// Take the ticket's retries after a usage limit out of the queue; its
    /// other entries stay.
    pub(crate) fn drop_limit_retries(tasks_dir: &Path, ticket_id: &str) -> LoTaRResult<()> {
        with_locked_queue(tasks_dir, |state| {
            state.pending.retain(|entry| !is_limit_retry(entry, ticket_id));
            state.taken.retain(|entry| !is_limit_retry(entry, ticket_id));
        })
    }

    /// Give the ticket's retry after a usage limit the status and assignee
    /// change its job recorded since; its time, request and place stay
    /// (DEV-2222). An error when it left the queue.
    pub(crate) fn keep_limit_retry(tasks_dir: &Path, ticket_id: &str, carried: Option<&CarriedOutcome>) -> LoTaRResult<()> {
        let mut found = false;
        with_locked_queue(tasks_dir, |state| {
            if let Some(entry) = state.taken.iter_mut().chain(&mut state.pending).find(|entry| is_limit_retry(entry, ticket_id)) {
                entry.carried_outcome = carried.cloned();
                found = true;
            }
        })?;
        if !found {
            return Err(LoTaRError::ValidationError(format!("{ticket_id} has no retry after a usage limit in the queue")));
        }
        Self::ensure_worker(tasks_dir)
    }

    /// The entry that starts a job for `req` again, cut off in the setup it
    /// began at `started_at` (DEV-1835). `Err` says why its ticket doesn't want
    /// it any more: it is gone, went to a done status or to someone else since.
    pub(crate) fn setup_retry(
        tasks_dir: &Path,
        req: &AgentJobCreateRequest,
        started_at: &str,
        assignee_at_start: Option<Option<&str>>,
    ) -> Result<AgentQueueEntry, String> {
        let mut retry = AgentQueueEntry::retry_of(req, None, None);
        let id = &req.ticket_id;
        let storage = crate::storage::manager::Storage::new(tasks_dir);
        let task = crate::services::task_service::TaskService::get(&storage, id, None).map_err(|_| format!("{id} is gone"))?;
        if let Some(done) = ticket_done(tasks_dir, id) {
            // A job started on a ticket already done, such as a merge, still runs.
            let before = time::parse_rfc3339(&done.since).ok().zip(time::parse_rfc3339(started_at).ok()).is_some_and(|(done, start)| done <= start);
            if !before {
                return Err(format!("{id} went {} meanwhile", done.status));
            }
            retry.queued_on_done = Some(done.since);
        }
        let assignee = task.assignee.as_deref().map(str::trim).filter(|assignee| !assignee.is_empty());
        retry.for_assignee = !retry.agent.is_empty() && assignee.is_some_and(|assignee| is_agents(assignee, &retry.agent));
        if !retry.for_assignee && assignee_at_start.is_some_and(|at_start| at_start != assignee) {
            return Err(assignee.map_or_else(|| format!("{id} was unassigned meanwhile"), |assignee| format!("{id} was assigned to {assignee} meanwhile")));
        }
        Ok(retry)
    }

    /// Drop the entry a gone worker took for `agent`'s job on the ticket: the
    /// job's takeover decides whether it starts again (DEV-1835).
    pub(crate) fn drop_stranded(tasks_dir: &Path, ticket_id: &str, agent: &str) -> LoTaRResult<()> {
        let of_job = |entry: &AgentQueueEntry| {
            crate::types::eq_letters(&entry.agent, agent) && crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id) && stranded(entry)
        };
        if read_state(tasks_dir).is_some_and(|state| state.taken.iter().any(of_job)) {
            with_locked_queue(tasks_dir, |state| state.taken.retain(|entry| !of_job(entry)))?;
        }
        Ok(())
    }

    /// Put an entry the worker took back in its place, as it was: its job
    /// didn't launch (DEV-964). False when it was removed from the queue
    /// meanwhile, so it stays out.
    pub(crate) fn put_back(tasks_dir: &Path, entry: &AgentQueueEntry) -> LoTaRResult<bool> {
        let settled = settle_taken(tasks_dir, entry, Some(entry))?;
        Self::ensure_worker(tasks_dir)?;
        Ok(settled)
    }

    /// The job started from `entry` launched its runner, or ended before it
    /// would: the entry leaves the queue (DEV-964).
    pub(crate) fn launched(tasks_dir: &Path, entry: &AgentQueueEntry) -> LoTaRResult<()> {
        settle_taken(tasks_dir, entry, None).map(|_| ())
    }

    /// Take every queued entry, as a worker that starts their jobs does.
    #[cfg(test)]
    pub(crate) fn take_all_for_tests(tasks_dir: &Path) -> Vec<AgentQueueEntry> {
        let mut taken = Vec::new();
        with_locked_queue(tasks_dir, |state| {
            taken = std::mem::take(&mut state.pending);
            taken.iter_mut().for_each(mark_taken);
            state.taken.extend(taken.iter().cloned());
        })
        .expect("take");
        taken
    }

    /// Mark a taken entry as another process's, with that process's start time.
    #[cfg(test)]
    pub(crate) fn set_taken_by_for_tests(tasks_dir: &Path, ticket_id: &str, pid: u32) {
        let started = crate::services::agent_active_jobs::process_started(pid);
        with_locked_queue(tasks_dir, |state| {
            state.taken.iter_mut().filter(|entry| entry.ticket_id == ticket_id).for_each(|entry| {
                entry.taken_by = Some(pid);
                entry.taken_started = started;
            })
        })
        .expect("set taken_by");
    }

    #[cfg(test)]
    pub(crate) fn restore_taken_for_tests(tasks_dir: &Path) {
        restore_taken(tasks_dir).expect("restore");
    }

    /// The queue's open pauses.
    /// With the usage holds `agent.provider_gate` derives from the providers'
    /// readings (DEV-987); an operator's hold on a provider wins over its.
    pub fn pauses(tasks_dir: &Path) -> Vec<QueuePause> {
        with_gate_holds(tasks_dir, read_state(tasks_dir).map(|state| state.pauses).unwrap_or_default())
    }

    /// What the queue holds now, as `lotar serve` compares it to announce
    /// `agent_queue_changed` (DEV-1005): its waiting, starting and parked
    /// entries in order, every hold with whether it ran out (also a hold
    /// another one hides in the overview), and the saved memory hold, not a
    /// new memory reading. An error: the queue could not be read.
    pub fn observe(tasks_dir: &Path) -> LoTaRResult<Vec<u8>> {
        let (pending, taken, parked, saved) = read_queue(tasks_dir)?.map(|state| (state.pending, state.taken, state.parked, state.pauses)).unwrap_or_default();
        let holds: Vec<(bool, QueuePause)> =
            saved.into_iter().chain(crate::services::provider_gate::usage_holds(tasks_dir)).map(|pause| (pause.expired(), pause)).collect();
        #[cfg(feature = "machine")]
        let memory = crate::services::memory_gate::observe(tasks_dir);
        #[cfg(not(feature = "machine"))]
        let memory = ();
        serde_json::to_vec(&(pending, taken, parked, holds, memory)).map_err(|err| LoTaRError::SerializationError(err.to_string()))
    }

    /// Why a job on `provider` waits for a slot under
    /// `agent.provider_gate.max_parallel_jobs`, counted across every tasks
    /// folder on this machine; `own` are this process's jobs (job id,
    /// provider). `None`: it may start (DEV-987).
    pub fn provider_slot_wait_reason(tasks_dir: &Path, provider: &str, own: &[(String, String)]) -> Option<String> {
        crate::services::provider_gate::ProviderSlots::read(tasks_dir, own).wait_reason(provider)
    }

    /// The first open pause that holds a job of `scope` back.
    pub fn holding(tasks_dir: &Path, scope: &JobScope) -> Option<QueuePause> {
        Self::pauses(tasks_dir).into_iter().find(|pause| pause.holds(scope))
    }

    /// Give the due try of the pauses that hold a job of `scope` back to it,
    /// as it waits outside the queue, in `lotar serve`, when no queue entry
    /// they hold waits for it: else nothing might ever end them (DEV-604).
    /// `running` says whether a ticket's job runs in this process.
    /// Check retry eligibility before calling `ready` to place the job and
    /// check its other gates. Take the try only if ready, under the same lock.
    pub fn take_held_try(tasks_dir: &Path, ticket_id: &str, scope: &JobScope, running: impl Fn(&str) -> bool, ready: impl Fn() -> bool) -> bool {
        // The gate's holds apply beside the saved ones (DEV-987).
        let gate = crate::services::provider_gate::usage_holds(tasks_dir);
        let held_by = |pauses: &[QueuePause]| -> Vec<usize> { (0..pauses.len()).filter(|&index| pauses[index].holds(scope)).collect() };
        let quick: Vec<QueuePause> = read_state(tasks_dir).map(|state| state.pauses).unwrap_or_default().into_iter().chain(gate.iter().cloned()).collect();
        let held = held_by(&quick);
        let due: Vec<bool> = quick.iter().map(QueuePause::retry_due).collect();
        if held.is_empty() || try_takes(scope, &quick, &held, &due).is_none() {
            return false;
        }
        // A usage hold's check is one per provider on the machine; the
        // ledger is taken before the queue, as the worker does.
        let mut rechecks = crate::services::provider_gate::ProviderSlots::rechecks();
        let mut taken = false;
        let _ = with_locked_queue(tasks_dir, |state| {
            let saved = state.pauses.len();
            let pauses: Vec<QueuePause> = state.pauses.iter().chain(&gate).cloned().collect();
            let held = held_by(&pauses);
            let due: Vec<bool> = pauses
                .iter()
                .map(|pause| {
                    pause.try_free(tasks_dir, Some(ticket_id), &running)
                        && !state.pending.iter().any(|entry| pause.holds_entry(tasks_dir, entry, &state.pauses))
                })
                .collect();
            let Some(held) = try_takes(scope, &pauses, &held, &due).filter(|held| !held.is_empty()) else {
                return;
            };
            if !ready() || !claim_probes(tasks_dir, ticket_id, &pauses, &held) {
                return;
            }
            let usage: Vec<usize> = held.iter().copied().filter(|&index| index < saved && pauses[index].reason == PauseReason::Usage).collect();
            let providers: Vec<String> = usage.iter().filter_map(|&index| pauses[index].provider.clone()).collect();
            if let Some(next) = providers.iter().find_map(|provider| rechecks.recheck_wait(provider)) {
                for &index in &usage {
                    state.pauses[index].recheck_at = Some(next.clone());
                }
                return;
            }
            for provider in &providers {
                rechecks.claim_recheck(provider);
            }
            for index in held.into_iter().filter(|&index| index < saved) {
                state.pauses[index].mark_try(ticket_id);
            }
            taken = true;
        });
        drop(rechecks);
        taken
    }

    /// End the pauses a job of `scope` just proved over, by completing: it
    /// would have hit them. The held entries start.
    pub fn end_pause(tasks_dir: &Path, scope: &JobScope) -> Vec<QueuePause> {
        Self::end_pauses(tasks_dir, |pause| pause.reason != PauseReason::Usage && pause.holds(scope))
    }

    /// End the network pause of `scope`'s provider and its runner's pause: a
    /// job started at `started_at` does agent work, so both answer. A job that ran
    /// before the pause proves nothing: its work may be from before the
    /// outage (DEV-1862).
    pub fn provider_reached(tasks_dir: &Path, scope: &JobScope, started_at: &str) -> Vec<QueuePause> {
        let Ok(started) = time::parse_rfc3339(started_at) else { return Vec::new() };
        let over = |pause: &QueuePause| {
            matches!(pause.reason, PauseReason::Network | PauseReason::Runner)
                && pause.holds(scope)
                && time::parse_rfc3339(&pause.since).is_ok_and(|since| since < started)
        };
        // Every job asks at its first tool call: only an open pause takes the lock.
        if !Self::pauses(tasks_dir).iter().any(over) {
            return Vec::new();
        }
        Self::end_pauses(tasks_dir, over)
    }

    fn end_pauses(tasks_dir: &Path, over: impl Fn(&QueuePause) -> bool) -> Vec<QueuePause> {
        if !queue_file_path(tasks_dir).exists() {
            return Vec::new();
        }
        let mut ended = Vec::new();
        let _ = with_locked_queue(tasks_dir, |state| {
            let (gone, open) = std::mem::take(&mut state.pauses).into_iter().partition(&over);
            ended = gone;
            state.pauses = open;
        });
        if !ended.is_empty() && !Self::list_pending(tasks_dir).unwrap_or_default().is_empty() {
            let _ = Self::ensure_worker(tasks_dir);
        }
        ended
    }

    /// The error the last worker of `tasks_dir` stopped on, until a worker runs a round (DEV-1074).
    pub fn worker_error(tasks_dir: &Path) -> Option<String> {
        std::fs::read_to_string(worker_error_path(tasks_dir)).ok().map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
    }

    pub fn ensure_worker(tasks_dir: &Path) -> LoTaRResult<()> {
        if worker_slot_free(tasks_dir)? {
            let _ = spawn_worker(tasks_dir);
        }
        Ok(())
    }

    /// The queue worker run in process, as tests do: it keeps PATH as it is.
    pub fn run_worker(tasks_dir: &Path) -> LoTaRResult<()> {
        Self::run_worker_with(tasks_dir, None).map(|_| ())
    }

    /// The `lotar agent worker` process: before it starts any thread it adds
    /// the login shell's PATH entries, which its jobs inherit (DEV-731). In
    /// process, other threads may run, so `run_worker` leaves PATH alone
    /// (DEV-746).
    /// False: another worker runs the queue, and this one did not start.
    pub fn run_worker_process(tasks_dir: &Path) -> LoTaRResult<bool> {
        crate::utils::process_limit::raise();
        // In macOS's background class, or once its login session has ended, it
        // leaves the queue to a server's worker (DEV-1753, DEV-2244).
        let folders = crate::services::instance::worker_folders(tasks_dir);
        let next_login = worker_priority::NextLogin::new(&folders[0]);
        // An unreadable queue may hold entries.
        let needed = || !Self::is_worker_running(&folders[0]) && folders.iter().any(|folder| pending_count(folder).map_or(true, |count| count > 0));
        if !worker_priority::runs_here(&folders[0], needed) {
            return Ok(!Self::is_worker_running(&folders[0]));
        }
        Self::run_worker_with(tasks_dir, Some(next_login))
    }

    /// `next_login`: only for a process of its own, which also completes its PATH.
    fn run_worker_with(tasks_dir: &Path, next_login: Option<worker_priority::NextLogin>) -> LoTaRResult<bool> {
        // A `lotar serve` instance's folders share this one worker, its own
        // folder's lock first: who holds that runs them all (DEV-1145).
        let folders = crate::services::instance::worker_folders(tasks_dir);
        let own = folders[0].clone();
        let Some(first) = try_worker_lock(&own)? else {
            return Ok(false);
        };
        worker_priority::record_worker(&first);
        let mut held = vec![(own.clone(), first)];
        // Its jobs' usage readings re-plan this folder's budget (DEV-1457).
        #[cfg(feature = "machine")]
        crate::services::budget_planner::serve(&own);
        // The worker an exiting one started for an unreadable queue is its
        // one retry: it starts no further worker (DEV-1186).
        let retry_of_unreadable = folders.iter().any(|folder| pending_count(folder).is_err());
        // A folder's own worker, started before its instance, runs its queue
        // until it exits; this worker takes the folder over then.
        let mut waiting: Vec<PathBuf> = folders[1..].to_vec();
        take_free_locks(&mut held, &mut waiting);
        // The folders it runs now: only their queues show its error and have
        // it cleared, not those their own worker still runs (DEV-1239).
        let running = Arc::new(Mutex::new(held_folders(&held)));
        if next_login.is_some() {
            install_panic_hook(Arc::clone(&running));
            complete_path_from_login_shell();
        }

        // After an upgrade, take no new entries and hand the queue to a
        // worker from the new build at once (DEV-361, DEV-806): this one
        // only finishes its running jobs, then exits. The same once its login
        // session has ended and the next login's server runs (DEV-2244).
        let upgraded = Arc::new(AtomicBool::new(false));
        if let Some(next_login) = next_login {
            let flag = Arc::clone(&upgraded);
            next_login.spawn_watcher(move || flag.store(true, Ordering::SeqCst));
        }
        let flag = Arc::clone(&upgraded);
        crate::utils::binary_watch::spawn_watcher(move || flag.store(true, Ordering::SeqCst));
        let mut handed_off = false;
        // `Err`: the worker itself failed; `Some`: an entry ran out of tries.
        let result = (|| -> LoTaRResult<Option<LoTaRError>> {
            // Entries a worker that died took: this worker starts them.
            for (folder, _) in &held {
                restore_taken(folder)?;
            }
            let mut exhausted_error = None;
            let mut cleared: HashSet<PathBuf> = HashSet::new();
            loop {
                let upgraded = upgraded.load(Ordering::SeqCst);
                if upgraded && !handed_off {
                    handed_off = true;
                    // The next worker keeps the merges' places in line from here.
                    let_places_go(&held);
                    hand_off_queue(&own, std::mem::take(&mut held));
                }
                if !upgraded {
                    // An instance that started serving this folder after
                    // this worker did joins its folders to it (DEV-1163).
                    join_new_folders(&own, &held, &mut waiting);
                    take_free_locks(&mut held, &mut waiting);
                }
                *running.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = held_folders(&held);
                for (folder, _) in &held {
                    if let Some(err) = Self::worker_pass(folder, upgraded)? {
                        exhausted_error = Some(err);
                    }
                }
                // A worker that runs a round clears what the last one failed
                // on (DEV-1074), also on a folder it took over since.
                for (folder, _) in &held {
                    if cleared.insert(folder.clone()) {
                        clear_worker_error(folder);
                    }
                }

                let stats = AgentJobService::queue_stats();
                // End rules a full disk kept from their checkpoint live only in this process (DEV-633).
                let unsaved_end_rules = crate::services::automation_service::has_unsaved_end_actions();
                let idle = || -> LoTaRResult<bool> {
                    for (folder, _) in &held {
                        if pending_count(folder)? > 0 {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                };
                if stats.running == 0 && stats.queued == 0 && !unsaved_end_rules && (upgraded || idle()?) {
                    break;
                }

                thread::sleep(Duration::from_millis(WORKER_POLL_MS));
            }

            Ok(exhausted_error)
        })();
        // It starts no more entries: their places in line are the next worker's.
        let_places_go(&held);
        // Its stderr goes nowhere: the queue shows why it stopped (DEV-1074).
        if let Err(err) = &result {
            held.iter().for_each(|(folder, _)| record_worker_error(folder, &err.to_string()));
        }
        // Even a queue/config I/O failure must not kill dispatched job threads.
        loop {
            let stats = AgentJobService::queue_stats();
            if stats.running == 0 && stats.queued == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(WORKER_POLL_MS));
        }
        // A worker that handed the queue on leaves the taken entries to the
        // next one: they may be that worker's, mid-start.
        let mut ran = held_folders(&held);
        for (folder, lock) in held {
            // Entries a failed queue write left taken go back for the next worker.
            let _ = restore_taken(&folder);
            // An entry queued while this worker was exiting saw the lock held and
            // spawned no worker; start the next one now (DEV-279).
            let _ = lock.unlock();
        }
        // Also when the worker it handed the queue to did not start. An
        // unreadable queue may hold entries: the next worker tries it again
        // after a wait, once (DEV-1186). Not after its own other failures: the
        // next worker would fail alike, at once, again and again (DEV-1074);
        // an enqueue or `agent queue resume` starts it. The instance's folders
        // as they are now count too: one may have joined since (DEV-1163).
        ran.extend(folders);
        ran.extend(crate::services::instance::worker_folders(&own));
        let unreadable = ran.iter().any(|folder| pending_count(folder).is_err());
        if (result.is_ok() || unreadable) && starts_next_worker(&ran, retry_of_unreadable, UNREADABLE_QUEUE_BACKOFF) {
            let _ = Self::ensure_worker(&own);
        }
        match result? {
            Some(err) => Err(err),
            None => Ok(true),
        }
    }

    /// One pass of the worker over a folder's queue: it starts the entries
    /// that may start. `Some`: the error of an entry out of tries.
    fn worker_pass(tasks_dir: &Path, upgraded: bool) -> LoTaRResult<Option<LoTaRError>> {
        let mut exhausted_error = None;
        // Jobs of a worker or server that exited before they ended
        // run here from now on (DEV-378).
        if !upgraded {
            // Entries whose job ended before its runner launched,
            // and that couldn't go back then (DEV-964).
            restore_taken(tasks_dir)?;
            AgentJobService::recover_orphaned_jobs(tasks_dir);
            // Threads T3 Code runs again with no job (DEV-626).
            AgentJobService::adopt_resumed_t3_threads(tasks_dir);
        }
        // The claims of entries that left the queue end now,
        // also when no look below makes the claims again (DEV-1247); an
        // upgraded worker takes no entry, so it keeps none.
        let pending = if upgraded { Vec::new() } else { read_queue(tasks_dir)?.map(|state| state.pending).unwrap_or_default() };
        crate::services::provider_gate::drop_left_claims(tasks_dir, pending.iter().map(|entry| entry.ticket_id.as_str()));
        // A launch gate holds (DEV-1212), such as memory, CPU or disk:
        // entries stay queued, unchanged (DEV-623, DEV-837), but while a
        // hold an agent host takes (memory or CPU) holds the machine those
        // whose profile has an agent host go there (DEV-978). Under the
        // disk floor, idle builds go first, here and not under the job
        // registry's lock; merge entries still start, as a merge frees
        // its worktree.
        if !pending.is_empty() {
            crate::services::launch_gate::relieve(tasks_dir);
            // From reading the gates until the taken entries' jobs
            // have their records, no other start takes this machine's
            // slots (DEV-978): a hold recorded before the lock counts.
            let slots_lock = crate::services::agent_active_jobs::lock_mac_slots();
            // A lock another start held over its 5 s shows in the
            // entries' reasons until a pass takes it (DEV-1207).
            record_slot_lock_wait(tasks_dir, slots_lock.is_none());
            let entries = if slots_lock.is_some() {
                let holds = crate::services::launch_gate::holds(tasks_dir);
                // A held or full queue whose last look took nothing is
                // looked at again once something changed (DEV-1265, DEV-1280).
                if held_looks::unchanged(tasks_dir, || HeldLook::now(tasks_dir, &holds)) {
                    Vec::new()
                } else {
                    let taken = dequeue_startable(tasks_dir, &holds)?;
                    // The look itself may save the queue: what it left counts.
                    let left = taken.is_empty().then(|| HeldLook::now(tasks_dir, &holds));
                    held_looks::record(tasks_dir, left.map(|look| look.seen(tasks_dir)));
                    taken
                }
            } else {
                Vec::new()
            };
            for entry in entries {
                let started = start_entry(tasks_dir, entry.clone());
                // A placement its job didn't take ends with the start.
                #[cfg(feature = "machine")]
                let _ = crate::services::agent_hosts::take_reserved(&entry.ticket_id);
                match started {
                    // The job settles its entry when its runner launches (DEV-964).
                    Ok(true) => {}
                    Ok(false) => {
                        settle_taken(tasks_dir, &entry, None)?;
                    }
                    // The ticket's previous job is still running
                    // (maybe in another process): wait for it rather
                    // than spend retries (DEV-279).
                    Err(LoTaRError::TicketBusy(busy)) => {
                        let mut entry = entry;
                        if busy.held_by.is_some() {
                            say_why_entry_waits(tasks_dir, &mut entry);
                        }
                        settle_taken(tasks_dir, &entry, Some(&entry))?;
                    }
                    Err(err) => {
                        if !requeue_entry(tasks_dir, entry, &err)? {
                            exhausted_error = Some(err);
                        }
                    }
                }
            }
        }

        Ok(exhausted_error)
    }
}

/// What [`AgentQueueService::overview`] found.
pub struct QueueOverview {
    pub stats: AgentQueueStats,
    pub state: WorkerState,
    pub reason: Option<String>,
    /// The waiting entries in start order (DEV-786), each with what it waits for.
    pub pending: Vec<QueuedEntry>,
    /// The jobs [`AgentQueueService::queued_in_memory`] names, from the
    /// reading `stats` counts (DEV-1649).
    pub in_memory: Vec<QueuedJob>,
    pub parked: Vec<ParkedEntry>,
    #[cfg(feature = "machine")]
    pub memory: crate::services::memory_gate::GateStatus,
    /// Why new jobs in job worktrees wait for disk space (DEV-837).
    #[cfg(feature = "machine")]
    pub disk: Option<crate::services::disk_gate::DiskHold>,
    pub pauses: Vec<QueuePause>,
    /// What holds this machine's jobs back besides the folder's queue (DEV-1326):
    /// read only for the server's own folder.
    pub machine: Option<MachineState>,
}

/// The load supervisor and the check lock, which every folder on this machine shares (DEV-1326).
pub struct MachineState {
    #[cfg(feature = "machine")]
    pub load_allowance: Option<crate::services::load_supervisor::Allowance>,
    #[cfg(feature = "machine")]
    pub load_paused: Vec<crate::services::load_supervisor::Paused>,
    pub check_lock: Option<crate::api_types::AgentCheckLock>,
}

/// A waiting entry of [`QueueOverview`].
pub struct QueuedEntry {
    pub entry: AgentQueueEntry,
    /// What it waits for.
    pub waits_for: String,
    /// The pause or usage limit that holds it back lifts or tries again then (DEV-1362).
    pub held_until: Option<String>,
    /// A worker took it and is starting its job: it can't be moved.
    pub starting: bool,
    /// The provider and model its job would run on, from its settings and profile (DEV-1362).
    pub planned: Option<(String, Option<String>)>,
}

impl QueuedEntry {
    pub fn to_api(&self) -> AgentQueuedTicket {
        let mut api = self.entry.to_api(self.waits_for.clone(), self.starting, self.held_until.clone());
        if let Some((provider, model)) = &self.planned {
            api.provider = Some(provider.clone());
            api.model = model.clone();
        }
        api
    }
}

/// The provider and model each entry's job would run on (DEV-1362), with
/// one config read per project, not per entry.
fn planned_runs(tasks_dir: &Path, pending: &[AgentQueueEntry]) -> Vec<Option<(String, Option<String>)>> {
    let mut configs: HashMap<Option<String>, Option<crate::config::types::ResolvedConfig>> = HashMap::new();
    pending
        .iter()
        .map(|entry| {
            let project = ticket_project(&entry.ticket_id);
            let config =
                configs.entry(project.clone()).or_insert_with(|| crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()).as_ref()?;
            crate::services::agent_job_service::planned_provider_model(tasks_dir, config, &entry.request())
        })
        .collect()
}

impl QueueOverview {
    pub fn to_api(&self) -> AgentQueueOverview {
        let api = AgentQueueOverview {
            worker_state: self.state.as_str().to_string(),
            reason: self.reason.clone(),
            pending: self.pending.iter().map(QueuedEntry::to_api).collect(),
            provider_holds: self.pauses.iter().filter_map(QueuePause::provider_hold).collect(),
            memory_hold: None,
            memory_error: None,
            disk_hold: None,
            pauses: self.pauses.iter().map(QueuePause::to_api).collect(),
            load_paused: Vec::new(),
            load_allowance: None,
            check_lock: self.machine.as_ref().and_then(|machine| machine.check_lock.clone()),
            waiting_for_prerequisites: self
                .parked
                .iter()
                .map(|parked| AgentParkedTicket {
                    project: ticket_project(&parked.entry.ticket_id),
                    ticket_id: parked.entry.ticket_id.clone(),
                    agent: parked.entry.agent.clone(),
                    parked_at: parked.entry.queued_at.clone(),
                    status: parked.status.clone(),
                })
                .collect(),
        };
        #[cfg(feature = "machine")]
        let api = self.with_machine(api);
        api
    }

    /// The memory and disk gates and the load supervisor, which come with feature `machine`.
    #[cfg(feature = "machine")]
    fn with_machine(&self, mut api: AgentQueueOverview) -> AgentQueueOverview {
        api.memory_hold = self.memory.hold.as_ref().map(crate::services::memory_gate::MemoryHold::to_api);
        api.memory_error = self.memory.error.clone();
        api.disk_hold = self.disk.as_ref().map(crate::services::disk_gate::DiskHold::to_api);
        if let Some(machine) = &self.machine {
            api.load_paused = machine.load_paused.iter().map(crate::services::load_supervisor::Paused::to_api).collect();
            api.load_allowance = machine.load_allowance.as_ref().map(crate::services::load_supervisor::Allowance::to_api);
        }
        api
    }
}

/// `waiting for <what>: <reading>`, as the queue names a launch gate's hold.
fn waiting_text(hold: &Hold) -> String {
    format!("waiting for {}: {}", hold.waits_for, hold.description)
}

/// What each of the `pending` entries waits for, as text, and until when a
/// pause or a usage limit's reset holds it, in the queue's order. `taken`
/// entries start. The folder's claims on the next free places are made again
/// entry by entry, as [`dequeue_startable`] does, so an entry waits only for
/// those ahead of it (DEV-2152).
fn entries_waits(
    tasks_dir: &Path,
    state: WorkerState,
    pending: &[AgentQueueEntry],
    taken: &[AgentQueueEntry],
    pauses: &[QueuePause],
    holds: &[Hold],
    check_hosts: bool,
) -> Vec<(String, Option<String>)> {
    // The slots and records below are the whole machine's: a folder with
    // nothing queued, most of a hub's, reads none of them (DEV-1337).
    if pending.is_empty() {
        return Vec::new();
    }
    let own = AgentJobService::folder_active_jobs(tasks_dir);
    let mut running: HashMap<String, String> = own.iter().cloned().collect();
    running.extend(crate::services::agent_active_jobs::list(tasks_dir).into_iter().map(|job| (job.ticket_id, job.job_id)));
    let mut provider_slots = ProviderSlots::read(tasks_dir, &AgentJobService::active_job_providers());
    provider_slots.drop_claims(tasks_dir);
    let mut listing = Listing {
        tasks_dir,
        state,
        taken,
        pauses,
        holds,
        check_hosts,
        running,
        provider_slots,
        slots: job_slots(tasks_dir, pending, &AgentJobService::jobs_in_slots()).ok(),
        check_lock: None,
        check_lock_first: taken.iter().find(|item| item.takes_check_lock(tasks_dir)).map(|item| item.ticket_id.clone()),
        merge_slot: None,
        merge_slot_first: taken.iter().find(|item| item.starts_as_merge_job(tasks_dir)).map(|item| item.ticket_id.clone()),
        worker_failed: AgentQueueService::worker_error(tasks_dir),
        slot_lock_wait: slot_lock_wait(tasks_dir),
    };
    let mut waits: Vec<_> = start_order(tasks_dir, pending).into_iter().map(|(index, entry)| (index, listing.entry_wait(entry))).collect();
    waits.sort_by_key(|(index, _)| *index);
    waits.into_iter().map(|(_, (reason, held_until))| (reason.to_string(), held_until)).collect()
}

/// What a queued entry waits for, as the listing says it (DEV-2505).
enum WaitReason<'a> {
    /// A worker took it: its job starts.
    Taken,
    /// A usage hold on its provider, and why its usage fallback entries don't
    /// take it either (DEV-1085).
    UsageHold {
        pause: &'a QueuePause,
        scope: JobScope,
        skipped: Vec<String>,
    },
    /// No worker runs; `failed` says why the last one stopped.
    Worker {
        failed: Option<String>,
    },
    /// Memory, CPU or disk space, and why its agent host doesn't take it.
    LaunchGate {
        hold: &'a Hold,
        host_refusal: Option<String>,
    },
    /// The reset of the usage limit its job hit.
    UsageReset {
        at: &'a str,
        skipped: Vec<String>,
    },
    Pause(&'a QueuePause),
    /// The next try after a failed start (DEV-1207).
    Retry(&'a FailedStart),
    /// The job that runs on its ticket.
    RunningJob(String),
    /// The T3 Code thread of its ticket's earlier job.
    Thread(&'a str),
    /// The machine's check lock, in the check gate's words (DEV-1076).
    CheckLock(String),
    /// The merge of this ticket, which starts and takes the check lock before it.
    CheckLockAfter(String),
    /// The merge of this ticket, which holds the repository's merge slot (DEV-2205).
    MergeSlot(String),
    /// The merge of this ticket, which starts and takes the merge slot before it.
    MergeSlotAfter(String),
    /// A free slot, in the full limit's words, and why its agent host doesn't
    /// take it. `skipped`: its usage fallback entries, when its provider is full.
    Slot {
        full: String,
        host_refusal: Option<String>,
        skipped: Vec<String>,
    },
    /// Nothing: its agent host takes it.
    StartsOnHost(String),
    /// The machine slot lock, which another start held at this time (DEV-1207).
    SlotLock(String),
    /// Nothing: it starts on this machine.
    Starts,
}

impl std::fmt::Display for WaitReason<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const ONE_MERGE: &str = "a repository's merges land one at a time";
        let refusal = |why: &Option<String>| why.as_ref().map(|why| format!("; {why}")).unwrap_or_default();
        let fallbacks = |skipped: &[String]| if skipped.is_empty() { String::new() } else { format!("; usage_fallback skipped {}", skipped.join(", ")) };
        match self {
            Self::Taken => write!(f, "starting"),
            Self::UsageHold { pause, scope, skipped } => write!(f, "{}{}", pause.waits_for_scope(scope), fallbacks(skipped)),
            Self::Worker { failed: Some(err) } => write!(f, "waiting for a queue worker, which stopped: {err}"),
            Self::Worker { failed: None } => write!(f, "waiting for a queue worker; start one with `lotar agent queue resume`"),
            Self::LaunchGate { hold, host_refusal } => write!(f, "{}{}", waiting_text(hold), refusal(host_refusal)),
            Self::UsageReset { at, skipped } => write!(f, "waiting for a provider's usage limit to reset at {at}{}", fallbacks(skipped)),
            Self::Pause(pause) => write!(f, "{}", pause.waits_for()),
            Self::Retry(failed) => write!(f, "waiting to try again at {} after a failed start: {}", failed.retry_at, failed.error),
            Self::RunningJob(job) => write!(f, "waiting for its ticket's running job {job}"),
            Self::Thread(thread) => write!(f, "waiting for the T3 Code thread {thread} of its ticket's earlier job"),
            Self::CheckLock(held) => write!(f, "{held}"),
            Self::CheckLockAfter(first) => write!(f, "waiting for the machine's check lock: the merge of {first} starts before it"),
            Self::MergeSlot(ticket) => write!(f, "waiting for the merge of {ticket} to end: {ONE_MERGE}"),
            Self::MergeSlotAfter(first) => write!(f, "waiting for the merge of {first}, which starts before it: {ONE_MERGE}"),
            Self::Slot { full, host_refusal, skipped } => write!(f, "{full}{}{}", refusal(host_refusal), fallbacks(skipped)),
            Self::StartsOnHost(host) => write!(f, "starting on {host} with the worker's next round"),
            Self::SlotLock(at) => write!(f, "waiting for the machine slot lock: another start held it over 5 s at {at}"),
            Self::Starts => write!(f, "starting with the worker's next round"),
        }
    }
}

/// One listing of the queue: what its reasons read, and what the entries that
/// start leave to those after them. It only reads: it claims no probe, wakes no
/// agent host and joins no check lock's line, as a [`Round`] does.
struct Listing<'a> {
    tasks_dir: &'a Path,
    state: WorkerState,
    taken: &'a [AgentQueueEntry],
    pauses: &'a [QueuePause],
    holds: &'a [Hold],
    /// Ask the agent hosts; the status poll doesn't (DEV-1002).
    check_hosts: bool,
    /// The folder's running jobs by ticket.
    running: HashMap<String, String>,
    provider_slots: ProviderSlots,
    slots: Option<JobSlots>,
    /// What a merge waits for at the machine's check lock (DEV-1076), read
    /// once a merge asks.
    check_lock: Option<Option<String>>,
    /// The first merge that starts and takes the check lock.
    check_lock_first: Option<String>,
    /// The merge that holds the repository's merge slot, read once a merge
    /// asks (DEV-2205).
    merge_slot: Option<Option<String>>,
    /// The first merge that starts and takes the merge slot.
    merge_slot_first: Option<String>,
    worker_failed: Option<String>,
    slot_lock_wait: Option<String>,
}

impl<'a> Listing<'a> {
    /// What the entry waits for, and until when a pause or a usage limit's
    /// reset holds it, whatever it waits for first: the web UI shows it
    /// paused (DEV-1362).
    fn entry_wait(&mut self, entry: &'a AgentQueueEntry) -> (WaitReason<'a>, Option<String>) {
        // A taken entry's job starts: it holds a slot. Its provider slot is in
        // the ledger already.
        if self.taken.iter().any(|item| same_entry(item, entry)) {
            if let Some(slots) = self.slots.as_mut() {
                slots.take(entry, false);
            }
            return (WaitReason::Taken, None);
        }
        self.provider_slots.set_rank(entry.rank());
        if let Some(slots) = self.slots.as_mut() {
            slots.set_rank(entry.rank());
            slots.set_kept(self.provider_slots.kept_places());
        }
        let route = entry_route(self.tasks_dir, entry, self.pauses, Some(&self.provider_slots));
        let held_until = self
            .pauses
            .iter()
            .find(|pause| pause.holds(&route.scope))
            .map(|pause| pause.next_try_at.clone())
            .or_else(|| entry.waiting_until().filter(|_| route.fallback.is_none()).map(str::to_string));
        (self.wait_reason(entry, route), held_until)
    }

    /// The first thing the entry waits for: a usage hold, a worker, memory,
    /// disk space, a usage limit's reset, a pause, its next try, the ticket's
    /// running job or thread, the check lock (DEV-1076) and the repository's
    /// merge slot (DEV-2205) for a merge, a free slot (DEV-771). One that
    /// starts takes its places from the entries after it.
    fn wait_reason(&mut self, entry: &'a AgentQueueEntry, route: QueueRoute) -> WaitReason<'a> {
        let tasks_dir = self.tasks_dir;
        let QueueRoute { scope, fallback, skipped, .. } = route;
        let light = entry.light(tasks_dir);
        let pause = self.pauses.iter().find(|pause| pause.holds(&scope));
        let reset = entry.waiting_until();
        if let Some(pause) = self.pauses.iter().find(|pause| pause.reason == PauseReason::Usage && pause.holds(&scope)) {
            return WaitReason::UsageHold { pause, scope, skipped };
        }
        if self.state != WorkerState::Active {
            return WaitReason::Worker { failed: self.worker_failed.clone() };
        }
        if let Some(reason) = self.launch_gate_wait(entry, light, (reset.is_none() || fallback.is_some()) && pause.is_none()) {
            return reason;
        }
        if let Some(at) = reset.filter(|_| fallback.is_none()) {
            return WaitReason::UsageReset { at, skipped };
        }
        if let Some(pause) = pause {
            return WaitReason::Pause(pause);
        }
        if let Some(reason) = self.ticket_wait(entry) {
            return reason;
        }
        // A merge an agent host takes takes the host's lock, unless
        // lotar's own merge runs checks here first (DEV-1137).
        let merge = entry.takes_check_lock(tasks_dir);
        let lock_anywhere = merge && entry.waits_for_lock_anywhere(tasks_dir);
        if merge
            && (lock_anywhere || self.mac_free(entry, light, &scope.provider))
            && let Some(reason) = self.check_lock_wait(entry)
        {
            return reason;
        }
        let takes_slot = entry.starts_as_merge_job(tasks_dir);
        if takes_slot && let Some(reason) = self.merge_slot_wait() {
            return reason;
        }
        let host = match self.place(entry, light, merge, &scope.provider, skipped) {
            Ok(host) => host,
            Err(reason) => return reason,
        };
        if host.is_none() {
            self.provider_slots.take(&scope.provider);
        }
        self.merge_starts(entry, merge && (host.is_none() || lock_anywhere), takes_slot);
        match (host, &self.slot_lock_wait) {
            (Some(host), _) => WaitReason::StartsOnHost(host),
            (None, Some(at)) => WaitReason::SlotLock(at.clone()),
            (None, None) => WaitReason::Starts,
        }
    }

    /// The launch gate that holds the entry, or the agent host that takes it
    /// meanwhile. A CPU-only hold lets a `light` profile's entry start
    /// (DEV-1266), the disk gate's a merge (DEV-837). Memory or CPU send the
    /// entry to its profile's agent host (DEV-978): say why that doesn't take
    /// it either. Short of disk it waits: its worktree is set up here first.
    /// `host_may_take`: no pause or usage limit's reset holds it. The host
    /// isn't asked either while its ticket, the merge slot or this machine's
    /// check lock keeps it queued (DEV-2506).
    fn launch_gate_wait(&mut self, entry: &'a AgentQueueEntry, light: bool, host_may_take: bool) -> Option<WaitReason<'a>> {
        let merge = self.holds.iter().any(|hold| hold.passes_merge) && entry.starts_as_merge_job(self.tasks_dir);
        let on_entry: Vec<&'a Hold> = self.holds.iter().filter(|hold| hold.holds(JobKind { light, merge })).collect();
        let hold = *on_entry.first()?;
        let held = WaitReason::LaunchGate { hold, host_refusal: None };
        if !host_may_take || !on_entry.iter().all(|hold| hold.host_takes) || self.ticket_wait(entry).is_some() {
            return Some(held);
        }
        let takes_slot = entry.starts_as_merge_job(self.tasks_dir);
        let takes_lock = entry.takes_check_lock(self.tasks_dir) && entry.waits_for_lock_anywhere(self.tasks_dir);
        if (takes_slot && self.merge_slot_wait().is_some()) || (takes_lock && self.check_lock_wait(entry).is_some()) {
            return Some(held);
        }
        Some(match self.host_place(entry) {
            Some(Ok(host)) => {
                self.merge_starts(entry, takes_lock, takes_slot);
                WaitReason::StartsOnHost(host)
            }
            refused => WaitReason::LaunchGate { hold, host_refusal: refused.and_then(Result::err) },
        })
    }

    /// What keeps the entry queued wherever it would run: its next try, its
    /// ticket's running job or thread. As the worker: such an entry takes no
    /// slot, so it names no slot or host reason (DEV-786, DEV-977), and the
    /// provider's slot is taken only by an entry that starts (DEV-987).
    fn ticket_wait(&self, entry: &'a AgentQueueEntry) -> Option<WaitReason<'a>> {
        if let Some(failed) = entry.retry_waits() {
            return Some(WaitReason::Retry(failed));
        }
        if let Some(job) = self.running.get(&entry.ticket_id) {
            return Some(WaitReason::RunningJob(job.clone()));
        }
        entry.thread_waits().map(WaitReason::Thread)
    }

    /// The entry starts: the merges after it wait for the check lock and the
    /// merge slot it takes.
    fn merge_starts(&mut self, entry: &AgentQueueEntry, takes_lock: bool, takes_slot: bool) {
        if takes_lock {
            self.check_lock_first = Some(entry.ticket_id.clone());
        }
        if takes_slot {
            self.merge_slot_first = Some(entry.ticket_id.clone());
        }
    }

    /// The agent host with room for the entry, or why its host doesn't take
    /// it, without waking the host; `None` without one, or when hosts aren't asked.
    fn host_place(&mut self, entry: &AgentQueueEntry) -> Option<Result<String, String>> {
        self.slots.as_mut().filter(|_| self.check_hosts)?.place(self.tasks_dir, entry, false).map(|placed| placed.map_err(|why| why.to_string()))
    }

    /// Whether this machine has a free slot for the entry.
    fn mac_free(&self, entry: &AgentQueueEntry, light: bool, provider: &str) -> bool {
        self.provider_slots.wait_reason(provider).is_none()
            && self.slots.as_ref().is_none_or(|slots| slots.wait_reason(entry_project(entry).as_deref(), light).is_none())
    }

    /// What holds the check lock, read once.
    fn check_lock_held(&mut self, entry: &AgentQueueEntry) -> Option<&String> {
        self.check_lock.get_or_insert_with(|| AgentJobService::merge_waits_for_check_lock(self.tasks_dir, &entry.ticket_id, true, false)).as_ref()
    }

    /// The check lock's wait of a merge; one that starts before it takes the lock first.
    fn check_lock_wait(&mut self, entry: &AgentQueueEntry) -> Option<WaitReason<'a>> {
        if let Some(first) = &self.check_lock_first {
            return Some(WaitReason::CheckLockAfter(first.clone()));
        }
        self.check_lock_held(entry).cloned().map(WaitReason::CheckLock)
    }

    /// The wait of a merge for its repository's merge slot.
    fn merge_slot_wait(&mut self) -> Option<WaitReason<'a>> {
        let holder = self.merge_slot.get_or_insert_with(|| crate::services::agent_job_service::recorded_merge(self.tasks_dir));
        holder.clone().map(WaitReason::MergeSlot).or_else(|| self.merge_slot_first.clone().map(WaitReason::MergeSlotAfter))
    }

    /// The entry's place: the agent host that takes it, or `None` for a slot
    /// on this machine; the slot it waits for while neither has room. A
    /// provider full here leaves the profile's agent host (DEV-1101).
    fn place(&mut self, entry: &AgentQueueEntry, light: bool, merge: bool, provider: &str, skipped: Vec<String>) -> Result<Option<String>, WaitReason<'a>> {
        let project = entry_project(entry);
        let provider_wait = self.provider_slots.wait_reason(provider);
        let provider_full = provider_wait.is_some();
        let full = provider_wait.or_else(|| {
            let slots = self.slots.as_mut()?;
            (!slots.take(entry, light)).then(|| slots.wait_reason(project.as_deref(), light).unwrap_or_default())
        });
        let Some(full) = full else { return Ok(None) };
        let host_refusal = match self.host_place(entry) {
            Some(Ok(host)) => return Ok(Some(host)),
            refused => refused.and_then(Result::err),
        };
        // The entries behind it wait for the place it keeps, as
        // `Round::claim_place` decides (DEV-2152).
        let within_limits = self.slots.as_ref().is_none_or(|slots| slots.limit_wait(project.as_deref()).is_none());
        if entry.rank() > QueueRank::Normal && within_limits && !(merge && (self.check_lock_first.is_some() || self.check_lock_held(entry).is_some())) {
            let allowance_full = self.slots.as_ref().is_some_and(|slots| slots.supervised_wait(light).is_some());
            self.provider_slots.claim_next(self.tasks_dir, &entry.ticket_id, provider_full.then_some(provider), allowance_full);
        }
        Err(WaitReason::Slot { full, host_refusal, skipped: if provider_full { skipped } else { Vec::new() } })
    }
}

/// Stop keeping the places in the check lock's line for the folders' merges (DEV-1791).
fn let_places_go(held: &[(PathBuf, std::fs::File)]) {
    for (folder, _) in held {
        crate::services::check_gate::gate().keep_place(folder, None, still_pending);
    }
}

/// Whether an entry of the ticket waits in the folder's queue, not taken by a worker.
fn still_pending(tasks_dir: &Path, ticket_id: &str) -> bool {
    read_queue_unlocked(tasks_dir).ok().flatten().is_some_and(|state| state.pending.iter().any(|entry| entry.ticket_id == ticket_id))
}

/// Give up the worker locks after an upgrade and, with entries queued, start
/// a worker from the upgraded binary to run them while this one finishes
/// its jobs (DEV-806). Entries whose jobs still start stay taken by this
/// process; the next worker leaves them alone while it runs (DEV-964).
fn hand_off_queue(first: &Path, held: Vec<(PathBuf, std::fs::File)>) {
    let mut pending = false;
    for (folder, lock) in held {
        let _ = lock.unlock();
        pending |= pending_count(&folder).unwrap_or(0) > 0;
    }
    if pending {
        worker_priority::await_restarting_server(first);
        let _ = AgentQueueService::ensure_worker(first);
    }
}

/// The worker lock of `tasks_dir`, taken; `None` while another worker holds it.
fn try_worker_lock(tasks_dir: &Path) -> LoTaRResult<Option<std::fs::File>> {
    let Some(lock_path) = worker_lock_path(tasks_dir) else {
        return Ok(None);
    };
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent).map_err(LoTaRError::IoError)?;
    }
    loop {
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&lock_path).map_err(LoTaRError::IoError)?;
        if file.try_lock_exclusive().is_err() {
            return Ok(None);
        }
        // A sweep removed the file after it was opened: lock the new one (DEV-1342).
        if crate::storage::safety::is_current_lock_file(&file, &lock_path) {
            return Ok(Some(file));
        }
    }
}

fn held_folders(held: &[(PathBuf, std::fs::File)]) -> Vec<PathBuf> {
    held.iter().map(|(folder, _)| folder.clone()).collect()
}

/// Add to `waiting` the folders an instance serves with `own` now that this
/// worker neither holds nor waits for (DEV-1163).
fn join_new_folders(own: &Path, held: &[(PathBuf, std::fs::File)], waiting: &mut Vec<PathBuf>) {
    let known: HashSet<PathBuf> = held.iter().map(|(folder, _)| folder).chain(waiting.iter()).map(|folder| canonical_tasks_dir(folder)).collect();
    for folder in crate::services::instance::worker_folders(own) {
        if !known.contains(&canonical_tasks_dir(&folder)) {
            waiting.push(folder);
        }
    }
}

/// Take the locks of the `waiting` folders no other worker holds now.
fn take_free_locks(held: &mut Vec<(PathBuf, std::fs::File)>, waiting: &mut Vec<PathBuf>) {
    waiting.retain(|folder| match try_worker_lock(folder) {
        Ok(Some(lock)) => {
            worker_priority::record_worker(&lock);
            held.push((folder.clone(), lock));
            false
        }
        _ => true,
    });
}

/// True when workers are enabled and no worker holds this tasks directory's lock.
/// A served folder's worker is its instance's (DEV-1145).
fn worker_slot_free(tasks_dir: &Path) -> LoTaRResult<bool> {
    if crate::services::agent_env::is_set(crate::services::agent_env::QUEUE_DISABLE_WORKER) {
        return Ok(false);
    }
    let Some(lock) = try_worker_lock(&crate::services::instance::worker_folder(tasks_dir))? else {
        return Ok(false);
    };
    let _ = lock.unlock();
    Ok(true)
}

/// Start a job from a taken entry. True when one started: it settles the
/// entry once its runner launches (DEV-964).
fn start_entry(tasks_dir: &Path, entry: AgentQueueEntry) -> LoTaRResult<bool> {
    // Before the other checks, which drop the entry without a word to the
    // update that took the ticket from its agent (DEV-1692).
    if entry.for_assignee
        && entry_ticket_gone(tasks_dir, &entry).is_none()
        && let Some(text) = unwanted_text(tasks_dir, &entry)
    {
        eprintln!("[lotar][warn] {}: {text}", entry.ticket_id);
        let _ = record_worker_drop(tasks_dir, &entry, entry.job_id.clone(), &text);
        let _ = comment_entry_ticket(tasks_dir, &entry, &text);
        return Ok(false);
    }
    if let Some(reason) = stale_entry_reason(tasks_dir, &entry) {
        drop_stale_entry(tasks_dir, &entry, &reason);
        return Ok(false);
    }
    let last_try = entry.attempts >= MAX_ATTEMPTS;
    let mut req = entry.request();
    if let Some(fallback) = &entry.fallback {
        AgentJobService::apply_fallback_request(&mut req, fallback);
    }
    if entry.job_id.is_none() && crate::services::automation_service::queued_stage_refusal(tasks_dir, &req).is_some() {
        return Ok(false);
    }
    // A prerequisite can reopen while the job waits, and a check that failed
    // at assignment is tried again here (DEV-524). An open one parks the job
    // until it is done (DEV-530).
    if entry.job_id.is_none()
        && req.agent.is_some()
        && !crate::services::automation_service::prerequisites_allow_start(tasks_dir, &entry, last_try)
            .map_err(|error| LoTaRError::ValidationError(error.to_string()))?
    {
        return Ok(false);
    }
    let _ = AgentJobService::start_queued_job(req, tasks_dir, entry)?;
    Ok(true)
}

/// Why `entry` must not start: its ticket is gone, done or an Epic (DEV-843).
fn stale_entry_reason(tasks_dir: &Path, entry: &AgentQueueEntry) -> Option<String> {
    entry_ticket_gone(tasks_dir, entry).or_else(|| entry_ticket_done(tasks_dir, entry)).or_else(|| entry_ticket_epic(tasks_dir, entry))
}

/// The queue entry a job waiting in a process's memory is checked by
/// before it starts (DEV-1438): the queue file's entry it came from, else
/// one for `req` that knows its ticket as it is now.
pub(crate) fn held_job_entry(tasks_dir: &Path, req: &AgentJobCreateRequest, queued: Option<&AgentQueueEntry>) -> AgentQueueEntry {
    queued.cloned().unwrap_or_else(|| {
        let entry = mark_for_assignee(tasks_dir, AgentQueueEntry::retry_of(req, None, None));
        AgentQueueEntry {
            ticket_created: ticket_created(tasks_dir, &entry.ticket_id),
            queued_on_done: ticket_done(tasks_dir, &entry.ticket_id).map(|done| done.since),
            ..entry
        }
    })
}

/// Why a job waiting in a process's memory must not start, with the
/// queue file's checks of [`start_entry`] (DEV-1438): its ticket is gone,
/// done or an Epic, carries a blocking review for a merge, or went to
/// another agent profile than `assignee_at_queue` (DEV-566). The ticket gets
/// the same comment as for a queue-file entry. `None` starts the job.
pub(crate) fn held_job_refusal(tasks_dir: &Path, entry: &AgentQueueEntry, req: &AgentJobCreateRequest, assignee_at_queue: Option<&str>) -> Option<String> {
    if let Some(reason) = stale_entry_reason(tasks_dir, entry) {
        drop_stale_entry(tasks_dir, entry, &reason);
        return Some(format!("The queued job left the queue without starting: {reason}."));
    }
    // As in the queue file, an entry with its job's ID skips the stage check.
    if entry.job_id.is_some() {
        return None;
    }
    let task =
        crate::services::task_service::TaskService::get_without_progress(&crate::storage::manager::Storage::new(tasks_dir), &entry.ticket_id, None).ok()?;
    // A job someone started for another profile than the ticket's starts as
    // asked, unless the ticket moved since or a review blocks its merge.
    if task.assignee.as_deref() == assignee_at_queue
        && crate::services::agent_job_service::review_blocks_merge(tasks_dir, &task, req.agent.as_deref()).is_none()
    {
        return None;
    }
    crate::services::automation_service::queued_stage_refusal(tasks_dir, req)
}

/// `entry` with [`AgentQueueEntry::for_assignee`] as its ticket is now.
fn mark_for_assignee(tasks_dir: &Path, entry: AgentQueueEntry) -> AgentQueueEntry {
    let assigned = || {
        let storage = crate::storage::manager::Storage::new(tasks_dir);
        let task = crate::services::task_service::TaskService::get(&storage, &entry.ticket_id, None).ok()?;
        Some(is_agents(task.assignee.as_deref()?, &entry.agent))
    };
    // A job that only runs its end rules still assigns the next agent.
    let busy = || {
        AgentJobService::has_active_job(&entry.ticket_id)
            || crate::services::agent_active_jobs::for_ticket(tasks_dir, &entry.ticket_id)
                .is_some_and(|job| !crate::services::agent_active_jobs::is_ending(tasks_dir, &job.job_id))
    };
    let for_assignee = !entry.agent.is_empty() && assigned() == Some(true) && !busy();
    AgentQueueEntry { for_assignee, ..entry }
}

/// Whether `assignee` names the agent profile `agent`.
fn is_agents(assignee: &str, agent: &str) -> bool {
    crate::types::eq_letters(assignee.trim().trim_start_matches('@'), agent.trim().trim_start_matches('@'))
}

/// Why the job of `entry`, queued for its ticket's assignee, isn't wanted
/// any more (DEV-1648): the ticket is done or no longer its agent's.
pub(crate) fn unwanted_text(tasks_dir: &Path, entry: &AgentQueueEntry) -> Option<String> {
    let left = |reason: &str| Some(format!("The queued {} job left the queue without starting: {reason}.", entry_label(entry)));
    if let Some(reason) = entry_ticket_done(tasks_dir, entry) {
        return left(&reason);
    }
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let task = crate::services::task_service::TaskService::get_without_progress(&storage, &entry.ticket_id, None).ok()?;
    match task.assignee.as_deref().map(str::trim).filter(|assignee| !assignee.is_empty()) {
        None => left(&format!("{} was unassigned while it waited", task.id)),
        Some(assignee) if is_agents(assignee, &entry.agent) => None,
        Some(assignee) => other_agent_text(tasks_dir, entry).or_else(|| left(&format!("{} was assigned to {assignee} while it waited", task.id))),
    }
}

/// [`unwanted_text`] when the ticket is another agent profile's now, worded
/// as the start check of `queued_stage_refusal`.
fn other_agent_text(tasks_dir: &Path, entry: &AgentQueueEntry) -> Option<String> {
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let task = crate::services::task_service::TaskService::get_without_progress(&storage, &entry.ticket_id, None).ok()?;
    let config = crate::config::resolution::config_for_project(tasks_dir, task.id.rsplit_once('-').map(|(project, _)| project)).ok()?;
    let now = task.assignee.as_deref()?.strip_prefix('@').filter(|name| config.is_agent(name) && !is_agents(name, &entry.agent))?;
    Some(format!("The queued {} job didn't start: {} is assigned to @{now} now.", entry_label(entry), task.id))
}

/// Take `entry` out of the queue file; `false` when a worker took it or it
/// left meanwhile.
fn take_waiting(tasks_dir: &Path, entry: &AgentQueueEntry) -> bool {
    let mut taken = false;
    let _ = with_locked_queue(tasks_dir, |state| {
        if let Some(index) = state.pending.iter().position(|item| same_entry(item, entry) && item.queued_at == entry.queued_at) {
            state.pending.remove(index);
            taken = true;
        }
    });
    taken
}

/// A job the queue dropped at its own look, and the ticket change it went
/// for, for the update that made the change to report (DEV-1648).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ChangeDrop {
    ticket_id: String,
    change: Option<String>,
    job: crate::api_types::DroppedJob,
}

/// The latest [`ChangeDrop`]s of the jobs that waited in this process, by
/// tasks folder; a worker's are in the queue file. Locked while jobs are
/// dropped, so an update finds a job either waiting or here.
static CHANGE_DROPS: Mutex<BTreeMap<PathBuf, Vec<ChangeDrop>>> = Mutex::new(BTreeMap::new());
const CHANGE_DROPS_KEPT: usize = 32;

fn keep_drop(drops: &mut Vec<ChangeDrop>, drop: ChangeDrop) {
    if drops.len() >= CHANGE_DROPS_KEPT {
        drops.remove(0);
    }
    drops.push(drop);
}

fn has_drop(drops: &[ChangeDrop], ticket_id: &str) -> bool {
    drops.iter().any(|drop| crate::storage::identity::aliases_match(&drop.ticket_id, ticket_id))
}

/// The job already dropped for the ticket's change made at `change`.
fn take_drop(drops: &mut Vec<ChangeDrop>, ticket_id: &str, change: Option<&str>) -> Option<crate::api_types::DroppedJob> {
    let index = drops
        .iter()
        .position(|drop| crate::storage::identity::aliases_match(&drop.ticket_id, ticket_id) && drop.change.is_some() && drop.change.as_deref() == change)?;
    Some(drops.remove(index).job)
}

/// Keep in the queue file that a worker drops `entry` for its ticket's latest
/// change, for the process that made the change (DEV-1692).
fn record_worker_drop(tasks_dir: &Path, entry: &AgentQueueEntry, job_id: Option<String>, text: &str) -> LoTaRResult<()> {
    let change = latest_change(tasks_dir, &entry.ticket_id);
    let drop = ChangeDrop { ticket_id: entry.ticket_id.clone(), change, job: crate::api_types::DroppedJob { job_id, message: text.to_string() } };
    with_locked_queue(tasks_dir, |state| keep_drop(&mut state.dropped, drop.clone()))
}

/// The job a worker dropped for the ticket's latest change, once.
fn take_worker_drop(tasks_dir: &Path, ticket_id: &str) -> Option<crate::api_types::DroppedJob> {
    let change = latest_change(tasks_dir, ticket_id);
    let mut job = None;
    with_locked_queue(tasks_dir, |state| job = take_drop(&mut state.dropped, ticket_id, change.as_deref())).ok()?;
    job
}

/// Whether a live worker of another process took the ticket's entry, not
/// wanted any more, and has neither started nor queued its job yet.
fn entry_in_start_check(tasks_dir: &Path, state: &AgentQueueState, ticket_id: &str) -> bool {
    let on_ticket = |id: &str| crate::storage::identity::aliases_match(id, ticket_id);
    state.taken.iter().any(|entry| {
        entry.for_assignee
            && on_ticket(&entry.ticket_id)
            && entry.taken_by != Some(std::process::id())
            && !stranded(entry)
            && unwanted_text(tasks_dir, entry).is_some()
    }) && crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, ticket_id).is_none()
        && !crate::services::agent_active_jobs::queued_elsewhere(tasks_dir).iter().any(|job| on_ticket(&job.ticket_id))
}

/// When the ticket's latest recorded change was made, which tells it from others.
fn latest_change(tasks_dir: &Path, ticket_id: &str) -> Option<String> {
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let task = crate::services::task_service::TaskService::get(&storage, ticket_id, None).ok()?;
    task.history.last().map(|change| change.at.clone())
}

/// Drop a job waiting in this process because of its ticket's latest change,
/// and say so on the ticket.
pub(crate) fn drop_for_change(tasks_dir: &Path, entry: &AgentQueueEntry, job_id: &str, text: &str) {
    {
        let mut drops = CHANGE_DROPS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // A job from the queue file: other processes look for it there, so it
        // is recorded before its entry leaves (DEV-1692).
        let from_file = entry.taken_by.is_some() && record_worker_drop(tasks_dir, entry, Some(job_id.to_string()), text).is_ok();
        let change = latest_change(tasks_dir, &entry.ticket_id);
        if !AgentJobService::drop_waiting_job(job_id, text) {
            if from_file {
                let _ = with_locked_queue(tasks_dir, |state| state.dropped.retain(|drop| drop.job.job_id.as_deref() != Some(job_id)));
            }
            return;
        }
        if !from_file {
            let job = crate::api_types::DroppedJob { job_id: Some(job_id.to_string()), message: text.to_string() };
            keep_drop(drops.entry(canonical_tasks_dir(tasks_dir)).or_default(), ChangeDrop { ticket_id: entry.ticket_id.clone(), change, job });
        }
    }
    let _ = comment_entry_ticket(tasks_dir, entry, text);
}

/// When the ticket `ticket_id` (or the one it moved to) was created; `None`
/// when it can't be read. A deleted ticket is not found.
fn ticket_created(tasks_dir: &Path, ticket_id: &str) -> Option<String> {
    read_ticket_created(tasks_dir, ticket_id).ok()
}

fn read_ticket_created(tasks_dir: &Path, ticket_id: &str) -> LoTaRResult<String> {
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    crate::services::task_service::TaskService::get_without_progress(&storage, ticket_id, None).map(|task| task.created)
}

/// `entry` with its ticket's created time, read now when it has none.
fn with_ticket_created(tasks_dir: &Path, entry: &AgentQueueEntry) -> AgentQueueEntry {
    let ticket_created = entry.ticket_created.clone().or_else(|| ticket_created(tasks_dir, &entry.ticket_id));
    AgentQueueEntry { ticket_created, ..entry.clone() }
}

/// Whether `entry` belongs to another ticket than the one created at
/// `created`. An entry or ticket without a known time counts as the same.
fn is_other_ticket(entry: &AgentQueueEntry, created: Option<&str>) -> bool {
    matches!((entry.ticket_created.as_deref(), created), (Some(queued), Some(now)) if queued != now)
}

/// Why `entry` must not start: its ticket was deleted, or deleted and
/// created again under the same ID (DEV-843). `None` for an entry queued
/// before entries knew their ticket, or when the ticket can't be read for
/// another reason: the start then fails and is retried as before.
fn entry_ticket_gone(tasks_dir: &Path, entry: &AgentQueueEntry) -> Option<String> {
    entry.ticket_created.as_ref()?;
    match read_ticket_created(tasks_dir, &entry.ticket_id) {
        Err(LoTaRError::TaskNotFound(_)) => Some(format!("{} no longer exists", entry.ticket_id)),
        Ok(created) if is_other_ticket(entry, Some(&created)) => {
            Some(format!("it was queued for an earlier {} that was deleted; this ticket reuses its ID", entry.ticket_id))
        }
        _ => None,
    }
}

/// A ticket in a done status, and since when.
struct TicketDone {
    status: String,
    /// When its status last changed, else when it was created: one
    /// completion, which a reopening and closing again replaces.
    since: String,
}

/// The ticket's status when it is a done status of its project (Done,
/// WontDo), else `None`, also when the ticket can't be read. A moved ticket
/// counts with the project and tasks root it moved to.
fn ticket_done(tasks_dir: &Path, ticket_id: &str) -> Option<TicketDone> {
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let task = crate::services::task_service::TaskService::get_without_progress(&storage, ticket_id, None).ok()?;
    let root = storage.resolve_task_location(&task.id).map_or_else(|_| tasks_dir.to_path_buf(), |location| location.root);
    let prefix = task.id.rsplit_once('-').map(|(prefix, _)| prefix);
    let config = crate::config::resolution::config_for_project(&root, prefix).ok()?;
    let status = task.status.to_string();
    if !crate::services::completion::effective_done_statuses(&config).contains(&crate::types::status_key(&status)) {
        return None;
    }
    let since = task
        .history
        .iter()
        .rev()
        .find(|entry| entry.changes.iter().any(|change| change.field == "status"))
        .map_or_else(|| task.created.clone(), |entry| entry.at.clone());
    Some(TicketDone { status, since })
}

/// Why `entry` must not start: its ticket went to a done status after it was
/// queued, as DEV-940 did while its @fix job waited for credits (DEV-961).
/// A job queued on purpose on the completion the ticket still has, a merge,
/// and a paused job's retry that only makes its commit in the worktree
/// still there still start. A retry whose worktree is gone would run the
/// agent again, so it stops like any job.
fn entry_ticket_done(tasks_dir: &Path, entry: &AgentQueueEntry) -> Option<String> {
    let commit_only = entry.commit_retry.as_ref().is_some_and(|retry| Path::new(&retry.worktree_path).is_dir());
    if commit_only || entry.starts_as_merge_job(tasks_dir) {
        return None;
    }
    let done = ticket_done(tasks_dir, &entry.ticket_id)?;
    if entry.queued_on_done.as_deref() == Some(done.since.as_str()) {
        return None;
    }
    Some(format!("{} went {} while it waited", entry.ticket_id, done.status))
}

/// Why an entry's ticket gets no job: it is an Epic (DEV-1060). A
/// commit-only retry still commits the work its job left.
fn entry_ticket_epic(tasks_dir: &Path, entry: &AgentQueueEntry) -> Option<String> {
    if entry.commit_retry.is_some() {
        return None;
    }
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let task = crate::services::task_service::TaskService::get_without_progress(&storage, &entry.ticket_id, None).ok()?;
    crate::services::agent_job_service::epic_refuses_job(&task).map(|reason| reason.trim_end_matches('.').to_string())
}

/// Drop an entry whose ticket is gone, done or an Epic, without starting a job or spending
/// retries, and say so (DEV-843).
fn drop_stale_entry(tasks_dir: &Path, entry: &AgentQueueEntry, reason: &str) {
    let text = format!("The queued {} job left the queue without starting: {reason}.", entry_label(entry));
    eprintln!("[lotar][warn] {}: {text}", entry.ticket_id);
    let _ = comment_entry_ticket(tasks_dir, entry, &text);
}

/// The queue entry for `req`, checked and with the canonical ticket id, so
/// dequeued starts and duplicate checks share one identity with the job
/// registry.
fn queue_entry(req: &AgentJobCreateRequest) -> LoTaRResult<AgentQueueEntry> {
    let runner = req.runner.as_deref().map(str::trim).filter(|runner| !runner.is_empty()).map(str::to_string);
    let agent = match req.agent.clone() {
        Some(agent) => agent,
        None if runner.is_some() => String::new(),
        None => {
            return Err(LoTaRError::ValidationError("Agent profile or runner required".to_string()));
        }
    };
    let ticket_id = req.ticket_id.trim().to_string();
    if ticket_id.is_empty() {
        return Err(LoTaRError::ValidationError("Ticket id is required".to_string()));
    }
    let ticket_id =
        crate::storage::TaskId::parse(&ticket_id).map_err(|err| LoTaRError::ValidationError(format!("Invalid ticket id '{ticket_id}': {err}")))?.canonical();
    let prompt = req.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err(LoTaRError::ValidationError("Prompt cannot be empty".to_string()));
    }
    Ok(AgentQueueEntry { ticket_id, agent, runner, prompt, ..AgentQueueEntry::retry_of(req, None, None) })
}

/// Comment on the ticket why its entry waits when an earlier job's T3 Code
/// thread holds it, once per entry and thread: the queue tries the entry
/// again every few hundred milliseconds (DEV-600). Each try notes until when
/// T3 Code's answer counts, for the listing (DEV-2507).
fn say_why_entry_waits(tasks_dir: &Path, entry: &mut AgentQueueEntry) {
    let Some(hold) = crate::services::agent_job_service::recent_thread_hold(&entry.ticket_id) else {
        return;
    };
    entry.held_by_until = Some(hold.until.to_rfc3339());
    if entry.held_by.as_deref() == Some(hold.thread.as_str()) {
        return;
    }
    let who = entry_label(entry);
    let thread = hold.link.as_deref().unwrap_or(&hold.thread);
    let text = if hold.waiting {
        format!(
            "The queued {who} job waits: the T3 Code thread {thread} of the job {} waits for an answer. Answer it in T3 Code; the job starts once the thread's turn ends.",
            hold.job
        )
    } else {
        format!("The queued {who} job waits: T3 Code still runs the thread {thread} of the job {}. The job starts once the thread ends.", hold.job)
    };
    if comment_entry_ticket(tasks_dir, entry, &text) {
        entry.held_by = Some(hold.thread);
    }
}

fn entry_label(entry: &AgentQueueEntry) -> String {
    if entry.agent.is_empty() { entry.runner.clone().unwrap_or_default() } else { format!("@{}", entry.agent) }
}

fn comment_entry_ticket(tasks_dir: &Path, entry: &AgentQueueEntry, text: &str) -> bool {
    let mut storage = crate::storage::manager::Storage::new(tasks_dir);
    crate::services::task_service::TaskService::add_comment_with_context(
        &mut storage,
        &entry.ticket_id,
        text,
        crate::services::task_service::CommentContext::automation(),
    )
    .is_ok()
}

/// The ticket's priority, `None` when the ticket can't be read.
fn ticket_priority(tasks_dir: &Path, ticket_id: &str) -> Option<String> {
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    crate::services::task_service::TaskService::get(&storage, ticket_id, None).ok().map(|task| task.priority.to_string())
}

/// Put `entry` in its place (DEV-786): a pinned one right after the
/// nearest entry before it when a worker took it that is still queued (else
/// first), else after the last entry not pinned that starts before it by
/// its profile's `queue: first` (DEV-1243), priority (the project's configured order, highest first, an unknown one
/// as the default), kind and arrival, else before the first entry not
/// pinned, else at the end. An entry a worker took also goes back before
/// the pinned ones that were after it then (DEV-964).
fn place(tasks_dir: &Path, pending: &mut Vec<AgentQueueEntry>, mut entry: AgentQueueEntry) {
    entry.taken_by = None;
    entry.taken_started = None;
    // Classified once, as it is queued: the entry keeps the function across
    // restarts and retries though its profile changes (DEV-1010).
    if entry.quota_function.is_none() {
        entry.quota_function = crate::services::agent_job_service::profile_quota_function(tasks_dir, &entry.request());
    }
    entry.first = crate::services::agent_job_service::profile_starts_first(tasks_dir, &entry.request());
    let (before, after) = std::mem::take(&mut entry.taken_between);
    let latest = after.iter().filter_map(|key| pending.iter().position(|item| item.pinned && entry_key(item) == *key)).min().unwrap_or(pending.len());
    if entry.pinned {
        let index = before.iter().rev().find_map(|key| pending.iter().position(|item| entry_key(item) == *key)).map_or(0, |index| index + 1);
        pending.insert(index.min(latest), entry);
        return;
    }
    let mut priorities: HashMap<Option<String>, (Vec<String>, Option<String>)> = HashMap::new();
    let mut key = |item: &AgentQueueEntry| {
        let (order, default) = priorities.entry(entry_project(item)).or_insert_with_key(|project| {
            crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).map_or_else(
                |_| (Vec::new(), None),
                |config| {
                    (
                        config.issue_priorities.values.iter().map(ToString::to_string).collect(),
                        config.effective_default_priority().map(|priority| priority.to_string()),
                    )
                },
            )
        });
        let rank = |value: &str| order.iter().position(|known| crate::types::eq_letters(known, value));
        let priority = item.priority.as_deref().and_then(rank).or_else(|| default.as_deref().and_then(rank)).unwrap_or(0);
        (!item.first, std::cmp::Reverse(priority), item.kind_rank(), item.queued_at.clone())
    };
    let own = key(&entry);
    let index = pending
        .iter()
        .rposition(|item| !item.pinned && key(item) <= own)
        .map(|index| index + 1)
        .or_else(|| pending.iter().position(|item| !item.pinned))
        .unwrap_or(pending.len());
    pending.insert(index.min(latest), entry);
}

/// What tells queue entries apart: ticket, agent and runner.
type EntryKey = (String, String, Option<String>);

fn entry_key(entry: &AgentQueueEntry) -> EntryKey {
    (entry.ticket_id.clone(), entry.agent.clone(), entry.runner.clone())
}

fn same_entry(a: &AgentQueueEntry, b: &AgentQueueEntry) -> bool {
    a.ticket_id == b.ticket_id && a.agent == b.agent && a.runner == b.runner
}

/// The launch gates' holds, in gate order, from the one reading of the
/// memory and disk gates the overview shows beside them (DEV-681, DEV-1514).
#[cfg(feature = "machine")]
fn gate_holds(memory: &crate::services::memory_gate::GateStatus, disk: Option<&crate::services::disk_gate::DiskHold>) -> Vec<Hold> {
    use crate::services::{disk_gate::DiskHold, memory_gate::MemoryHold};
    memory.hold.iter().map(MemoryHold::launch_hold).chain(disk.map(DiskHold::launch_hold)).collect()
}

/// With the queue file empty, how many jobs each lotar process (`lotar
/// agent run --wait`, this one or another) holds in its memory, which Queued counts
/// (DEV-871): they wait there, and that process starts them (DEV-910). The
/// job list names them (DEV-1576).
fn held_in_memory(tasks_dir: &Path) -> Option<String> {
    let mut held: BTreeMap<u32, usize> = BTreeMap::new();
    for job in AgentQueueService::queued_in_memory(tasks_dir) {
        *held.entry(job.owner_pid).or_default() += 1;
    }
    let parts: Vec<String> = held
        .into_iter()
        .map(|(pid, count)| {
            let (jobs, them) = if count == 1 { ("job", "it") } else { ("jobs", "them") };
            format!("{count} {jobs} queued in the memory of lotar process {pid}, which starts {them}")
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// This process's counts with the job records of every process and the queue
/// file's tickets. The records include this process's running jobs, so the
/// larger count wins; its queued jobs left the queue file when they started,
/// so the two queued counts add up (DEV-865).
fn combined_stats(mut own: AgentQueueStats, recorded_running: usize, pending: usize) -> AgentQueueStats {
    own.running = own.running.max(recorded_running);
    own.queued += pending;
    own
}

/// Drop a taken entry, once its job launched its runner or it is given up,
/// and queue `again` in its place unless the entry was removed meanwhile.
/// False when it was. The provider slot its pass took goes with it, unless
/// its job runs here (DEV-987).
fn settle_taken(tasks_dir: &Path, entry: &AgentQueueEntry, again: Option<&AgentQueueEntry>) -> LoTaRResult<bool> {
    let mut found = false;
    with_locked_queue(tasks_dir, |state| {
        let Some(pos) = state.taken.iter().position(|item| same_entry(item, entry)) else {
            return;
        };
        found = true;
        state.taken.remove(pos);
        if let Some(again) = again
            && !state.pending.iter().any(|item| same_entry(item, again))
        {
            place(tasks_dir, &mut state.pending, again.clone());
        }
    })?;
    if AgentJobService::active_job_id(&entry.ticket_id).is_none() {
        crate::services::provider_gate::release(tasks_dir, &entry.ticket_id, None);
    }
    Ok(found)
}

/// Whether no job holds the taken entry any more: its worker is gone, or
/// this process's job ended before its runner launched (DEV-964).
fn stranded(entry: &AgentQueueEntry) -> bool {
    match entry.taken_by {
        Some(pid) if pid == std::process::id() => !AgentJobService::starts_queue_entry(&entry.ticket_id, &entry.agent, entry.runner.as_deref()),
        Some(pid) => !crate::services::agent_active_jobs::owner_alive(pid, entry.taken_started),
        None => true,
    }
}

/// This process takes `entry`: its pid and start time name the worker.
fn mark_taken(entry: &mut AgentQueueEntry) {
    entry.taken_by = Some(std::process::id());
    entry.taken_started = crate::services::agent_active_jobs::own_started();
}

/// Queue the taken entries no job holds any more again, ahead of the
/// others: those of a worker that is gone, and those of this process whose
/// job ended before its runner launched without settling them (DEV-964).
/// One a gone worker's job left a record for is dropped: the job's takeover
/// runs it (DEV-378). Entries another live worker took are its own. The
/// restored entries give up their provider slots.
fn restore_taken(tasks_dir: &Path) -> LoTaRResult<()> {
    let mut tickets = Vec::new();
    if !read_state(tasks_dir).is_some_and(|state| state.taken.iter().any(stranded)) {
        return Ok(());
    }
    let records: Vec<String> = crate::services::agent_active_jobs::orphaned(tasks_dir)
        .into_iter()
        .chain(crate::services::agent_active_jobs::list(tasks_dir))
        .map(|job| job.ticket_id)
        .collect();
    let taken_over = |entry: &AgentQueueEntry| {
        entry.taken_by.is_some_and(|pid| pid != std::process::id())
            && records.iter().any(|ticket| crate::storage::identity::aliases_match(ticket, &entry.ticket_id))
    };
    with_locked_queue(tasks_dir, |state| {
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut state.taken).into_iter().partition(stranded);
        state.taken = kept;
        tickets.extend(gone.iter().map(|entry| entry.ticket_id.clone()));
        let mut restored: Vec<_> = gone
            .into_iter()
            .filter(|entry| !taken_over(entry) && !state.pending.iter().any(|item| same_entry(item, entry)))
            .map(|entry| AgentQueueEntry { taken_by: None, taken_started: None, ..entry })
            .collect();
        restored.append(&mut state.pending);
        state.pending = restored;
    })?;
    for ticket in tickets.iter().filter(|ticket| AgentJobService::active_job_id(ticket).is_none()) {
        crate::services::provider_gate::release(tasks_dir, ticket, None);
    }
    Ok(())
}

/// Queue a failed entry again with one attempt more, or give it up after
/// its last retry and say why on its ticket (DEV-661). False when given up.
fn requeue_entry(tasks_dir: &Path, mut entry: AgentQueueEntry, err: &LoTaRError) -> LoTaRResult<bool> {
    entry.attempts = entry.attempts.saturating_add(1);
    if entry.attempts > MAX_ATTEMPTS {
        settle_taken(tasks_dir, &entry, None)?;
        let text = format!("The queued {} job did not start after {} tries and left the queue: {err}", entry_label(&entry), entry.attempts);
        let _ = comment_entry_ticket(tasks_dir, &entry, &text);
        return Ok(false);
    }
    let retry_at = jiff::Timestamp::now().saturating_add(retry_delay(entry.attempts)).unwrap_or_else(|_| jiff::Timestamp::now());
    entry.failed_start = Some(FailedStart { retry_at: retry_at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(), error: err.to_string() });
    settle_taken(tasks_dir, &entry, Some(&entry))?;
    Ok(true)
}

/// What a look at a held or full queue saw: the gates, the usage holds, the
/// queue file and the jobs, all cheap to read each poll. While it stays the same
/// and its deadline didn't pass, the next look takes nothing either.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldLook {
    /// The launch gates' holds, by kind (see [`Hold::key`]): a CPU-only
    /// one lets `light` entries start (DEV-1266).
    holds: Vec<String>,
    /// The provider gate's usage holds, which no queue file holds.
    usage_holds: String,
    /// The queue file and its usage holds' sidecar: their sizes and times.
    files: [Option<(u64, std::time::SystemTime)>; 2],
    /// This process's running and queued jobs, and every folder's job
    /// records and merge slots on this machine: a job that ends anywhere
    /// frees a slot, and a merge that waits on CI its merge slot.
    jobs: (usize, usize, Vec<String>),
}

impl HeldLook {
    fn now(tasks_dir: &Path, holds: &[Hold]) -> Self {
        let queue = queue_file_path(tasks_dir);
        let files = [queue.clone(), queue.with_extension("holds.json")]
            .map(|file| std::fs::metadata(file).ok().and_then(|meta| Some((meta.len(), meta.modified().ok()?))));
        let stats = AgentJobService::queue_stats();
        let mut records: Vec<String> = crate::services::agent_active_jobs::list_all().iter().map(|(_, job)| job.job_id.clone()).collect();
        records.extend(crate::services::agent_active_jobs::merge_slots(tasks_dir).into_iter().map(|slot| format!("{} merges", slot.job_id)));
        records.sort_unstable();
        let gate = crate::services::provider_gate::usage_holds(tasks_dir);
        Self {
            holds: holds.iter().map(Hold::key).collect(),
            usage_holds: if gate.is_empty() { String::new() } else { format!("{gate:?}") },
            files,
            jobs: (stats.running, stats.queued, records),
        }
    }

    /// This look with the next time the queue may start an entry (a
    /// pause's try or recheck, a usage hold's end, an entry's
    /// `not_before` or retry), and whether a gate, a usage hold or a saved
    /// pause holds the queue; else its slots are full.
    fn seen(self, tasks_dir: &Path) -> held_looks::Seen {
        let state = read_state(tasks_dir);
        let pauses = state.as_ref().map(|state| state.pauses.as_slice()).unwrap_or_default();
        let held = !self.holds.is_empty() || !self.usage_holds.is_empty() || !pauses.is_empty();
        let gate = crate::services::provider_gate::usage_holds(tasks_dir);
        let entries = state.as_ref().map(|state| state.pending.as_slice()).unwrap_or_default();
        let now = jiff::Timestamp::now();
        let due = pauses
            .iter()
            .chain(&gate)
            .flat_map(|pause| [Some(pause.next_try_at.as_str()), pause.recheck_at.as_deref()])
            .chain(entries.iter().flat_map(|entry| {
                [entry.not_before.as_deref(), entry.fallback_not_before.as_deref(), entry.failed_start.as_ref().map(|failed| failed.retry_at.as_str())]
                    .into_iter()
                    .chain(entry.fallback_limited.iter().map(|limit| Some(limit.until.as_str())))
            }))
            .flatten()
            .filter_map(|at| time::parse_rfc3339(at).ok())
            .filter(|at| *at > now)
            .min();
        (self, due, held)
    }
}

/// The queues' last looks that took nothing, per folder (DEV-1265).
/// Each look reads every entry's ticket, profile and config: 116 entries
/// held by the load gate, looked at every 300 ms, kept the standards worker
/// at 2-3 cores and its storage locks busy; 180 entries waiting for 8 full
/// slots kept it at 1.7 cores (DEV-1280). A queue is looked at again when
/// its gates, usage holds, queue file or the Mac's jobs change, or a
/// deadline in it passes, else every 30 s when held by a gate, a usage hold
/// or a pause (sooner when a pause tries again sooner), else every 5 s
/// (full slots, busy tickets): an agent host's room, the load supervisor's
/// allowance or the check lock change with no file of the queue's.
mod held_looks {
    use super::HeldLook;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    const LOOK_EVERY: Duration = Duration::from_secs(30);
    const FULL_LOOK_EVERY: Duration = Duration::from_secs(5);

    /// A look that took nothing, with the time the queue may start an
    /// entry, and whether a gate, usage hold or pause held it.
    pub(super) type Seen = (HeldLook, Option<jiff::Timestamp>, bool);

    static LAST: Mutex<Option<HashMap<PathBuf, (Seen, Instant)>>> = Mutex::new(None);

    #[cfg(test)]
    thread_local! {
        /// The looks [`super::dequeue_startable`] took on this thread.
        pub(super) static LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Whether the last look at the queue took nothing and nothing changed since.
    /// `now` reads what the queue sees now, only when a look is kept.
    pub(super) fn unchanged(tasks_dir: &Path, now: impl FnOnce() -> HeldLook) -> bool {
        let kept = LAST.lock().ok().and_then(|last| last.as_ref()?.get(tasks_dir).cloned());
        let passed = |due: Option<jiff::Timestamp>| due.is_some_and(|due| due <= jiff::Timestamp::now());
        kept.is_some_and(|((look, due, held), at)| {
            let every = if held { LOOK_EVERY } else { FULL_LOOK_EVERY }.min(super::retry_interval().unsigned_abs());
            at.elapsed() < every && !passed(due) && look == now()
        })
    }

    /// Keep the look that took nothing; `None` forgets the folder's.
    pub(super) fn record(tasks_dir: &Path, look: Option<Seen>) {
        let Ok(mut last) = LAST.lock() else {
            return;
        };
        let looks = last.get_or_insert_with(HashMap::new);
        match look {
            Some(look) => looks.insert(tasks_dir.to_path_buf(), (look, Instant::now())),
            None => looks.remove(tasks_dir),
        };
    }
}

/// Take the entries that have a free slot, in queue order; the others stay
/// queued (DEV-630). While the queue is paused, the entries it holds stay,
/// except one when its next try is due (DEV-604).
/// `holds`: the launch gates' holds (DEV-1212). An entry one holds starts
/// not on this machine; one that only holds that an agent host takes
/// (memory or CPU, DEV-623) lets the entry go to its profile's agent host
/// when that has room (DEV-978); a CPU-only hold lets a `light` profile's
/// entry start here (DEV-1266); the disk gate's lets only merge entries
/// start (DEV-837). A provider at
/// `agent.provider_gate.max_parallel_jobs`, or held by its usage readings,
/// starts none of its entries on this machine (DEV-987); its agent host may
/// take them (DEV-1101).
fn dequeue_startable(tasks_dir: &Path, holds: &[Hold]) -> LoTaRResult<Vec<AgentQueueEntry>> {
    #[cfg(test)]
    held_looks::LOOKS.with(|looks| looks.set(looks.get() + 1));
    let mut entries = Ok(Vec::new());
    let gate_holds = crate::services::provider_gate::usage_holds(tasks_dir);
    // This process's jobs, read before the ledger: no job registry lock is
    // taken while it is held. The ledger holds until the queue is saved, so
    // another tasks folder's worker counts the slots this pass takes.
    let own_jobs = AgentJobService::active_jobs();
    let mut provider_slots = crate::services::provider_gate::ProviderSlots::admit(tasks_dir, &AgentJobService::active_job_providers());
    // This folder's claims on the next free places are made again below by
    // the entries that still wait for them (DEV-1243, DEV-2143).
    provider_slots.drop_claims(tasks_dir);
    let mut in_line = None;
    with_locked_queue(tasks_dir, |state| {
        let slots = match job_slots(tasks_dir, &state.pending, &own_jobs) {
            Ok(slots) => slots,
            Err(err) => {
                entries = Err(err);
                return;
            }
        };
        let mut pauses = state.pauses.clone();
        pauses.extend(gate_holds.iter().cloned());
        let own: HashSet<String> = own_jobs.iter().map(|(ticket, _)| ticket.clone()).chain(state.taken.iter().map(|entry| entry.ticket_id.clone())).collect();
        let pending = std::mem::take(&mut state.pending);
        let mut round = Round {
            tasks_dir,
            holds,
            retry_due: pauses.iter().map(|pause| pause.try_free(tasks_dir, None, |ticket| own.contains(ticket))).collect(),
            pauses,
            saved_pauses: &mut state.pauses,
            busy: own.into_iter().chain(crate::services::agent_active_jobs::list(tasks_dir).into_iter().map(|job| job.ticket_id)).collect(),
            slots,
            provider_slots: &mut provider_slots,
            merge_waits: None,
            merge_slot_taken: None,
            in_line: None,
            keys: pending.iter().map(entry_key).collect(),
        };
        let mut take = Vec::new();
        let mut keep = Vec::new();
        for (index, entry) in start_order(tasks_dir, pending) {
            match round.decide(index, entry) {
                Decision::Keep(entry) => keep.push((index, entry)),
                Decision::Take(entry) => take.push(entry),
            }
        }
        in_line = round.in_line;
        keep.sort_by_key(|(index, _)| *index);
        state.pending = keep.into_iter().map(|(_, entry)| entry).collect();
        state.taken.extend(take.iter().cloned());
        entries = Ok(take);
    })?;
    drop(provider_slots);
    // Until the next look, which an unchanged held queue gets only every
    // 30 s, or later when a pass is slow (DEV-1791).
    crate::services::check_gate::gate().keep_place(tasks_dir, in_line.as_deref(), still_pending);
    entries
}

/// The queue's entries with their places, as a pass looks at them: the merge
/// an earlier one's run checked goes first (DEV-2243). Another merge before it
/// would change main, and its checks would run again.
fn start_order<T: std::borrow::Borrow<AgentQueueEntry>>(tasks_dir: &Path, entries: impl IntoIterator<Item = T>) -> Vec<(usize, T)> {
    let mut order: Vec<(usize, T)> = entries.into_iter().enumerate().collect();
    let checked = |entry: &AgentQueueEntry| AgentJobService::merge_checked_in_group(tasks_dir, &entry.ticket_id) && entry.starts_as_merge_job(tasks_dir);
    if let Some(at) = order.iter().position(|(_, entry)| checked(entry.borrow())) {
        order[..=at].rotate_right(1);
    }
    order
}

/// What a queue pass does with an entry: it stays queued or starts.
enum Decision {
    Keep(AgentQueueEntry),
    Take(AgentQueueEntry),
}

/// One pass of [`dequeue_startable`] over the queue: what its decisions
/// read, and what the entries taken so far leave to those after them.
struct Round<'a> {
    tasks_dir: &'a Path,
    holds: &'a [Hold],
    /// The saved pauses, then the provider gate's holds. These apply beside
    /// a saved hold on the same provider: a saved hold's recheck doesn't
    /// start a job over the threshold.
    pauses: Vec<QueuePause>,
    /// The queue's own pauses, the first of `pauses`: only they are changed
    /// and saved.
    saved_pauses: &'a mut [QueuePause],
    /// Whether each of `pauses` has a try due, which it gives one held
    /// entry; an entry two pauses hold takes it only when both are due
    /// ([`try_takes`]).
    retry_due: Vec<bool>,
    /// Tickets with a job here or in another process: their entries wait
    /// without a slot, so the entries after them start meanwhile (DEV-786).
    busy: Vec<String>,
    slots: JobSlots,
    provider_slots: &'a mut ProviderSlots,
    /// Whether a merge job that started now would wait for the machine's
    /// check lock, read once a merge entry is first in line to start.
    merge_waits: Option<bool>,
    /// Whether a merge holds the repository's merge slot, in any lotar
    /// process or taken this round, read once a merge entry asks (DEV-2205).
    merge_slot_taken: Option<bool>,
    /// The ticket whose merge waits only for the check lock, in its line.
    in_line: Option<String>,
    /// The queue's entries, in order.
    keys: Vec<EntryKey>,
}

/// The tries a held entry takes when it starts, as indices into [`Round::pauses`].
struct Tries {
    held: Vec<usize>,
    /// The usage holds among them, each with its provider.
    rechecks: Vec<(usize, String)>,
}

impl Round<'_> {
    /// Whether the entry at `index` starts now. The checks' order matters:
    /// some claim something for the entry (a probe, a host's place, the
    /// check lock's line), so they come after those that only read.
    fn decide(&mut self, index: usize, mut entry: AgentQueueEntry) -> Decision {
        let tasks_dir = self.tasks_dir;
        let light = !self.holds.is_empty() && entry.light(tasks_dir);
        let job = JobKind { light, merge: !self.holds.is_empty() && entry.starts_as_merge_job(tasks_dir) };
        if self.waits_unrouted(&entry, job) {
            return Decision::Keep(entry);
        }
        // A merge waits for its repository's slot here, as its job starts at
        // once and takes it (DEV-2205).
        let takes_slot = entry.starts_as_merge_job(tasks_dir);
        if takes_slot && *self.merge_slot_taken.get_or_insert_with(|| crate::services::agent_job_service::recorded_merge(tasks_dir).is_some()) {
            return Decision::Keep(entry);
        }
        let merge = entry.takes_check_lock(tasks_dir);
        let lock_anywhere = merge && entry.waits_for_lock_anywhere(tasks_dir);
        self.provider_slots.set_rank(entry.rank());
        self.slots.set_rank(entry.rank());
        let QueueRoute { scope, fallback, fallback_why, t3_default, .. } = entry_route(tasks_dir, &entry, &self.pauses, Some(&*self.provider_slots));
        // A job paused on a usage limit waits for the reset (DEV-584),
        // unless it moves to its profile's usage fallback (DEV-986).
        if entry.waiting_until().is_some() && fallback.is_none() {
            return Decision::Keep(entry);
        }
        let Some(tries) = self.claim_tries(&entry.ticket_id, &scope) else {
            return Decision::Keep(entry);
        };
        let Some(on_mac) = self.claim_place(&entry, job, &scope.provider, merge, lock_anywhere) else {
            return Decision::Keep(entry);
        };
        if on_mac {
            self.provider_slots.reserve(tasks_dir, &entry.ticket_id, &scope.provider);
        }
        for (_, provider) in &tries.rechecks {
            self.provider_slots.claim_recheck(provider);
        }
        for index in tries.held {
            self.retry_due[index] = false;
            if let Some(pause) = self.saved_pauses.get_mut(index) {
                pause.mark_try(&entry.ticket_id);
            }
        }
        self.busy.push(entry.ticket_id.clone());
        if merge && (on_mac || lock_anywhere) {
            self.merge_waits = Some(true);
        }
        if takes_slot {
            self.merge_slot_taken = Some(true);
        }
        entry.taken_between = (self.keys[..index].to_vec(), self.keys[index + 1..].to_vec());
        mark_taken(&mut entry);
        entry.t3_default = t3_default.filter(|_| fallback.is_none());
        entry.fallback = fallback;
        entry.fallback_why = fallback_why;
        Decision::Take(entry)
    }

    /// Whether the entry waits whatever provider it would run on.
    fn waits_unrouted(&self, entry: &AgentQueueEntry, job: JobKind) -> bool {
        // A hold no agent host takes keeps the entry, such as a short
        // disk for all but merge entries: a hosted job also sets up its
        // worktree here first (DEV-837, DEV-978).
        self.holds.iter().any(|hold| !hold.host_takes && hold.holds(job))
            // A failed start is tried again after its delay (DEV-1207).
            || entry.retry_waits().is_some()
            || self.busy.iter().any(|ticket| crate::storage::identity::aliases_match(ticket, &entry.ticket_id))
            // A T3 Code thread that held the ticket at its last try, as T3
            // Code answered recently (DEV-600): once that answer is old, the
            // entry is tried again and T3 Code asked.
            || crate::services::agent_job_service::recent_thread_hold(&entry.ticket_id).is_some()
    }

    /// The tries of the pauses that hold a job of `scope`, with a failing
    /// provider's probe claimed for the ticket; `None` while one isn't due.
    fn claim_tries(&mut self, ticket_id: &str, scope: &JobScope) -> Option<Tries> {
        let held: Vec<usize> = self.pauses.iter().enumerate().filter(|(_, pause)| pause.holds(scope)).map(|(index, _)| index).collect();
        let held = try_takes(scope, &self.pauses, &held, &self.retry_due)?;
        // A saved usage hold's check is one per provider on the
        // machine: another tasks folder's job may have taken it.
        let rechecks: Vec<(usize, String)> = held
            .iter()
            .filter(|&&index| self.pauses[index].reason == PauseReason::Usage)
            .filter_map(|&index| Some((index, self.pauses[index].provider.clone()?)))
            .collect();
        if let Some(next) = rechecks.iter().find_map(|(_, provider)| self.provider_slots.recheck_wait(provider)) {
            for (index, _) in &rechecks {
                self.retry_due[*index] = false;
                if let Some(pause) = self.saved_pauses.get_mut(*index) {
                    pause.recheck_at = Some(next.clone());
                }
            }
            return None;
        }
        // A failing provider's probe is one job on the machine (DEV-1382).
        if !claim_probes(self.tasks_dir, ticket_id, &self.pauses, &held) {
            for &index in &held {
                self.retry_due[index] = false;
            }
            return None;
        }
        Some(Tries { held, rechecks })
    }

    /// Takes the entry's place: `true` for a slot on the Mac, `false` for
    /// one on its profile's agent host when the Mac is full or held
    /// (DEV-901, DEV-978); `None` while neither has room.
    ///
    /// A merge that would wait for the check lock waits here, holding no
    /// slot (DEV-1076); a merge taken this round takes it first. One an
    /// agent host takes, takes the host's lock instead, unless lotar's own
    /// merge runs checks here first (`lock_anywhere`, DEV-1137).
    fn claim_place(&mut self, entry: &AgentQueueEntry, job: JobKind, provider: &str, merge: bool, lock_anywhere: bool) -> Option<bool> {
        // A provider full on the Mac leaves its profile's agent host,
        // whose jobs count against its own `max_jobs` (DEV-1101).
        let provider_full = self.provider_slots.wait_reason(provider).is_some();
        let light = entry.light(self.tasks_dir);
        let memory_held = self.holds.iter().any(|hold| hold.holds(job));
        let within_limits = !memory_held && self.slots.limit_wait(entry_project(entry).as_deref()).is_none();
        // The provider's claims are current; the allowance's are read from
        // them, as this pass may have dropped or made some (DEV-2143).
        self.slots.set_kept(self.provider_slots.kept_places());
        let allowance_full = self.slots.supervised_wait(light).is_some();
        let mac_free = within_limits && !allowance_full && !provider_full;
        if merge && mac_free && self.lock_waits(&entry.ticket_id) {
            return None;
        }
        let on_mac = mac_free && self.slots.take(entry, light);
        if !on_mac && !reserve_on_host(self.tasks_dir, entry) {
            // A `queue: first` entry, or one moved first on this machine,
            // that waits only for its provider's slot or the load
            // supervisor's allowance keeps the next free one of each that
            // is full: a job's end can free both (DEV-1243, DEV-2143).
            let waits_for_place = within_limits && (provider_full || allowance_full) && entry.rank() > QueueRank::Normal;
            if waits_for_place && !(merge && self.lock_held_for(&entry.ticket_id)) {
                self.provider_slots.claim_next(self.tasks_dir, &entry.ticket_id, provider_full.then_some(provider), allowance_full);
            }
            return None;
        }
        if !on_mac && lock_anywhere && self.lock_waits(&entry.ticket_id) {
            #[cfg(feature = "machine")]
            crate::services::agent_hosts::take_reserved(&entry.ticket_id);
            return None;
        }
        Some(on_mac)
    }

    /// Whether the ticket's merge would wait for the check lock too, asked
    /// while something else holds it: it joins no line (DEV-2143).
    fn lock_held_for(&self, ticket_id: &str) -> bool {
        self.merge_waits.unwrap_or_else(|| AgentJobService::merge_waits_for_check_lock(self.tasks_dir, ticket_id, false, false).is_some())
    }

    /// Whether the ticket's merge would wait for the check lock. Asked only
    /// once nothing else holds the entry, as the first merge asked keeps its
    /// place in the lock's line (DEV-1192).
    fn lock_waits(&mut self, ticket_id: &str) -> bool {
        *self.merge_waits.get_or_insert_with(|| {
            if AgentJobService::waits_for_folders_merge(self.tasks_dir).is_some() {
                return true;
            }
            // The folder's place in line goes on to its new first merge (DEV-1800).
            let queued: Vec<&str> = self
                .keys
                .iter()
                .filter(|(ticket, agent, _)| {
                    !self.busy.iter().any(|busy| crate::storage::identity::aliases_match(busy, ticket))
                        && AgentJobService::starts_as_merge_job(self.tasks_dir, ticket, Some(agent))
                })
                .map(|(ticket, ..)| ticket.as_str())
                .collect();
            crate::services::check_gate::gate().pass_place(self.tasks_dir, ticket_id, &queued, &self.busy);
            let waits = AgentJobService::waits_in_check_lock_line(self.tasks_dir, ticket_id, false, true).is_some();
            self.in_line = waits.then(|| ticket_id.to_string());
            waits
        })
    }
}

/// Makes the job of `ticket_id` the probe of each failing provider's hold
/// in `held` (DEV-1382): false when another job took one meanwhile.
fn claim_probes(tasks_dir: &Path, ticket_id: &str, pauses: &[QueuePause], held: &[usize]) -> bool {
    held.iter().map(|&index| &pauses[index]).filter(|pause| pause.gate && pause.start_failed).all(|pause| {
        pause.provider.as_deref().is_some_and(|provider| crate::services::provider_gate::claim_probe(tasks_dir, provider, ticket_id, pause.trying.as_deref()))
    })
}

/// The pauses in `held` (indices into `pauses`) whose try a job of `scope`
/// takes, or `None` while it waits; `due` says whose try is due (DEV-1203).
/// - A reading hold of the gate on a provider with a saved usage hold is
///   due with that hold's recheck once its reading is [`USAGE_RECHECK`]
///   old: a newer one still keeps the threshold (DEV-987), an older one
///   says no more than the recheck tests, and would else keep it back
///   until the reading is stale.
/// - A job whose T3 Code default is unknown (`t3`) runs on one provider:
///   it takes the try of the first provider whose usage holds are all due,
///   with every other pause holding it, which must be due too. The other
///   providers' holds keep their clocks.
/// - Any other job takes every held pause's try, once all are due.
fn try_takes(scope: &JobScope, pauses: &[QueuePause], held: &[usize], due: &[bool]) -> Option<Vec<usize>> {
    let reading_hold = |pause: &QueuePause| pause.reason == PauseReason::Usage && pause.function.is_none() && !pause.start_failed;
    let checked_before = jiff::Timestamp::now().checked_sub(USAGE_RECHECK).ok();
    let due = |index: usize| {
        let pause = &pauses[index];
        due[index]
            || (pause.gate
                && reading_hold(pause)
                && time::parse_rfc3339(&pause.since).ok().zip(checked_before).is_some_and(|(read, before)| read <= before)
                && held.iter().any(|&other| {
                    let saved = &pauses[other];
                    !saved.gate && reading_hold(saved) && saved.provider == pause.provider && due[other]
                }))
    };
    if scope.provider != "t3" {
        return held.iter().all(|&index| due(index)).then(|| held.to_vec());
    }
    let (usage, other): (Vec<usize>, Vec<usize>) = held.iter().partition(|&&index| pauses[index].reason == PauseReason::Usage);
    if !other.iter().all(|&index| due(index)) {
        return None;
    }
    if usage.is_empty() {
        return Some(other);
    }
    let of = |provider: &Option<String>| -> Vec<usize> { usage.iter().copied().filter(|&index| &pauses[index].provider == provider).collect() };
    let provider = usage.iter().map(|&index| &pauses[index].provider).find(|provider| of(provider).into_iter().all(due))?;
    Some(other.into_iter().chain(of(provider)).collect())
}

/// The Mac has no slot for the entry: reserve it a place on its profile's
/// agent host, waking that when it doesn't answer (DEV-901). The
/// reservation counts as a job there for the entries after it (DEV-978).
#[cfg(feature = "machine")]
fn reserve_on_host(tasks_dir: &Path, entry: &AgentQueueEntry) -> bool {
    let agent = Some(entry.agent.as_str()).filter(|agent| !agent.is_empty());
    match crate::services::agent_job_service::place_on_host(tasks_dir, &entry.ticket_id, agent, &HashMap::new(), true) {
        Some(Ok(placement)) => {
            crate::services::agent_hosts::reserve(&entry.ticket_id, placement);
            true
        }
        _ => false,
    }
}

/// Without feature `machine` there is no agent host to reserve a place on.
#[cfg(not(feature = "machine"))]
fn reserve_on_host(_tasks_dir: &Path, _entry: &AgentQueueEntry) -> bool {
    false
}

/// Whether the job runs on an agent host (DEV-901); never without feature `machine`.
fn job_on_host<'a>(job_id: &str, others: impl Iterator<Item = &'a crate::services::agent_active_jobs::ActiveJob>) -> bool {
    #[cfg(feature = "machine")]
    return crate::services::agent_hosts::on_host(job_id, others);
    #[cfg(not(feature = "machine"))]
    {
        let _ = (job_id, others);
        false
    }
}

/// A limit of `agent.worktree.max_parallel_jobs` and the jobs it counts.
#[derive(Debug, Clone, Copy)]
struct Slot {
    running: usize,
    limit: Option<usize>,
}

/// The global limit caps every project's jobs together, the limit of an
/// entry's project (its own, else the global one) that project's jobs.
#[derive(Debug)]
struct JobSlots {
    total: Slot,
    projects: HashMap<String, Slot>,
    /// The entries a listing placed on each agent host.
    #[cfg(feature = "machine")]
    hosts: HashMap<String, usize>,
    /// How many jobs the load supervisor lets this machine run now (DEV-1233).
    #[cfg(feature = "machine")]
    supervised: Option<crate::services::load_supervisor::Allowance>,
    /// The jobs every tasks folder runs on this machine, which the allowance
    /// counts (DEV-1242): all but `light` ones (DEV-1269).
    #[cfg(feature = "machine")]
    mac_running: usize,
    /// The places under the allowance kept for waiting entries, and the
    /// rank of the job asked about: those ranked over it count as running
    /// jobs (DEV-2143).
    #[cfg(feature = "machine")]
    kept: Vec<KeptPlace>,
    #[cfg(feature = "machine")]
    rank: QueueRank,
}

impl JobSlots {
    /// Ask for a job of this rank: the places kept for higher ones aren't
    /// free for it (DEV-2143).
    #[cfg(feature = "machine")]
    fn set_rank(&mut self, rank: QueueRank) {
        self.rank = rank;
    }

    #[cfg(feature = "machine")]
    fn set_kept(&mut self, kept: Vec<KeptPlace>) {
        self.kept = kept;
    }

    /// Without feature `machine` there is no allowance to keep a place under.
    #[cfg(not(feature = "machine"))]
    fn set_rank(&mut self, _rank: QueueRank) {}

    #[cfg(not(feature = "machine"))]
    fn set_kept(&mut self, _kept: Vec<KeptPlace>) {}

    /// Take a slot for the entry when the global and its project's limit
    /// both have one free; `light`: also when the load supervisor allows no
    /// more (DEV-1266).
    fn take(&mut self, entry: &AgentQueueEntry, light: bool) -> bool {
        let project = entry_project(entry);
        if self.wait_reason(project.as_deref(), light).is_some() {
            return false;
        }
        self.total.running += 1;
        // The allowance doesn't count a `light` job (DEV-1269).
        #[cfg(feature = "machine")]
        {
            self.mac_running += usize::from(!light);
        }
        if let Some(slot) = project.and_then(|project| self.projects.get_mut(&project)) {
            slot.running += 1;
        }
        true
    }

    /// The Mac has no slot for the entry: the agent host its profile may run
    /// on now (DEV-901), else why not. `None`: its profile has no host. Only
    /// listings count the entry there; the queue reserves it instead.
    #[cfg(feature = "machine")]
    fn place(&mut self, tasks_dir: &Path, entry: &AgentQueueEntry, may_wake: bool) -> Option<AgentResult<String>> {
        let agent = Some(entry.agent.as_str()).filter(|agent| !agent.is_empty());
        let placed = crate::services::agent_job_service::place_on_host(tasks_dir, &entry.ticket_id, agent, &self.hosts, may_wake)?;
        if let Ok(placement) = &placed {
            *self.hosts.entry(placement.name.clone()).or_insert(0) += 1;
        }
        Some(placed.map(|placement| placement.name))
    }

    /// Without feature `machine` no profile has an agent host.
    #[cfg(not(feature = "machine"))]
    fn place(&mut self, _tasks_dir: &Path, _entry: &AgentQueueEntry, _may_wake: bool) -> Option<AgentResult<String>> {
        None
    }

    /// Why a job of the project waits, the global limit first. A `light`
    /// profile's job passes the load supervisor (DEV-1266): it adds almost
    /// no CPU here.
    fn wait_reason(&self, project: Option<&str>, light: bool) -> Option<String> {
        self.global_wait().or_else(|| self.supervised_wait(light)).or_else(|| self.project_wait(project))
    }

    /// Why a job of the project waits under `max_parallel_jobs` alone.
    fn limit_wait(&self, project: Option<&str>) -> Option<String> {
        self.global_wait().or_else(|| self.project_wait(project))
    }

    fn global_wait(&self) -> Option<String> {
        match self.total {
            Slot { running, limit: Some(max) } if running >= max => {
                Some(format!("waiting for a free slot ({running} of the global agent.worktree.max_parallel_jobs {max} running)"))
            }
            _ => None,
        }
    }

    fn project_wait(&self, project: Option<&str>) -> Option<String> {
        let project = project?;
        match self.projects.get(project) {
            Some(&Slot { running, limit: Some(max) }) if running >= max => {
                Some(format!("waiting for a free slot ({running} of {project}'s agent.worktree.max_parallel_jobs {max} running)"))
            }
            _ => None,
        }
    }

    /// Why the load supervisor holds a job back (DEV-1233).
    #[cfg(feature = "machine")]
    fn supervised_wait(&self, light: bool) -> Option<String> {
        let supervised = self.supervised.as_ref().filter(|_| !light);
        let (claimed, kept) = kept_from(&self.kept, self.rank);
        if let Some(allowance) = supervised.filter(|allowance| !allowance.paused.is_empty()) {
            return Some(format!(
                "waiting for a free slot ({} running, {} paused by the load supervisor resume first{kept})",
                self.mac_running,
                allowance.paused.len()
            ));
        }
        supervised.filter(|allowance| self.mac_running + claimed >= allowance.jobs).map(|allowance| {
            format!("waiting for a free slot ({} running, the load supervisor allows {} now: {}{kept})", self.mac_running, allowance.jobs, allowance.why)
        })
    }

    /// A build without feature `machine` has no load supervisor.
    #[cfg(not(feature = "machine"))]
    fn supervised_wait(&self, _light: bool) -> Option<String> {
        None
    }
}

fn job_slots(tasks_dir: &Path, entries: &[AgentQueueEntry], own_jobs: &[(String, String)]) -> LoTaRResult<JobSlots> {
    job_slots_for(tasks_dir, entries.iter().filter_map(entry_project), own_jobs, None)
}

/// The slots for the projects. The jobs are counted in every process: this
/// process's own, also before they record themselves, and the records of
/// `lotar serve`, `agent run --wait` and taken-over jobs. A job back from
/// its agent host holds none until it claims one (DEV-978).
fn job_slots_for(tasks_dir: &Path, projects: impl Iterator<Item = String>, own_jobs: &[(String, String)], except: Option<&str>) -> LoTaRResult<JobSlots> {
    let mut jobs: HashSet<(String, String)> = own_jobs.iter().cloned().collect();
    // A `lotar serve` instance's folders share its folder's global limit (DEV-1145).
    let folders = crate::services::instance::worker_folders(tasks_dir);
    let others: Vec<_> = folders.iter().flat_map(|folder| crate::services::agent_active_jobs::list(folder)).collect();
    jobs.extend(others.iter().map(|job| (job.ticket_id.clone(), job.job_id.clone())));
    let waiting: HashSet<String> = folders.iter().flat_map(|folder| crate::services::agent_active_jobs::mac_waiting(folder)).collect();
    // A job on an agent host holds a slot there, not here (DEV-901).
    jobs.retain(|(_, job)| !job_on_host(job, others.iter()) && !waiting.contains(job) && Some(job.as_str()) != except);
    let global = ConfigManager::new_manager_with_tasks_dir_readonly(&folders[0]).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
    let total = Slot { running: jobs.len(), limit: global.get_resolved_config().agent().agent_worktree.max_parallel_jobs };
    #[cfg(feature = "machine")]
    let (supervised, mac_running) = supervised_slots(tasks_dir, own_jobs, except);
    let mut slots = HashMap::new();
    for project in projects {
        if slots.contains_key(&project) {
            continue;
        }
        let config = crate::config::resolution::config_for_project(tasks_dir, Some(&project)).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
        let running = jobs.iter().filter(|(ticket, _)| ticket_project(ticket).as_deref() == Some(project.as_str())).count();
        slots.insert(project, Slot { running, limit: config.agent().agent_worktree.max_parallel_jobs });
    }
    Ok(JobSlots {
        total,
        projects: slots,
        #[cfg(feature = "machine")]
        hosts: HashMap::new(),
        #[cfg(feature = "machine")]
        supervised,
        #[cfg(feature = "machine")]
        mac_running,
        #[cfg(feature = "machine")]
        kept: crate::services::provider_gate::kept_places(),
        #[cfg(feature = "machine")]
        rank: QueueRank::Normal,
    })
}

/// The load supervisor's allowance and the jobs it counts as running. The
/// load is the whole machine's: the allowance counts every folder's jobs
/// (DEV-1242), but not those on agent hosts or `except`.
#[cfg(feature = "machine")]
fn supervised_slots(tasks_dir: &Path, own_jobs: &[(String, String)], except: Option<&str>) -> (Option<crate::services::load_supervisor::Allowance>, usize) {
    let mac_others = crate::services::agent_active_jobs::list_all();
    let mac_waiting = crate::services::agent_active_jobs::mac_waiting_all();
    let mut mac_jobs: HashSet<String> = own_jobs.iter().map(|(_, job)| job.clone()).chain(mac_others.iter().map(|(_, job)| job.job_id.clone())).collect();
    mac_jobs.retain(|job| !job_on_host(job, mac_others.iter().map(|(_, job)| job)) && !mac_waiting.contains(job) && Some(job.as_str()) != except);
    let records: Vec<_> = mac_others
        .iter()
        .filter(|(_, job)| mac_jobs.contains(&job.job_id))
        .map(|(dir, job)| {
            // A job is light by its own folder's profiles (DEV-1271).
            let job_dir = dir.as_deref().unwrap_or(tasks_dir);
            let light = crate::services::agent_active_jobs::light_once(job, || {
                crate::services::agent_job_service::profile_light(job_dir, &job.ticket_id, job.agent.as_deref(), job.merge)
            });
            crate::services::load_supervisor::Running {
                job_id: job.job_id.clone(),
                ticket_id: job.ticket_id.clone(),
                started_at: job.started_at.clone(),
                // Merges hold the check lock; a starting session has a deadline
                // (DEV-1046); pausing a `light` job lowers no load (DEV-1266).
                pausable: !job.merge && job.check.is_none() && job.host.is_none() && job.starting_since.is_none() && !job.in_setup && !light,
                light,
            }
        })
        .collect();
    let supervised = crate::services::load_supervisor::allowance(tasks_dir, mac_jobs.len(), &records);
    (supervised, crate::services::load_supervisor::counted(mac_jobs.len(), &records))
}

/// `open` and the gate's usage holds. A saved usage hold on the same
/// provider that ends no earlier covers the gate's; one that ends earlier
/// comes after it, so the first hold found for a provider is the one that
/// lasts: dispatch applies both (DEV-987).
fn with_gate_holds(tasks_dir: &Path, mut open: Vec<QueuePause>) -> Vec<QueuePause> {
    for hold in crate::services::provider_gate::usage_holds(tasks_dir) {
        let until = |pause: &QueuePause| time::parse_rfc3339(&pause.next_try_at).ok();
        let saved = |pause: &QueuePause| pause.reason == PauseReason::Usage && pause.provider == hold.provider && pause.function.is_none();
        if open.iter().any(|pause| saved(pause) && until(pause) >= until(&hold)) {
            continue;
        }
        match open.iter().position(saved) {
            Some(at) => open.insert(at, hold),
            None => open.push(hold),
        }
    }
    open
}

/// `pauses` with one usage hold per provider, the first: the one that
/// lasts ([`with_gate_holds`]), and each quota function's hold (DEV-1010).
/// For the CLI and API; dispatch applies all (DEV-987).
fn one_hold_per_provider(pauses: Vec<QueuePause>) -> Vec<QueuePause> {
    let mut held = HashSet::new();
    pauses.into_iter().filter(|pause| pause.reason != PauseReason::Usage || held.insert((pause.provider.clone(), pause.function.clone()))).collect()
}

fn entry_project(entry: &AgentQueueEntry) -> Option<String> {
    ticket_project(&entry.ticket_id)
}

fn ticket_project(ticket_id: &str) -> Option<String> {
    crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project)
}

/// `slots`: the route's provider counts though no pause may hold it
/// (`agent.provider_gate.max_parallel_jobs`, DEV-987), and a full one sends
/// the entry to its usage fallback (DEV-1085).
fn entry_route(tasks_dir: &Path, entry: &AgentQueueEntry, pauses: &[QueuePause], slots: Option<&ProviderSlots>) -> QueueRoute {
    // An entry that waits for a usage-limit reset may move to its fallback
    // without any hold (DEV-986).
    let limited = slots.is_some_and(ProviderSlots::limited);
    if !limited && entry.waiting_until().is_none() && pauses.iter().all(|pause| pause.reason == PauseReason::Disk) {
        return QueueRoute::default();
    }
    let kept_off = FallbackKeptOff::of(entry.fallback_not_before.as_deref(), &entry.fallback_limited);
    let allow_fallback = entry.commit_retry.is_none() && kept_off != FallbackKeptOff::All;
    let mut route = AgentJobService::queue_route(tasks_dir, &entry.request(), pauses, allow_fallback, kept_off, entry.not_before.as_deref(), slots);
    route.scope.commits |= entry.commit_retry.is_some();
    route
}

/// A queued entry's start that failed, and when it is tried again (DEV-1207).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedStart {
    /// RFC 3339.
    pub retry_at: String,
    pub error: String,
}

/// How long the queue waits before it tries a failed start again: 30 s after
/// the first failure, doubling, so a short-lived failure (a git worktree
/// lock, a disk that frees) has time to pass before the retries are spent.
fn retry_delay(attempts: u32) -> jiff::SignedDuration {
    jiff::SignedDuration::from_secs(30_i64 << attempts.saturating_sub(1).min(6))
}

/// A usage fallback provider a job's run hit the usage limit of: the job
/// keeps off its entries until `until` (RFC 3339), its reset (DEV-1092).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackLimit {
    /// The provider, as the gate counts it.
    pub provider: String,
    pub until: String,
}

impl FallbackLimit {
    /// Whether the provider hasn't reset yet.
    pub(crate) fn waits(&self) -> bool {
        time::parse_rfc3339(&self.until).is_ok_and(|at| at > jiff::Timestamp::now())
    }

    /// `kept`, without the limits that reset, and with `provider` kept off
    /// until `until`: a job that hits a second fallback's limit keeps off
    /// the first one too (DEV-1092).
    pub(crate) fn add(kept: &[Self], provider: String, until: String) -> Vec<Self> {
        let mut limits: Vec<Self> = kept.iter().filter(|limit| limit.provider != provider && limit.waits()).cloned().collect();
        limits.push(Self { provider, until });
        limits
    }
}

/// The usage fallback entries a job keeps off: its runs on fallbacks hit
/// those providers' usage limits (DEV-963). Only those providers' entries
/// wait, each for its own reset; the others still take the job (DEV-1092).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FallbackKeptOff<'a> {
    #[default]
    None,
    Limits(&'a [FallbackLimit]),
    /// A retry saved before the providers were kept: every entry waits.
    All,
}

impl<'a> FallbackKeptOff<'a> {
    pub(crate) fn of(not_before: Option<&str>, limits: &'a [FallbackLimit]) -> Self {
        if !limits.is_empty() {
            return Self::Limits(limits);
        }
        if not_before.is_some_and(|at| time::parse_rfc3339(at).is_ok_and(|at| at > jiff::Timestamp::now())) { Self::All } else { Self::None }
    }

    /// The reset `provider`'s entries wait for, if they do.
    pub(crate) fn until(self, provider: &str) -> Option<&'a str> {
        let Self::Limits(limits) = self else { return None };
        limits.iter().find(|limit| limit.provider == provider && limit.waits()).map(|limit| limit.until.as_str())
    }
}

/// How long a pause waits before its next try: `LOTAR_AGENT_PAUSE_RETRY_SECONDS`,
/// else ten minutes.
fn retry_interval() -> jiff::SignedDuration {
    let seconds = crate::services::agent_env::number::<i64>(crate::services::agent_env::PAUSE_RETRY_SECONDS).unwrap_or(PAUSE_RETRY_SECONDS);
    jiff::SignedDuration::from_secs(seconds.max(0))
}

/// When a pause's next try is due, an interval from `now`.
fn next_try_at_from(now: jiff::Timestamp) -> String {
    now.saturating_add(retry_interval()).unwrap_or(jiff::Timestamp::MAX).to_rfc3339()
}

fn next_try_at() -> String {
    next_try_at_from(jiff::Timestamp::now())
}

/// How long an exiting worker waits for an unreadable queue to read again
/// before it starts the next worker, which waits as long when it still can't.
const UNREADABLE_QUEUE_BACKOFF: [Duration; 4] = [Duration::from_secs(1), Duration::from_secs(4), Duration::from_secs(10), Duration::from_secs(15)];

/// Whether the queue holds entries; a queue that stays unreadable through
/// `backoff` counts as holding some.
fn may_have_pending(tasks_dir: &Path, backoff: impl IntoIterator<Item = Duration>) -> bool {
    let mut waits = backoff.into_iter();
    loop {
        match pending_count(tasks_dir) {
            Ok(count) => return count > 0,
            Err(err) => match waits.next() {
                Some(wait) => {
                    eprintln!("lotar agent worker: {err}");
                    thread::sleep(wait);
                }
                None => return true,
            },
        }
    }
}

/// Whether an exiting worker starts the next: entries wait, or a queue stays
/// unreadable through `backoff`, unless this worker already is the retry
/// for an unreadable queue (DEV-1186).
fn starts_next_worker(folders: &[PathBuf], retry_of_unreadable: bool, backoff: [Duration; 4]) -> bool {
    if retry_of_unreadable {
        folders.iter().any(|folder| pending_count(folder).is_ok_and(|count| count > 0))
    } else {
        folders.iter().any(|folder| may_have_pending(folder, backoff))
    }
}

fn pending_count(tasks_dir: &Path) -> LoTaRResult<usize> {
    Ok(read_queue(tasks_dir)?.map_or(0, |state| state.pending.len()))
}

fn is_limit_retry(entry: &AgentQueueEntry, ticket_id: &str) -> bool {
    entry.not_before.is_some() && crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id)
}

fn with_locked_queue<F>(tasks_dir: &Path, mut apply: F) -> LoTaRResult<()>
where
    F: FnMut(&mut AgentQueueState),
{
    let (mut file, queue_path) = lock_queue(tasks_dir)?;
    let mut state = load_state(&mut file, tasks_dir)?;
    apply(&mut state);
    save_state(&mut file, &state, &queue_path)?;
    file.unlock().map_err(LoTaRError::IoError)?;
    Ok(())
}

fn lock_queue(tasks_dir: &Path) -> LoTaRResult<(File, PathBuf)> {
    let queue_path = queue_file_path(tasks_dir);
    // A worker's start pass holds the lock; under load that took minutes
    // without a word (DEV-1316), so the wait has no limit but is reported.
    let _watch = crate::utils::step_watch::watch(None, &format!("the agent queue lock {}", queue_path.display()));
    let file = crate::services::locked_file::lock_file(&queue_path, None).map_err(LoTaRError::IoError)?;
    Ok((file, queue_path))
}

/// The queue's state, read without writing it back; `None` without a queue.
/// A reader never creates the queue's folder: a worker that exits after its
/// owner removed that folder must not bring it back (DEV-840).
fn read_queue(tasks_dir: &Path) -> LoTaRResult<Option<AgentQueueState>> {
    let mut file = match File::open(queue_file_path(tasks_dir)) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(LoTaRError::IoError(err)),
    };
    file.lock_shared().map_err(LoTaRError::IoError)?;
    let state = load_state(&mut file, tasks_dir);
    let _ = file.unlock();
    state.map(Some)
}

/// The queue's state for showing it, without a wait for its lock: a
/// worker's start pass holds that for seconds, and an overview of all served
/// folders waited for each in turn (DEV-1600). While it is held, the copy
/// [`save_state`] writes whole before each change of the file is the newest
/// complete queue. What changes the queue or starts jobs uses the lock.
fn read_queue_unlocked(tasks_dir: &Path) -> LoTaRResult<Option<AgentQueueState>> {
    let queue_path = queue_file_path(tasks_dir);
    let Ok(mut file) = File::open(&queue_path) else {
        return read_queue(tasks_dir);
    };
    if file.try_lock_shared().is_ok() {
        let state = load_state(&mut file, tasks_dir);
        let _ = file.unlock();
        return state.map(Some);
    }
    match read_backup(&queue_path) {
        Some(state) => complete_state(state, tasks_dir, &queue_path).map(Some),
        // A queue never written yet, or one an old build wrote.
        None => read_queue(tasks_dir),
    }
}

fn read_state(tasks_dir: &Path) -> Option<AgentQueueState> {
    read_queue(tasks_dir).ok().flatten()
}

fn load_state(file: &mut File, tasks_dir: &Path) -> LoTaRResult<AgentQueueState> {
    file.seek(SeekFrom::Start(0)).map_err(LoTaRError::IoError)?;
    let mut buf = String::new();
    file.read_to_string(&mut buf).map_err(LoTaRError::IoError)?;
    let queue_path = queue_file_path(tasks_dir);
    let parsed = if buf.trim().is_empty() { None } else { Some(serde_json::from_str::<AgentQueueState>(&buf)) };
    // A write cut short leaves the queue empty or cut mid-entry: the copy
    // written before it holds the whole queue (DEV-1186).
    let parsed = match parsed {
        Some(Ok(state)) => Some(state),
        cut => match read_backup(&queue_path) {
            Some(state) => Some(state),
            None => match cut {
                Some(Err(err)) => {
                    return Err(LoTaRError::SerializationError(format!(
                        "the agent queue {} is unreadable ({err}) and has no readable copy {}; remove both to start an empty queue",
                        queue_path.display(),
                        backup_path(&queue_path).display()
                    )));
                }
                _ => None,
            },
        },
    };
    let state = parsed.unwrap_or_else(|| AgentQueueState {
        version: QUEUE_VERSION,
        tasks_dir: canonical_tasks_dir(tasks_dir).to_string_lossy().to_string(),
        updated_at: time::now_rfc3339(),
        pending: Vec::new(),
        taken: Vec::new(),
        pauses: Vec::new(),
        pause: None,
        parked: Vec::new(),
        dropped: Vec::new(),
    });
    complete_state(state, tasks_dir, &queue_path)
}

/// The queue file's `state` with what is kept beside it, without the pauses
/// that ended.
fn complete_state(mut state: AgentQueueState, tasks_dir: &Path, queue_path: &Path) -> LoTaRResult<AgentQueueState> {
    if let Some(pause) = state.pause.take() {
        state.pauses.insert(0, pause);
    }
    if let Some(sidecar) = read_sidecar(queue_path)? {
        let sidecar = serde_json::from_slice(&sidecar).map_err(|err| LoTaRError::SerializationError(err.to_string()))?;
        let holds = match sidecar {
            QueueSidecar::Holds(holds) => holds,
            QueueSidecar::HoldsAndJobs { mut holds, job_ids, function_holds } => {
                holds.retain(|hold| hold.function.is_none());
                holds.extend(function_holds.into_iter().filter(|hold| hold.function.is_some()));
                for entry in state.pending.iter_mut().chain(&mut state.taken).chain(state.parked.iter_mut().map(|parked| &mut parked.entry)) {
                    if entry.job_id.is_none() {
                        entry.job_id = job_ids.get(&entry.ticket_id).and_then(|ids| ids.get(&entry.queued_at)).cloned();
                    }
                }
                holds
            }
        };
        state.pauses.retain(|pause| pause.reason != PauseReason::Usage);
        state.pauses.extend(holds);
    }
    state.pauses.retain(|pause| !pause.expired());
    if state.pauses.iter().any(|pause| pause.reason == PauseReason::Usage) {
        let lifted = crate::services::provider_gate::lifted_providers(tasks_dir, &state.pauses);
        state.pauses.retain(|pause| {
            pause.reason != PauseReason::Usage || pause.function.is_some() || pause.provider.as_ref().is_none_or(|provider| !lifted.contains(provider))
        });
    }
    if state.version != QUEUE_VERSION {
        state.version = QUEUE_VERSION;
    }
    Ok(state)
}

fn read_sidecar(queue_path: &Path) -> LoTaRResult<Option<Vec<u8>>> {
    match std::fs::read(queue_path.with_extension("holds.json")) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(LoTaRError::IoError(err)),
    }
}

fn save_sidecar(state: &AgentQueueState, queue_path: &Path) -> LoTaRResult<()> {
    let (function_holds, holds): (Vec<_>, Vec<_>) =
        state.pauses.iter().filter(|pause| pause.reason == PauseReason::Usage).cloned().partition(|pause| pause.function.is_some());
    let mut job_ids = BTreeMap::<_, BTreeMap<_, _>>::new();
    for entry in state.pending.iter().chain(&state.taken).chain(state.parked.iter().map(|parked| &parked.entry)) {
        if let Some(id) = &entry.job_id {
            job_ids.entry(entry.ticket_id.clone()).or_default().insert(entry.queued_at.clone(), id.clone());
        }
    }
    // v0.16.3 rewrites the queue, dropping unknown entry fields and
    // rejecting usage pauses. Write the sidecar atomically under its lock.
    let previous = read_sidecar(queue_path)?;
    if previous.is_some() || !holds.is_empty() || !function_holds.is_empty() || !job_ids.is_empty() {
        let sidecar = if job_ids.is_empty() && function_holds.is_empty() {
            QueueSidecar::Holds(holds)
        } else {
            QueueSidecar::HoldsAndJobs { holds, job_ids, function_holds }
        };
        let payload = serde_json::to_vec(&sidecar).map_err(|err| LoTaRError::SerializationError(err.to_string()))?;
        if previous.as_deref() != Some(payload.as_slice()) {
            crate::storage::safety::atomic_write_bytes(&queue_path.with_extension("holds.json"), &payload).map_err(LoTaRError::IoError)?;
        }
    }
    Ok(())
}

fn save_state(file: &mut File, state: &AgentQueueState, queue_path: &Path) -> LoTaRResult<()> {
    save_sidecar(state, queue_path)?;
    let mut state = state.clone();
    state.pauses.retain(|pause| pause.reason != PauseReason::Usage);
    // A worker pass runs every 300 ms while entries wait: one that changed
    // nothing leaves the queue and its copy alone, sparing two full fsyncs
    // (DEV-1240). The copy must exist, so a cut write can still fall back.
    if backup_path(queue_path).exists() && unchanged_on_disk(file, &state)? {
        return Ok(());
    }
    state.updated_at = time::now_rfc3339();
    let payload = serde_json::to_string_pretty(&state).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
    // The queue is rewritten in place: its lock is on this file, which older
    // builds lock too, so a rename would split the lock. The whole new queue
    // goes to the copy first, which a load reads when this write is cut short
    // (DEV-1186).
    crate::storage::safety::atomic_write_bytes(&backup_path(queue_path), payload.as_bytes()).map_err(LoTaRError::IoError)?;
    file.set_len(0).map_err(LoTaRError::IoError)?;
    file.seek(SeekFrom::Start(0)).map_err(LoTaRError::IoError)?;
    file.write_all(payload.as_bytes()).map_err(LoTaRError::IoError)?;
    file.sync_data().map_err(LoTaRError::IoError)?;
    Ok(())
}

/// Whether the queue file already holds `state`, apart from `updated_at`.
fn unchanged_on_disk(file: &mut File, state: &AgentQueueState) -> LoTaRResult<bool> {
    file.seek(SeekFrom::Start(0)).map_err(LoTaRError::IoError)?;
    let mut buf = String::new();
    file.read_to_string(&mut buf).map_err(LoTaRError::IoError)?;
    let Ok(mut on_disk) = serde_json::from_str::<serde_json::Value>(&buf) else {
        return Ok(false);
    };
    let mut wanted = serde_json::to_value(state).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
    for value in [&mut on_disk, &mut wanted] {
        if let Some(object) = value.as_object_mut() {
            object.remove("updated_at");
        }
    }
    Ok(on_disk == wanted)
}

/// The last whole queue `save_state` wrote, beside the queue.
fn backup_path(queue_path: &Path) -> PathBuf {
    queue_path.with_extension("json.bak")
}

fn read_backup(queue_path: &Path) -> Option<AgentQueueState> {
    let bytes = std::fs::read(backup_path(queue_path)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The session of the agent whose lotar call starts a worker: its thread, its
/// messaging socket, its process. The worker outlives that session and runs
/// every later job, whose agents would act as that session (DEV-733).
const AGENT_SESSION_VARS: &[&str] = &[
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "CODEX_THREAD_ID",
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "CODEX_CI",
    "T3CODE_THREAD_ID",
    crate::services::job_identity::IDENTITY_VAR,
];

/// Whether an agent's session started this process.
pub fn in_agent_session() -> bool {
    AGENT_SESSION_VARS.iter().any(|var| std::env::var_os(var).is_some())
}

fn spawn_worker(tasks_dir: &Path) -> LoTaRResult<()> {
    spawn_reaped(&mut worker_command(tasks_dir)?).map_err(LoTaRError::IoError)?;
    Ok(())
}

fn worker_command(tasks_dir: &Path) -> LoTaRResult<Command> {
    // The path lotar was started as, so an upgraded install starts the new
    // build (DEV-361).
    let exe = crate::utils::binary_watch::watched_path().ok_or_else(|| LoTaRError::ValidationError("cannot locate the lotar executable".to_string()))?;
    // A served folder's queue runs in its instance's worker (DEV-1145).
    let tasks_dir = std::path::absolute(crate::services::instance::worker_folder(tasks_dir)).map_err(LoTaRError::IoError)?;
    let mut cmd = Command::new(exe);
    cmd.arg("--tasks-dir").arg(&tasks_dir).arg("agent").arg("worker");
    cmd.env("LOTAR_TASKS_DIR", &tasks_dir);
    // The worker starts the jobs of a served folder with the instance's profiles and limits (DEV-1031).
    if let Some(root) = crate::config::instance::serving(&tasks_dir) {
        cmd.env(crate::config::instance::INSTANCE_DIR_ENV, root);
    }
    for key in AGENT_SESSION_VARS.iter().chain(&[crate::services::trusted_services::KEY_FILE_VAR]) {
        cmd.env_remove(key);
    }
    // Nor is it part of the rule's command or job that starts it (DEV-2594).
    crate::job_env::clear_run_vars(&mut cmd);
    // Not the starting command's folder: a job's worktree is removed while
    // the worker lives on, and every job it starts then fails (DEV-732).
    cmd.current_dir(tasks_dir.parent().unwrap_or(&tasks_dir));
    cmd.stdin(Stdio::null());
    // Its own process group: launchd kills a job's group when the job ends,
    // and the worker would die with the entries it took (DEV-660).
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    if crate::services::agent_env::is_set(crate::services::agent_env::WORKER_VERBOSE) {
        cmd.stdout(Stdio::inherit());
        cmd.stderr(Stdio::inherit());
    } else {
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::null());
    }

    Ok(cmd)
}

/// Starts `cmd` and waits for it on a thread, so a long-lived `lotar serve`
/// collects no defunct workers (DEV-1350, DEV-1388). Returns its pid.
fn spawn_reaped(cmd: &mut Command) -> std::io::Result<u32> {
    let mut child = crate::utils::spawn::spawn(cmd)?;
    let pid = child.id();
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// Marks where the login shell's PATH starts in its output, after anything
/// its profile prints.
const LOGIN_PATH_MARKER: &str = "__LOTAR_LOGIN_PATH__";
const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(5);

/// A worker runs every later job, whoever's `lotar` call started it: an
/// agent's shell or a launchd job can have a short PATH (DEV-731). The
/// entries of the user's login shell PATH that this one lacks go after it.
fn complete_path_from_login_shell() {
    if cfg!(windows) {
        return;
    }
    let Some(shell) = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()) else {
        eprintln!("lotar agent worker: SHELL is not set; jobs keep PATH {}", std::env::var("PATH").unwrap_or_default());
        return;
    };
    let current = std::env::var("PATH").unwrap_or_default();
    match login_shell_path(&shell) {
        Some(login) => {
            let merged = merge_paths(&current, &login);
            if merged != current {
                // SAFETY: only the `lotar agent worker` process gets here,
                // before it starts a thread; the login shell's reader thread
                // has sent its output and only ends now; it doesn't read the
                // environment.
                unsafe { std::env::set_var("PATH", merged) };
            }
        }
        None => eprintln!("lotar agent worker: no PATH from login shell {}; jobs keep PATH {current}", shell.to_string_lossy()),
    }
}

/// The PATH `shell -l` sets, or `None` when it fails or takes too long.
fn login_shell_path(shell: &std::ffi::OsStr) -> Option<String> {
    let mut login = Command::new(shell);
    login.args(["-l", "-c", &format!("printf '%s%s' '{LOGIN_PATH_MARKER}' \"$PATH\"")]);
    let mut child = crate::utils::spawn::spawn(login.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())).ok()?;
    let mut stdout = child.stdout.take()?;
    // The pipe stays open while anything the profile started in the
    // background holds it (DEV-745), so the read gets the same deadline.
    let (sender, output) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out);
        let _ = sender.send(out);
    });
    let deadline = std::time::Instant::now() + LOGIN_SHELL_TIMEOUT;
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let out = output.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).ok()?;
    let path = out.rsplit_once(LOGIN_PATH_MARKER)?.1.trim();
    (status.success() && !path.is_empty()).then(|| path.to_string())
}

/// `current` followed by the entries of `login` it lacks.
fn merge_paths(current: &str, login: &str) -> String {
    let mut entries: Vec<&str> = current.split(':').filter(|entry| !entry.is_empty()).collect();
    for entry in login.split(':') {
        if !entry.is_empty() && !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    entries.join(":")
}

fn queue_file_path(tasks_dir: &Path) -> PathBuf {
    let hash = queue_hash(&canonical_tasks_dir(tasks_dir));
    queue_dir().join(format!("queue-{hash}.json"))
}

/// The runaway-work events sent for `tasks_dir` (DEV-1478), beside its queue.
pub(crate) fn anomaly_state_path(tasks_dir: &Path) -> PathBuf {
    let hash = queue_hash(&canonical_tasks_dir(tasks_dir));
    queue_dir().join(format!("anomalies-{hash}.json"))
}

/// Why the last worker of `tasks_dir` stopped, beside its lock (DEV-1074).
fn worker_error_path(tasks_dir: &Path) -> PathBuf {
    let hash = queue_hash(&canonical_tasks_dir(tasks_dir));
    queue_dir().join(format!("worker-{hash}.error"))
}

/// When the worker's last pass didn't get the machine slot lock (DEV-1207).
fn slot_lock_wait_path(tasks_dir: &Path) -> PathBuf {
    let hash = queue_hash(&canonical_tasks_dir(tasks_dir));
    queue_dir().join(format!("slot-lock-{hash}.wait"))
}

/// Keep the time of the first pass in a row that waited for the machine
/// slot lock in vain; a pass that got it removes it.
fn record_slot_lock_wait(tasks_dir: &Path, waited: bool) {
    let path = slot_lock_wait_path(tasks_dir);
    if !waited {
        let _ = std::fs::remove_file(path);
    } else if !path.exists() {
        let _ = std::fs::write(path, jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string());
    }
}

fn slot_lock_wait(tasks_dir: &Path) -> Option<String> {
    std::fs::read_to_string(slot_lock_wait_path(tasks_dir)).ok().map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
}

fn record_worker_error(tasks_dir: &Path, error: &str) {
    let _ = std::fs::write(worker_error_path(tasks_dir), error);
}

/// A panic in any thread aborts the worker process (release `panic =
/// "abort"`) and its stderr goes nowhere: the hook leaves the panic where the
/// queue shows why the worker stopped, then runs the default hook (DEV-1196).
/// `running`: the folders the worker runs at the time (DEV-1239).
fn install_panic_hook(running: Arc<Mutex<Vec<PathBuf>>>) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let error = panic_error(info);
        let folders = running.lock().map_or_else(|poisoned| poisoned.into_inner().clone(), |folders| folders.clone());
        folders.iter().for_each(|folder| record_worker_error(folder, &error));
        previous(info);
    }));
}

fn panic_error(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let message = payload.downcast_ref::<&str>().copied().or_else(|| payload.downcast_ref::<String>().map(String::as_str)).unwrap_or("(no message)");
    let thread = thread::current();
    let name = thread.name().unwrap_or("unnamed");
    match info.location() {
        Some(at) => format!("panicked in thread {name} at {}:{}: {message}", at.file(), at.line()),
        None => format!("panicked in thread {name}: {message}"),
    }
}

fn clear_worker_error(tasks_dir: &Path) {
    let _ = std::fs::remove_file(worker_error_path(tasks_dir));
}

fn worker_lock_path(tasks_dir: &Path) -> Option<PathBuf> {
    let hash = queue_hash(&canonical_tasks_dir(tasks_dir));
    Some(queue_dir().join(format!("worker-{hash}.lock")))
}

pub fn queue_dir() -> PathBuf {
    crate::services::state_dir::machine().join("agent-queue")
}

/// The tasks folder that keys its queue, lock and state files: resolved
/// through symlinks, or made absolute when it doesn't exist yet, so every
/// spelling of one folder (`.tasks`, its absolute path) shares one queue and a
/// relative path never joins another repo's queue (DEV-887).
pub fn canonical_tasks_dir(tasks_dir: &Path) -> PathBuf {
    crate::services::agent_active_jobs::canonical_once(tasks_dir, || {
        tasks_dir.canonicalize().or_else(|_| std::path::absolute(tasks_dir)).unwrap_or_else(|_| tasks_dir.to_path_buf())
    })
}

pub fn queue_hash(tasks_dir: &Path) -> String {
    let raw = tasks_dir.to_string_lossy();
    let hash = blake3::hash(raw.as_bytes());
    hash.to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "machine")]
    use crate::services::{
        disk_gate::DiskHold,
        memory_gate::{Gate, MemoryHold},
    };
    use std::env;
    use tempfile::tempdir;

    /// What each entry waits for, as `agent queue` says it.
    fn entries_wait_for(
        tasks_dir: &Path,
        state: WorkerState,
        pending: &[AgentQueueEntry],
        taken: &[AgentQueueEntry],
        pauses: &[QueuePause],
        holds: &[Hold],
        check_hosts: bool,
    ) -> Vec<String> {
        entries_waits(tasks_dir, state, pending, taken, pauses, holds, check_hosts).into_iter().map(|(why, _)| why).collect()
    }

    #[test]
    fn merge_paths_appends_missing_login_entries() {
        assert_eq!(
            merge_paths("/opt/homebrew/bin:/opt/homebrew/bin:/usr/bin", "/a/.cargo/bin:/usr/bin::/opt/homebrew/bin"),
            "/opt/homebrew/bin:/opt/homebrew/bin:/usr/bin:/a/.cargo/bin"
        );
        assert_eq!(merge_paths("", "/usr/bin"), "/usr/bin");
    }

    /// DEV-2594: a rule's `run` command can start the worker, whose later
    /// jobs are not that rule's.
    #[test]
    fn a_worker_starts_without_the_variables_of_the_command_that_starts_it() {
        let dir = tempdir().unwrap();
        let _vars = [("LOTAR_AUTOMATION_EVENT", "updated"), ("LOTAR_TICKET_ID", "TP-1"), ("LOTAR_AGENT_JOB_ID", "job-1"), ("LOTAR_TICKET_STATUS", "Done")]
            .map(|(name, value)| EnvGuard::set(name, value));
        let cmd = worker_command(&dir.path().join(".tasks")).unwrap();
        for name in crate::job_env::RUN_VARS {
            assert!(cmd.get_envs().any(|(key, value)| key == name && value.is_none()), "the worker inherits {name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_started_worker_is_reaped_when_it_exits() {
        let pid = spawn_reaped(&mut Command::new("true")).expect("spawn true");
        let pid = i32::try_from(pid).expect("pid");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        // SAFETY: signal 0 only checks that the pid exists; an unreaped child stays a zombie that it still finds.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(std::time::Instant::now() < deadline, "the exited worker {pid} was never reaped (DEV-1388)");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// DEV-1129: tests write job records and queue files to the process's
    /// scratch folder, never to the machine's real queue that running lotar
    /// processes read.
    #[test]
    fn tests_never_use_the_machines_real_queue_dir() {
        let dir = queue_dir();
        assert!(dir.starts_with(env::temp_dir()), "the test environment's queue dir {} is outside the test scratch", dir.display());
        if let Some(cache) = dirs::cache_dir() {
            assert!(!dir.starts_with(cache.join("lotar")), "the test environment uses the real queue dir {}", dir.display());
        }
    }

    /// DEV-1196: a panic in any worker thread leaves its message and place
    /// where the queue shows why the worker stopped.
    #[test]
    fn a_panic_in_a_worker_thread_is_recorded_as_the_worker_error() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", &dir.path().join("queue").to_string_lossy());
        std::fs::create_dir_all(queue_dir()).unwrap();
        let tasks = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        install_panic_hook(Arc::new(Mutex::new(vec![tasks.clone()])));

        let joined = thread::Builder::new().name("job-reader".into()).spawn(|| panic!("invalid time")).unwrap().join();
        let _ = std::panic::take_hook();

        assert!(joined.is_err());
        let error = AgentQueueService::worker_error(&tasks).expect("worker error");
        assert!(error.starts_with("panicked in thread job-reader at "), "{error}");
        assert!(error.contains("agent_queue_service.rs:") && error.ends_with(": invalid time"), "{error}");
    }

    struct EnvGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let prev = env::var(key).ok();
            unsafe {
                env::set_var(key, value);
            }
            Self { key, prev }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            if let Some(prev) = self.prev.take() {
                unsafe {
                    env::set_var(self.key, prev);
                }
            } else {
                unsafe {
                    env::remove_var(self.key);
                }
            }
        }
    }

    #[test]
    fn queued_entries_keep_the_runs_model_and_effort() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();

        let req = AgentJobCreateRequest {
            ticket_id: "TEST-1".to_string(),
            prompt: "hello".to_string(),
            agent: Some("implement".to_string()),
            model: Some("haiku".to_string()),
            effort: Some("low".to_string()),
            ..Default::default()
        };
        assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        let entries = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(entries[0].model.as_deref(), Some("haiku"));
        assert_eq!(entries[0].effort.as_deref(), Some("low"));

        // Entries written before these fields existed still load.
        let legacy: AgentQueueEntry = serde_json::from_str(r#"{"ticket_id":"TEST-2","agent":"a","prompt":"p","queued_at":"now","attempts":0}"#).unwrap();
        assert!(legacy.model.is_none() && legacy.effort.is_none());
    }

    /// The machine's check lock on a port of the test's own, free unless
    /// the test holds it, and no lock held by the run that started the tests.
    /// One core (DEV-1078), so the lock takes only the port after it too:
    /// both in a block no other test picks, so a port one test holds is
    /// never another's core (an ephemeral port often was, DEV-1137).
    /// Its line's folder goes with it: queued merges keep files there (DEV-1192).
    #[cfg(feature = "machine")]
    fn own_check_lock() -> (u16, ([EnvGuard; 3], LineFolder)) {
        let port = crate::services::agent_job_service::free_test_port();
        (
            port,
            (
                [
                    EnvGuard::set("LOTAR_CHECK_LOCK_PORT", &port.to_string()),
                    EnvGuard::set("LOTAR_CHECK_LOCK_HELD", "0"),
                    EnvGuard::set("LOTAR_CHECK_LOCK_CORES", "1"),
                ],
                LineFolder(std::path::PathBuf::from(format!("/tmp/lotar-check-lock-{port}"))),
            ),
        )
    }

    /// A test check lock's line folder, removed when the test ends.
    #[cfg(feature = "machine")]
    struct LineFolder(std::path::PathBuf);

    #[cfg(feature = "machine")]
    impl Drop for LineFolder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// DEV-1076: a merge entry that would wait for the check lock stays
    /// queued, holding no slot, and says whom it waits for; the entries
    /// after it start meanwhile. Once the lock is free it starts, and a
    /// second merge waits for the first to take the lock.
    #[test]
    #[cfg(feature = "machine")]
    fn a_merge_entry_waits_queued_while_the_check_lock_is_taken() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (port, _lock) = own_check_lock();
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        for (ticket, agent) in [("TEST-1", "implement"), ("TEST-2", "merge"), ("TEST-3", "merge")] {
            let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some(agent.into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }
        let holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true);
        let why_of = |ticket: &str| why[pending.iter().position(|entry| entry.ticket_id == ticket).unwrap()].clone();
        assert_eq!(why_of("TEST-2"), "waiting for the machine's check lock, held by another check run", "{why:?}");
        assert_eq!(why_of("TEST-3"), why_of("TEST-2"));
        assert_eq!(why_of("TEST-1"), "starting with the worker's next round");
        // Both hold a merge: the listing names the check lock first (DEV-2505).
        crate::services::agent_active_jobs::mark_merge_slot(&tasks_dir, "job-9", "TEST-9");
        assert_eq!(entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true), why);
        crate::services::agent_active_jobs::clear_merge_slot(&tasks_dir, "job-9");
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-1"], "the merges hold no slot while they wait");

        drop(holder);
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true);
        let why_of = |ticket: &str| why[pending.iter().position(|entry| entry.ticket_id == ticket).unwrap()].clone();
        assert_eq!(why_of("TEST-2"), "starting with the worker's next round");
        assert_eq!(why_of("TEST-3"), "waiting for the machine's check lock: the merge of TEST-2 starts before it");
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-2"], "one merge a round, in queue order");
    }

    /// DEV-2243: a merge that an earlier one's run checked starts before the
    /// repository's other merges, and while others hold the check lock.
    #[test]
    #[cfg(feature = "machine")]
    fn a_merge_checked_in_a_group_starts_first_without_the_check_lock() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (port, _lock) = own_check_lock();
        let root = dir.path().join("repo");
        let tasks_dir = root.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let git = |args: &[&str]| {
            let identity = ["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgSign=false"];
            let output = std::process::Command::new("git").args(identity).args(args).current_dir(&root).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&["branch", "agent/TEST-3"]);
        let head = git(&["rev-parse", "HEAD"]);
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "agent:\n  merge:\n    checks: [npm test]\nagents:\n  merge:\n    runner: claude\n",
        )
        .unwrap();
        for ticket in ["TEST-2", "TEST-3"] {
            let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some("merge".into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }
        let record = crate::services::agent_active_jobs::MergeGroupCheck {
            tip: head.clone(),
            commit: head.clone(),
            onto: head.clone(),
            checked: head,
            tickets: vec!["TEST-1".into(), "TEST-3".into()],
            checks: vec!["npm test".into()],
        };
        crate::services::agent_active_jobs::note_merge_group_check(&tasks_dir, "TEST-3", &record);
        let waits = || {
            let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
            entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true)
        };

        let holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        assert_eq!(waits(), ["waiting for the machine's check lock, held by another check run", "starting with the worker's next round"]);
        drop(holder);
        assert_eq!(waits()[1], "starting with the worker's next round");
        assert!(waits()[0].contains("the merge of TEST-3"), "{:?}", waits());
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-3"]);
    }

    /// DEV-2205: a merge whose checks run on GitHub Actions takes no check lock;
    /// its entry waits queued for the repository's merge slot, whichever lotar
    /// process holds it, and the entries after it start meanwhile. One
    /// merge of the repository starts a round.
    #[test]
    fn a_merge_entry_waits_queued_while_a_merge_of_its_repository_holds_the_slot() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (tasks_dir, other) = (dir.path().join("one/.tasks"), dir.path().join("two/.tasks"));
        for folder in [&tasks_dir, &other] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::create_dir_all(folder.with_file_name(".git")).unwrap();
        }
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "agent:\n  merge:\n    checks: [npm test]\n    ci:\n      workflow: ci.yml\nagents:\n  merge:\n    runner: claude\n  implement:\n    runner: claude\n",
        )
        .unwrap();
        for (ticket, agent) in [("TEST-1", "merge"), ("TEST-2", "merge"), ("TEST-3", "implement")] {
            let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some(agent.into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }
        let waits = || {
            let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
            entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true)
        };
        let taken = || dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect::<Vec<_>>();
        crate::services::agent_active_jobs::mark_merge_slot(&other, "job-8", "TWO-1");
        crate::services::agent_active_jobs::mark_merge_slot(&tasks_dir, "job-9", "TEST-9");
        let slot = "waiting for the merge of TEST-9 to end: a repository's merges land one at a time";
        assert_eq!(waits(), [slot, slot, "starting with the worker's next round"]);
        assert_eq!(taken(), ["TEST-3"]);

        crate::services::agent_active_jobs::clear_merge_slot(&tasks_dir, "job-9");
        // TEST-3, taken, leads the list until its job runs.
        assert_eq!(
            waits()[1..],
            ["starting with the worker's next round", "waiting for the merge of TEST-1, which starts before it: a repository's merges land one at a time"]
        );
        assert_eq!(taken(), ["TEST-1"]);
    }

    /// DEV-1326: the queue overview the Agents page reads names the check
    /// lock's holder while one holds it, and its open pauses.
    #[test]
    #[cfg(feature = "machine")]
    fn the_overview_names_the_check_lock_holder_and_the_pauses() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (port, _lock) = own_check_lock();
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        assert!(AgentQueueService::overview(&tasks_dir).unwrap().to_api().check_lock.is_none(), "the lock is free");

        let holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        AgentQueueService::hold_provider(&tasks_dir, "claude", "2099-01-01T00:00:00Z").unwrap();
        let queue = AgentQueueService::overview(&tasks_dir).unwrap().to_api();
        assert_eq!(queue.check_lock.map(|lock| lock.held_by).as_deref(), Some("another check run"));
        assert_eq!(queue.pauses.len(), 1, "{:?}", queue.pauses);
        assert_eq!((queue.pauses[0].reason.as_str(), queue.pauses[0].provider.as_deref()), ("usage", Some("claude")));
        assert_eq!(queue.pauses[0].next_try_at, "2099-01-01T00:00:00+00:00");
        assert!(AgentQueueService::external_overview(&tasks_dir).unwrap().to_api().check_lock.is_none(), "another folder's queue leaves the Mac's out");
        drop(holder);
        assert!(AgentQueueService::overview(&tasks_dir).unwrap().to_api().check_lock.is_none());
    }

    /// DEV-1192: while a merge job runs, the next queued merge waits for it
    /// without joining the check lock's line, so its file can't go ahead of
    /// the running merge's checks (whose own file went stale during its
    /// rebase and install) and hold them until the wait gives up.
    #[test]
    #[cfg(feature = "machine")]
    fn a_queued_merge_joins_the_check_lock_line_only_when_no_merge_job_runs() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (port, _lock) = own_check_lock();
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        for ticket in ["TEST-2", "TEST-3"] {
            let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some("merge".into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }
        let running: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
            "job_id": "job-2", "ticket_id": "TEST-2", "runner": "claude", "agent": "merge", "owner_pid": std::process::id(),
            "child_pid": std::process::id(), "started_at": "2026-12-09T00:00:00Z", "merge": true,
        }))
        .unwrap();
        crate::services::agent_active_jobs::register(&tasks_dir, &running);
        let line = std::path::PathBuf::from(format!("/tmp/lotar-check-lock-{port}"));
        let merge_files = || {
            std::fs::read_dir(&line)
                .map(|items| items.flatten().filter_map(|item| item.file_name().into_string().ok()).filter(|name| name.contains("-merge-")).collect())
                .unwrap_or_else(|_| Vec::<String>::new())
        };

        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert!(taken.is_empty(), "TEST-2 runs and TEST-3 waits for it: {taken:?}");
        assert_eq!(
            AgentJobService::merge_waits_for_check_lock(&tasks_dir, "TEST-3", false, true).as_deref(),
            Some("waiting for the merge job job-2 of TEST-2 to end: one merge at a time takes the machine's check lock")
        );
        assert_eq!(merge_files(), Vec::<String>::new(), "no queued merge in line ahead of TEST-2's checks");

        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-2");
        assert_eq!(AgentJobService::merge_waits_for_check_lock(&tasks_dir, "TEST-3", false, true), None, "the lock is free");
        let joined = merge_files();
        assert!(joined.len() == 1 && joined[0].ends_with("-merge-TEST-3"), "once only the lock holds it, it joins: {joined:?}");
    }

    /// DEV-1192: a merge held by anything but the check lock (a memory
    /// hold, a full slot, a queue pause) doesn't keep a place in the lock's
    /// line, so check runs that start meanwhile don't wait behind it while
    /// the lock is free; once only the lock holds it, it joins.
    #[test]
    #[cfg(feature = "machine")]
    fn a_merge_held_by_more_than_the_check_lock_keeps_no_place_in_its_line() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (port, _lock) = own_check_lock();
        let line = std::path::PathBuf::from(format!("/tmp/lotar-check-lock-{port}"));
        let merge_files = || {
            std::fs::read_dir(&line)
                .map(|items| items.flatten().filter_map(|item| item.file_name().into_string().ok()).filter(|name| name.contains("-merge-")).collect())
                .unwrap_or_else(|_| Vec::<String>::new())
        };
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        // lotar's own merge: it waits for this machine's lock wherever it runs.
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "agent:\n  worktree:\n    max_parallel_jobs: 1\n  merge:\n    checks: [npm test]\nagents:\n  merge:\n    runner: t3\n",
        )
        .unwrap();
        let merge = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "p".into(), agent: Some("merge".into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(&tasks_dir, merge.clone()).unwrap());

        assert!(dequeue_startable(&tasks_dir, &[memory_hold().launch_hold()]).unwrap().is_empty(), "the memory hold keeps it");
        assert_eq!(merge_files(), Vec::<String>::new(), "held by memory: no place in line");

        let other: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
            "job_id": "job-9", "ticket_id": "TEST-9", "runner": "claude", "agent": "fix", "owner_pid": std::process::id(),
            "child_pid": std::process::id(), "started_at": "2026-12-09T00:00:00Z",
        }))
        .unwrap();
        crate::services::agent_active_jobs::register(&tasks_dir, &other);
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "the only slot is taken");
        assert_eq!(merge_files(), Vec::<String>::new(), "held by a full slot: no place in line");
        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-9");

        let holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "the lock is held");
        let joined = merge_files();
        assert!(joined.len() == 1 && joined[0].ends_with("-merge-TEST-1"), "only the lock holds it: it joins: {joined:?}");
        drop(holder);

        // The lock is free, so a merge nothing else held would join and start.
        AgentQueueService::pause(&tasks_dir, PauseReason::Disk, None, "No space left on device", "job-1", &AgentQueueEntry::retry_of(&merge, None, None))
            .unwrap();
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "the pause holds it until its next try");
        // That look gave up the place it had (DEV-1791); the next one takes none.
        std::fs::remove_dir_all(&line).unwrap();
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "the pause still holds it");
        assert_eq!(merge_files(), Vec::<String>::new(), "held by a pause: no place in line");
    }

    /// DEV-1791: while a hold on another provider keeps the worker from
    /// looking at the unchanged queue, or a pass is slow, the merge that waits
    /// for the check lock keeps its place in line; once it leaves the queue
    /// or something else holds it too, its file goes stale.
    #[test]
    #[cfg(feature = "machine")]
    fn a_queued_merge_keeps_its_place_in_line_while_the_held_queue_is_not_looked_at() {
        use std::time::SystemTime;
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (port, _lock) = own_check_lock();
        let line = std::path::PathBuf::from(format!("/tmp/lotar-check-lock-{port}"));
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let merge = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "p".into(), agent: Some("merge".into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(&tasks_dir, merge.clone()).unwrap());
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-01-01T00:00:00Z").unwrap();
        let holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        let looks = || held_looks::LOOKS.with(std::cell::Cell::get);
        let file = || std::fs::read_dir(&line).unwrap().flatten().next().unwrap().path();
        // As a minute without a look leaves the file; whether it is fresh again soon.
        let old = || SystemTime::now() - std::time::Duration::from_secs(60);
        let touched_again = |file: &Path, wait: std::time::Duration| {
            File::options().write(true).open(file).unwrap().set_modified(old()).unwrap();
            let end = std::time::Instant::now() + wait;
            loop {
                let fresh = std::fs::metadata(file).unwrap().modified().unwrap() > old() + std::time::Duration::from_secs(30);
                if fresh || std::time::Instant::now() >= end {
                    return fresh;
                }
                thread::sleep(Duration::from_millis(20));
            }
        };
        let (soon, never) = (std::time::Duration::from_secs(10), std::time::Duration::from_millis(500));

        AgentQueueService::worker_pass(&tasks_dir, false).unwrap();
        let place = file();
        let before = looks();
        AgentQueueService::worker_pass(&tasks_dir, false).unwrap();
        assert_eq!(looks(), before, "the unchanged held queue is not looked at again");
        assert!(touched_again(&place, soon), "the merge's file stays fresh without a look");
        std::fs::remove_file(&place).unwrap();
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty());
        assert_eq!(file(), place, "a file another run removed as stale comes back in the same place");
        drop(holder);
        assert_eq!(
            crate::services::check_gate::gate().waits("OTHER-1", Some(1), false, true).as_deref(),
            Some("waiting for the machine's check lock, lotar's queued merge of TEST-1 (it waits in the agent queue) waits for it first"),
            "a run that joins later waits behind it"
        );

        // It leaves the queue: no look needed.
        with_locked_queue(&tasks_dir, |state| state.pending.clear()).unwrap();
        // A touch already under way may still land once.
        assert!((0..5).any(|_| !touched_again(&place, never)), "a merge that left the queue gives its place up");

        // Another hold keeps it too: the next look gives the place up.
        let holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        std::fs::remove_dir_all(&line).unwrap();
        assert!(AgentQueueService::enqueue(&tasks_dir, merge).unwrap());
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty());
        let place = file();
        assert!(touched_again(&place, soon), "it waits for the lock again");
        assert!(dequeue_startable(&tasks_dir, &[memory_hold().launch_hold()]).unwrap().is_empty());
        assert!(!touched_again(&place, never), "held by memory too: no place in line");

        // It starts: its job has the place, the queue keeps none.
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty());
        let place = file();
        drop(holder);
        assert_eq!(dequeue_startable(&tasks_dir, &[]).unwrap().len(), 1, "the lock is free");
        assert!(!touched_again(&place, never), "a merge that started is not kept in line by the queue");
    }

    /// DEV-1800: the folder keeps one place in the check lock's line: a merge
    /// queued ahead of the one that waited takes it over, as does the next
    /// one when something else holds the first. A merge that left the queue
    /// or started passes nothing on.
    #[test]
    #[cfg(feature = "machine")]
    fn a_merge_queued_ahead_takes_over_its_folders_place_in_line() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (port, _lock) = own_check_lock();
        let line = std::path::PathBuf::from(format!("/tmp/lotar-check-lock-{port}"));
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let entry = |ticket: &str| AgentQueueEntry {
            agent: "merge".into(),
            ..AgentQueueEntry::retry_of(&AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), ..Default::default() }, None, None)
        };
        let queue = |tickets: &[&str]| with_locked_queue(&tasks_dir, |state| state.pending = tickets.iter().map(|ticket| entry(ticket)).collect()).unwrap();
        let look = || assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "the lock is held");
        let files = || {
            let mut names: Vec<String> = std::fs::read_dir(&line).unwrap().flatten().filter_map(|item| item.file_name().into_string().ok()).collect();
            names.sort();
            names
        };
        let holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();

        queue(&["TEST-1"]);
        look();
        let first = files();
        assert!(first.len() == 1 && first[0].ends_with("-merge-TEST-1"), "{first:?}");
        let since = first[0].split('-').next().unwrap().to_string();
        let place = |ticket: &str| vec![format!("{since}-0000000000-merge-{ticket}")];
        // Another repository's run joins the line behind it.
        thread::sleep(Duration::from_millis(5));
        let gate = crate::services::check_gate::gate();
        assert!(gate.waits("OTHER-1", Some(1), false, true).is_some());
        let other = files().pop().unwrap();
        let ours = || files().into_iter().filter(|name| *name != other).collect::<Vec<_>>();

        queue(&["TEST-2", "TEST-1"]);
        look();
        assert_eq!(ours(), place("TEST-2"), "the merge queued ahead has the folder's place, its only one");
        assert_eq!(std::fs::read_to_string(line.join(&ours()[0])).unwrap(), "lotar's queued merge of TEST-2 (it waits in the agent queue)");
        // Longer than the thread's touches take: none brings the old file back.
        thread::sleep(Duration::from_millis(300));
        assert_eq!(ours(), place("TEST-2"), "the touches keep the new file only");

        // Something else holds the first one (its failed start waits): the next has the place meanwhile.
        let retry_at = Some(FailedStart { retry_at: "2099-01-01T00:00:00Z".into(), error: "no".into() });
        with_locked_queue(&tasks_dir, |state| state.pending[0].failed_start = retry_at.clone()).unwrap();
        look();
        assert_eq!(ours(), place("TEST-1"));
        with_locked_queue(&tasks_dir, |state| state.pending[0].failed_start = None).unwrap();
        look();
        assert_eq!(ours(), place("TEST-2"), "and gives it back");

        // It leaves the queue: the next merge joins at the end.
        queue(&["TEST-1"]);
        look();
        let joined = ours();
        assert!(joined.len() == 1 && joined[0].ends_with("-merge-TEST-1") && joined[0] > other, "at the end of the line: {joined:?} after {other}");

        // It starts: its file stays for its job, and the next merge joins behind it.
        std::fs::remove_file(line.join(&other)).unwrap();
        thread::sleep(Duration::from_millis(5));
        drop(holder);
        queue(&["TEST-1", "TEST-3"]);
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1"]);
        assert_eq!(files(), joined, "the place is its job's");
        look();
        let after = files();
        assert!(after.len() == 2 && after[0] == joined[0] && after[1].ends_with("-merge-TEST-3"), "{after:?} after {joined:?}");
    }

    /// DEV-1137: a merge the agent host takes runs its checks under the
    /// host's lock, so it doesn't wait for this machine's; on this machine, or
    /// when lotar's own merge runs `agent.merge.checks` here first, it
    /// waits as before (DEV-1076).
    #[test]
    #[cfg(feature = "machine")]
    fn a_merge_on_the_agent_host_does_not_wait_for_the_macs_check_lock() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (port, _lock) = own_check_lock();
        let dyson = crate::config::types::AgentHostConfig {
            ssh: "dyson".into(),
            t3_environment: "dyson".into(),
            max_jobs: 2,
            hours: None,
            timezone: Some("UTC".into()),
            wake: None,
            repos: Vec::new(),
            note: None,
        };
        crate::services::agent_hosts::fake_host("merge", "dyson", dyson);
        crate::services::agent_hosts::fake_probe("dyson", crate::services::agent_hosts::Probe::Ready);
        let enqueue = |tasks_dir: &Path, config: &str| {
            std::fs::create_dir_all(tasks_dir).unwrap();
            std::fs::write(crate::utils::paths::global_config_path(tasks_dir), config).unwrap();
            let req = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "p".into(), agent: Some("merge".into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(tasks_dir, req).unwrap());
        };
        let _holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();

        let tasks_dir = dir.path().join("tasks");
        enqueue(&tasks_dir, "agents:\n  merge:\n    runner: t3\n");
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true);
        assert_eq!(why, ["waiting for the machine's check lock, held by another check run"], "on this machine it waits");
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "a lock wait alone doesn't send it to the host");
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[memory_hold().launch_hold()]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-1"], "the Mac is held: dyson takes it, whatever this machine's lock");
        assert_eq!(crate::services::agent_hosts::take_reserved("TEST-1").map(|placement| placement.name).as_deref(), Some("dyson"));

        // lotar's own merge runs its checks on this machine before the agent.
        let tasks_dir = dir.path().join("own-merge").join("tasks");
        enqueue(&tasks_dir, "agents:\n  merge:\n    runner: t3\nagent:\n  merge:\n    checks: [npm test]\n");
        let hold = memory_hold().launch_hold();
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], std::slice::from_ref(&hold), true);
        assert_eq!(why, [waiting_text(&hold)], "the listing names no host either (DEV-2506)");
        assert!(dequeue_startable(&tasks_dir, &[memory_hold().launch_hold()]).unwrap().is_empty(), "it waits for this machine's lock");
        assert!(crate::services::agent_hosts::take_reserved("TEST-1").is_none(), "no placement either");
    }

    /// DEV-837: while the disk gate holds, only merge entries start: a
    /// merge frees its ticket's worktree.
    #[test]
    #[cfg(feature = "machine")]
    fn under_the_disk_floor_only_merge_entries_start() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _lock = own_check_lock();
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        for (ticket, agent) in [("TEST-1", "implement"), ("TEST-2", "merge")] {
            let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some(agent.into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let disk =
            DiskHold { reason: "41.5 GB free on the job worktrees' disk, under the floor of 60 GB".into(), since: "2026-11-25T00:00:00Z".parse().unwrap() };
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[disk.launch_hold()], true);
        // The merge ranks before the fix (DEV-786): look the entries up by ticket.
        let why_of = |ticket: &str| &why[pending.iter().position(|entry| entry.ticket_id == ticket).unwrap()];
        assert!(why_of("TEST-1").starts_with("waiting for disk space: "), "{why:?}");
        assert!(!why_of("TEST-2").contains("disk"), "{why:?}");

        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[disk_hold()]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-2"]);
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-1"], "the held entry starts once the disk gate opens");
    }

    #[test]
    #[cfg(feature = "machine")]
    fn while_memory_or_cpu_holds_only_entries_with_an_agent_host_leave_the_queue() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _lock = own_check_lock();
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        for (ticket, agent) in [("TEST-1", "implement"), ("TEST-2", "merge")] {
            let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some(agent.into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }
        // No profile has a host: nothing starts, merges included (DEV-978).
        assert!(dequeue_startable(&tasks_dir, &[memory_hold().launch_hold()]).unwrap().is_empty());
        assert_eq!(AgentQueueService::list_pending(&tasks_dir).unwrap().len(), 2, "both stay queued");
        assert_eq!(dequeue_startable(&tasks_dir, &[]).unwrap().len(), 2, "both start once the gate opens");
    }

    /// DEV-1266: a CPU-only hold lets a `light` profile's entry start on
    /// this machine and keeps the others queued, each saying it waits for CPU;
    /// a memory hold keeps them all.
    #[test]
    #[cfg(feature = "machine")]
    fn a_cpu_hold_starts_light_entries_and_holds_the_others() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(crate::utils::paths::global_config_path(&tasks_dir), "agents:\n  fix:\n    runner: t3\n  triage:\n    runner: t3\n    light: true\n")
            .unwrap();
        for (ticket, agent) in [("TEST-1", "fix"), ("TEST-2", "triage")] {
            let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some(agent.into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let cpu = MemoryHold { reason: "load average 70.8".into(), since: "2026-12-09T08:15:00Z".parse().unwrap(), gate: Gate::Cpu };
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[cpu.launch_hold()], true);
        assert_eq!(why, ["waiting for CPU: load average 70.8 (held since 2026-12-09T08:15:00Z)", "starting with the worker's next round"]);
        assert!(dequeue_startable(&tasks_dir, &[memory_hold().launch_hold()]).unwrap().is_empty(), "memory holds every entry");
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[cpu.launch_hold()]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-2"], "the light entry starts, the fix entry waits");
    }

    /// DEV-978: while memory or CPU holds the Mac, an entry whose profile
    /// has an agent host goes there, free local slots or not; a Mac-only
    /// entry stays queued, and the listing says what each waits for. While
    /// the disk is held, every non-merge entry stays queued.
    #[test]
    #[cfg(feature = "machine")]
    fn while_the_mac_is_held_entries_with_a_host_go_there_and_others_wait() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(crate::utils::paths::global_config_path(&tasks_dir), "agents:\n  fix:\n    runner: t3\n  review:\n    runner: t3\n").unwrap();
        let dyson = crate::config::types::AgentHostConfig {
            ssh: "dyson".into(),
            t3_environment: "dyson".into(),
            max_jobs: 1,
            hours: None,
            timezone: Some("UTC".into()),
            wake: None,
            repos: Vec::new(),
            note: None,
        };
        crate::services::agent_hosts::fake_host("fix", "dyson", dyson);
        crate::services::agent_hosts::fake_probe("dyson", crate::services::agent_hosts::Probe::Ready);
        for (ticket, agent) in [("TEST-1", "fix"), ("TEST-2", "review"), ("TEST-3", "fix")] {
            let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some(agent.into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }

        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let hold = MemoryHold { reason: "load 70.0 over 56".into(), since: "2026-12-01T19:35:00Z".parse().unwrap(), gate: Gate::Cpu };
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[hold.launch_hold()], true);
        let held = "waiting for CPU: load 70.0 over 56 (held since 2026-12-01T19:35:00Z)";
        let why_of = |ticket: &str| why[pending.iter().position(|entry| entry.ticket_id == ticket).unwrap()].clone();
        assert_eq!(why_of("TEST-1"), "starting on dyson with the worker's next round");
        assert_eq!(why_of("TEST-2"), held, "a Mac-only entry");
        assert_eq!(why_of("TEST-3"), format!("{held}; dyson: 1 of max_jobs 1 running"));

        // Short of disk, an entry with a host waits too: its worktree is
        // set up on this machine first, which a full disk would fail.
        let disk = DiskHold { reason: "41.5 GB free, under the floor of 60 GB".into(), since: hold.since };
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[hold.launch_hold(), disk.launch_hold()], true);
        assert_eq!(why[pending.iter().position(|entry| entry.ticket_id == "TEST-1").unwrap()], held, "no host while the disk is held");
        assert!(dequeue_startable(&tasks_dir, &[memory_hold().launch_hold(), disk_hold()]).unwrap().is_empty(), "nothing leaves the queue");
        assert!(dequeue_startable(&tasks_dir, &[disk_hold()]).unwrap().is_empty());
        assert!(crate::services::agent_hosts::take_reserved("TEST-1").is_none(), "no placement either");

        // No slot limit here: only the hold keeps the entries off this machine.
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[memory_hold().launch_hold()]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-1"], "the host's one slot; the Mac-only entry stays");
        assert_eq!(crate::services::agent_hosts::take_reserved("TEST-1").map(|placement| placement.name).as_deref(), Some("dyson"));

        // The host is asleep: the listing says so and wakes nothing.
        crate::services::agent_hosts::fake_probe("dyson", crate::services::agent_hosts::Probe::Down("ssh: connect timed out".into()));
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[hold.launch_hold()], true);
        let test_3 = pending.iter().position(|entry| entry.ticket_id == "TEST-3").unwrap();
        assert_eq!(why[test_3], format!("{held}; dyson: ssh: connect timed out"));
    }

    /// DEV-2506: while memory holds the Mac, an entry that a retry time, a
    /// running job, a thread or a merge slot keeps queued doesn't say its
    /// agent host takes it, and the worker's round doesn't send it there.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2506_a_held_entry_something_else_keeps_queued_names_no_host() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _lock = own_check_lock();
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::create_dir_all(queue_dir()).unwrap();
        std::fs::write(crate::utils::paths::global_config_path(&tasks_dir), "agents:\n  fix:\n    runner: t3\n  merge:\n    runner: t3\n").unwrap();
        let dyson = crate::config::types::AgentHostConfig {
            ssh: "dyson".into(),
            t3_environment: "dyson".into(),
            max_jobs: 9,
            hours: None,
            timezone: Some("UTC".into()),
            wake: None,
            repos: Vec::new(),
            note: None,
        };
        crate::services::agent_hosts::fake_host("fix", "dyson", dyson.clone());
        crate::services::agent_hosts::fake_host("merge", "dyson", dyson);
        crate::services::agent_hosts::fake_probe("dyson", crate::services::agent_hosts::Probe::Ready);
        let hold = memory_hold().launch_hold();
        let listed = |pending: &[AgentQueueEntry]| entries_wait_for(&tasks_dir, WorkerState::Active, pending, &[], &[], std::slice::from_ref(&hold), true);
        let started = |pending: &[AgentQueueEntry]| -> Vec<String> {
            with_locked_queue(&tasks_dir, |state| state.pending = pending.to_vec()).unwrap();
            dequeue_startable(&tasks_dir, std::slice::from_ref(&hold)).unwrap().into_iter().map(|entry| entry.ticket_id).collect()
        };
        let held = waiting_text(&hold);
        let on_host = "starting on dyson with the worker's next round";
        let fix = |ticket: &str| AgentQueueEntry { agent: "fix".into(), ..entry(ticket) };
        let merge = |ticket: &str| AgentQueueEntry { agent: "merge".into(), ..entry(ticket) };

        let failed = FailedStart { retry_at: "2999-01-01T00:00:00Z".into(), error: "runner missing".into() };
        let retry = [AgentQueueEntry { failed_start: Some(failed), ..fix("TEST-1") }];
        assert_eq!(listed(&retry), [held.as_str()], "a retry time");
        assert!(started(&retry).is_empty());

        running_record(&tasks_dir, "job-2", "TEST-2", &serde_json::json!({}));
        assert_eq!(listed(&[fix("TEST-2")]), [held.as_str()], "a running job");
        assert!(started(&[fix("TEST-2")]).is_empty());
        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-2");

        // The round asks T3 Code's runner for its thread, which no test here has.
        let thread = [AgentQueueEntry { held_by: Some("thread-1".into()), held_by_until: Some("2999-01-01T00:00:00Z".into()), ..fix("TEST-3") }];
        assert_eq!(listed(&thread), [held.as_str()], "a thread");

        crate::services::agent_active_jobs::mark_merge_slot(&tasks_dir, "job-9", "TEST-9");
        assert_eq!(listed(&[merge("TEST-4")]), [held.as_str()], "a taken merge slot");
        assert!(started(&[merge("TEST-4")]).is_empty());
        crate::services::agent_active_jobs::clear_merge_slot(&tasks_dir, "job-9");

        // Nothing else holds these: the host takes them, but one merge at a time.
        let free = [merge("TEST-5"), merge("TEST-6"), fix("TEST-7")];
        assert_eq!(listed(&free), [on_host, held.as_str(), on_host], "the first merge takes the slot");
        assert_eq!(started(&free), ["TEST-5", "TEST-7"]);
    }

    /// DEV-978 review: a placement counts once on its host, so a host with
    /// two free slots takes two held entries in the same round.
    #[test]
    #[cfg(feature = "machine")]
    fn a_held_round_fills_every_free_host_slot() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(crate::utils::paths::global_config_path(&tasks_dir), "agents:\n  fix:\n    runner: t3\n").unwrap();
        let dyson = crate::config::types::AgentHostConfig {
            ssh: "dyson".into(),
            t3_environment: "dyson".into(),
            max_jobs: 2,
            hours: None,
            timezone: Some("UTC".into()),
            wake: None,
            repos: Vec::new(),
            note: None,
        };
        crate::services::agent_hosts::fake_host("fix", "dyson", dyson);
        crate::services::agent_hosts::fake_probe("dyson", crate::services::agent_hosts::Probe::Ready);
        for ticket in ["TEST-1", "TEST-2", "TEST-3"] {
            let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some("fix".into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }

        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[memory_hold().launch_hold()]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-1", "TEST-2"], "both host slots in one round; the third waits");
        for ticket in ["TEST-1", "TEST-2"] {
            assert!(crate::services::agent_hosts::take_reserved(ticket).is_some_and(|placement| placement.name == "dyson"));
        }
    }

    /// A memory hold, as the queue worker reads it.
    #[cfg(feature = "machine")]
    fn memory_hold() -> MemoryHold {
        MemoryHold { reason: "swap 9.5 of 10.0 GB used".into(), since: "2026-12-01T19:35:00Z".parse().unwrap(), gate: Gate::Memory }
    }

    /// A disk hold, as the launch gates give it (DEV-1212).
    #[cfg(feature = "machine")]
    fn disk_hold() -> Hold {
        DiskHold { reason: "41.5 GB free, under the floor of 60 GB".into(), since: "2026-12-01T19:35:00Z".parse().unwrap() }.launch_hold()
    }

    /// The overview's reason and its `memory`/`disk` holds come from one
    /// reading: the gate holds are built from it, memory first (DEV-1514).
    #[test]
    #[cfg(feature = "machine")]
    fn the_gate_holds_come_from_the_reading_the_overview_shows() {
        let disk = DiskHold { reason: "41.5 GB free, under the floor of 60 GB".into(), since: "2026-12-01T19:35:00Z".parse().unwrap() };
        let memory = crate::services::memory_gate::GateStatus { hold: Some(memory_hold()), error: None };
        assert_eq!(gate_holds(&memory, Some(&disk)), [memory_hold().launch_hold(), disk_hold()]);
        assert_eq!(gate_holds(&Default::default(), Some(&disk)), [disk_hold()]);
        assert!(gate_holds(&Default::default(), None).is_empty(), "no reading, no hold");
    }

    fn entry(ticket: &str) -> AgentQueueEntry {
        AgentQueueEntry::retry_of(
            &AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some("a".into()), ..Default::default() },
            None,
            None,
        )
    }

    fn scope(commits: bool, provider: &str) -> JobScope {
        JobScope { commits, provider: provider.to_string(), ..JobScope::default() }
    }

    fn set_due(tasks_dir: &Path) {
        let due = time::now_rfc3339();
        with_locked_queue(tasks_dir, |state| state.pauses.iter_mut().for_each(|pause| pause.next_try_at = due.clone())).unwrap();
    }

    /// DEV-871: a job queued in another live process's memory counts as
    /// queued here; one of a process that is gone doesn't. DEV-910: the
    /// worker state's reason names it.
    #[cfg(unix)]
    #[test]
    fn queued_counts_the_jobs_other_processes_queue() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let pending = [entry("TEST-1"), entry("TEST-2"), entry("TEST-3")];
        assert_eq!(AgentQueueService::queue_stats(&tasks_dir, &pending).queued, 3);

        crate::services::agent_active_jobs::register_queued(&tasks_dir, "job-1", "TEST-4", None, "2026-12-23T00:00:00Z");
        let records = std::fs::read_dir(queue_dir()).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("active-")).unwrap().path();
        let record = |job: &str, pid: u32| serde_json::json!({"job_id": job, "ticket_id": "TEST-4", "owner_pid": pid}).to_string();
        // The serving process's record: the test runner, alive and not this process.
        std::fs::write(records.join("job-1.queued"), record("job-1", std::os::unix::process::parent_id())).unwrap();
        std::fs::write(records.join("job-2.queued"), record("job-2", 0)).unwrap();
        assert_eq!(AgentQueueService::queue_stats(&tasks_dir, &pending).queued, 4, "the other process's queued job counts, the dead one's doesn't");

        // DEV-910: with the queue file empty, the state doesn't say nothing is queued.
        let (state, reason) = AgentQueueService::worker_state(&tasks_dir, &[], &[], &[]);
        assert_eq!(state, WorkerState::Idle, "no worker runs for the queue file");
        assert_eq!(
            reason.as_deref(),
            Some(format!("1 job queued in the memory of lotar process {}, which starts it", std::os::unix::process::parent_id()).as_str())
        );
        std::fs::remove_file(records.join("job-1.queued")).unwrap();
        assert_eq!(AgentQueueService::worker_state(&tasks_dir, &[], &[], &[]), (WorkerState::Idle, None), "nothing queued anywhere");
    }

    /// DEV-604: a signing pause holds only jobs that commit, a disk pause
    /// every job; the worker starts one held entry, the first, when the next
    /// try is due; a job the pause would have held ends it
    /// by completing.
    #[test]
    fn a_pause_holds_jobs_in_its_scope_and_admits_one_try_when_due() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _interval = EnvGuard::set("LOTAR_AGENT_PAUSE_RETRY_SECONDS", "3600");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        assert!(AgentQueueService::holding(&tasks_dir, &scope(true, "a")).is_none(), "no queue, no pause");

        let (pause, opened) =
            AgentQueueService::pause(&tasks_dir, PauseReason::Signing, None, "Couldn't find key in agent", "job-1", &entry("TEST-1")).unwrap();
        assert_eq!((pause.ticket_id.as_str(), opened), ("TEST-1", true));
        assert!(AgentQueueService::holding(&tasks_dir, &scope(false, "a")).is_none(), "a job that doesn't commit starts");
        assert!(AgentQueueService::holding(&tasks_dir, &scope(true, "a")).is_some());
        assert!(AgentQueueService::end_pause(&tasks_dir, &scope(false, "a")).is_empty(), "a job that doesn't commit proves nothing");

        // A disk pause isn't narrowed by a later signing failure.
        let (_, opened) = AgentQueueService::pause(&tasks_dir, PauseReason::Disk, None, "No space left on device", "job-2", &entry("TEST-2")).unwrap();
        assert!(opened, "a full disk widens the signing pause: news for the owner");
        let (_, opened) = AgentQueueService::pause(&tasks_dir, PauseReason::Signing, None, "gpg failed to sign the data", "job-3", &entry("TEST-3")).unwrap();
        assert!(!opened, "a signing failure joins the open disk pause");
        let open = AgentQueueService::pauses(&tasks_dir);
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!((open[0].reason, open[0].job_id.as_str(), open[0].since.as_str()), (PauseReason::Disk, "job-2", pause.since.as_str()));
        assert!(AgentQueueService::holding(&tasks_dir, &scope(false, "a")).is_some(), "a full disk holds every job");
        let order: Vec<String> = AgentQueueService::list_pending(&tasks_dir).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(order, ["TEST-3", "TEST-2", "TEST-1"], "each paused job's retry goes first");
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "the worker takes no held entry");

        // The next try is due: one entry, the first, starts, and the next
        // try moves on.
        set_due(&tasks_dir);
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-3"]);
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "one try per interval");

        // DEV-742: a try that outlasts the interval keeps the next one back
        // until its job ends.
        settle_taken(&tasks_dir, &entry("TEST-3"), None).unwrap();
        let due = time::now_rfc3339();
        let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
            "job_id": "job-4", "ticket_id": "TEST-3", "runner": "command", "owner_pid": std::process::id(), "child_pid": 0, "started_at": due,
        }))
        .unwrap();
        crate::services::agent_active_jobs::register(&tasks_dir, &record);
        set_due(&tasks_dir);
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "the try's job still runs");
        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-4");
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-2"], "its job ended: the next try is due");

        let ended: Vec<PauseReason> = AgentQueueService::end_pause(&tasks_dir, &scope(false, "a")).into_iter().map(|pause| pause.reason).collect();
        assert_eq!(ended, [PauseReason::Disk]);
        assert!(AgentQueueService::pauses(&tasks_dir).is_empty());
        assert_eq!(dequeue_startable(&tasks_dir, &[]).unwrap().len(), 1, "the held entries start");
    }

    fn runner_entry(ticket: &str, runner: &str) -> AgentQueueEntry {
        AgentQueueEntry::retry_of(
            &AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), runner: Some(runner.into()), ..Default::default() },
            None,
            None,
        )
    }

    /// DEV-964: pinned entries a worker took and puts back keep their order,
    /// among themselves and around one that stayed queued, in whichever order
    /// they go back.
    #[test]
    fn pinned_entries_put_back_keep_their_order() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let label = |entry: &AgentQueueEntry| format!("{}:{}", entry.ticket_id, entry.runner.as_deref().unwrap_or_default());
        // Pinned entries in this order; two slots, so the worker takes two.
        let run = |name: &str, pinned: &[(&str, &str)], put_back: &[&str]| {
            let tasks_dir = dir.path().join(name).join(".tasks");
            std::fs::create_dir_all(&tasks_dir).unwrap();
            std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 2\n").unwrap();
            for (ticket, runner) in pinned.iter().rev() {
                AgentQueueService::requeue_first(&tasks_dir, &runner_entry(ticket, runner)).unwrap();
            }
            let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
            for wanted in put_back {
                let entry = taken.iter().find(|entry| label(entry) == *wanted).unwrap();
                AgentQueueService::put_back(&tasks_dir, entry).unwrap();
            }
            for entry in taken.iter().filter(|entry| !put_back.contains(&label(entry).as_str())) {
                AgentQueueService::launched(&tasks_dir, entry).unwrap();
            }
            AgentQueueService::list_pending(&tasks_dir).unwrap().iter().map(label).collect::<Vec<_>>()
        };
        let in_a_row = [("PIN-1", "codex"), ("PIN-2", "codex"), ("PIN-3", "codex")];
        assert_eq!(run("row", &in_a_row, &["PIN-1:codex", "PIN-2:codex"]), ["PIN-1:codex", "PIN-2:codex", "PIN-3:codex"]);
        assert_eq!(run("row-reversed", &in_a_row, &["PIN-2:codex", "PIN-1:codex"]), ["PIN-1:codex", "PIN-2:codex", "PIN-3:codex"]);
        assert_eq!(run("one", &in_a_row, &["PIN-2:codex"]), ["PIN-2:codex", "PIN-3:codex"]);
        // The second waits for the first's ticket, so the worker takes the first and third.
        let around = [("PIN-1", "codex"), ("PIN-1", "claude"), ("PIN-2", "codex")];
        assert_eq!(run("around", &around, &["PIN-1:codex", "PIN-2:codex"]), ["PIN-1:codex", "PIN-1:claude", "PIN-2:codex"]);
        assert_eq!(run("around-reversed", &around, &["PIN-2:codex", "PIN-1:codex"]), ["PIN-1:codex", "PIN-1:claude", "PIN-2:codex"]);

        // One not pinned, then one moved behind it by hand: both go back in that order, whichever goes first.
        for (name, first) in [("mixed", "MIX-2"), ("mixed-reversed", "MIX-1")] {
            let tasks_dir = dir.path().join(name).join(".tasks");
            std::fs::create_dir_all(&tasks_dir).unwrap();
            std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 2\n").unwrap();
            queue(&tasks_dir, "MIX-1", "fix");
            queue(&tasks_dir, "MIX-2", "fix");
            AgentQueueService::move_entry(&tasks_dir, "MIX-2", None, QueueMove::Last).unwrap();
            let mut taken = dequeue_startable(&tasks_dir, &[]).unwrap();
            assert_eq!(taken.len(), 2);
            if taken[0].ticket_id != first {
                taken.reverse();
            }
            for entry in &taken {
                assert!(AgentQueueService::put_back(&tasks_dir, entry).unwrap());
            }
            assert_eq!(order(&tasks_dir), ["fix MIX-1", "fix MIX-2"], "{name}");
        }
    }

    /// DEV-964: an entry stays taken while the live worker that took it
    /// starts its job, also for the worker it handed the queue to; once that
    /// worker is gone it is queued again, unless its job left a record that
    /// a takeover runs.
    #[cfg(unix)]
    #[test]
    fn a_taken_entry_waits_for_the_worker_that_took_it() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        queue(&tasks_dir, "TKB-1", "fix");
        queue(&tasks_dir, "TKB-2", "fix");
        assert_eq!(dequeue_startable(&tasks_dir, &[]).unwrap().len(), 2);
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        let gone_pid = gone.id();
        gone.wait().unwrap();
        let owners = |owner: u32| {
            let started = crate::services::agent_active_jobs::process_started(owner);
            with_locked_queue(&tasks_dir, |state| {
                state.taken.iter_mut().for_each(|entry| {
                    entry.taken_by = Some(owner);
                    entry.taken_started = started;
                })
            })
            .unwrap();
        };
        let taken = || read_state(&tasks_dir).unwrap().taken.iter().map(|entry| entry.ticket_id.clone()).collect::<Vec<_>>();

        owners(std::os::unix::process::parent_id());
        restore_taken(&tasks_dir).unwrap();
        assert_eq!(taken(), ["TKB-1", "TKB-2"], "another live worker's entries stay taken");
        assert!(read_state(&tasks_dir).unwrap().pending.is_empty());

        owners(gone_pid);
        let orphan = crate::services::agent_active_jobs::ActiveJob {
            job_id: "job-tkb-1".into(),
            ticket_id: "TKB-1".into(),
            runner: "codex".into(),
            agent: Some("fix".into()),
            owner_pid: gone_pid,
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        };
        crate::services::agent_active_jobs::register(&tasks_dir, &orphan);
        restore_taken(&tasks_dir).unwrap();
        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-tkb-1");
        assert!(taken().is_empty());
        assert_eq!(order(&tasks_dir), ["fix TKB-2"], "a gone worker's entry is queued again; one its job's takeover runs is not");
        assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().iter().all(|entry| entry.taken_by.is_none()));
    }

    /// DEV-1835: the takeover of a job cut off in its setup drops the entry
    /// its gone worker took, so it can't start the job beside the takeover's.
    #[cfg(unix)]
    #[test]
    fn only_a_gone_workers_entry_is_dropped_as_stranded() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        queue(&tasks_dir, "STR-1", "fix");
        assert_eq!(dequeue_startable(&tasks_dir, &[]).unwrap().len(), 1);
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        gone.wait().unwrap();
        let left_after = |owner: u32, agent: &str| {
            with_locked_queue(&tasks_dir, |state| {
                state.taken.iter_mut().for_each(|entry| {
                    entry.taken_by = Some(owner);
                    entry.taken_started = crate::services::agent_active_jobs::process_started(owner);
                })
            })
            .unwrap();
            AgentQueueService::drop_stranded(&tasks_dir, "STR-1", agent).unwrap();
            read_state(&tasks_dir).unwrap().taken.len()
        };
        assert_eq!(left_after(std::os::unix::process::parent_id(), "fix"), 1, "a live worker's entry stays");
        assert_eq!(left_after(gone.id(), "review"), 1, "another agent's entry stays");
        assert_eq!(left_after(gone.id(), "fix"), 0);
    }

    /// DEV-1052: after a crash or reboot another process can hold the pid of
    /// the worker that took an entry. One that started at another time is not
    /// that worker, and the next worker queues the entry again; an entry from
    /// before start times were recorded keeps the pid check.
    #[cfg(unix)]
    #[test]
    fn an_entry_whose_worker_pid_was_reused_is_queued_again() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        queue(&tasks_dir, "PID-1", "fix");
        assert_eq!(dequeue_startable(&tasks_dir, &[]).unwrap().len(), 1);
        let live = std::os::unix::process::parent_id();
        let started = crate::services::agent_active_jobs::process_started(live).expect("the parent's start time");
        let owner = |taken_started: Option<u64>| {
            with_locked_queue(&tasks_dir, |state| {
                state.taken.iter_mut().for_each(|entry| {
                    entry.taken_by = Some(live);
                    entry.taken_started = taken_started;
                })
            })
            .unwrap();
        };
        let taken = || read_state(&tasks_dir).unwrap().taken.len();

        owner(None);
        restore_taken(&tasks_dir).unwrap();
        assert_eq!(taken(), 1, "an entry with no start time stays taken while its pid is alive");

        owner(Some(started.saturating_sub(2)));
        restore_taken(&tasks_dir).unwrap();
        assert_eq!(taken(), 1, "a start time a clock step moved by seconds is still the worker (DEV-1120)");

        owner(Some(started + 2));
        restore_taken(&tasks_dir).unwrap();
        assert_eq!(taken(), 1, "a start time a clock step moved by seconds is still the worker (DEV-1120)");

        owner(Some(started.saturating_sub(3600)));
        restore_taken(&tasks_dir).unwrap();
        assert_eq!(taken(), 0, "a live pid that started at another time is not the worker");
        assert_eq!(order(&tasks_dir), ["fix PID-1"]);
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        assert!(pending.iter().all(|entry| entry.taken_by.is_none() && entry.taken_started.is_none()));
    }

    #[test]
    fn dev956_usage_holds_keep_the_v0163_queue_readable() {
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum LegacyReason {
            Signing,
            Disk,
            Auth,
        }
        #[derive(Deserialize)]
        struct LegacyPause {
            reason: LegacyReason,
        }
        #[derive(Deserialize)]
        struct LegacyQueue {
            pending: Vec<AgentQueueEntry>,
            pauses: Vec<LegacyPause>,
        }

        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        AgentQueueService::pause(&tasks_dir, PauseReason::Auth, Some("codex"), "expired login", "job-1", &runner_entry("TEST-1", "codex")).unwrap();
        AgentQueueService::hold_provider(&tasks_dir, "claude", "2099-12-01T16:00:00Z").unwrap();

        let path = queue_file_path(&tasks_dir);
        let payload = std::fs::read_to_string(&path).unwrap();
        let legacy: LegacyQueue = serde_json::from_str(&payload).expect("v0.16.3 can still read the queue");
        assert_eq!(legacy.pending[0].ticket_id, "TEST-1");
        assert_eq!(legacy.pauses.len(), 1);
        assert_eq!(legacy.pauses[0].reason, LegacyReason::Auth);

        // A legacy writer knows only the existing queue keys.
        let mut queue: serde_json::Value = serde_json::from_str(&payload).unwrap();
        queue
            .as_object_mut()
            .unwrap()
            .retain(|key, _| matches!(key.as_str(), "version" | "tasks_dir" | "updated_at" | "pending" | "taken" | "pauses" | "parked"));
        queue["pending"] = serde_json::json!([]);
        std::fs::write(path, queue.to_string()).unwrap();
        let overview = AgentQueueService::overview(&tasks_dir).unwrap().to_api();
        assert!(overview.pending.is_empty());
        assert_eq!(overview.provider_holds[0].provider, "claude");
    }

    #[test]
    fn dev956_queued_api_job_id_survives_a_v0163_queue_rewrite() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        AgentQueueService::hold_provider(&tasks_dir, "command", "2099-12-01T16:00:00Z").unwrap();
        let request =
            |ticket: &str| AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), runner: Some("command".into()), ..Default::default() };
        assert!(AgentQueueService::enqueue_job(&tasks_dir, &request("TEST-1"), "job-held", &time::now_rfc3339()).unwrap());
        assert!(AgentQueueService::enqueue(&tasks_dir, request("TEST-2")).unwrap());

        // v0.16.3 rewrites pending entries with its own schema when moving a
        // ticket. Its entry fields match this queue's except for job_id.
        let path = queue_file_path(&tasks_dir);
        let mut queue: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let pending = queue["pending"].as_array_mut().unwrap();
        let index = pending.iter().position(|entry| entry["ticket_id"] == "TEST-2").unwrap();
        let mut moved = pending.remove(index);
        moved["pinned"] = serde_json::json!(true);
        pending.insert(0, moved);
        for entry in pending {
            entry.as_object_mut().unwrap().remove("job_id");
        }
        std::fs::write(path, queue.to_string()).unwrap();

        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        assert_eq!(pending[0].ticket_id, "TEST-2");
        assert_eq!(pending[1].job_id.as_deref(), Some("job-held"));
        assert_eq!(AgentQueueService::remove_job(&tasks_dir, "job-held").unwrap().unwrap().ticket_id, "TEST-1");
        assert_eq!(AgentQueueService::list_pending(&tasks_dir).unwrap().len(), 1);
    }

    #[test]
    fn usage_holds_route_waiting_work_reviews_too_and_expire() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            r#"agents:
  fix:
    runner: t3
    provider: claudeAgent
    model: sonnet
    usage_fallback:
      provider: codex
      model: gpt-6.2-sol
  review:
    runner: t3
    provider: claudeAgent
    usage_fallback:
      provider: codex
      model: gpt-6.2-sol
"#,
        )
        .unwrap();
        std::fs::write(tasks_dir.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
        for (id, title) in [(1, "Fix"), (2, "Review"), (3, "Pinned to Claude")] {
            std::fs::write(
                tasks_dir.join(format!("TEST/{id}.yml")),
                format!("title: {title}\nstatus: Todo\npriority: High\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
            )
            .unwrap();
        }

        let fix = AgentQueueEntry { agent: "fix".into(), attempts: 2, priority: Some("High".into()), pinned: true, ..entry("TEST-1") };
        let review = AgentQueueEntry { agent: "review".into(), ..entry("TEST-2") };
        let selected = AgentQueueEntry { agent: "fix".into(), provider: Some("claudeAgent".into()), ..entry("TEST-3") };
        let codex = runner_entry("TEST-4", "codex");
        AgentQueueService::requeue_first(&tasks_dir, &review).unwrap();
        AgentQueueService::requeue_first(&tasks_dir, &fix).unwrap();
        // A 2 h hold moves the review too (DEV-1381).
        let in_two_hours = jiff::Timestamp::now().saturating_add(jiff::SignedDuration::from_hours(2)).unwrap().to_rfc3339();
        AgentQueueService::hold_provider(&tasks_dir, "claudeAgent", &in_two_hours).unwrap();
        // A new entry with an explicit provider still queues behind the hold.
        AgentQueueService::enqueue(&tasks_dir, selected.request()).unwrap();
        AgentQueueService::enqueue(&tasks_dir, codex.request()).unwrap();

        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-01T17:00:00Z").unwrap();
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty());
        let queue = AgentQueueService::overview(&tasks_dir).unwrap().to_api();
        assert_eq!(queue.provider_holds.len(), 2);
        assert_eq!(queue.pending[0].ticket_id, "TEST-1");
        assert_eq!(queue.pending[0].attempts, 2);
        assert!(queue.pending[0].waits_for.contains("claude usage hold"));
        assert!(queue.pending.iter().any(|entry| entry.ticket_id == "TEST-4" && entry.waits_for.contains("codex usage hold")));

        AgentQueueService::hold_provider(&tasks_dir, "codex", "2000-01-01T00:00:00Z").unwrap();
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1", "TEST-2", "TEST-4"]);
        let mut request = taken[0].request();
        AgentJobService::apply_fallback_request(&mut request, taken[0].fallback.as_ref().unwrap());
        assert_eq!(request.provider.as_deref(), Some("codex"));
        assert_eq!(request.model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!((taken[0].prompt.as_str(), taken[0].attempts, taken[0].priority.as_deref()), ("p", 2, Some("High")));
        assert_eq!(taken[0].queued_at, fix.queued_at);
        assert_eq!(taken[1].fallback.as_ref().map(|fallback| fallback.provider.as_str()), Some("codex"), "the review moves too");
        assert!(taken[2].fallback.is_none());
        assert!(AgentQueueService::end_pause(&tasks_dir, &scope(false, "claude")).is_empty());
        assert!(!AgentQueueService::take_held_try(&tasks_dir, "TEST-3", &scope(false, "claude"), |_| false, || panic!("usage holds never grant a retry")));

        let queue = AgentQueueService::overview(&tasks_dir).unwrap().to_api();
        assert!(queue.pending.iter().any(|entry| entry.ticket_id == "TEST-3" && entry.waits_for.contains("claude usage hold")));
        set_due(&tasks_dir);
        assert!(AgentQueueService::pauses(&tasks_dir).is_empty());
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-3"]);
        assert!(taken.iter().all(|entry| entry.fallback.is_none()), "expired holds restore the original route");
    }

    /// DEV-1177, DEV-1382: `agent.provider_health.failures` failed starts
    /// within its window hold their provider, so a waiting review moves to
    /// its usage fallback at once rather than failing on the same provider;
    /// a job without one waits, and after half the hold one of them starts
    /// as the probe, whose success ends the hold.
    #[test]
    fn a_failing_provider_routes_jobs_to_the_usage_fallback_and_lets_one_probe_through() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            "agent:\n  provider_health:\n    failures: 2\nagents:\n  review:\n    runner: t3\n    provider: claudeAgent\n    usage_fallback:\n      provider: codex\n      model: gpt-6.2-sol\n  fix:\n    runner: t3\n    provider: claudeAgent\n",
        )
        .unwrap();
        std::fs::write(tasks_dir.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
        for n in 1..=3 {
            std::fs::write(
                tasks_dir.join(format!("TEST/{n}.yml")),
                "title: Job\nstatus: Todo\npriority: High\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
            )
            .unwrap();
        }
        let review = AgentQueueEntry { agent: "review".into(), ..entry("TEST-1") };
        let fix = |ticket: &str| AgentQueueEntry { agent: "fix".into(), ..entry(ticket) };
        let failed = "the claude agent did not start its session within 300s";

        assert!(crate::services::provider_gate::record_failure(&tasks_dir, "claude", "TEST-9", failed).is_none(), "one failure holds nothing");
        assert!(AgentQueueService::pauses(&tasks_dir).is_empty());
        let note = crate::services::provider_gate::record_failure(&tasks_dir, "claude", "TEST-8", failed).expect("the second failure holds");
        assert!(note.starts_with("claude is held on this machine until "), "{note}");
        let queue = AgentQueueService::overview(&tasks_dir).unwrap().to_api();
        let hold = queue.provider_holds.iter().find(|hold| hold.provider == "claude").expect("the hold shows");
        assert_eq!(hold.reason.as_deref(), Some(format!("failing: {failed}").as_str()));

        AgentQueueService::requeue_first(&tasks_dir, &review).unwrap();
        AgentQueueService::requeue_first(&tasks_dir, &fix("TEST-2")).unwrap();
        AgentQueueService::requeue_first(&tasks_dir, &fix("TEST-3")).unwrap();
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1"], "the fixes wait for the probe");
        assert_eq!(taken[0].fallback.as_ref().map(|entry| entry.provider.as_str()), Some("codex"));
        AgentQueueService::launched(&tasks_dir, &taken[0]).unwrap();

        // Half the hold is over: one fix starts as the probe, the other waits.
        let file = queue_dir().join("provider-health/claude.json");
        let mut health: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        health["hold"]["probe_at"] = "2020-01-01T00:00:00Z".into();
        std::fs::write(&file, serde_json::to_vec(&health).unwrap()).unwrap();
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.len(), 1, "{taken:?}");
        let probe = taken[0].ticket_id.clone();
        assert!(taken[0].fallback.is_none());
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "one probe at a time");
        let hold = AgentQueueService::pauses(&tasks_dir).into_iter().find(|pause| pause.start_failed).expect("the hold stays while the probe runs");
        assert_eq!(hold.trying.as_deref(), Some(probe.as_str()));

        assert!(crate::services::provider_gate::record_success(&tasks_dir, "claude", "TEST-9").is_none(), "only the probe's success ends the hold");
        assert!(crate::services::provider_gate::record_success(&tasks_dir, "claude", &probe).is_some());
        assert!(AgentQueueService::pauses(&tasks_dir).is_empty());
    }

    /// DEV-1765: one entry a round takes a failing provider's probe. An entry
    /// that took it and then found no room here keeps it for the round, so
    /// the entry after it waits, though it has room.
    #[test]
    fn an_entry_waits_while_another_took_the_probe_in_the_same_round() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            "agent:\n  provider_health:\n    failures: 1\nagents:\n  heavy:\n    runner: t3\n    provider: claudeAgent\n  quick:\n    runner: t3\n    provider: claudeAgent\n    light: true\n",
        )
        .unwrap();
        assert!(crate::services::provider_gate::record_failure(&tasks_dir, "claude", "TEST-9", "down").is_some());
        let file = queue_dir().join("provider-health/claude.json");
        let mut health: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        health["hold"]["probe_at"] = "2020-01-01T00:00:00Z".into();
        std::fs::write(&file, serde_json::to_vec(&health).unwrap()).unwrap();
        enqueue_as(&tasks_dir, "heavy", "TEST-1");
        enqueue_as(&tasks_dir, "quick", "TEST-2");
        let cpu = Hold { waits_for: "CPU".into(), description: "busy".into(), passes_light: true, passes_merge: false, host_takes: true };

        assert!(dequeue_startable(&tasks_dir, std::slice::from_ref(&cpu)).unwrap().is_empty(), "TEST-1 has no room, TEST-2 no probe");
        let hold = AgentQueueService::pauses(&tasks_dir).into_iter().find(|pause| pause.start_failed).expect("the hold stays");
        assert_eq!(hold.trying.as_deref(), Some("TEST-1"));
        let pending: Vec<_> = AgentQueueService::list_pending(&tasks_dir).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(pending, ["TEST-1", "TEST-2"], "both stay queued, in order");
        let taken: Vec<_> = dequeue_startable(&tasks_dir, &[cpu]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-2"], "the next round's probe is the entry with room");
    }

    /// DEV-1765: an entry paused until its usage limit resets (DEV-584) stays
    /// queued when its profile has no usage fallback.
    #[test]
    fn an_entry_without_a_fallback_waits_for_its_usage_reset() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 2, "  provider_gate:\n    max_parallel_jobs: 0\n");
        let review = |ticket: &str, at: &str| AgentQueueEntry { agent: "review".into(), not_before: Some(at.into()), ..entry(ticket) };
        AgentQueueService::requeue_first(&tasks_dir, &review("TEST-1", "2099-01-01T00:00:00Z")).unwrap();
        AgentQueueService::requeue_first(&tasks_dir, &review("TEST-2", "2020-01-01T00:00:00Z")).unwrap();

        let taken: Vec<_> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-2"], "its reset has passed");
        let pending: Vec<_> = read_state(&tasks_dir).unwrap().pending.into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(pending, ["TEST-1"], "it stays queued until its reset");
    }

    /// DEV-1382: `agent.provider_health.failures: 0` counts nothing and holds nothing.
    #[test]
    fn provider_health_off_holds_nothing() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  provider_health:\n    failures: 0\n").unwrap();
        for ticket in ["TEST-1", "TEST-2", "TEST-3", "TEST-4"] {
            assert!(crate::services::provider_gate::record_failure(&tasks_dir, "claude", ticket, "down").is_none());
        }
        assert!(AgentQueueService::pauses(&tasks_dir).is_empty());
        assert!(!queue_dir().join("provider-health/claude.json").exists());
    }

    /// A queue folder whose `fix` profile runs on Codex and falls back to
    /// Claude, with tickets TEST-1 to TEST-`tickets`.
    fn codex_queue(dir: &Path, tickets: usize, gate: &str) -> PathBuf {
        let tasks_dir = dir.join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            format!(
                "agent:\n{gate}agents:\n  fix:\n    runner: t3\n    provider: codex\n    usage_fallback:\n      provider: claudeAgent\n      model: sonnet\n  review:\n    runner: t3\n    provider: codex\n"
            ),
        )
        .unwrap();
        std::fs::write(tasks_dir.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
        for id in 1..=tickets {
            std::fs::write(
                tasks_dir.join(format!("TEST/{id}.yml")),
                "title: Work\nstatus: Todo\npriority: High\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
            )
            .unwrap();
        }
        tasks_dir
    }

    /// DEV-987: ten queued Codex jobs start no more than
    /// `agent.provider_gate.max_parallel_jobs` at once, jobs running on
    /// Codex in any tasks folder counted; the others say why they wait.
    #[test]
    fn dev987_a_provider_starts_no_more_than_its_limit_at_once() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 10, "  provider_gate:\n    max_parallel_jobs: 3\n");
        // `review` has no usage fallback: a full Codex keeps its jobs waiting.
        for id in 1..=10 {
            AgentQueueService::enqueue(&tasks_dir, AgentQueueEntry { agent: "review".into(), ..entry(&format!("TEST-{id}")) }.request()).unwrap();
        }
        // A Codex job of another repository holds one of the three slots.
        let other = dir.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
            "job_id": "job-elsewhere", "ticket_id": "OTH-1", "runner": "t3", "provider": "codex",
            "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
        }))
        .unwrap();
        crate::services::agent_active_jobs::register(&other, &record);

        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true);
        let waiting = why.iter().filter(|why| why.starts_with("waiting for a free codex slot (3 of agent.provider_gate.max_parallel_jobs 3 running)")).count();
        assert_eq!(waiting, 8, "{why:?}");

        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1", "TEST-2"]);
        assert_eq!(read_state(&tasks_dir).unwrap().pending.len(), 8);

        crate::services::agent_active_jobs::unregister(&other, "job-elsewhere");
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.len(), 1, "the other repository's job ended: one slot is free, the two taken entries keep theirs until their jobs end");
    }

    /// A tasks folder whose profiles all run on Codex, `triage` with
    /// `queue: first` (DEV-1243), with one ticket per priority given.
    fn first_queue(dir: &Path, folder: &str, priorities: &[&str]) -> PathBuf {
        let tasks_dir = dir.join(folder).join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            "agent:\n  provider_gate:\n    max_parallel_jobs: 1\nagents:\n  triage:\n    runner: t3\n    provider: codex\n    queue: first\n  fix:\n    runner: t3\n    provider: codex\n  merge:\n    runner: t3\n    provider: codex\n  release:\n    runner: t3\n    provider: codex\n",
        )
        .unwrap();
        std::fs::write(tasks_dir.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
        for (id, priority) in priorities.iter().enumerate() {
            std::fs::write(
                tasks_dir.join(format!("TEST/{}.yml", id + 1)),
                format!("title: Work\nstatus: Todo\npriority: {priority}\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
            )
            .unwrap();
        }
        tasks_dir
    }

    fn queue_agent(tasks_dir: &Path, ticket: &str, agent: &str) {
        AgentQueueService::enqueue(tasks_dir, AgentQueueEntry { agent: agent.into(), ..entry(ticket) }.request()).unwrap();
    }

    /// DEV-1243: a `queue: first` profile's entry starts before every other
    /// entry, also of a higher priority; the others keep their order.
    #[test]
    fn dev1243_a_first_profile_starts_before_every_other_kind() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = first_queue(dir.path(), "one", &["High", "High", "High", "Low", "Low"]);
        queue_agent(&tasks_dir, "TEST-1", "fix");
        queue_agent(&tasks_dir, "TEST-2", "merge");
        queue_agent(&tasks_dir, "TEST-3", "release");
        queue_agent(&tasks_dir, "TEST-4", "triage");
        queue_agent(&tasks_dir, "TEST-5", "triage");
        let order: Vec<String> = AgentQueueService::list_pending(&tasks_dir).unwrap().iter().map(|entry| entry.ticket_id.clone()).collect();
        assert_eq!(order, ["TEST-4", "TEST-5", "TEST-3", "TEST-2", "TEST-1"]);
        assert!(read_state(&tasks_dir).unwrap().pending[0].first, "the entry says it starts first");
    }

    /// DEV-1243: with the provider gate full, a `queue: first` entry
    /// waiting in one tasks folder takes the next free slot on the machine,
    /// though another folder's worker runs its pass first.
    #[test]
    fn dev1243_a_first_entry_takes_the_next_free_slot_across_folders() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let standards = first_queue(dir.path(), "standards", &["Low"]);
        let other = first_queue(dir.path(), "other", &["High", "High"]);
        queue_agent(&standards, "TEST-1", "triage");
        queue_agent(&other, "TEST-1", "fix");
        queue_agent(&other, "TEST-2", "fix");
        // A Codex job of a third folder holds the gate's one slot.
        let third = dir.path().join("third/.tasks");
        std::fs::create_dir_all(&third).unwrap();
        let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
            "job_id": "job-elsewhere", "ticket_id": "OTH-1", "runner": "t3", "provider": "codex",
            "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
        }))
        .unwrap();
        crate::services::agent_active_jobs::register(&third, &record);

        assert!(dequeue_startable(&standards, &[]).unwrap().is_empty(), "the gate is full");
        crate::services::agent_active_jobs::unregister(&third, "job-elsewhere");

        // The other folder's worker runs first, but leaves the slot.
        assert!(dequeue_startable(&other, &[]).unwrap().is_empty(), "the slot is kept for the triage job");
        let pending = AgentQueueService::list_pending(&other).unwrap();
        let why = entries_wait_for(&other, WorkerState::Active, &pending, &[], &[], &[], true);
        assert!(why[0].contains("the next kept for the queue: first job of TEST-1"), "{why:?}");

        let taken = dequeue_startable(&standards, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1"]);
        // The claim ended with the start: the fixes wait for the slot it took.
        let why = entries_wait_for(&other, WorkerState::Active, &pending, &[], &[], &[], true);
        assert!(why[0].starts_with("waiting for a free codex slot (1 of agent.provider_gate.max_parallel_jobs 1 running)"), "{why:?}");
        assert!(!why[0].contains("kept"), "{why:?}");
    }

    /// DEV-1243: a `queue: first` entry that no longer waits for its
    /// provider's slot gives its claim up on its worker's next pass.
    #[test]
    fn dev1243_a_claim_ends_when_its_entry_leaves_the_queue() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let standards = first_queue(dir.path(), "standards", &["Low"]);
        let other = first_queue(dir.path(), "other", &["High"]);
        queue_agent(&standards, "TEST-1", "triage");
        queue_agent(&other, "TEST-1", "fix");
        let third = dir.path().join("third/.tasks");
        std::fs::create_dir_all(&third).unwrap();
        let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
            "job_id": "job-elsewhere", "ticket_id": "OTH-1", "runner": "t3", "provider": "codex",
            "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
        }))
        .unwrap();
        crate::services::agent_active_jobs::register(&third, &record);
        assert!(dequeue_startable(&standards, &[]).unwrap().is_empty());
        crate::services::agent_active_jobs::unregister(&third, "job-elsewhere");

        AgentQueueService::remove(&standards, "TEST-1").unwrap();
        queue_agent(&standards, "TEST-1", "fix");
        assert!(dequeue_startable(&standards, &[]).unwrap().len() == 1, "the standards fix takes the slot as any job would");
        assert!(dequeue_startable(&other, &[]).unwrap().is_empty(), "the gate is full again");
        crate::services::provider_gate::release(&standards, "TEST-1", None);
        assert_eq!(dequeue_startable(&other, &[]).unwrap().len(), 1, "no claim is left behind");
    }

    /// DEV-1247: a `queue: first` entry that leaves its folder's queue,
    /// emptying it, ends its claim on its worker's next pass, though that
    /// pass looks at no entry.
    #[test]
    fn dev1247_a_claim_ends_when_its_entry_empties_the_queue() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let standards = first_queue(dir.path(), "standards", &["Low"]);
        let other = first_queue(dir.path(), "other", &["High"]);
        queue_agent(&standards, "TEST-1", "triage");
        queue_agent(&other, "TEST-1", "fix");
        let third = dir.path().join("third/.tasks");
        std::fs::create_dir_all(&third).unwrap();
        let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
            "job_id": "job-elsewhere", "ticket_id": "OTH-1", "runner": "t3", "provider": "codex",
            "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
        }))
        .unwrap();
        crate::services::agent_active_jobs::register(&third, &record);
        assert!(dequeue_startable(&standards, &[]).unwrap().is_empty(), "the gate is full: the triage entry claims the next slot");
        crate::services::agent_active_jobs::unregister(&third, "job-elsewhere");
        assert!(dequeue_startable(&other, &[]).unwrap().is_empty(), "the slot is kept for the triage entry");

        AgentQueueService::remove(&standards, "TEST-1").unwrap();
        AgentQueueService::worker_pass(&standards, false).unwrap();
        assert_eq!(dequeue_startable(&other, &[]).unwrap().len(), 1, "the claim ended with the empty queue's pass");
    }

    /// A `first_queue` folder whose jobs the load supervisor also holds.
    #[cfg(feature = "machine")]
    fn supervised_queue(dir: &Path, folder: &str, provider_limit: usize) -> PathBuf {
        let tasks_dir = first_queue(dir, folder, &["High", "High"]);
        let config = std::fs::read_to_string(tasks_dir.join("config.yml")).unwrap();
        let config = config.replace("max_parallel_jobs: 1\n", &format!("max_parallel_jobs: {provider_limit}\n  memory_gate:\n    enabled: true\n"));
        std::fs::write(tasks_dir.join("config.yml"), config).unwrap();
        tasks_dir
    }

    /// The load supervisor allows `jobs`, decided now: no step is due.
    #[cfg(feature = "machine")]
    fn allow_jobs(jobs: usize) {
        let state = serde_json::json!({ "jobs": jobs, "why": "test", "adjusted_at": time::now_rfc3339() });
        std::fs::create_dir_all(queue_dir()).unwrap();
        std::fs::write(crate::services::load_supervisor::state_path(), state.to_string()).unwrap();
    }

    fn move_machine(tasks_dir: &Path, ticket: &str) {
        AgentQueueService::move_entry(tasks_dir, ticket, None, QueueMove::Machine).unwrap();
    }

    fn started(tasks_dir: &Path) -> Vec<String> {
        dequeue_startable(tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect()
    }

    fn why_waits(tasks_dir: &Path) -> Vec<String> {
        let pending = AgentQueueService::list_pending(tasks_dir).unwrap();
        entries_wait_for(tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true)
    }

    /// A hold as the memory and CPU (`host_takes`) or the disk gate gives it.
    fn gate_hold(host_takes: bool) -> Hold {
        Hold { waits_for: "a gate".into(), description: "short".into(), passes_light: false, passes_merge: false, host_takes }
    }

    /// A third folder whose Codex job, `job-elsewhere`, runs.
    fn elsewhere(dir: &Path) -> PathBuf {
        let third = dir.join("third/.tasks");
        std::fs::create_dir_all(&third).unwrap();
        running_record(&third, "job-elsewhere", "OTH-1", &serde_json::json!({ "provider": "codex" }));
        third
    }

    fn end_elsewhere(third: &Path) {
        crate::services::agent_active_jobs::unregister(third, "job-elsewhere");
    }

    /// DEV-2143: with the provider full, an entry moved first on the machine
    /// takes the next slot before another folder's entry, also before a
    /// `queue: first` one; moved first in its folder alone it claims nothing.
    #[test]
    fn dev2143_a_machine_first_entry_takes_the_providers_next_slot() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let mine = first_queue(dir.path(), "mine", &["Low", "Low"]);
        let other = first_queue(dir.path(), "other", &["High", "High", "High"]);
        queue_agent(&mine, "TEST-1", "fix");
        queue_agent(&mine, "TEST-2", "fix");
        move_machine(&mine, "TEST-2");
        queue_agent(&other, "TEST-1", "triage");
        queue_agent(&other, "TEST-3", "fix");
        let third = elsewhere(dir.path());
        assert!(started(&mine).is_empty() && started(&other).is_empty(), "the gate is full");
        end_elsewhere(&third);

        assert!(started(&other).is_empty(), "the slot is kept for the moved entry");
        let why = why_waits(&other);
        assert!(why[0].ends_with("; the next kept for the job of TEST-2, moved first on this machine)"), "{why:?}");
        assert!(why[1].contains("the job of TEST-2, moved first on this machine"), "{why:?}");
        assert!(why[1].contains("the queue: first job of TEST-1"), "{why:?}");
        assert_eq!(started(&mine), ["TEST-2"], "before its folder's other entry too");
        let why = why_waits(&other);
        assert!(!why[0].contains("TEST-2"), "the claim ended with the start: {why:?}");

        // `--first` alone claims nothing on the machine.
        crate::services::provider_gate::release(&mine, "TEST-2", None);
        AgentQueueService::remove(&other, "TEST-1").unwrap();
        let third = elsewhere(dir.path());
        AgentQueueService::move_entry(&mine, "TEST-1", None, QueueMove::First).unwrap();
        assert!(started(&mine).is_empty() && started(&other).is_empty());
        end_elsewhere(&third);
        assert_eq!(started(&other), ["TEST-3"]);
    }

    /// DEV-2143: a machine-first entry's claim ends when it leaves the
    /// queue, is moved without `--machine`, waits for something else, or its
    /// worker's process is gone.
    #[test]
    fn dev2143_the_claim_ends_with_its_reason() {
        type End = (&'static str, fn(&Path));
        let ends: [End; 7] = [
            ("left the queue", |mine| {
                AgentQueueService::remove(mine, "TEST-1").unwrap();
                AgentQueueService::worker_pass(mine, false).unwrap();
            }),
            ("moved again", |mine| {
                AgentQueueService::move_entry(mine, "TEST-1", None, QueueMove::First).unwrap();
                assert!(started(mine).is_empty());
            }),
            ("a gate holds it", |mine| {
                assert!(dequeue_startable(mine, &[gate_hold(false)]).unwrap().is_empty());
            }),
            ("a gate an agent host takes holds it", |mine| {
                assert!(dequeue_startable(mine, &[gate_hold(true)]).unwrap().is_empty());
            }),
            ("a usage limit holds it", |mine| {
                with_locked_queue(mine, |state| state.pending[0].not_before = Some("2999-01-01T00:00:00Z".into())).unwrap();
                assert!(started(mine).is_empty());
            }),
            ("its ticket runs a job", |mine| {
                running_record(mine, "job-own", "TEST-1", &serde_json::json!({ "provider": "claudeAgent" }));
                assert!(started(mine).is_empty());
            }),
            ("its worker is gone", |_| {
                let path = queue_dir().join("provider-slots.json");
                let mut ledger: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                ledger["first"][0]["pid"] = serde_json::json!(999_999_999);
                std::fs::write(&path, ledger.to_string()).unwrap();
            }),
        ];
        for (why, end) in ends {
            let dir = tempdir().unwrap();
            let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
            let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
            let mine = first_queue(dir.path(), "mine", &["Low"]);
            let other = first_queue(dir.path(), "other", &["High"]);
            queue_agent(&mine, "TEST-1", "fix");
            move_machine(&mine, "TEST-1");
            queue_agent(&other, "TEST-1", "fix");
            let third = elsewhere(dir.path());
            assert!(started(&mine).is_empty(), "{why}: the gate is full");
            assert!(why_waits(&other)[0].contains("moved first on this machine"), "{why}: {:?}", why_waits(&other));
            end(&mine);
            end_elsewhere(&third);
            assert_eq!(started(&other), ["TEST-1"], "{why}: nothing keeps the slot");
        }
    }

    /// DEV-2143: with the load supervisor's allowance used up, a
    /// machine-first entry keeps the next place, before a `queue: first`
    /// one; the provider gate may be off.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2143_a_machine_first_entry_takes_the_allowances_next_place() {
        for provider_limit in [0, 9] {
            let dir = tempdir().unwrap();
            let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
            let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
            let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
            let mine = supervised_queue(dir.path(), "mine", provider_limit);
            let other = supervised_queue(dir.path(), "other", provider_limit);
            queue_agent(&mine, "TEST-1", "fix");
            move_machine(&mine, "TEST-1");
            queue_agent(&other, "TEST-1", "triage");
            queue_agent(&other, "TEST-2", "fix");
            allow_jobs(1);
            let third = elsewhere(dir.path());
            assert!(started(&mine).is_empty() && started(&other).is_empty(), "the allowance is used up");
            end_elsewhere(&third);

            assert!(started(&other).is_empty(), "the place is kept for the moved entry");
            let why = why_waits(&other);
            assert!(why[0].contains("the load supervisor allows 1 now: test; the next kept for the job of TEST-1, moved first on this machine"), "{why:?}");
            let direct = AgentQueueService::slot_wait_reason(&other, "TEST-2", &[], false, QueueRank::Normal).unwrap().unwrap();
            assert!(direct.contains("moved first on this machine"), "a job started directly waits too: {direct}");
            assert_eq!(AgentQueueService::slot_wait_reason(&other, "TEST-2", &[], true, QueueRank::Normal).unwrap(), None, "a light job doesn't");
            assert_eq!(started(&mine), ["TEST-1"]);
            running_record(&mine, "job-mine", "TEST-1", &serde_json::json!({ "provider": "codex" }));
            let why = why_waits(&other);
            assert!(!why[0].contains("kept for"), "the claim ended with the start: {why:?}");
        }
    }

    /// DEV-2143: a `queue: first` entry keeps the allowance's next place
    /// from the other folders' normal entries.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2143_a_first_entry_takes_the_allowances_next_place() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
        let [mine, other] = ["mine", "other"].map(|folder| supervised_queue(dir.path(), folder, 9));
        queue_agent(&mine, "TEST-1", "triage");
        queue_agent(&other, "TEST-1", "fix");
        allow_jobs(1);
        let third = elsewhere(dir.path());
        assert!(started(&mine).is_empty(), "the allowance is used up");
        end_elsewhere(&third);
        assert!(started(&other).is_empty(), "the place is kept for the triage job");
        assert!(why_waits(&other)[0].contains("the next kept for the queue: first job of TEST-1"), "{:?}", why_waits(&other));
        // An entry that leaves ends its claim, though its queue is empty now.
        AgentQueueService::remove(&mine, "TEST-1").unwrap();
        AgentQueueService::worker_pass(&mine, false).unwrap();
        assert_eq!(started(&other), ["TEST-1"]);
    }

    /// DEV-2143: with the provider and the allowance both full, the entry
    /// keeps both, so the job whose end frees both leaves them to it; with
    /// one full it keeps only that one.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2143_an_entry_claims_each_limit_that_is_full() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
        let mine = supervised_queue(dir.path(), "mine", 1);
        queue_agent(&mine, "TEST-1", "fix");
        move_machine(&mine, "TEST-1");
        let third = elsewhere(dir.path());
        let claims = || {
            let ledger: serde_json::Value = serde_json::from_slice(&std::fs::read(queue_dir().join("provider-slots.json")).unwrap()).unwrap();
            ["first", "places"].map(|list| ledger[list].as_array().map_or(0, Vec::len))
        };
        allow_jobs(1);
        assert!(started(&mine).is_empty());
        assert_eq!(claims(), [1, 1], "both are full");
        allow_jobs(5);
        assert!(started(&mine).is_empty());
        assert_eq!(claims(), [1, 0], "only the provider is full");
        // A held entry keeps neither.
        assert!(dequeue_startable(&mine, &[gate_hold(false)]).unwrap().is_empty());
        assert_eq!(claims(), [0, 0]);
        end_elsewhere(&third);
        assert_eq!(started(&mine), ["TEST-1"]);
        assert_eq!(claims(), [0, 0]);
    }

    /// DEV-2143: a merge that waits for the machine's check lock too keeps
    /// no place and joins no line; once the lock is free it keeps its place.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2143_a_merge_the_check_lock_holds_claims_nothing() {
        for (full, provider_limit, allowed) in [("provider", 1, 9), ("allowance", 9, 1)] {
            let dir = tempdir().unwrap();
            let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
            let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
            let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
            let (port, _lock) = own_check_lock();
            let [mine, other] = ["mine", "other"].map(|folder| supervised_queue(dir.path(), folder, provider_limit));
            queue_agent(&mine, "TEST-1", "merge");
            move_machine(&mine, "TEST-1");
            queue_agent(&other, "TEST-1", "fix");
            allow_jobs(allowed);
            let third = elsewhere(dir.path());
            let holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
            assert!(started(&mine).is_empty(), "{full} full");
            assert!(!why_waits(&other)[0].contains("kept for"), "{full}: the lock holds the merge: {:?}", why_waits(&other));
            assert!(!Path::new(&format!("/tmp/lotar-check-lock-{port}")).exists(), "{full}: the merge joined the lock's line");
            drop(holder);
            assert!(started(&mine).is_empty(), "{full} full");
            assert!(why_waits(&other)[0].contains("the job of TEST-1, moved first on this machine"), "{full}: {:?}", why_waits(&other));
            // The lock is taken again before the place is free.
            let _holder = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
            assert!(started(&mine).is_empty(), "{full} full");
            end_elsewhere(&third);
            assert_eq!(started(&other), ["TEST-1"], "{full}: the runnable job starts");
        }
    }

    /// DEV-2143: a ticket's `queue: first` entry leaves the claim of its
    /// other profile's entry, moved first on the machine, as strong as it is.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2143_a_tickets_other_profile_keeps_its_machine_claim() {
        for (full, provider_limit, allowed) in [("provider", 1, 9), ("allowance", 9, 1)] {
            let dir = tempdir().unwrap();
            let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
            let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
            let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
            let [mine, other] = ["mine", "other"].map(|folder| supervised_queue(dir.path(), folder, provider_limit));
            queue_agent(&mine, "TEST-1", "fix");
            queue_agent(&mine, "TEST-1", "triage");
            AgentQueueService::move_entry(&mine, "TEST-1", Some("fix"), QueueMove::Machine).unwrap();
            queue_agent(&other, "TEST-2", "triage");
            allow_jobs(allowed);
            let third = elsewhere(dir.path());
            assert!(started(&mine).is_empty(), "{full} full");
            let why = why_waits(&other);
            assert!(why[0].contains("; the next kept for the job of TEST-1, moved first on this machine"), "{full}: one claim: {why:?}");
            end_elsewhere(&third);
            assert!(started(&other).is_empty(), "{full}: the place is kept for the moved entry");
            let taken = dequeue_startable(&mine, &[]).unwrap();
            assert_eq!(taken.iter().map(|entry| entry.agent.as_str()).collect::<Vec<_>>(), ["fix"], "{full}");
        }
    }

    /// DEV-2152: an entry ahead of a machine-first one in its own folder
    /// doesn't wait for that one's place: the queue lists what the next
    /// pass starts, whichever limit is full.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2152_an_entry_ahead_of_a_machine_first_one_does_not_wait_for_it() {
        const STARTS: &str = "starting with the worker's next round";
        const KEPT: &str = "the next kept for the job of TEST-2, moved first on this machine";
        for (full, provider_limit, allowed) in [("provider", 1, 9), ("allowance", 9, 1), ("allowance, no provider limit", 0, 1)] {
            let dir = tempdir().unwrap();
            let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
            let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
            let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
            let [mine, other] = ["mine", "other"].map(|folder| supervised_queue(dir.path(), folder, provider_limit));
            for ticket in ["TEST-1", "TEST-2", "TEST-3"] {
                queue_agent(&mine, ticket, "fix");
            }
            move_machine(&mine, "TEST-2");
            AgentQueueService::move_entry(&mine, "TEST-1", None, QueueMove::First).unwrap();
            queue_agent(&other, "TEST-1", "fix");
            allow_jobs(allowed);
            let third = elsewhere(dir.path());
            assert!(started(&mine).is_empty(), "{full} full");
            let why = why_waits(&mine);
            assert!(why[0].starts_with("waiting for a free") && !why[0].contains("kept for"), "{full}: {why:?}");
            assert!(why[2].contains(KEPT), "{full}: the entry behind it waits for it: {why:?}");

            end_elsewhere(&third);
            assert!(why_waits(&other)[0].contains(KEPT), "{full}: {:?}", why_waits(&other));
            assert!(started(&other).is_empty(), "{full}: the place is kept from the other folder");
            let why = why_waits(&mine);
            assert_eq!(why[0], STARTS, "{full}: {why:?}");
            assert!(why[1].starts_with("waiting for a free") && why[2].contains(KEPT), "{full}: {why:?}");
            assert!(why_waits(&other)[0].contains(KEPT), "{full}: a listing leaves the saved claim");
            assert_eq!(started(&mine), ["TEST-1"], "{full}: as listed");
        }
    }

    /// DEV-2152: a saved claim that the next pass won't make again, as its
    /// entry waits for something else by now, holds up no entry behind it.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2152_a_claim_the_next_pass_drops_holds_no_entry_of_its_folder() {
        for (full, provider_limit, allowed) in [("provider", 1, 9), ("allowance", 9, 1)] {
            let dir = tempdir().unwrap();
            let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
            let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
            let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
            let mine = supervised_queue(dir.path(), "mine", provider_limit);
            queue_agent(&mine, "TEST-1", "fix");
            queue_agent(&mine, "TEST-2", "fix");
            move_machine(&mine, "TEST-1");
            allow_jobs(allowed);
            let third = elsewhere(dir.path());
            assert!(started(&mine).is_empty(), "{full} full");
            end_elsewhere(&third);
            with_locked_queue(&mine, |state| state.pending[0].not_before = Some("2999-01-01T00:00:00Z".into())).unwrap();
            let why = why_waits(&mine);
            assert_eq!(why[1], "starting with the worker's next round", "{full}: {why:?}");
            assert_eq!(started(&mine), ["TEST-2"], "{full}: as listed");
        }
    }

    /// DEV-2143: a failed start keeps the mark; the next plain move ends it.
    #[test]
    fn dev2143_the_mark_survives_a_failed_start_and_ends_with_the_next_move() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let mine = first_queue(dir.path(), "mine", &["Low"]);
        queue_agent(&mine, "TEST-1", "fix");
        move_machine(&mine, "TEST-1");
        let taken = dequeue_startable(&mine, &[]).unwrap().remove(0);
        requeue_entry(&mine, taken, &LoTaRError::ValidationError("no runner".into())).unwrap();
        assert!(read_state(&mine).unwrap().pending[0].machine, "the entry goes back marked");
        let asked: crate::api_types::AgentQueueMoveRequest = serde_json::from_value(serde_json::json!({ "ticket_id": "TEST-1", "to": "machine" })).unwrap();
        assert_eq!(asked.to, QueueMove::Machine, "the REST name");
        for to in [QueueMove::First, QueueMove::Up, QueueMove::Down, QueueMove::Last] {
            move_machine(&mine, "TEST-1");
            assert!(!AgentQueueService::move_entry(&mine, "TEST-1", None, to).unwrap().entry.machine, "{to:?}");
        }
    }

    /// A queue folder whose `fix` profile runs on Claude and falls back to
    /// Gemini, then Codex (DEV-1085), with tickets TEST-1 to TEST-`tickets`.
    fn fallback_list_queue(dir: &Path, tickets: usize, gate: &str) -> PathBuf {
        let tasks_dir = codex_queue(dir, tickets, gate);
        std::fs::write(
            tasks_dir.join("config.yml"),
            format!(
                "agent:\n{gate}agents:\n  fix:\n    runner: t3\n    provider: claudeAgent\n    model: opus\n    usage_fallback:\n      - provider: gemini\n        model: pro\n      - provider: codex\n        model: gpt-6.2-sol\n"
            ),
        )
        .unwrap();
        tasks_dir
    }

    /// DEV-1085: a held provider's job runs on the first usage fallback
    /// entry that isn't held; with every entry held it waits, saying why
    /// each was skipped, and starts on the first provider that frees.
    #[test]
    fn dev1085_a_held_providers_job_takes_the_first_free_fallback_entry() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = fallback_list_queue(dir.path(), 3, "  provider_gate:\n    max_parallel_jobs: 0\n");
        let until = "2099-12-01T17:00:00Z";
        AgentQueueService::hold_provider(&tasks_dir, "claude", until).unwrap();

        enqueue_as(&tasks_dir, "fix", "TEST-1");
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        let fallback = taken[0].fallback.as_ref().expect("Claude is held: Gemini, the first entry");
        assert_eq!((fallback.provider.as_str(), fallback.model.as_str()), ("gemini", "pro"));
        assert_eq!(taken[0].fallback_why.as_deref(), Some("claude is held until 2099-12-01T17:00:00+00:00"));

        AgentQueueService::hold_provider(&tasks_dir, "gemini", "2099-12-02T00:00:00Z").unwrap();
        enqueue_as(&tasks_dir, "fix", "TEST-2");
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken[0].fallback.as_ref().map(|fallback| fallback.provider.as_str()), Some("codex"), "Gemini is held too: Codex");
        assert_eq!(
            taken[0].fallback_why.as_deref(),
            Some("claude is held until 2099-12-01T17:00:00+00:00; skipped gemini (pro) held until 2099-12-02T00:00:00+00:00")
        );
        let mut request = taken[0].request();
        AgentJobService::apply_fallback_request(&mut request, taken[0].fallback.as_ref().unwrap());
        assert_eq!((request.provider.as_deref(), request.model.as_deref()), (Some("codex"), Some("gpt-6.2-sol")));

        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-03T00:00:00Z").unwrap();
        enqueue_as(&tasks_dir, "fix", "TEST-3");
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "every provider is held");
        let queue = AgentQueueService::overview(&tasks_dir).unwrap().to_api();
        let waiting = queue.pending.iter().find(|entry| entry.ticket_id == "TEST-3").unwrap();
        assert!(waiting.waits_for.starts_with("waiting for the claude usage hold until 2099-12-01T17:00:00+00:00"), "{}", waiting.waits_for);
        assert!(
            waiting.waits_for.ends_with(
                "; usage_fallback skipped gemini (pro) held until 2099-12-02T00:00:00+00:00, codex (gpt-6.2-sol) held until 2099-12-03T00:00:00+00:00"
            ),
            "{}",
            waiting.waits_for
        );

        // The first provider whose hold ends takes it, here Codex.
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2000-01-01T00:00:00Z").unwrap();
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken[0].fallback.as_ref().map(|fallback| fallback.provider.as_str()), Some("codex"));
    }

    /// DEV-1092: a job's run on Gemini, its first fallback entry, hit
    /// Gemini's usage limit. While Claude is held, its retry skips only
    /// Gemini until Gemini's reset and runs on Codex. With Codex limited too
    /// it waits, and Gemini's reset frees only Gemini. A retry saved without
    /// the providers keeps off every entry, as before.
    #[test]
    fn dev1092_a_fallback_limit_retry_skips_only_that_entry() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = fallback_list_queue(dir.path(), 5, "  provider_gate:\n    max_parallel_jobs: 0\n");
        AgentQueueService::hold_provider(&tasks_dir, "claude", "2099-12-01T17:00:00Z").unwrap();
        let (future, past) = ("2099-12-02T00:00:00Z", "2000-01-01T00:00:00Z");
        let retry = |ticket: &str, limits: &[(&str, &str)]| {
            enqueue_as(&tasks_dir, "fix", ticket);
            with_locked_queue(&tasks_dir, |state| {
                let entry = state.pending.iter_mut().find(|entry| entry.ticket_id == ticket).unwrap();
                entry.fallback_not_before = Some(future.to_string());
                entry.fallback_limited =
                    limits.iter().map(|(provider, until)| FallbackLimit { provider: (*provider).to_string(), until: (*until).to_string() }).collect();
            })
            .unwrap();
            let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
            taken.iter().for_each(|entry| assert_eq!(entry.ticket_id, ticket));
            if ticket == "TEST-1" {
                assert_eq!(
                    taken[0].fallback_why.as_deref(),
                    Some("claude is held until 2099-12-01T17:00:00+00:00; skipped gemini (pro) hit its usage limit, kept off until 2099-12-02T00:00:00Z")
                );
            }
            taken.first().and_then(|entry| entry.fallback.as_ref()).map(|fallback| fallback.provider.clone())
        };

        assert_eq!(retry("TEST-1", &[("gemini", future)]).as_deref(), Some("codex"));

        assert_eq!(retry("TEST-2", &[]), None, "a retry saved without the providers waits for Claude");
        assert_eq!(retry("TEST-3", &[("gemini", future), ("codex", future)]), None, "every entry limited: the job waits");
        assert_eq!(retry("TEST-4", &[("gemini", past), ("codex", future)]).as_deref(), Some("gemini"), "Gemini reset: only Gemini is free");
        assert_eq!(retry("TEST-5", &[("gemini", past)]).as_deref(), Some("gemini"), "Gemini reset: the first entry again");
    }

    /// DEV-1092: a second fallback's limit keeps the first one's, and drops
    /// the ones that reset.
    #[test]
    fn dev1092_a_second_fallback_limit_keeps_the_first() {
        let (future, past) = ("2099-12-02T00:00:00Z", "2000-01-01T00:00:00Z");
        let limit = |provider: &str, until: &str| FallbackLimit { provider: provider.to_string(), until: until.to_string() };
        let kept = FallbackLimit::add(&[limit("gemini", future), limit("claude", past)], "codex".into(), future.into());
        assert_eq!(kept, [limit("gemini", future), limit("codex", future)]);
        let again = FallbackLimit::add(&kept, "gemini".into(), "2099-12-03T00:00:00Z".into());
        assert_eq!(again, [limit("codex", future), limit("gemini", "2099-12-03T00:00:00Z")]);
    }

    /// DEV-1085: a job whose provider has no free `provider_gate` slot runs
    /// on the next usage fallback entry with one; with none free it waits,
    /// saying why each entry was skipped.
    #[test]
    fn dev1085_a_full_providers_job_takes_the_next_entry_with_a_free_slot() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = fallback_list_queue(dir.path(), 3, "  provider_gate:\n    max_parallel_jobs: 1\n");
        // Another repository's jobs fill Claude's and Gemini's one slot.
        let other = dir.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        for (job, ticket, provider) in [("job-claude", "OTH-1", "claude"), ("job-gemini", "OTH-2", "gemini")] {
            let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
                "job_id": job, "ticket_id": ticket, "runner": "t3", "provider": provider,
                "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
            }))
            .unwrap();
            crate::services::agent_active_jobs::register(&other, &record);
        }
        enqueue_as(&tasks_dir, "fix", "TEST-1");
        enqueue_as(&tasks_dir, "fix", "TEST-2");

        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1"]);
        assert_eq!(taken[0].fallback.as_ref().map(|fallback| fallback.provider.as_str()), Some("codex"));
        assert_eq!(
            taken[0].fallback_why.as_deref(),
            Some(
                "claude has no free slot (1 of agent.provider_gate.max_parallel_jobs 1 running); skipped gemini (pro) has no free slot (1 of agent.provider_gate.max_parallel_jobs 1 running)"
            )
        );

        // Codex's slot is TEST-1's now: TEST-2 waits on Claude.
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &taken, &[], &[], true);
        assert_eq!(
            why,
            ["starting".to_string(), "waiting for a free claude slot (1 of agent.provider_gate.max_parallel_jobs 1 running); usage_fallback skipped gemini (pro) has no free slot (1 of agent.provider_gate.max_parallel_jobs 1 running), codex (gpt-6.2-sol) has no free slot (1 of agent.provider_gate.max_parallel_jobs 1 running)".to_string()]
        );
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty());

        // Gemini's job ends: TEST-2 runs there.
        crate::services::agent_active_jobs::unregister(&other, "job-gemini");
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken[0].fallback.as_ref().map(|fallback| fallback.provider.as_str()), Some("gemini"));
        crate::services::agent_active_jobs::unregister(&other, "job-claude");
    }

    /// DEV-1403: `reserve_window_hours` from the config lets a window that
    /// resets soon use up its reserve; one resetting later stays held.
    #[test]
    #[cfg(feature = "machine")]
    fn dev1403_the_reserve_window_from_the_config_lets_a_window_near_its_reset_run() {
        use crate::services::provider_usage::{UsageReading, record};
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 2, "  provider_gate:\n    max_used_percent: 95\n    reserve_window_hours: 24\n");
        let reading = |resets_in: i64| UsageReading {
            provider: "codex".into(),
            account: None,
            window: Some("seven_day".into()),
            status: "allowed_warning".into(),
            used_percent: Some(96.0),
            resets_at: Some(jiff::Timestamp::now().saturating_add(jiff::SignedDuration::from_hours(resets_in)).unwrap().to_rfc3339()),
            read_at: time::now_rfc3339(),
            job_id: Some("job-1".into()),
        };
        record(reading(20));
        assert!(AgentQueueService::pauses(&tasks_dir).is_empty(), "20 hours to the reset: no reserve");
        record(reading(5 * 24));
        assert_eq!(AgentQueueService::pauses(&tasks_dir).len(), 1, "5 days to the reset: the reserve holds");
    }

    /// DEV-987: a fresh seven_day reading over the threshold holds new
    /// Codex jobs until the reset and sends those with a fallback to
    /// Claude; a review waits. A paused job's reading, with no percent,
    /// holds nothing.
    #[test]
    #[cfg(feature = "machine")]
    fn dev987_a_reading_over_the_threshold_holds_the_provider_and_routes_to_the_fallback() {
        use crate::services::provider_usage::{UsageReading, record};
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 2, "  provider_gate:\n    max_used_percent: 90\n");
        AgentQueueService::enqueue(&tasks_dir, AgentQueueEntry { agent: "fix".into(), ..entry("TEST-1") }.request()).unwrap();
        AgentQueueService::enqueue(&tasks_dir, AgentQueueEntry { agent: "review".into(), ..entry("TEST-2") }.request()).unwrap();
        let reading = |used: Option<f64>, status: &str| UsageReading {
            provider: "codex".into(),
            account: None,
            window: Some("seven_day".into()),
            status: status.into(),
            used_percent: used,
            resets_at: Some("2099-12-08T19:23:00Z".into()),
            read_at: time::now_rfc3339(),
            job_id: Some("job-1".into()),
        };
        record(reading(None, "rejected"));
        assert!(AgentQueueService::pauses(&tasks_dir).is_empty(), "a reading without a percent holds nothing");

        record(reading(Some(92.0), "allowed_warning"));
        let queue = AgentQueueService::overview(&tasks_dir).unwrap().to_api();
        assert_eq!(queue.provider_holds.len(), 1);
        let review = queue.pending.iter().find(|entry| entry.ticket_id == "TEST-2").unwrap();
        assert_eq!(
            review.waits_for,
            "waiting for the codex usage hold until 2099-12-08T19:23:00+00:00: codex used 92% of its seven_day window (agent.provider_gate.max_used_percent 90)"
        );
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1"]);
        assert_eq!(taken[0].fallback.as_ref().map(|fallback| fallback.provider.as_str()), Some("claudeAgent"));
        assert!(read_state(&tasks_dir).unwrap().pauses.is_empty(), "the gate's hold is never saved");

        // An operator's hold that ends first comes after the gate's: both apply.
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-02T00:00:00Z").unwrap();
        let holds = AgentQueueService::pauses(&tasks_dir);
        assert_eq!((holds.len(), holds[0].next_try_at.as_str(), holds[0].gate), (2, "2099-12-08T19:23:00+00:00", true));
    }

    fn enqueue_as(tasks_dir: &Path, agent: &str, ticket: &str) {
        AgentQueueService::enqueue(tasks_dir, AgentQueueEntry { agent: agent.into(), ..entry(ticket) }.request()).unwrap();
    }

    /// A job record in `tasks_dir`, owned by this process.
    fn running_record(tasks_dir: &Path, job: &str, ticket: &str, extra: &serde_json::Value) {
        let mut record = serde_json::json!({
            "job_id": job, "ticket_id": ticket, "runner": "t3",
            "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
        });
        record.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        crate::services::agent_active_jobs::register(tasks_dir, &serde_json::from_value(record).unwrap());
    }

    /// DEV-987 review: the workers of two repositories released at once
    /// take no more than the limit together. The first worker's entries
    /// have no job record yet when the second one looks.
    #[test]
    fn dev987_two_repositories_released_at_once_share_the_limit() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let gate = "  provider_gate:\n    max_parallel_jobs: 3\n";
        let (a, b) = (codex_queue(&dir.path().join("a"), 5, gate), codex_queue(&dir.path().join("b"), 5, gate));
        for id in 1..=5 {
            // `review` has no usage fallback (DEV-1085).
            enqueue_as(&a, "review", &format!("TEST-{id}"));
            enqueue_as(&b, "review", &format!("TEST-{id}"));
        }
        let (from_a, from_b) = std::thread::scope(|scope| {
            let from_a = scope.spawn(|| dequeue_startable(&a, &[]).unwrap().len());
            let from_b = scope.spawn(|| dequeue_startable(&b, &[]).unwrap().len());
            (from_a.join().unwrap(), from_b.join().unwrap())
        });
        assert_eq!(from_a + from_b, 3, "a took {from_a}, b took {from_b}");
        // An entry given back frees its slot.
        let owner = if read_state(&a).unwrap().taken.is_empty() { &b } else { &a };
        let first = read_state(owner).unwrap().taken[0].clone();
        settle_taken(owner, &first, Some(&first)).unwrap();
        assert_eq!(dequeue_startable(&b, &[]).unwrap().len() + dequeue_startable(&a, &[]).unwrap().len(), 1);
    }

    /// DEV-987 review: the queue's preview takes a provider slot only for
    /// an entry that would start, as the worker does: an entry whose
    /// ticket still runs a job leaves it to the next.
    #[test]
    fn dev987_the_preview_counts_a_provider_slot_only_for_an_entry_that_starts() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 2, "  provider_gate:\n    max_parallel_jobs: 1\n");
        enqueue_as(&tasks_dir, "fix", "TEST-1");
        enqueue_as(&tasks_dir, "fix", "TEST-2");
        running_record(&tasks_dir, "job-earlier", "TEST-1", &serde_json::json!({"provider": "claude"}));
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true);
        assert!(why[0].starts_with("waiting for its ticket's running job"), "{why:?}");
        assert_eq!(why[1], "starting with the worker's next round", "{why:?}");
        assert_eq!(dequeue_startable(&tasks_dir, &[]).unwrap().iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-2"]);
    }

    /// DEV-1101: a provider full on the Mac leaves the profile's agent host
    /// a job: the host's jobs count against its `max_jobs`, not the gate.
    #[test]
    #[cfg(feature = "machine")]
    fn dev1101_a_full_provider_gate_starts_the_job_on_a_free_host_slot() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 3, "  provider_gate:\n    max_parallel_jobs: 1\n");
        let dyson = crate::config::types::AgentHostConfig {
            ssh: "dyson".into(),
            t3_environment: "dyson".into(),
            max_jobs: 2,
            hours: None,
            timezone: Some("UTC".into()),
            wake: None,
            repos: Vec::new(),
            note: None,
        };
        crate::services::agent_hosts::fake_host("review", "dyson", dyson);
        crate::services::agent_hosts::fake_probe("dyson", crate::services::agent_hosts::Probe::Ready);
        // The Mac fills the gate from another repository; dyson runs one Codex job.
        let other = dir.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        running_record(&other, "job-mac", "OTH-1", &serde_json::json!({"provider": "codex"}));
        running_record(&tasks_dir, "job-dyson", "TEST-9", &serde_json::json!({"provider": "codex", "host": "dyson"}));
        let full = "waiting for a free codex slot (1 of agent.provider_gate.max_parallel_jobs 1 running)";
        assert_eq!(ProviderSlots::read(&tasks_dir, &[]).wait_reason("codex").as_deref(), Some(full), "the host's job doesn't count here");
        for ticket in ["TEST-1", "TEST-2"] {
            enqueue_as(&tasks_dir, "review", ticket);
        }

        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true);
        assert_eq!(why, ["starting on dyson with the worker's next round".to_string(), format!("{full}; dyson: 2 of max_jobs 2 running")]);

        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-1"], "dyson's free slot; its other one runs TEST-9");
        assert_eq!(crate::services::agent_hosts::take_reserved("TEST-1").map(|placement| placement.name).as_deref(), Some("dyson"));
        assert_eq!(ProviderSlots::read(&tasks_dir, &[]).wait_reason("codex").as_deref(), Some(full), "the host's entry took no Mac slot");
    }

    /// DEV-987 review: a T3 Code job recorded before jobs saved their
    /// provider counts on the provider its request named, not as `t3`.
    #[test]
    fn dev987_an_older_t3_record_counts_on_the_provider_it_ran_on() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 1, "  provider_gate:\n    max_parallel_jobs: 1\n");
        enqueue_as(&tasks_dir, "review", "TEST-1");
        let other = dir.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        running_record(&other, "job-old", "OTH-1", &serde_json::json!({"request": {"ticket_id": "OTH-1", "prompt": "p", "provider": "codex"}}));
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true);
        assert!(why[0].starts_with("waiting for a free codex slot (1 of agent.provider_gate.max_parallel_jobs 1 running)"), "{why:?}");
    }

    /// Codex's session file under `home` with one `token_count` event:
    /// `used` percent of its weekly window, read now.
    #[cfg(feature = "machine")]
    fn codex_session(home: &Path, used: f64) {
        let now = jiff::Timestamp::now();
        let day = home.join("sessions").join(now.strftime("%Y/%m/%d").to_string());
        std::fs::create_dir_all(&day).unwrap();
        let event = serde_json::json!({"timestamp": now.to_string(), "type": "event_msg", "payload": {"type": "token_count", "info": null,
            "rate_limits": {"limit_id": "codex", "primary": {"used_percent": used, "window_minutes": 10080, "resets_at": now.as_second() + 3 * 86_400},
                "secondary": null}}});
        std::fs::write(day.join("rollout-test.jsonl"), format!("{{\"type\":\"session_meta\"}}\n{event}\n")).unwrap();
    }

    /// DEV-987 review: Codex's own reading of its weekly window, from its
    /// session files, holds Codex at the threshold.
    #[test]
    #[cfg(feature = "machine")]
    fn dev987_codex_sessions_give_the_gate_its_window_reading() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("state").to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _codex = EnvGuard::set("CODEX_HOME", dir.path().join("codex").to_str().unwrap());
        codex_session(&dir.path().join("codex"), 92.0);
        let tasks_dir = codex_queue(dir.path(), 1, "  provider_gate:\n    max_used_percent: 90\n");
        enqueue_as(&tasks_dir, "review", "TEST-1");
        let holds = AgentQueueService::pauses(&tasks_dir);
        assert_eq!(holds.len(), 1, "{holds:?}");
        assert!(holds[0].waits_for().contains("codex used 92% of its seven_day window"), "{}", holds[0].waits_for());
    }

    /// DEV-987 review: a saved usage hold lifts, in every repository, once
    /// a reading newer than the hold says the provider has room again.
    #[test]
    #[cfg(feature = "machine")]
    fn dev987_a_newer_reading_with_room_lifts_saved_usage_holds() {
        use crate::services::provider_usage::{UsageReading, record};
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let gate = "  provider_gate:\n    max_parallel_jobs: 3\n";
        let (a, b) = (codex_queue(&dir.path().join("a"), 1, gate), codex_queue(&dir.path().join("b"), 1, gate));
        let rejected = |read_at: String| UsageReading {
            provider: "codex".into(),
            account: None,
            window: None,
            status: "rejected".into(),
            used_percent: None,
            resets_at: Some("2099-12-08T19:23:00Z".into()),
            read_at,
            job_id: Some("job-1".into()),
        };
        record(rejected(time::now_rfc3339()));
        for tasks_dir in [&a, &b] {
            AgentQueueService::hold_provider(tasks_dir, "codex", "2099-12-08T19:23:00Z").unwrap();
            assert_eq!(AgentQueueService::pauses(tasks_dir).len(), 1);
        }
        let later = jiff::Timestamp::now().checked_add(jiff::SignedDuration::from_mins(5)).unwrap().to_string();
        record(UsageReading { window: Some("seven_day".into()), status: "allowed".into(), used_percent: Some(4.0), ..rejected(later) });
        for tasks_dir in [&a, &b] {
            assert!(AgentQueueService::pauses(tasks_dir).is_empty(), "{:?}", AgentQueueService::pauses(tasks_dir));
        }
    }

    /// DEV-987 review #4: a saved hold remembers the reading it waits for,
    /// so a newer reading for that window lifts it, though it replaced the
    /// reading at the limit in the usage file.
    #[test]
    #[cfg(feature = "machine")]
    fn dev987_a_saved_hold_lifts_when_its_window_recovers() {
        use crate::services::provider_usage::{UsageReading, record};
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 1, "  provider_gate:\n    max_parallel_jobs: 3\n");
        let seven_day = |used: f64, read_at: String| UsageReading {
            provider: "codex".into(),
            account: None,
            window: Some("seven_day".into()),
            status: "allowed".into(),
            used_percent: Some(used),
            resets_at: Some("2099-12-08T19:23:00Z".into()),
            read_at,
            job_id: None,
        };
        record(seven_day(92.0, time::now_rfc3339()));
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-08T19:23:00Z").unwrap();
        let saved = read_state(&tasks_dir).unwrap().pauses;
        assert_eq!(saved[0].limit.as_ref().and_then(|limit| limit.window.as_deref()), Some("seven_day"), "{saved:?}");
        // Another window with room proves nothing for the weekly one.
        let later = jiff::Timestamp::now().checked_add(jiff::SignedDuration::from_mins(5)).unwrap().to_string();
        record(UsageReading { window: Some("five_hour".into()), ..seven_day(3.0, later.clone()) });
        assert_eq!(read_state(&tasks_dir).unwrap().pauses.len(), 1);
        record(seven_day(4.0, later));
        assert!(AgentQueueService::pauses(&tasks_dir).is_empty(), "{:?}", AgentQueueService::pauses(&tasks_dir));
    }

    /// DEV-987 review #33: a hold saved before holds kept their limit lifts
    /// once the usage file's newer reading with room replaced the one at
    /// the limit; a deliberate hold (no reading showed a limit) stays.
    #[test]
    #[cfg(feature = "machine")]
    fn dev987_a_hold_saved_before_limits_lifts_after_its_reading_is_replaced() {
        use crate::services::provider_usage::{UsageReading, record};
        fn strip(value: &mut serde_json::Value) {
            match value {
                serde_json::Value::Object(map) => {
                    map.remove("limit");
                    map.remove("limit_read");
                    map.values_mut().for_each(strip);
                }
                serde_json::Value::Array(items) => items.iter_mut().for_each(strip),
                _ => {}
            }
        }
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 1, "  provider_gate:\n    max_parallel_jobs: 3\n");
        let seven_day = |provider: &str, used: f64, read_at: String| UsageReading {
            provider: provider.into(),
            account: None,
            window: Some("seven_day".into()),
            status: "allowed".into(),
            used_percent: Some(used),
            resets_at: Some("2099-12-08T19:23:00Z".into()),
            read_at,
            job_id: None,
        };
        record(UsageReading { status: "rejected".into(), used_percent: None, ..seven_day("codex", 0.0, time::now_rfc3339()) });
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-08T19:23:00Z").unwrap();
        // As a version before DEV-987 saved it: no limit, not looked for.
        let sidecar = queue_file_path(&tasks_dir).with_extension("holds.json");
        let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
        strip(&mut saved);
        std::fs::write(&sidecar, serde_json::to_vec(&saved).unwrap()).unwrap();
        AgentQueueService::hold_provider(&tasks_dir, "claude", "2099-12-08T19:23:00Z").unwrap();
        let held = |provider: &str| AgentQueueService::pauses(&tasks_dir).iter().any(|pause| pause.provider.as_deref() == Some(provider));
        assert!(held("codex") && held("claude"));

        let later = jiff::Timestamp::now().checked_add(jiff::SignedDuration::from_mins(5)).unwrap().to_string();
        record(seven_day("codex", 4.0, later.clone()));
        record(seven_day("claude", 4.0, later));
        let readings = crate::services::provider_usage::readings(&crate::services::provider_registry::ProviderRegistry::builtin()).unwrap();
        assert!(readings.iter().all(|reading| reading.status != "rejected"), "the newer reading replaced the one at the limit: {readings:?}");
        assert!(!held("codex"), "{:?}", AgentQueueService::pauses(&tasks_dir));
        assert!(held("claude"), "a deliberate hold stays until its deadline");
    }

    /// DEV-987 review #4: a saved hold's recheck doesn't start a job while a
    /// fresh reading is over the threshold, and one tasks folder's check
    /// on a provider is the machine's: another folder waits for its result.
    #[test]
    #[cfg(feature = "machine")]
    fn dev987_a_recheck_keeps_the_threshold_and_is_one_per_provider() {
        use crate::services::provider_usage::{UsageReading, record};
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let gate = "  provider_gate:\n    max_parallel_jobs: 3\n";
        let (a, b) = (codex_queue(&dir.path().join("a"), 1, gate), codex_queue(&dir.path().join("b"), 1, gate));
        let hours_ago = jiff::Timestamp::now().checked_sub(jiff::SignedDuration::from_hours(4)).unwrap().to_rfc3339();
        for tasks_dir in [&a, &b] {
            enqueue_as(tasks_dir, "review", "TEST-1");
            AgentQueueService::hold_provider(tasks_dir, "codex", "2099-12-08T19:23:00Z").unwrap();
            with_locked_queue(tasks_dir, |state| state.pauses[0].since = hours_ago.clone()).unwrap();
        }
        let reading = |used: f64| UsageReading {
            provider: "codex".into(),
            account: None,
            window: Some("seven_day".into()),
            status: "allowed".into(),
            used_percent: Some(used),
            resets_at: Some("2099-12-08T19:23:00Z".into()),
            read_at: time::now_rfc3339(),
            job_id: None,
        };
        record(reading(92.0));
        assert!(dequeue_startable(&a, &[]).unwrap().is_empty(), "the recheck is due, but codex is over the threshold");
        record(reading(50.0));
        assert_eq!(dequeue_startable(&a, &[]).unwrap().len(), 1, "the recheck is due and codex has room");
        assert!(dequeue_startable(&b, &[]).unwrap().is_empty(), "a's job checks codex for both folders");
        let recheck = read_state(&b).unwrap().pauses[0].recheck_at.clone();
        assert!(recheck.as_deref().and_then(|at| time::parse_rfc3339(at).ok()).is_some_and(|at| at > jiff::Timestamp::now()), "{recheck:?}");
    }

    /// DEV-1203: a job whose T3 Code default is unknown runs on one
    /// provider, so the first provider whose recheck is due gives it a try;
    /// the other provider's hold keeps its clock.
    #[test]
    fn dev1203_a_t3_job_takes_the_first_due_providers_recheck() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        AgentQueueService::hold_providers(&tasks_dir, [("claude", "2099-12-08T19:23:00Z"), ("codex", "2099-12-08T19:23:00Z")]).unwrap();
        let now = jiff::Timestamp::now();
        let at = |mins: i64| now.checked_add(jiff::SignedDuration::from_mins(mins)).unwrap().to_rfc3339();
        let codex_recheck = at(120);
        with_locked_queue(&tasks_dir, |state| {
            for pause in &mut state.pauses {
                pause.recheck_at = Some(if pause.provider.as_deref() == Some("claude") { at(-1) } else { codex_recheck.clone() });
            }
        })
        .unwrap();
        assert!(AgentQueueService::take_held_try(&tasks_dir, "TEST-1", &scope(false, "t3"), |_| false, || true));
        let pauses = read_state(&tasks_dir).unwrap().pauses;
        let of = |provider: &str| pauses.iter().find(|pause| pause.provider.as_deref() == Some(provider)).unwrap().clone();
        assert_eq!(of("claude").trying.as_deref(), Some("TEST-1"));
        assert!(!of("claude").retry_due(), "claude's next recheck moved on");
        assert_eq!((of("codex").trying, of("codex").recheck_at), (None, Some(codex_recheck)), "codex keeps its clock");
        // Neither due now: the next t3 job waits.
        assert!(!AgentQueueService::take_held_try(&tasks_dir, "TEST-2", &scope(false, "t3"), |_| false, || panic!("nothing is due")));
        // A codex job still needs codex's own recheck.
        assert!(!AgentQueueService::take_held_try(&tasks_dir, "TEST-3", &scope(false, "codex"), |_| false, || panic!("codex isn't due")));
    }

    /// DEV-1203: the gate's hold from a reading as old as the recheck
    /// interval no longer keeps a saved hold's recheck back until the
    /// reading is stale; a newer one still does (DEV-987, above).
    #[test]
    #[cfg(feature = "machine")]
    fn dev1203_an_old_threshold_reading_lets_the_saved_holds_recheck_through() {
        use crate::services::provider_usage::{UsageReading, record};
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 1, "  provider_gate:\n    max_parallel_jobs: 3\n");
        enqueue_as(&tasks_dir, "review", "TEST-1");
        let hours_ago = |hours: i64| jiff::Timestamp::now().checked_sub(jiff::SignedDuration::from_hours(hours)).unwrap().to_rfc3339();
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-08T19:23:00Z").unwrap();
        with_locked_queue(&tasks_dir, |state| state.pauses[0].since = hours_ago(4)).unwrap();
        record(UsageReading {
            provider: "codex".into(),
            account: None,
            window: Some("seven_day".into()),
            status: "allowed".into(),
            used_percent: Some(95.0),
            resets_at: Some("2099-12-08T19:23:00Z".into()),
            read_at: hours_ago(4),
            job_id: None,
        });
        assert!(
            crate::services::provider_gate::usage_holds(&tasks_dir).iter().any(|hold| hold.provider.as_deref() == Some("codex")),
            "the gate still holds codex"
        );
        assert_eq!(dequeue_startable(&tasks_dir, &[]).unwrap().len(), 1, "the saved hold's recheck is due");
        assert!(read_state(&tasks_dir).unwrap().pauses[0].trying.as_deref() == Some("TEST-1"));
    }

    /// DEV-987 review #17: a saved hold that ends before the gate's
    /// threshold hold doesn't hide it: the queue says the later deadline and
    /// why, as dispatch applies both.
    #[test]
    #[cfg(feature = "machine")]
    fn dev987_overlapping_holds_report_the_one_that_lasts() {
        use crate::services::provider_usage::{UsageReading, record};
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 1, "  provider_gate:\n    max_used_percent: 90\n");
        enqueue_as(&tasks_dir, "review", "TEST-1");
        let now = jiff::Timestamp::now();
        let in_hours = |hours: i64| now.checked_add(jiff::SignedDuration::from_hours(hours)).unwrap();
        AgentQueueService::hold_provider(&tasks_dir, "codex", &in_hours(1).to_rfc3339()).unwrap();
        record(UsageReading {
            provider: "codex".into(),
            account: None,
            window: Some("seven_day".into()),
            status: "allowed".into(),
            used_percent: Some(92.0),
            resets_at: Some(in_hours(48).to_rfc3339()),
            read_at: now.to_rfc3339(),
            job_id: None,
        });
        let first = AgentQueueService::holding(&tasks_dir, &scope(false, "codex")).unwrap();
        assert!(first.gate, "{first:?}");
        assert_eq!(time::parse_rfc3339(&first.next_try_at).ok(), Some(in_hours(48)));
        assert_eq!(AgentQueueService::pauses(&tasks_dir).len(), 2, "dispatch applies both holds");
        let overview = AgentQueueService::overview(&tasks_dir).unwrap();
        let waits = overview.pending[0].waits_for.clone();
        assert!(waits.contains("codex used 92% of its seven_day window"), "{waits}");
        // The CLI and API show one hold per provider: the one that lasts.
        let public = overview.to_api().provider_holds;
        assert_eq!(public.len(), 1, "{public:?}");
        assert_eq!((public[0].provider.as_str(), time::parse_rfc3339(&public[0].until).ok()), ("codex", Some(in_hours(48))));
        assert_eq!(overview.pauses.len(), 1, "{:?}", overview.pauses);

        // A saved hold that lasts longer covers the gate's.
        AgentQueueService::hold_provider(&tasks_dir, "codex", &in_hours(72).to_rfc3339()).unwrap();
        let holds = AgentQueueService::pauses(&tasks_dir);
        assert_eq!(holds.len(), 1, "{holds:?}");
        assert!(!holds[0].gate);
    }

    /// DEV-987 review #4: a job that ends gives back only the provider slot
    /// it took: not the slot the ticket's next job took after it started,
    /// nor one another process took.
    #[test]
    fn dev987_an_ending_job_releases_only_its_own_slot() {
        use crate::services::provider_gate::{ProviderSlots, release};
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 1, "  provider_gate:\n    max_parallel_jobs: 1\n");
        let full = || ProviderSlots::read(&tasks_dir, &[]).wait_reason("codex").is_some();
        let started = jiff::Timestamp::now();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(ProviderSlots::admit(&tasks_dir, &[]).reserve(&tasks_dir, "TEST-1", "codex"));
        release(&tasks_dir, "TEST-1", Some(started));
        assert!(full(), "the next job's slot, taken after the ending job started, stays");

        // The slot another live process took for the ticket: this test's
        // parent (Unix only: Windows CI compiles this module too).
        #[cfg(unix)]
        {
            let ledger = queue_dir().join("provider-slots.json");
            let parent = std::os::unix::process::parent_id();
            let text = std::fs::read_to_string(&ledger).unwrap().replace(&format!("\"pid\": {}", std::process::id()), &format!("\"pid\": {parent}"));
            std::fs::write(&ledger, text).unwrap();
            release(&tasks_dir, "TEST-1", None);
            assert!(full(), "another process's slot stays");

            let text = std::fs::read_to_string(&ledger).unwrap().replace(&format!("\"pid\": {parent}"), &format!("\"pid\": {}", std::process::id()));
            std::fs::write(&ledger, text).unwrap();
        }
        release(&tasks_dir, "TEST-1", None);
        assert!(!full(), "its own slot goes");
    }

    /// DEV-987 review: a usage hold that has lasted hours lets one held job
    /// try the provider every few hours, so a reset by hand is found
    /// without a reading; the hold keeps its deadline meanwhile.
    #[test]
    fn dev987_a_long_usage_hold_lets_one_held_job_check_the_provider() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 2, "  provider_gate:\n    max_parallel_jobs: 3\n");
        enqueue_as(&tasks_dir, "review", "TEST-1");
        enqueue_as(&tasks_dir, "review", "TEST-2");
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-08T19:23:00Z").unwrap();
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "a new hold holds");
        let hours_ago = jiff::Timestamp::now().checked_sub(jiff::SignedDuration::from_hours(4)).unwrap().to_rfc3339();
        with_locked_queue(&tasks_dir, |state| state.pauses[0].since = hours_ago.clone()).unwrap();
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1"]);
        let holds = AgentQueueService::pauses(&tasks_dir);
        assert_eq!((holds.len(), holds[0].next_try_at.as_str()), (1, "2099-12-08T19:23:00+00:00"), "{holds:?}");
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "one check at a time");
    }

    /// DEV-986, DEV-1381: a headless review whose provider is held runs on
    /// its profile's usage fallback at once, also one paused on a usage
    /// limit, however soon the hold or limit ends.
    #[test]
    fn a_held_review_runs_on_its_fallback() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            r#"agents:
  review-after-claude:
    runner: codex
    model: gpt-6.2-sol
    usage_fallback:
      provider: claude
      model: opus
"#,
        )
        .unwrap();
        std::fs::write(tasks_dir.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
        for id in 1..=3 {
            std::fs::write(
                tasks_dir.join(format!("TEST/{id}.yml")),
                "title: Review\nstatus: Reviewing\npriority: High\ntype: Bug\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
            )
            .unwrap();
        }
        let after = |hours: i64| jiff::Timestamp::now().saturating_add(jiff::SignedDuration::from_hours(hours)).unwrap().to_rfc3339();
        let review = |ticket: &str| AgentQueueEntry { agent: "review-after-claude".into(), ..entry(ticket) };

        AgentQueueService::enqueue(&tasks_dir, review("TEST-1").request()).unwrap();
        AgentQueueService::hold_provider(&tasks_dir, "codex", &after(24 * 7)).unwrap();
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1"]);
        let fallback = taken[0].fallback.clone().expect("the review moves to its fallback");
        assert_eq!((fallback.provider.as_str(), fallback.model.as_str()), ("claude", "opus"));
        let mut request = taken[0].request();
        AgentJobService::apply_fallback_request(&mut request, &fallback);
        let route = AgentJobService::queue_route(&tasks_dir, &request, &[], false, FallbackKeptOff::None, None, None);
        assert_eq!(route.scope.provider, "claude", "the job runs on the claude runner");

        // A claude hold keeps it waiting: the fallback provider is held too.
        AgentQueueService::hold_provider(&tasks_dir, "claude", &after(24 * 7)).unwrap();
        AgentQueueService::enqueue(&tasks_dir, review("TEST-2").request()).unwrap();
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty());
        AgentQueueService::hold_providers(&tasks_dir, [("claude", "2000-01-01T00:00:00Z"), ("codex", "2000-01-01T00:00:00Z")]).unwrap();
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-2"]);
        assert!(taken[0].fallback.is_none(), "no hold: the regular route");

        // Paused on codex's usage limit, with no hold: it moves now, for a
        // week's reset as for an hour's.
        let paused = AgentQueueEntry { not_before: Some(after(24 * 7)), ..review("TEST-3") };
        AgentQueueService::requeue_first(&tasks_dir, &paused).unwrap();
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-3"]);
        assert!(taken[0].fallback.is_some());
        settle_taken(&tasks_dir, &taken[0], None).unwrap();
        let paused = AgentQueueEntry { not_before: Some(after(1)), ..review("TEST-3") };
        AgentQueueService::requeue_first(&tasks_dir, &paused).unwrap();
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert!(taken.first().is_some_and(|entry| entry.fallback.is_some()), "{taken:?}");
    }

    /// DEV-1381: a review queued under a 20 h hold of its provider starts on
    /// its fallback at once, and so does one under a 1 h hold: no review
    /// waits while a fallback entry has room (DEV-1371 waited 2 h).
    #[test]
    fn a_review_held_20_hours_starts_on_its_fallback_at_once() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            "agents:\n  review-after-claude:\n    runner: codex\n    model: gpt-6.2-sol\n    usage_fallback:\n      provider: claude\n      model: opus\n",
        )
        .unwrap();
        std::fs::write(tasks_dir.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
        std::fs::write(
            tasks_dir.join("TEST/1.yml"),
            "title: Review\nstatus: Reviewing\npriority: High\ntype: Bug\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
        )
        .unwrap();
        let after = |hours: i64| jiff::Timestamp::now().saturating_add(jiff::SignedDuration::from_hours(hours)).unwrap().to_rfc3339();
        for hours in [20, 1] {
            AgentQueueService::enqueue(&tasks_dir, AgentQueueEntry { agent: "review-after-claude".into(), ..entry("TEST-1") }.request()).unwrap();
            AgentQueueService::hold_provider(&tasks_dir, "codex", &after(hours)).unwrap();
            let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
            assert_eq!(taken.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1"], "{hours} h");
            let fallback = taken[0].fallback.clone().unwrap_or_else(|| panic!("a {hours} h hold moves the review to its fallback"));
            assert_eq!((fallback.provider.as_str(), fallback.model.as_str()), ("claude", "opus"));
            settle_taken(&tasks_dir, &taken[0], None).unwrap();
        }
    }

    /// DEV-1368: a held review leaves for a usage fallback entry not on the
    /// provider that wrote the ticket's fix (`avoid_author`), and waits when
    /// every entry is on it. A named model resolves for the runner an `agy`
    /// entry runs on.
    #[test]
    fn a_held_review_never_falls_back_to_its_fix_authors_provider() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            r#"agent:
  models:
    gem: {default: model-default, antigravity: gemini-exact}
agents:
  review:
    runner: codex
    model: gpt-6.2-sol
    avoid_author: [antigravity]
    usage_fallback:
      - {provider: agy, model: gem}
      - {provider: claude, model: opus}
  review-agy-only:
    runner: codex
    model: gpt-6.2-sol
    avoid_author: [antigravity]
    usage_fallback: {provider: agy, model: gem}
"#,
        )
        .unwrap();
        std::fs::write(tasks_dir.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
        for (id, author) in [(1, "fix_provider: antigravity\n"), (2, ""), (3, "fix_provider: antigravity\n")] {
            std::fs::write(
                tasks_dir.join(format!("TEST/{id}.yml")),
                format!("title: Review\nstatus: Reviewing\npriority: High\ntype: Bug\n{author}created: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
            )
            .unwrap();
        }
        let week = jiff::Timestamp::now().saturating_add(jiff::SignedDuration::from_hours(24 * 7)).unwrap().to_rfc3339();
        AgentQueueService::hold_provider(&tasks_dir, "codex", &week).unwrap();
        let fallback_of = |agent: &str, ticket: &str| {
            AgentQueueService::enqueue(&tasks_dir, AgentQueueEntry { agent: agent.into(), ..entry(ticket) }.request()).unwrap();
            let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
            let fallback = taken.first().map(|entry| entry.fallback.clone().map(|fallback| (fallback.provider, fallback.model)));
            if let Some(entry) = taken.first() {
                settle_taken(&tasks_dir, entry, None).unwrap();
            }
            fallback
        };
        assert_eq!(fallback_of("review", "TEST-1"), Some(Some(("claude".to_string(), "opus".to_string()))), "an Antigravity fix skips the agy entry");
        assert_eq!(fallback_of("review", "TEST-2"), Some(Some(("agy".to_string(), "gemini-exact".to_string()))), "no fix_provider: the full order");
        assert_eq!(fallback_of("review-agy-only", "TEST-3"), None, "every entry is the author's: the review waits for codex");
    }

    /// DEV-1843: the queue names the provider and model a review runs on once
    /// `avoid_author` moved it off the fix's provider, over the run's own
    /// model; a run's own provider stays, and so does the profile's when no
    /// entry is left.
    #[test]
    fn the_queue_names_the_provider_avoid_author_moves_a_review_to() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            r#"agents:
  review:
    runner: t3
    provider: claudeAgent
    model: sonnet
    avoid_author: [claude]
    usage_fallback: {provider: codex, model: gpt-6.2-sol}
  review-claude-only:
    runner: claude
    model: sonnet
    avoid_author: [claude]
"#,
        )
        .unwrap();
        std::fs::write(tasks_dir.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
        for (id, author) in [(1, "claude"), (2, "codex")] {
            std::fs::write(
                tasks_dir.join(format!("TEST/{id}.yml")),
                format!(
                    "title: Review\nstatus: Reviewing\npriority: High\ntype: Bug\nfix_provider: {author}\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"
                ),
            )
            .unwrap();
        }
        let shown = |ticket: &str, agent: &str, provider: Option<&str>, model: Option<&str>| {
            let request = AgentJobCreateRequest {
                provider: provider.map(str::to_string),
                model: model.map(str::to_string),
                ..AgentQueueEntry { agent: agent.into(), ..entry(ticket) }.request()
            };
            AgentQueueService::enqueue(&tasks_dir, request).unwrap();
            let queue = AgentQueueService::status_overview(&tasks_dir).unwrap().to_api();
            AgentQueueService::remove(&tasks_dir, ticket).unwrap();
            (queue.pending[0].provider.clone().unwrap(), queue.pending[0].model.clone().unwrap())
        };
        let on = |provider: &str, model: &str| (provider.to_string(), model.to_string());
        assert_eq!(shown("TEST-1", "review", None, None), on("codex", "gpt-6.2-sol"));
        assert_eq!(shown("TEST-1", "review", None, Some("opus")), on("codex", "gpt-6.2-sol"));
        assert_eq!(shown("TEST-1", "review", Some("claudeAgent"), Some("opus")), on("claude", "opus"));
        assert_eq!(shown("TEST-2", "review", None, None), on("claude", "sonnet"));
        assert_eq!(shown("TEST-1", "review-claude-only", None, None), on("claude", "sonnet"));
    }

    /// DEV-835: a login pause holds only the jobs on its provider, beside a
    /// signing pause; one held entry tries again when it is due, and the
    /// first job on that provider that completes resumes them.
    #[test]
    fn a_login_pause_holds_its_providers_jobs_until_one_completes() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _interval = EnvGuard::set("LOTAR_AGENT_PAUSE_RETRY_SECONDS", "3600");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();

        let line = "Provider error: Claude could not authenticate.";
        let (pause, opened) =
            AgentQueueService::pause(&tasks_dir, PauseReason::Auth, Some("claude"), line, "job-1", &runner_entry("TEST-1", "claude")).unwrap();
        assert_eq!((pause.provider.as_deref(), pause.describe(), opened), (Some("claude"), "the claude login fails".to_string(), true));
        let (_, opened) = AgentQueueService::pause(&tasks_dir, PauseReason::Auth, Some("claude"), line, "job-2", &runner_entry("TEST-2", "claude")).unwrap();
        assert!(!opened, "the second job joins the pause: one notice for the owner");
        AgentQueueService::enqueue(&tasks_dir, runner_entry("TEST-3", "codex").request()).unwrap();
        let open = AgentQueueService::pauses(&tasks_dir);
        assert_eq!(open.len(), 1, "a second failure on the same login joins its pause: {open:?}");
        assert_eq!(open[0].since, pause.since);
        assert!(AgentQueueService::holding(&tasks_dir, &scope(true, "codex")).is_none(), "another provider's jobs run");
        assert!(AgentQueueService::holding(&tasks_dir, &scope(false, "claude")).is_some());

        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-3"], "only the other provider's entry starts");
        settle_taken(&tasks_dir, &runner_entry("TEST-3", "codex"), None).unwrap();

        // A signing pause opens beside it: the login pause stays.
        let (_, opened) =
            AgentQueueService::pause(&tasks_dir, PauseReason::Signing, None, "Couldn't find key in agent", "job-3", &runner_entry("TEST-3", "codex")).unwrap();
        assert!(opened, "a login pause doesn't hide a signing failure");
        let reasons: Vec<PauseReason> = AgentQueueService::pauses(&tasks_dir).iter().map(|pause| pause.reason).collect();
        assert_eq!(reasons, [PauseReason::Auth, PauseReason::Signing]);
        let described: Vec<String> = AgentQueueService::pauses(&tasks_dir).iter().map(QueuePause::describe).collect();
        assert_eq!(described, ["the claude login fails", "commit signing fails"]);
        assert!(AgentQueueService::end_pause(&tasks_dir, &scope(false, "codex")).is_empty(), "a codex job that doesn't commit proves neither");
        let ended: Vec<PauseReason> = AgentQueueService::end_pause(&tasks_dir, &scope(true, "codex")).into_iter().map(|pause| pause.reason).collect();
        assert_eq!(ended, [PauseReason::Signing]);
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-3"], "the signing pause ended: its retry starts, the claude entries still wait");
        settle_taken(&tasks_dir, &runner_entry("TEST-3", "codex"), None).unwrap();

        // The try is due: one held claude entry, the first, starts.
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "no try before it is due");
        set_due(&tasks_dir);
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-2"]);
        settle_taken(&tasks_dir, &runner_entry("TEST-2", "claude"), None).unwrap();

        // It completed: the pause ends and the other claude entry starts.
        let ended: Vec<PauseReason> = AgentQueueService::end_pause(&tasks_dir, &scope(true, "claude")).into_iter().map(|pause| pause.reason).collect();
        assert_eq!(ended, [PauseReason::Auth]);
        let taken: Vec<String> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(taken, ["TEST-1"]);
    }

    /// DEV-1862: a network pause holds its provider's jobs beside a login
    /// pause. The first agent work of a job started since ends it, not that
    /// of one that ran before, and the login pause stays.
    #[test]
    fn a_network_pause_ends_when_a_job_started_since_reaches_the_provider() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _interval = EnvGuard::set("LOTAR_AGENT_PAUSE_RETRY_SECONDS", "3600");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let before = time::now_rfc3339();
        let pause = |reason, job: &str, ticket: &str| {
            AgentQueueService::pause(&tasks_dir, reason, Some("claude"), "ENOTFOUND", job, &runner_entry(ticket, "claude")).unwrap()
        };
        let (open, opened) = pause(PauseReason::Network, "job-1", "TEST-1");
        assert_eq!((open.describe().as_str(), open.scope().as_str(), opened), ("the claude API can't be reached", "the jobs on claude", true));
        assert!(!pause(PauseReason::Network, "job-2", "TEST-2").1, "one pause per provider");
        assert!(pause(PauseReason::Auth, "job-3", "TEST-3").1, "a login pause is its own");
        assert!(AgentQueueService::holding(&tasks_dir, &scope(true, "codex")).is_none(), "another provider's jobs run");
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "no try before it is due");

        let after = jiff::Timestamp::now().checked_add(jiff::SignedDuration::from_secs(1)).unwrap().to_rfc3339();
        assert!(AgentQueueService::provider_reached(&tasks_dir, &scope(true, "claude"), &before).is_empty(), "it started before the outage");
        assert!(AgentQueueService::provider_reached(&tasks_dir, &scope(true, "codex"), &after).is_empty());
        let ended: Vec<PauseReason> =
            AgentQueueService::provider_reached(&tasks_dir, &scope(true, "claude"), &after).into_iter().map(|pause| pause.reason).collect();
        assert_eq!(ended, [PauseReason::Network]);
        let open: Vec<PauseReason> = AgentQueueService::pauses(&tasks_dir).iter().map(|pause| pause.reason).collect();
        assert_eq!(open, [PauseReason::Auth]);
    }

    /// DEV-1871: a runner pause holds the jobs on its runner, whatever their
    /// provider, and no other; it is one per runner, beside the queue's own
    /// pause. A job on another runner doesn't end it.
    #[test]
    fn a_runner_pause_holds_only_its_runners_jobs() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _interval = EnvGuard::set("LOTAR_AGENT_PAUSE_RETRY_SECONDS", "3600");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let on = |runner: &str, provider: &str| JobScope { runner: runner.into(), ..scope(true, provider) };
        let pause = |reason, of: Option<&str>, ticket: &str| {
            AgentQueueService::pause(&tasks_dir, reason, of, "no server", "job-1", &runner_entry(ticket, "t3")).unwrap()
        };
        let (open, opened) = pause(PauseReason::Runner, Some("t3"), "TEST-1");
        assert_eq!((open.describe().as_str(), open.scope().as_str(), opened), ("the t3 runner's server doesn't run", "the jobs on the t3 runner", true));
        assert_eq!((open.runner.as_deref(), open.provider.as_deref()), (Some("t3"), None));
        assert!(!pause(PauseReason::Runner, Some("t3"), "TEST-2").1, "one pause per runner");
        assert!(open.holds(&on("t3", "claude")) && open.holds(&on("t3", "codex")));
        assert!(!open.holds(&on("claude", "claude")), "other runners' jobs run");

        assert!(pause(PauseReason::Signing, None, "TEST-3").1, "a signing pause is its own");
        let ended = |scope: &JobScope| AgentQueueService::end_pause(&tasks_dir, scope).into_iter().map(|pause| pause.reason).collect::<Vec<_>>();
        assert_eq!(ended(&on("claude", "claude")), [PauseReason::Signing]);
        assert_eq!(ended(&on("t3", "codex")), [PauseReason::Runner]);
    }

    /// An older build's one `pause` reads as the first of `pauses`.
    #[test]
    fn a_saved_single_pause_reads_as_an_open_pause() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let tasks_dir = dir.path().join("tasks");
        let path = queue_file_path(&tasks_dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let saved = serde_json::json!({
            "version": 1, "tasks_dir": tasks_dir, "updated_at": time::now_rfc3339(), "pending": [],
            "pause": {"reason": "signing", "message": "m", "since": "2026-11-23T19:00:00Z", "next_try_at": "2026-11-23T19:10:00Z", "job_id": "j", "ticket_id": "TEST-1"},
        });
        std::fs::write(&path, saved.to_string()).unwrap();
        let open = AgentQueueService::pauses(&tasks_dir);
        assert_eq!(open.iter().map(|pause| pause.reason).collect::<Vec<_>>(), [PauseReason::Signing]);
    }

    #[test]
    fn enqueue_deduplicates() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();

        let req = AgentJobCreateRequest {
            ticket_id: "TEST-1".to_string(),
            prompt: "hello".to_string(),
            runner: None,
            agent: Some("implement".to_string()),
            ..Default::default()
        };

        assert!(AgentQueueService::enqueue(&tasks_dir, req.clone()).unwrap());
        assert!(!AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        assert_eq!(pending_count(&tasks_dir).unwrap(), 1);
    }

    /// DEV-840: a worker reads the queue also after its lock is free, when
    /// the queue's folder may already be removed; reading must not recreate it.
    #[test]
    fn reading_the_queue_leaves_a_removed_queue_folder_removed() {
        let dir = tempdir().unwrap();
        let queue_base = dir.path().join("queue");
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", queue_base.to_str().unwrap());
        let tasks_dir = dir.path().join("tasks");

        assert_eq!(pending_count(&tasks_dir).unwrap(), 0);
        assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty());
        assert!(AgentQueueService::list_parked(&tasks_dir).unwrap().is_empty());
        assert!(!queue_base.exists());
    }

    /// DEV-530: unpark moves the parked job to the queue in one step, as a
    /// fresh entry that keeps what a retry carries (thread name, commit
    /// retry, carried outcome, fallback deadline and limited fallbacks); one the
    /// queue refuses stays parked.
    #[test]
    fn unpark_moves_the_parked_job_to_the_queue() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let req = |ticket: &str, prompt: &str| AgentJobCreateRequest {
            ticket_id: ticket.to_string(),
            prompt: prompt.to_string(),
            agent: Some("review".to_string()),
            thread_name: Some(format!("{ticket} review")),
            ..Default::default()
        };
        let commit_retry = CommitRetry {
            job_id: "job-1".to_string(),
            worktree_path: "/tmp/wt".to_string(),
            worktree_branch: Some("agent/TEST-1".to_string()),
            checks_since: None,
            main_head_at_start: None,
        };
        let carried = CarriedOutcome {
            outcome: crate::api_types::JobOutcome { holder: "job-1".to_string(), status: Some("Merging".to_string()), ..Default::default() },
            status_at_pause: "Reviewing".to_string(),
            assignee_at_pause: Some("@review".to_string()),
        };
        let fallback_limited = vec![FallbackLimit { provider: "codex".to_string(), until: "2099-01-01T00:00:00Z".to_string() }];
        let first = AgentQueueEntry {
            attempts: 2,
            fallback_not_before: Some("2099-01-01T00:00:00Z".to_string()),
            fallback_limited: fallback_limited.clone(),
            ..AgentQueueEntry::retry_of(&req("TEST-1", "Review TEST-1"), Some(commit_retry.clone()), Some(carried.clone()))
        };
        AgentQueueService::park(&tasks_dir, &first, Some("Reviewing")).unwrap();
        AgentQueueService::park(&tasks_dir, &AgentQueueEntry::retry_of(&req("TEST-2", "  "), None, None), None).unwrap();

        assert!(AgentQueueService::unpark(&tasks_dir, "TEST-1").unwrap());
        assert!(!AgentQueueService::unpark(&tasks_dir, "TEST-1").unwrap(), "nothing parked any more");
        assert!(AgentQueueService::unpark(&tasks_dir, "TEST-2").is_err());
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        assert_eq!(
            pending.iter().map(|entry| (entry.ticket_id.as_str(), entry.prompt.as_str(), entry.attempts)).collect::<Vec<_>>(),
            [("TEST-1", "Review TEST-1", 0)]
        );
        assert_eq!(pending[0].thread_name.as_deref(), Some("TEST-1 review"));
        assert_eq!(pending[0].commit_retry.as_ref(), Some(&commit_retry));
        assert_eq!(pending[0].carried_outcome.as_ref(), Some(&carried));
        assert_eq!(pending[0].fallback_not_before.as_deref(), Some("2099-01-01T00:00:00Z"));
        assert_eq!(pending[0].fallback_limited, fallback_limited);
        let parked = AgentQueueService::list_parked(&tasks_dir).unwrap();
        assert_eq!(parked.iter().map(|item| item.entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-2"]);
    }

    /// DEV-887: `.tasks` from the repo root and the folder's absolute path
    /// share one queue, and another repo's `.tasks` gets a queue of its own.
    #[test]
    fn relative_tasks_dir_shares_the_absolute_paths_queue() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let repo = dir.path().join("repo");
        let other = dir.path().join("other");
        for root in [&repo, &other] {
            std::fs::create_dir_all(root.join(".tasks")).unwrap();
        }
        let previous_cwd = env::current_dir().unwrap();
        env::set_current_dir(&repo).unwrap();
        let req = AgentJobCreateRequest { ticket_id: "TEST-1".to_string(), prompt: "hello".to_string(), agent: Some("fix".to_string()), ..Default::default() };
        let queued = AgentQueueService::enqueue(Path::new(".tasks"), req);
        env::set_current_dir(&other).unwrap();
        let other_pending = AgentQueueService::list_pending(Path::new(".tasks")).unwrap();
        env::set_current_dir(previous_cwd).unwrap();

        assert!(queued.unwrap());
        let pending = AgentQueueService::list_pending(&repo.join(".tasks")).unwrap();
        assert_eq!(pending.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-1"]);
        assert!(other_pending.is_empty(), "another repo's .tasks has its own queue");
        let state = read_state(&repo.join(".tasks")).unwrap();
        assert_eq!(Path::new(&state.tasks_dir), repo.join(".tasks").canonicalize().unwrap());
    }

    #[test]
    fn enqueue_canonicalizes_padded_aliases() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();

        let req = AgentJobCreateRequest {
            ticket_id: "TEST-001".to_string(),
            prompt: "hello".to_string(),
            runner: None,
            agent: Some("implement".to_string()),
            ..Default::default()
        };
        assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        let entries = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].ticket_id, "TEST-1", "padded alias canonicalized");
    }

    #[test]
    fn enqueue_deduplicates_padded_alias_against_legacy_entries() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();

        // Legacy persisted entry carrying a padded spelling.
        AgentQueueService::enqueue(
            &tasks_dir,
            AgentJobCreateRequest {
                ticket_id: "LEG-0007".to_string(),
                prompt: "first".to_string(),
                runner: None,
                agent: Some("implement".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        // Canonical spelling of the same ticket must not duplicate it.
        let inserted = AgentQueueService::enqueue(
            &tasks_dir,
            AgentJobCreateRequest {
                ticket_id: "LEG-7".to_string(),
                prompt: "second".to_string(),
                runner: None,
                agent: Some("implement".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!inserted, "canonical spelling deduplicated against padded legacy entry");
        assert_eq!(pending_count(&tasks_dir).unwrap(), 1);
    }

    #[test]
    fn dequeue_takes_entries_up_to_their_projects_limit() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 2\n").unwrap();

        for idx in 1..=3 {
            let req = AgentJobCreateRequest {
                ticket_id: format!("DQL-{idx}"),
                prompt: "hello".to_string(),
                runner: None,
                agent: Some("implement".to_string()),
                ..Default::default()
            };
            let _ = AgentQueueService::enqueue(&tasks_dir, req).unwrap();
        }

        let drained = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(drained.len(), 2);
        assert_eq!(pending_count(&tasks_dir).unwrap(), 1);
    }

    #[test]
    fn the_global_limit_caps_all_projects_together_and_a_projects_limit_its_own() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(tasks_dir.join("GLA")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 3\n").unwrap();
        std::fs::write(tasks_dir.join("GLA/config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 1\n").unwrap();

        for ticket in ["GLA-1", "GLA-2", "GLB-1", "GLB-2", "GLB-3"] {
            let req = AgentJobCreateRequest {
                ticket_id: ticket.to_string(),
                prompt: "hello".to_string(),
                agent: Some("implement".to_string()),
                ..Default::default()
            };
            let _ = AgentQueueService::enqueue(&tasks_dir, req).unwrap();
        }

        let drained: Vec<_> = dequeue_startable(&tasks_dir, &[]).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(drained, ["GLA-1", "GLB-1", "GLB-2"], "GLA gets one slot, the global limit 3 in all");
        assert_eq!(pending_count(&tasks_dir).unwrap(), 2);

        let running: Vec<_> = drained.iter().enumerate().map(|(idx, ticket)| (ticket.clone(), format!("job-{idx}"))).collect();
        let reason = AgentQueueService::slot_wait_reason(&tasks_dir, "GLC-1", &running, false, QueueRank::Normal).unwrap();
        assert_eq!(reason.as_deref(), Some("waiting for a free slot (3 of the global agent.worktree.max_parallel_jobs 3 running)"));
        let reason = AgentQueueService::slot_wait_reason(&tasks_dir, "GLA-2", &running[..1], false, QueueRank::Normal).unwrap();
        assert_eq!(reason.as_deref(), Some("waiting for a free slot (1 of GLA's agent.worktree.max_parallel_jobs 1 running)"));
        assert_eq!(AgentQueueService::slot_wait_reason(&tasks_dir, "GLB-3", &running[..1], false, QueueRank::Normal).unwrap(), None);
    }

    /// DEV-1233: after the restart of 2026-12-08 the worker started 9 queued
    /// jobs within 30 s on a 5-minute load that still read low. The load
    /// supervisor lets one start, then one more each minute.
    #[test]
    #[cfg(feature = "machine")]
    fn a_burst_after_a_restart_starts_one_job_not_the_queue() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  memory_gate:\n    enabled: true\n  worktree:\n    max_parallel_jobs: 9\n").unwrap();
        for idx in 1..=9 {
            let req = AgentJobCreateRequest {
                ticket_id: format!("BST-{idx}"),
                prompt: "hello".to_string(),
                agent: Some("implement".to_string()),
                ..Default::default()
            };
            let _ = AgentQueueService::enqueue(&tasks_dir, req).unwrap();
        }

        let drained = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(drained.len(), 1, "one job starts, not nine");
        assert_eq!(pending_count(&tasks_dir).unwrap(), 8);
        let running = vec![(drained[0].ticket_id.clone(), "job-1".to_string())];
        let reason = AgentQueueService::slot_wait_reason(&tasks_dir, "BST-2", &running, false, QueueRank::Normal).unwrap();
        assert_eq!(
            reason.as_deref(),
            Some(
                "waiting for a free slot (1 running, the load supervisor allows 1 now: one more each minute while load and memory are normal; 1-minute load 10.0 of 56)"
            )
        );
    }

    /// DEV-1242: this machine ran a worker per repo, each with an allowance of
    /// its own, so 7 workers added 7 jobs a minute. Two folders' queues share
    /// one allowance, and it counts both folders' jobs.
    #[test]
    #[cfg(feature = "machine")]
    fn two_folders_queues_share_one_allowance() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
        let config = "agent:\n  memory_gate:\n    enabled: true\n  worktree:\n    max_parallel_jobs: 9\n";
        let [first, second] = ["first", "second"].map(|name| dir.path().join(name).join(".tasks"));
        for folder in [&first, &second] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("config.yml"), config).unwrap();
            let req = AgentJobCreateRequest { ticket_id: "SHA-1".into(), prompt: "hello".into(), agent: Some("implement".into()), ..Default::default() };
            let _ = AgentQueueService::enqueue(folder, req).unwrap();
        }

        let started = dequeue_startable(&first, &[]).unwrap();
        assert_eq!(started.len(), 1, "the first minute's one job");
        // Its job runs in another live process (pid 1), recorded under the first folder.
        let job = crate::services::agent_active_jobs::ActiveJob {
            job_id: "job-first".into(),
            ticket_id: "SHA-1".into(),
            runner: "command".into(),
            agent: None,
            owner_pid: 1,
            owner_started: None,
            child_pid: 1,
            started_at: time::now_rfc3339(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        };
        crate::services::agent_active_jobs::register(&first, &job);

        assert!(dequeue_startable(&second, &[]).unwrap().is_empty(), "the second folder's queue waits for the same allowance");
        assert_eq!(pending_count(&second).unwrap(), 1);
        let reason = AgentQueueService::slot_wait_reason(&second, "SHA-2", &[], false, QueueRank::Normal).unwrap();
        assert_eq!(
            reason.as_deref(),
            Some(
                "waiting for a free slot (1 running, the load supervisor allows 1 now: one more each minute while load and memory are normal; 1-minute load 10.0 of 56)"
            )
        );
        let states: Vec<_> = std::fs::read_dir(queue_dir())
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.starts_with("load-supervisor"))
            .collect();
        assert_eq!(states, ["load-supervisor.json"], "one state file for the queue directory");
    }

    /// DEV-1267: the slot lock was per worker folder, so two repos'
    /// workers both read the shared allowance before either job had its
    /// record, and both started one. The lock is the Mac's: the second
    /// folder's check waits for the first job's record and takes none.
    #[test]
    #[cfg(feature = "machine")]
    fn two_folders_racing_start_only_the_allowed_job() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
        let config = "agent:\n  memory_gate:\n    enabled: true\n  worktree:\n    max_parallel_jobs: 9\n";
        let folders = ["first", "second"].map(|name| dir.path().join(name).join(".tasks"));
        for folder in &folders {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("config.yml"), config).unwrap();
            let req = AgentJobCreateRequest { ticket_id: "SHA-1".into(), prompt: "hello".into(), agent: Some("implement".into()), ..Default::default() };
            let _ = AgentQueueService::enqueue(folder, req).unwrap();
        }

        // Each worker checks the slots under the lock and records the job
        // it took (in another live process, pid 1) only after a while.
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let workers: Vec<_> = folders
            .iter()
            .cloned()
            .map(|folder| {
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    let _lock = crate::services::agent_active_jobs::lock_mac_slots().unwrap();
                    let taken = dequeue_startable(&folder, &[]).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    for entry in &taken {
                        let job = crate::services::agent_active_jobs::ActiveJob {
                            job_id: format!("job-{}", folder.parent().unwrap().file_name().unwrap().to_string_lossy()),
                            ticket_id: entry.ticket_id.clone(),
                            runner: "command".into(),
                            agent: None,
                            owner_pid: 1,
                            owner_started: None,
                            child_pid: 1,
                            started_at: time::now_rfc3339(),
                            session_id: None,
                            merge: false,
                            assignee_at_start: None,
                            in_setup: false,
                            request: None,
                            unrouted_request: None,
                            fallback_not_before: None,
                            fallback_limited: Vec::new(),
                            host: Default::default(),
                            provider: None,
                            starting_since: None,
                            child_started: None,
                            check: None,
                        };
                        crate::services::agent_active_jobs::register(&folder, &job);
                    }
                    taken.len()
                })
            })
            .collect();
        let started: usize = workers.into_iter().map(|worker| worker.join().unwrap()).sum();
        assert_eq!(started, 1, "the first minute's one job, from either folder");
    }

    /// DEV-1271: a worker judged other folders' jobs light by its own
    /// folder's profiles. A job of another folder whose profile is light
    /// only there counts as light: the allowance doesn't count it.
    #[test]
    #[cfg(feature = "machine")]
    fn another_folders_job_is_light_by_its_folders_profiles() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "load=10/14");
        let config = "agent:\n  memory_gate:\n    enabled: true\n  worktree:\n    max_parallel_jobs: 9\n";
        let [light, own] = ["light", "own"].map(|name| dir.path().join(name).join(".tasks"));
        for (folder, triage) in [(&light, "    light: true\n"), (&own, "    light: false\n")] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("config.yml"), format!("{config}agents:\n  triage:\n    runner: command\n    command: sh\n{triage}")).unwrap();
        }
        let job = crate::services::agent_active_jobs::ActiveJob {
            job_id: "job-light".into(),
            ticket_id: "SHA-1".into(),
            runner: "command".into(),
            agent: Some("triage".into()),
            owner_pid: 1,
            owner_started: None,
            child_pid: 1,
            started_at: time::now_rfc3339(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        };
        crate::services::agent_active_jobs::register(&light, &job);

        let slots = job_slots_for(&own, std::iter::empty(), &[], None).unwrap();
        assert_eq!(slots.mac_running, 0, "the other folder's light job doesn't count");
    }

    /// DEV-1280: the standards worker, 180 entries waiting for its 8 full
    /// slots, looked at every entry's ticket, profile and trust each 300 ms
    /// poll at 1.7 cores. A full queue is looked at once per change: a job
    /// that ends.
    #[test]
    fn a_full_queue_is_looked_at_once_per_change_not_each_poll() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 108, "  worktree:\n    max_parallel_jobs: 8\n");
        for id in 1..=100 {
            enqueue_as(&tasks_dir, "review", &format!("TEST-{id}"));
        }
        for id in 101..=108 {
            running_record(&tasks_dir, &format!("job-{id}"), &format!("TEST-{id}"), &serde_json::json!({}));
        }
        let looks = || held_looks::LOOKS.with(std::cell::Cell::get);
        let before = looks();

        for _ in 0..20 {
            AgentQueueService::worker_pass(&tasks_dir, false).unwrap();
        }
        assert_eq!(looks() - before, 1, "20 polls of an unchanged full queue look at it once");
        assert_eq!(pending_count(&tasks_dir).unwrap(), 100);

        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-101");
        AgentQueueService::worker_pass(&tasks_dir, false).unwrap();
        assert_eq!(looks() - before, 2, "a job that ends is one change: one more look");
        let first = read_queue(&tasks_dir).unwrap().unwrap().pending.into_iter().find(|entry| entry.ticket_id == "TEST-1");
        assert_eq!(first.map(|entry| entry.attempts), Some(1), "the first entry took the free slot: its start ran");
    }

    /// DEV-1265: the standards worker, its 116 entries held by the load
    /// gate, read every entry's ticket each 300 ms poll at 2-3 cores. A held
    /// queue is looked at once per change: a new entry, the gate lifting.
    #[test]
    #[cfg(feature = "machine")]
    fn a_held_queue_is_looked_at_once_per_change_not_each_poll() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _reading = EnvGuard::set("LOTAR_MEMORY_READING", "pressure=warn");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  memory_gate:\n    enabled: true\n").unwrap();
        let enqueue = |idx: usize| {
            let req = AgentJobCreateRequest {
                ticket_id: format!("HLD-{idx}"),
                prompt: "hello".to_string(),
                agent: Some("implement".to_string()),
                ..Default::default()
            };
            AgentQueueService::enqueue(&tasks_dir, req).unwrap();
        };
        (1..=100).for_each(enqueue);
        let looks = || held_looks::LOOKS.with(std::cell::Cell::get);
        let before = looks();

        for _ in 0..20 {
            AgentQueueService::worker_pass(&tasks_dir, false).unwrap();
        }
        assert!(crate::services::memory_gate::check(&tasks_dir).is_some(), "the gate holds");
        assert_eq!(looks() - before, 1, "20 polls of an unchanged held queue look at it once");
        assert_eq!(pending_count(&tasks_dir).unwrap(), 100);

        enqueue(101);
        for _ in 0..20 {
            AgentQueueService::worker_pass(&tasks_dir, false).unwrap();
        }
        assert_eq!(looks() - before, 2, "a new entry is one change: one more look");
        assert_eq!(pending_count(&tasks_dir).unwrap(), 101);
    }

    /// DEV-1265: a queue a provider's usage hold keeps waiting is looked at
    /// once per change too: the hold is no file of the queue's.
    #[test]
    #[cfg(feature = "machine")]
    fn a_queue_a_usage_hold_keeps_is_looked_at_once_per_change() {
        use crate::services::provider_usage::{UsageReading, record};
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 3, "  provider_gate:\n    max_used_percent: 90\n");
        for id in 1..=3 {
            enqueue_as(&tasks_dir, "review", &format!("TEST-{id}"));
        }
        let reading = |used: f64| UsageReading {
            provider: "codex".into(),
            account: None,
            window: Some("seven_day".into()),
            status: "allowed_warning".into(),
            used_percent: Some(used),
            resets_at: Some("2099-12-08T19:23:00Z".into()),
            // Now: a reading over 6 h old holds nothing (STALE_AFTER).
            read_at: time::now_rfc3339(),
            job_id: Some("job-1".into()),
        };
        record(reading(92.0));
        let looks = || held_looks::LOOKS.with(std::cell::Cell::get);
        let before = looks();

        for _ in 0..20 {
            AgentQueueService::worker_pass(&tasks_dir, false).unwrap();
        }
        assert_eq!(looks() - before, 1, "20 polls of a queue an unchanged usage hold keeps look at it once");
        assert_eq!(pending_count(&tasks_dir).unwrap(), 3);

        record(reading(95.0));
        for _ in 0..20 {
            AgentQueueService::worker_pass(&tasks_dir, false).unwrap();
        }
        assert_eq!(looks() - before, 2, "a new reading is one change: one more look");
        assert_eq!(pending_count(&tasks_dir).unwrap(), 3);
    }

    /// DEV-1241: while the load supervisor keeps a job paused, no queued job
    /// starts: the paused ones resume first.
    #[test]
    #[cfg(feature = "machine")]
    fn no_job_starts_while_the_load_supervisor_keeps_one_paused() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 9\n").unwrap();
        let state = serde_json::json!({
            "jobs": 1, "why": "halved: 1-minute load 80.0 over 56 on 14 cores", "adjusted_at": time::now_rfc3339(),
            "paused": [{ "job_id": "job-1", "ticket_id": "PSD-1", "since": time::now_rfc3339(), "why": "over" }]
        });
        let path = crate::services::load_supervisor::state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, state.to_string()).unwrap();
        let running = vec![("PSD-1".to_string(), "job-1".to_string())];
        let reason = AgentQueueService::slot_wait_reason(&tasks_dir, "PSD-2", &running, false, QueueRank::Normal).unwrap();
        assert_eq!(reason.as_deref(), Some("waiting for a free slot (1 running, 1 paused by the load supervisor resume first)"));
    }

    /// DEV-1145: one worker runs the queues of every folder a `lotar serve`
    /// instance serves, under the instance's folder's global limit; another
    /// worker for a served folder doesn't start.
    #[test]
    fn served_folders_share_one_worker_and_the_instance_folders_limit() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let first = dir.path().join("first/.tasks");
        let second = dir.path().join("second/.tasks");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(first.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 1\n").unwrap();
        std::fs::write(second.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 5\n").unwrap();
        let running = vec![("ONE-1".to_string(), "job-one".to_string())];
        assert_eq!(
            AgentQueueService::slot_wait_reason(&second, "TWO-1", &running, false, QueueRank::Normal).unwrap(),
            None,
            "unserved, each folder has its own limit"
        );

        crate::services::instance::record_instance(&[first.clone(), second.clone()], None).unwrap();
        let folders = crate::services::instance::worker_folders(&second);
        assert_eq!(folders, [canonical_tasks_dir(&first), canonical_tasks_dir(&second)]);
        let reason = AgentQueueService::slot_wait_reason(&second, "TWO-1", &running, false, QueueRank::Normal).unwrap();
        assert_eq!(reason.as_deref(), Some("waiting for a free slot (1 of the global agent.worktree.max_parallel_jobs 1 running)"));

        // The instance's worker holds its folder's lock: no worker starts for the other folder.
        let lock = try_worker_lock(&first).unwrap().expect("first lock");
        assert!(!worker_slot_free(&second).unwrap());
        assert!(!AgentQueueService::run_worker_with(&second, None).unwrap(), "a second worker refuses to start");
        assert!(!AgentQueueService::is_worker_running(&second), "it took no lock");
        lock.unlock().unwrap();
        drop(lock);
        assert!(worker_slot_free(&second).unwrap());
    }

    /// DEV-1239: an instance worker that fails shows its error only on the
    /// queues it ran; a folder its own worker still runs stays active.
    #[test]
    fn a_failed_instance_worker_leaves_a_folder_its_own_worker_runs_active() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _home = EnvGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1");
        let first = prioritized_queue(&dir.path().join("first"), &[("PRQ-1", "high")]);
        let second = prioritized_queue(&dir.path().join("second"), &[("PRQ-2", "high")]);
        queue(&first, "PRQ-1", "local");
        queue(&second, "PRQ-2", "local");
        crate::services::instance::record_instance(&[first.clone(), second.clone()], None).unwrap();
        // A policy error the config load refuses: the profile's host isn't in `agent.hosts`.
        std::fs::write(first.join("config.yml"), "agents:\n  bad:\n    runner: claude\n    host: nowhere\n").unwrap();
        // The second folder's own worker runs; an older error of its stays its own.
        let own = try_worker_lock(&second).unwrap().expect("second lock");
        record_worker_error(&second, "its own worker's old error");

        let failed = AgentQueueService::run_worker_with(&first, None).expect_err("the instance worker fails on its config");

        assert!(AgentQueueService::worker_error(&first).is_some_and(|error| error == failed.to_string()), "{failed}");
        assert_eq!(AgentQueueService::worker_error(&second).as_deref(), Some("its own worker's old error"), "neither recorded nor cleared");
        clear_worker_error(&second);
        let pending = AgentQueueService::list_pending(&second).unwrap();
        assert_eq!(AgentQueueService::worker_state(&second, &pending, &[], &[]).0, WorkerState::Active);
        let pending = AgentQueueService::list_pending(&first).unwrap();
        assert_eq!(AgentQueueService::worker_state(&first, &pending, &[], &[]).0, WorkerState::Stopped);
        own.unlock().unwrap();
    }

    /// DEV-1576: a hub's page said 13 running while 4 ran. A job queued in
    /// this process's memory holds no slot, and a folder's counts hold only
    /// its own jobs, so a hub's sum counts each once.
    #[test]
    fn dev1576_running_counts_only_the_jobs_that_run() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let [first, second] = ["first", "second"].map(|name| dir.path().join(name).join(".tasks"));
        for folder in [&first, &second] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("config.yml"), "default:\n  project: RUN\nagent:\n  worktree:\n    enabled: false\n    max_parallel_jobs: 1\n").unwrap();
        }
        // One job runs, in the second folder.
        let mut state = crate::services::agent_job_service::test_support::unit_job_state("job-running");
        state.record.ticket_id = "OTH-1".to_string();
        state.record.tasks_dir = second.clone();
        state.worker_running = true;
        {
            let mut registry = crate::services::agent_job_service::JOB_REGISTRY.lock().unwrap();
            registry.jobs.insert("job-running".to_string(), state);
            registry.active_by_ticket.insert("OTH-1".to_string(), "job-running".to_string());
            registry.running_count = 1;
        }
        // Two jobs of the first folder wait in memory for its slot.
        for title in ["one", "two"] {
            let task = crate::storage::task::Task::new(first.clone(), title.to_string(), crate::types::Priority::from("Medium"));
            let ticket_id = crate::storage::manager::Storage::new(&first).add(&task, "RUN", None).unwrap();
            let request = AgentJobCreateRequest { ticket_id, prompt: "p".to_string(), runner: Some("command".to_string()), ..Default::default() };
            assert_eq!(AgentJobService::start_job_with_tasks_dir(request, &first).unwrap().status, "queued");
        }

        let pending = [entry("RUN-3")];
        assert_eq!(
            entries_wait_for(&first, WorkerState::Active, &pending, &[], &[], &[], false),
            ["waiting for a free slot (1 of the global agent.worktree.max_parallel_jobs 1 running)"]
        );
        let counts = |overview: LoTaRResult<QueueOverview>| overview.map(|overview| (overview.stats.running, overview.stats.queued)).unwrap();
        assert_eq!(counts(AgentQueueService::overview(&first)), (0, 2), "the primary leaves out the other folder's job");
        assert_eq!(counts(AgentQueueService::status_overview(&first)), (0, 2));
        assert_eq!(counts(AgentQueueService::external_overview(&second)), (1, 0));
        // The reason stays short however many jobs wait in memory.
        assert_eq!(
            AgentQueueService::overview(&first).unwrap().reason,
            Some(format!("2 jobs queued in the memory of lotar process {}, which starts them", std::process::id()))
        );
    }

    /// DEV-865: this process's queued jobs and the queue file's tickets are
    /// different jobs, so Queued adds them; running jobs are in both counts.
    #[test]
    fn queued_adds_this_process_jobs_to_the_queue_file_tickets() {
        let own = AgentQueueStats { running: 1, queued: 1, max_parallel: Some(2) };
        let stats = combined_stats(own, 2, 3);
        assert_eq!((stats.running, stats.queued, stats.max_parallel), (2, 4, Some(2)));
        let stats = combined_stats(AgentQueueStats { running: 2, queued: 0, max_parallel: None }, 1, 0);
        assert_eq!((stats.running, stats.queued), (2, 0));
    }

    #[cfg(unix)]
    #[test]
    #[cfg(feature = "machine")]
    fn only_dispatch_wakes_an_unreachable_agent_host() {
        use crate::config::types::AgentHostConfig;
        use crate::services::agent_hosts::{Probe, fake_host, fake_probe};

        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let _shell = EnvGuard::set("SHELL", "/bin/sh");
        let tasks_dir = prioritized_queue(dir.path(), &[("PRQ-1", "high"), ("PRQ-2", "medium")]);
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 1\nagents:\n  overflow:\n    runner: codex\n").unwrap();
        fake_host(
            "overflow",
            "offline",
            AgentHostConfig {
                ssh: "offline".into(),
                t3_environment: "offline".into(),
                max_jobs: 1,
                hours: None,
                timezone: None,
                wake: Some(":".into()),
                repos: Vec::new(),
                note: None,
            },
        );
        fake_probe("offline", Probe::Down("doesn't answer".into()));
        let stamp = queue_dir().join("host-offline.woke");

        queue(&tasks_dir, "PRQ-1", "local");
        queue(&tasks_dir, "PRQ-2", "overflow");
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let hold = MemoryHold { reason: "low memory".into(), since: "2026-11-21T00:00:00Z".parse().unwrap(), gate: Gate::Memory };
        let held = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[hold.launch_hold()], true);
        assert!(held[1].starts_with("waiting for memory"), "{}", held[1]);
        assert!(!stamp.exists(), "gate-held listing must not wake the host");

        let full = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true);
        assert!(full[1].contains("offline: doesn't answer"), "{}", full[1]);
        assert!(!stamp.exists(), "full-slot listing must not wake the host");

        // The status poll (DEV-1002) skips placement: it neither probes nor
        // wakes, with free slots short or memory or CPU held.
        let polled = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], false);
        assert!(polled[1].starts_with("waiting for a free slot"), "{}", polled[1]);
        assert!(!polled[1].contains("offline"), "{}", polled[1]);
        let polled = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[hold.launch_hold()], false);
        assert_eq!(polled[1], format!("waiting for memory: {}", hold.describe()), "no host check while held");
        assert!(!stamp.exists(), "a status poll must not wake the host");

        let started = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].ticket_id, "PRQ-1");
        assert!(stamp.is_file(), "dispatch should request a wake for PRQ-2");
    }

    /// DEV-771: each waiting entry says what it waits for, in the order the
    /// worker's round checks it.
    #[test]
    #[cfg(feature = "machine")]
    fn each_waiting_entry_says_what_it_waits_for() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 2\n").unwrap();
        // Another live process (pid 1) runs a job on WFA-1.
        let elsewhere = crate::services::agent_active_jobs::ActiveJob {
            job_id: "job-elsewhere".into(),
            ticket_id: "WFA-1".into(),
            runner: "command".into(),
            agent: Some("a".into()),
            owner_pid: 1,
            owner_started: None,
            child_pid: 1,
            started_at: "2026-11-21T00:00:00Z".into(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        };
        crate::services::agent_active_jobs::register(&tasks_dir, &elsewhere);
        let later = AgentQueueEntry { not_before: Some("2999-01-01T00:00:00Z".into()), ..entry("WFA-4") };
        let pending = [entry("WFA-5"), later, entry("WFA-1"), entry("WFA-2")];
        let taken = [pending[0].clone()];

        let stats = AgentQueueService::queue_stats(&tasks_dir, &pending);
        assert_eq!((stats.running, stats.queued, stats.max_parallel), (1, 4, Some(2)), "the other process's job and the configured limit count");

        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &taken, &[], &[], true);
        assert_eq!(why[0], "starting");
        assert_eq!(why[1], "waiting for a provider's usage limit to reset at 2999-01-01T00:00:00Z");
        assert_eq!(why[2], "waiting for its ticket's running job job-elsewhere", "WFA-1 takes no slot; WFA-5, starting, takes the second");
        assert_eq!(why[3], "waiting for a free slot (2 of the global agent.worktree.max_parallel_jobs 2 running)");

        let hold = MemoryHold { reason: "swap 9.5 of 10.0 GB used".into(), since: "2026-11-21T00:00:00Z".parse().unwrap(), gate: Gate::Memory };
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending[1..], &[], &[], &[hold.launch_hold()], true);
        assert!(why.iter().all(|why| why.starts_with("waiting for memory: swap 9.5 of 10.0 GB used")), "{why:?}");
        let disk = DiskHold { reason: "41.5 GB free on the job worktrees' disk, under the floor of 60 GB".into(), since: hold.since };
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending[1..], &[], &[], &[disk.launch_hold()], true);
        assert!(why.iter().all(|why| why.starts_with("waiting for disk space: 41.5 GB free")), "{why:?}");

        let (pause, _) = AgentQueueService::pause(&tasks_dir, PauseReason::Disk, None, "No space left on device", "job-9", &entry("WFA-9")).unwrap();
        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending[2..], &[], std::slice::from_ref(&pause), &[], true);
        assert!(why.iter().all(|why| why.starts_with("waiting for the paused queue: the disk is full since")), "{why:?}");
        // DEV-1362: the pause WFA-9 opened holds the other tickets' entries
        // too, and says until when; a reset still ahead holds its entry.
        let held: Vec<Option<String>> = entries_waits(&tasks_dir, WorkerState::Active, &pending[1..], &[], std::slice::from_ref(&pause), &[], true)
            .into_iter()
            .map(|(_, held_until)| held_until)
            .collect();
        assert_eq!(held, [Some(pause.next_try_at.clone()), Some(pause.next_try_at.clone()), Some(pause.next_try_at.clone())]);
        let held = entries_waits(&tasks_dir, WorkerState::Active, &pending[1..], &[], &[], &[], true);
        assert_eq!(held.iter().map(|(_, held_until)| held_until.as_deref()).collect::<Vec<_>>(), [Some("2999-01-01T00:00:00Z"), None, None]);

        let why = entries_wait_for(&tasks_dir, WorkerState::Stopped, &pending, &[], &[], &[], true);
        assert!(why.iter().all(|why| why.contains("lotar agent queue resume")), "{why:?}");
        crate::services::agent_active_jobs::unregister(&tasks_dir, &elsewhere.job_id);
    }

    /// DEV-2505: an entry several things hold names the first of them, in
    /// the listing's order; each one that ends shows the next.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2505_an_entry_names_the_first_of_the_things_it_waits_for() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = codex_queue(dir.path(), 1, "  worktree:\n    max_parallel_jobs: 1\n");
        std::fs::create_dir_all(queue_dir()).unwrap();
        running_record(&tasks_dir, "job-1", "TEST-1", &serde_json::json!({}));
        let later = "2999-01-01T00:00:00Z";
        let mut waiting = AgentQueueEntry {
            agent: "review".into(),
            not_before: Some(later.into()),
            failed_start: Some(FailedStart { retry_at: later.into(), error: "runner missing".into() }),
            held_by: Some("thread-1".into()),
            held_by_until: Some(later.into()),
            ..entry("TEST-1")
        };
        let (disk, _) = AgentQueueService::pause(&tasks_dir, PauseReason::Disk, None, "No space left on device", "job-9", &entry("TEST-9")).unwrap();
        AgentQueueService::hold_provider(&tasks_dir, "codex", later).unwrap();
        let usage = AgentQueueService::pauses(&tasks_dir).into_iter().find(|pause| pause.reason == PauseReason::Usage).unwrap();
        let hold = MemoryHold { reason: "low memory".into(), since: "2026-11-21T00:00:00Z".parse().unwrap(), gate: Gate::Memory }.launch_hold();
        let why = |state: WorkerState, entry: &AgentQueueEntry, pauses: &[QueuePause], holds: &[Hold]| {
            entries_wait_for(&tasks_dir, state, std::slice::from_ref(entry), &[], pauses, holds, true).remove(0)
        };
        let both = [disk.clone(), usage];
        let disk = &both[..1];
        let holds = [hold];

        assert_eq!(why(WorkerState::Stopped, &waiting, &both, &holds), "waiting for the codex usage hold until 2999-01-01T00:00:00+00:00");
        assert_eq!(why(WorkerState::Stopped, &waiting, disk, &holds), "waiting for a queue worker; start one with `lotar agent queue resume`");
        record_worker_error(&tasks_dir, "no config\n");
        assert_eq!(why(WorkerState::Stopped, &waiting, disk, &holds), "waiting for a queue worker, which stopped: no config");
        assert_eq!(why(WorkerState::Active, &waiting, disk, &holds), format!("waiting for memory: {}", holds[0].description));
        assert_eq!(why(WorkerState::Active, &waiting, disk, &[]), format!("waiting for a provider's usage limit to reset at {later}"));
        waiting.not_before = None;
        assert_eq!(why(WorkerState::Active, &waiting, disk, &[]), disk[0].waits_for());
        assert_eq!(why(WorkerState::Active, &waiting, &[], &[]), format!("waiting to try again at {later} after a failed start: runner missing"));
        waiting.failed_start = None;
        assert_eq!(why(WorkerState::Active, &waiting, &[], &[]), "waiting for its ticket's running job job-1");
        waiting.ticket_id = "TEST-2".into();
        assert_eq!(why(WorkerState::Active, &waiting, &[], &[]), "waiting for the T3 Code thread thread-1 of its ticket's earlier job");
        // DEV-2507: the worker no longer goes by an answer this old, and one an older lotar saved has no time.
        for until in [Some("2026-01-01T00:00:00Z".to_string()), None] {
            waiting.held_by_until = until;
            assert_eq!(why(WorkerState::Active, &waiting, &[], &[]), "waiting for a free slot (1 of the global agent.worktree.max_parallel_jobs 1 running)");
        }
        waiting.held_by = None;
        assert_eq!(why(WorkerState::Active, &waiting, &[], &[]), "waiting for a free slot (1 of the global agent.worktree.max_parallel_jobs 1 running)");
        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-1");
        assert_eq!(why(WorkerState::Active, &waiting, &[], &[]), "starting with the worker's next round");
    }

    /// DEV-2505: a usage limit's reset says why no usage fallback takes the
    /// entry, and a usage hold keeps a job whose T3 Code default is unknown.
    #[test]
    fn dev2505_usage_waits_name_the_skipped_fallbacks_and_the_unknown_t3_default() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = fallback_list_queue(dir.path(), 1, "  provider_gate:\n    max_parallel_jobs: 0\n");
        for (provider, until) in [("gemini", "2099-12-02T00:00:00Z"), ("codex", "2099-12-03T00:00:00Z")] {
            AgentQueueService::hold_provider(&tasks_dir, provider, until).unwrap();
        }
        let pauses = AgentQueueService::pauses(&tasks_dir);
        let why = |entry: AgentQueueEntry| entries_wait_for(&tasks_dir, WorkerState::Active, &[entry], &[], &pauses, &[], false).remove(0);
        let limited = AgentQueueEntry {
            agent: "fix".into(),
            session: Some(crate::config::types::AgentSession::Fresh),
            not_before: Some("2099-12-01T00:00:00Z".into()),
            ..entry("TEST-1")
        };
        assert_eq!(
            why(limited),
            "waiting for a provider's usage limit to reset at 2099-12-01T00:00:00Z; usage_fallback skipped gemini (pro) held until 2099-12-02T00:00:00+00:00, codex (gpt-6.2-sol) held until 2099-12-03T00:00:00+00:00"
        );
        let unknown = AgentQueueEntry { agent: String::new(), runner: Some("t3".into()), ..entry("TEST-1") };
        assert_eq!(why(unknown), "waiting to resolve T3 Code's default provider while a usage hold is active");
    }

    /// DEV-2508: while memory holds the Mac, an entry whose usage limit's
    /// reset is ahead says its agent host takes it exactly when the worker's
    /// round sends it there: while a usage fallback has room.
    #[test]
    #[cfg(feature = "machine")]
    fn dev2508_a_held_entry_on_its_fallback_names_the_host_that_takes_it() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = fallback_list_queue(dir.path(), 1, "  provider_gate:\n    max_parallel_jobs: 0\n");
        let dyson = crate::config::types::AgentHostConfig {
            ssh: "dyson".into(),
            t3_environment: "dyson".into(),
            max_jobs: 9,
            hours: None,
            timezone: Some("UTC".into()),
            wake: None,
            repos: Vec::new(),
            note: None,
        };
        crate::services::agent_hosts::fake_host("fix", "dyson", dyson);
        crate::services::agent_hosts::fake_probe("dyson", crate::services::agent_hosts::Probe::Ready);
        let hold = memory_hold().launch_hold();
        let limited = [AgentQueueEntry {
            agent: "fix".into(),
            session: Some(crate::config::types::AgentSession::Fresh),
            not_before: Some("2099-12-01T00:00:00Z".into()),
            ..entry("TEST-1")
        }];
        let listed = || {
            let pauses = AgentQueueService::pauses(&tasks_dir);
            entries_wait_for(&tasks_dir, WorkerState::Active, &limited, &[], &pauses, std::slice::from_ref(&hold), true).remove(0)
        };
        let started = || {
            with_locked_queue(&tasks_dir, |state| state.pending = limited.to_vec()).unwrap();
            dequeue_startable(&tasks_dir, std::slice::from_ref(&hold)).unwrap()
        };

        assert_eq!(listed(), "starting on dyson with the worker's next round");
        let taken = started();
        assert_eq!(taken[0].fallback.as_ref().map(|fallback| fallback.provider.as_str()), Some("gemini"));
        assert!(crate::services::agent_hosts::take_reserved("TEST-1").is_some(), "the round sends it to the host");

        for provider in ["gemini", "codex"] {
            AgentQueueService::hold_provider(&tasks_dir, provider, "2099-12-02T00:00:00Z").unwrap();
        }
        assert_eq!(listed(), waiting_text(&hold), "no fallback has room: the reset keeps it");
        assert!(started().is_empty());
    }

    /// DEV-1362: each listed entry says the provider and model its job
    /// would run on: the entry's own model wins over its profile's.
    #[test]
    fn an_entry_lists_the_provider_and_model_of_its_profile() {
        let dir = tempdir().unwrap();
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "agents:\n  review:\n    runner: t3\n    provider: codex\n    model: gpt-5\n  fix:\n    runner: claude\n",
        )
        .unwrap();
        let queued = |agent: &str, model: Option<&str>| {
            let req = AgentJobCreateRequest {
                ticket_id: "DEV-1".into(),
                prompt: "p".into(),
                agent: Some(agent.into()),
                model: model.map(str::to_string),
                ..Default::default()
            };
            AgentQueueEntry::retry_of(&req, None, None)
        };
        let pending = [queued("review", None), queued("review", Some("gpt-5-mini")), queued("fix", None), queued("unknown", None)];
        let planned = planned_runs(&tasks_dir, &pending);
        assert_eq!(
            planned,
            [
                Some(("codex".to_string(), Some("gpt-5".to_string()))),
                Some(("codex".to_string(), Some("gpt-5-mini".to_string()))),
                Some(("claude".to_string(), None)),
                None,
            ]
        );
        let listed =
            QueuedEntry { entry: pending[0].clone(), waits_for: String::new(), held_until: None, starting: false, planned: planned[0].clone() }.to_api();
        assert_eq!((listed.provider.as_deref(), listed.model.as_deref()), (Some("codex"), Some("gpt-5")));
    }

    #[test]
    fn an_entry_says_when_the_worker_waits_for_the_machine_slot_lock() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::create_dir_all(queue_dir()).unwrap();
        let pending = [entry("SLW-1")];
        let why = || entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], false).remove(0);
        assert_eq!(why(), "starting with the worker's next round");

        record_slot_lock_wait(&tasks_dir, true);
        let at = slot_lock_wait(&tasks_dir).unwrap();
        assert_eq!(why(), format!("waiting for the machine slot lock: another start held it over 5 s at {at}"));
        std::fs::write(slot_lock_wait_path(&tasks_dir), "2000-01-01T00:00:00Z").unwrap();
        record_slot_lock_wait(&tasks_dir, true);
        assert_eq!(slot_lock_wait(&tasks_dir).as_deref(), Some("2000-01-01T00:00:00Z"), "the first pass in a row that waited");

        record_slot_lock_wait(&tasks_dir, false);
        assert_eq!(why(), "starting with the worker's next round");
    }

    /// DEV-977 review: an entry whose ticket has a running job or holding
    /// thread waits for that, not for a slot or a host that refuses its
    /// repository; `agent queue` and `list-jobs` both show this reason.
    #[cfg(unix)]
    #[test]
    #[cfg(feature = "machine")]
    fn a_busy_tickets_entry_names_its_job_not_the_host() {
        use crate::config::types::AgentHostConfig;
        use crate::services::agent_hosts::fake_host;

        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 1\nagents:\n  limited:\n    runner: codex\n").unwrap();
        let elsewhere = dir.path().join("elsewhere").display().to_string();
        fake_host(
            "limited",
            "dyson",
            AgentHostConfig {
                ssh: "dyson".into(),
                t3_environment: "dyson".into(),
                max_jobs: 1,
                hours: None,
                timezone: None,
                wake: None,
                repos: vec![elsewhere],
                note: None,
            },
        );
        // Another live process (pid 1) runs RBQ-1's job in the only slot.
        let running = crate::services::agent_active_jobs::ActiveJob {
            job_id: "job-rbq".into(),
            ticket_id: "RBQ-1".into(),
            runner: "command".into(),
            agent: Some("limited".into()),
            owner_pid: 1,
            owner_started: None,
            child_pid: 1,
            started_at: "2026-12-03T00:00:00Z".into(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        };
        crate::services::agent_active_jobs::register(&tasks_dir, &running);
        let limited = |ticket: &str| {
            AgentQueueEntry::retry_of(
                &AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some("limited".into()), ..Default::default() },
                None,
                None,
            )
        };
        let held = AgentQueueEntry { held_by: Some("thread-1".into()), held_by_until: Some("2999-01-01T00:00:00Z".into()), ..limited("RBQ-3") };
        let pending = [limited("RBQ-1"), limited("RBQ-2"), held];

        let why = entries_wait_for(&tasks_dir, WorkerState::Active, &pending, &[], &[], &[], true);
        assert_eq!(why[0], "waiting for its ticket's running job job-rbq");
        assert!(why[1].starts_with("waiting for a free slot") && why[1].contains("; dyson: not for repository "), "{}", why[1]);
        assert_eq!(why[2], "waiting for the T3 Code thread thread-1 of its ticket's earlier job");
        crate::services::agent_active_jobs::unregister(&tasks_dir, &running.job_id);
    }

    #[test]
    fn a_taken_entry_stays_queued_until_its_job_is_registered() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        for ticket in ["TKN-1", "TKN-2"] {
            let req = AgentJobCreateRequest {
                ticket_id: ticket.to_string(),
                prompt: "hello".to_string(),
                agent: Some("implement".to_string()),
                ..Default::default()
            };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        }

        // A worker takes both and dies before it starts their jobs.
        assert_eq!(dequeue_startable(&tasks_dir, &[]).unwrap().len(), 2);
        let listed: Vec<_> = AgentQueueService::list_pending(&tasks_dir).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(listed, ["TKN-1", "TKN-2"], "taken entries are still queued");

        // The next worker takes them again, in their order.
        restore_taken(&tasks_dir).unwrap();
        let entries = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(entries.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TKN-1", "TKN-2"]);

        // A removed entry is not queued again by its retry.
        assert!(AgentQueueService::remove(&tasks_dir, "TKN-1").unwrap());
        settle_taken(&tasks_dir, &entries[0], Some(&entries[0])).unwrap();
        let listed: Vec<_> = AgentQueueService::list_pending(&tasks_dir).unwrap().into_iter().map(|entry| entry.ticket_id).collect();
        assert_eq!(listed, ["TKN-2"]);
    }

    #[test]
    fn an_entry_given_up_after_its_retries_says_why_on_its_ticket() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: GVU\n").unwrap();
        let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
        crate::services::task_service::TaskService::create(
            &mut storage,
            crate::api_types::TaskCreate { title: "Given up".to_string(), project: Some("GVU".to_string()), ..Default::default() },
        )
        .unwrap();
        let req =
            AgentJobCreateRequest { ticket_id: "GVU-1".to_string(), prompt: "hello".to_string(), agent: Some("implement".to_string()), ..Default::default() };
        assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());

        let err = LoTaRError::ValidationError("runner missing".to_string());
        for attempt in 0..=MAX_ATTEMPTS {
            let entry = dequeue_startable(&tasks_dir, &[]).unwrap().remove(0);
            assert_eq!(requeue_entry(&tasks_dir, entry, &err).unwrap(), attempt < MAX_ATTEMPTS);
            if attempt == MAX_ATTEMPTS {
                break;
            }
            // Each retry waits, longer each time (DEV-1207): not taken before then.
            let queued = AgentQueueService::list_pending(&tasks_dir).unwrap().remove(0);
            let failed = queued.failed_start.clone().unwrap();
            assert_eq!(failed.error, "Validation error: runner missing");
            let wait = time::parse_rfc3339(&failed.retry_at).unwrap() - jiff::Timestamp::now();
            let delay = 30 << attempt;
            assert!(wait.as_secs() > delay - 5 && wait.as_secs() <= delay, "attempt {attempt}: waits {wait:?}, not {delay}s");
            assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "attempt {attempt}: taken before its retry time");
            let why = entries_wait_for(&tasks_dir, WorkerState::Active, std::slice::from_ref(&queued), &[], &[], &[], false);
            assert_eq!(why[0], format!("waiting to try again at {} after a failed start: Validation error: runner missing", failed.retry_at));
            // Its retry time comes.
            with_locked_queue(&tasks_dir, |state| state.pending[0].failed_start.as_mut().unwrap().retry_at = "2000-01-01T00:00:00Z".into()).unwrap();
        }

        assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty());
        let task = crate::services::task_service::TaskService::get(&storage, "GVU-1", None).unwrap();
        let said: Vec<_> = task.comments.iter().map(|comment| comment.text.as_str()).collect();
        assert_eq!(said, ["The queued @implement job did not start after 4 tries and left the queue: Validation error: runner missing"]);
    }

    #[test]
    fn remove_takes_the_ticket_ids_aliases() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        for ticket in ["TST-1", "TST-2"] {
            assert!(AgentQueueService::enqueue(&tasks_dir, entry(ticket).request()).unwrap());
        }
        assert!(AgentQueueService::remove(&tasks_dir, "TST-001").unwrap(), "a zero-padded id");
        assert!(!AgentQueueService::remove(&tasks_dir, "TST-1").unwrap(), "removed already");
        // As `move` and `unpark`: the prefix's case counts.
        assert!(!AgentQueueService::remove(&tasks_dir, "tst-2").unwrap());
        assert!(AgentQueueService::remove(&tasks_dir, "TST-2").unwrap());
        assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty());
    }

    /// A queue of one slot whose tickets have the given priorities (DEV-786).
    fn prioritized_queue(dir: &Path, tickets: &[(&str, &str)]) -> PathBuf {
        let tasks_dir = dir.join("tasks");
        std::fs::create_dir_all(tasks_dir.join("PRQ")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 1\n").unwrap();
        for (ticket, priority) in tickets {
            let number = ticket.trim_start_matches("PRQ-");
            std::fs::write(
                tasks_dir.join(format!("PRQ/{number}.yml")),
                format!("title: t{number}\nstatus: Todo\npriority: {priority}\ntype: feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
            )
            .unwrap();
        }
        tasks_dir
    }

    fn queue(tasks_dir: &Path, ticket: &str, agent: &str) {
        let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: format!("{agent} {ticket}"), agent: Some(agent.into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(tasks_dir, req).unwrap());
    }

    fn order(tasks_dir: &Path) -> Vec<String> {
        AgentQueueService::list_pending(tasks_dir).unwrap().iter().map(|entry| format!("{} {}", entry.kind(), entry.ticket_id)).collect()
    }

    /// DEV-786: the queue starts the higher priority first, then releases,
    /// merges and reviews before fixes, then by arrival; an entry put back
    /// (its ticket was busy) returns to its place; a paused job's retry
    /// stays first.
    #[test]
    fn the_queue_starts_the_higher_priority_first_then_by_kind_then_arrival() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = prioritized_queue(
            dir.path(),
            &[("PRQ-1", "Low"), ("PRQ-2", "High"), ("PRQ-3", "Medium"), ("PRQ-4", "Medium"), ("PRQ-5", "Medium"), ("PRQ-6", "High")],
        );

        queue(&tasks_dir, "PRQ-1", "fix");
        queue(&tasks_dir, "PRQ-2", "fix");
        let started = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(started.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["PRQ-2"], "the High starts first");
        assert_eq!(started[0].priority.as_deref(), Some("High"));
        // Its ticket is busy: the entry goes back to its place, not to the end.
        settle_taken(&tasks_dir, &started[0], Some(&started[0])).unwrap();

        queue(&tasks_dir, "PRQ-3", "fix");
        queue(&tasks_dir, "PRQ-4", "review");
        queue(&tasks_dir, "PRQ-5", "merge");
        queue(&tasks_dir, "PRQ-3", "release");
        queue(&tasks_dir, "PRQ-6", "fix-retry");
        assert_eq!(
            order(&tasks_dir),
            ["fix PRQ-2", "fix PRQ-6", "release PRQ-3", "merge PRQ-5", "review PRQ-4", "fix PRQ-3", "fix PRQ-1"],
            "priority wins over kind, kind over arrival"
        );

        AgentQueueService::requeue_first(&tasks_dir, &entry("PRQ-1")).unwrap();
        queue(&tasks_dir, "PRQ-6", "review");
        let order = order(&tasks_dir);
        assert_eq!(order[..3], ["a PRQ-1", "review PRQ-6", "fix PRQ-2"], "the retry stays first: {order:?}");
    }

    /// DEV-786: a paused job's retry and a usage-limit retry are built from
    /// the job's request, which has no priority: they read it from the ticket.
    #[test]
    fn a_retry_shows_its_tickets_priority() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = prioritized_queue(dir.path(), &[("PRQ-1", "High"), ("PRQ-2", "Low")]);

        AgentQueueService::requeue_first(&tasks_dir, &entry("PRQ-1")).unwrap();
        AgentQueueService::pause(&tasks_dir, PauseReason::Disk, None, "No space left on device", "job-1", &entry("PRQ-2")).unwrap();

        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let shown: Vec<_> = pending.iter().map(|entry| (entry.ticket_id.as_str(), entry.priority.as_deref())).collect();
        assert_eq!(shown, [("PRQ-2", Some("Low")), ("PRQ-1", Some("High"))]);
    }

    /// DEV-786: an entry whose ticket has a running job waits without a
    /// slot, so a lower one starts meanwhile; a moved entry whose start
    /// fails goes back where it was moved to.
    #[test]
    fn a_busy_tickets_entry_leaves_its_slot_to_the_next_one() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = prioritized_queue(dir.path(), &[("PRQ-1", "High"), ("PRQ-2", "Low"), ("PRQ-3", "Low")]);
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  worktree:\n    max_parallel_jobs: 2\n").unwrap();
        queue(&tasks_dir, "PRQ-1", "fix");
        queue(&tasks_dir, "PRQ-2", "fix");
        queue(&tasks_dir, "PRQ-3", "review");
        AgentQueueService::move_entry(&tasks_dir, "PRQ-2", None, QueueMove::Up).unwrap();
        assert_eq!(order(&tasks_dir), ["fix PRQ-1", "fix PRQ-2", "review PRQ-3"]);

        // PRQ-1's earlier job still runs, in one of the two slots.
        let running = crate::services::agent_active_jobs::ActiveJob {
            job_id: "job-prq-1".into(),
            ticket_id: "PRQ-1".into(),
            runner: "codex".into(),
            agent: Some("fix".into()),
            owner_pid: std::process::id(),
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        };
        crate::services::agent_active_jobs::register(&tasks_dir, &running);
        let started = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(started.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["PRQ-2"], "the busy High leaves the free slot");

        // Its start fails: the moved entry goes back to its place, not first.
        assert!(requeue_entry(&tasks_dir, started[0].clone(), &LoTaRError::ValidationError("runner missing".into())).unwrap());
        assert_eq!(order(&tasks_dir), ["fix PRQ-1", "fix PRQ-2", "review PRQ-3"]);

        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-prq-1");
        let started = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(started.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["PRQ-1", "PRQ-3"], "PRQ-2 waits for its retry (DEV-1207)");
    }

    /// DEV-786: a moved entry keeps its prompt and settings and its place:
    /// moved to the front, it starts next; later entries go among the
    /// others.
    #[test]
    fn a_moved_entry_starts_in_its_new_place_with_its_prompt() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = prioritized_queue(dir.path(), &[("PRQ-1", "Medium"), ("PRQ-2", "Medium"), ("PRQ-3", "Low"), ("PRQ-4", "High")]);
        for ticket in ["PRQ-1", "PRQ-2"] {
            queue(&tasks_dir, ticket, "fix");
        }
        let req = AgentJobCreateRequest {
            ticket_id: "PRQ-3".into(),
            prompt: "Review PRQ-3 as the rule said".into(),
            agent: Some("review".into()),
            model: Some("haiku".into()),
            effort: Some("low".into()),
            thread_name: Some("PRQ-3 review".into()),
            ..Default::default()
        };
        assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        assert_eq!(order(&tasks_dir), ["fix PRQ-1", "fix PRQ-2", "review PRQ-3"]);

        let moved = AgentQueueService::move_entry(&tasks_dir, "PRQ-3", None, QueueMove::Up).unwrap();
        assert_eq!((moved.position, moved.total), (2, 3));
        AgentQueueService::move_entry(&tasks_dir, "PRQ-3", Some("@review"), QueueMove::Last).unwrap();
        AgentQueueService::move_entry(&tasks_dir, "PRQ-2", None, QueueMove::Down).unwrap();
        assert_eq!(order(&tasks_dir), ["fix PRQ-1", "review PRQ-3", "fix PRQ-2"]);
        let moved = AgentQueueService::move_entry(&tasks_dir, "PRQ-2", None, QueueMove::First).unwrap();
        assert_eq!((moved.position, moved.total), (1, 3));
        AgentQueueService::move_entry(&tasks_dir, "PRQ-3", None, QueueMove::First).unwrap();
        assert_eq!(order(&tasks_dir), ["review PRQ-3", "fix PRQ-2", "fix PRQ-1"]);
        // A High ticket queued later goes among the entries not moved.
        queue(&tasks_dir, "PRQ-4", "fix");
        assert_eq!(order(&tasks_dir), ["review PRQ-3", "fix PRQ-2", "fix PRQ-4", "fix PRQ-1"]);

        let started = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(started.len(), 1);
        let entry = &started[0];
        assert_eq!(
            (entry.ticket_id.as_str(), entry.agent.as_str(), entry.prompt.as_str(), entry.model.as_deref(), entry.effort.as_deref()),
            ("PRQ-3", "review", "Review PRQ-3 as the rule said", Some("haiku"), Some("low")),
            "the moved entry starts next as it was queued"
        );
        assert_eq!(entry.thread_name.as_deref(), Some("PRQ-3 review"));

        let starting = AgentQueueService::move_entry(&tasks_dir, "PRQ-3", None, QueueMove::Last).unwrap_err().to_string();
        assert!(starting.contains("is starting"), "{starting}");
        let missing = AgentQueueService::move_entry(&tasks_dir, "PRQ-9", None, QueueMove::Up).unwrap_err().to_string();
        assert!(missing.contains("PRQ-9 is not in the queue"), "{missing}");
        queue(&tasks_dir, "PRQ-2", "review");
        let ambiguous = AgentQueueService::move_entry(&tasks_dir, "PRQ-2", None, QueueMove::Up).unwrap_err().to_string();
        assert!(ambiguous.contains("PRQ-2 is queued for @fix, @review"), "{ambiguous}");
    }

    /// A tasks dir with project RID and one ticket, RID-1, queued for @fix,
    /// then hard-deleted and created again: the new RID-1 reuses the ID.
    fn queued_ticket_that_gets_reused(dir: &Path) -> (PathBuf, crate::storage::manager::Storage) {
        queued_ticket_that_gets_deleted(dir, true)
    }

    /// A tasks dir with project RID and one ticket, RID-1, queued for @fix
    /// and then hard-deleted; `recreate` creates a new RID-1 afterwards.
    fn queued_ticket_that_gets_deleted(dir: &Path, recreate: bool) -> (PathBuf, crate::storage::manager::Storage) {
        let tasks_dir = dir.join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: RID\n").unwrap();
        let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
        let create = |storage: &mut crate::storage::manager::Storage, title: &str| {
            crate::services::task_service::TaskService::create(
                storage,
                crate::api_types::TaskCreate { title: title.to_string(), project: Some("RID".to_string()), ..Default::default() },
            )
            .unwrap()
        };
        assert_eq!(create(&mut storage, "Example ticket").id, "RID-1");
        let req = AgentJobCreateRequest { ticket_id: "RID-1".into(), prompt: "Work the example".into(), agent: Some("fix".into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        crate::services::task_service::TaskService::delete_with_options(&mut storage, "RID-1", None, true).unwrap();
        if recreate {
            assert_eq!(create(&mut storage, "The finding").id, "RID-1", "a hard delete frees the ID");
        }
        (tasks_dir, storage)
    }

    /// DEV-843: the new ticket's job replaces the one queued for the deleted ticket.
    #[test]
    fn a_ticket_that_reuses_a_deleted_tickets_id_replaces_its_queued_job() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (tasks_dir, storage) = queued_ticket_that_gets_reused(dir.path());

        let req = AgentJobCreateRequest { ticket_id: "RID-1".into(), prompt: "Work the finding".into(), agent: Some("fix".into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(&tasks_dir, req.clone()).unwrap());
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let created = crate::services::task_service::TaskService::get(&storage, "RID-1", None).unwrap().created;
        assert_eq!(
            pending.iter().map(|entry| (entry.prompt.as_str(), entry.ticket_created.as_deref())).collect::<Vec<_>>(),
            [("Work the finding", Some(created.as_str()))]
        );
        assert!(!AgentQueueService::enqueue(&tasks_dir, req).unwrap(), "the same ticket's job is still queued once");
    }

    /// DEV-843: an entry whose ticket was deleted (and its ID reused) leaves the queue unstarted.
    #[test]
    fn an_entry_whose_ticket_was_deleted_leaves_the_queue_without_starting() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (tasks_dir, storage) = queued_ticket_that_gets_reused(dir.path());

        let entry = dequeue_startable(&tasks_dir, &[]).unwrap().remove(0);
        assert!(entry_ticket_gone(&tasks_dir, &entry).is_some());
        start_entry(&tasks_dir, entry.clone()).unwrap();
        settle_taken(&tasks_dir, &entry, None).unwrap();

        assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty());
        let task = crate::services::task_service::TaskService::get(&storage, "RID-1", None).unwrap();
        let said: Vec<_> = task.comments.iter().map(|comment| comment.text.as_str()).collect();
        assert_eq!(
            said,
            ["The queued @fix job left the queue without starting: it was queued for an earlier RID-1 that was deleted; this ticket reuses its ID."]
        );
        let legacy = AgentQueueEntry { ticket_created: None, ..entry };
        assert_eq!(entry_ticket_gone(&tasks_dir, &legacy), None, "an entry queued before entries knew their ticket is not checked");
    }

    /// DEV-923: an entry whose ticket was hard-deleted and not created again
    /// leaves the queue unstarted, spends no attempt and comments nowhere.
    #[test]
    fn an_entry_whose_ticket_is_gone_leaves_the_queue_without_starting_or_commenting() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (tasks_dir, storage) = queued_ticket_that_gets_deleted(dir.path(), false);
        let files_before = files_under(&tasks_dir);

        let entry = dequeue_startable(&tasks_dir, &[]).unwrap().remove(0);
        assert_eq!(entry_ticket_gone(&tasks_dir, &entry).as_deref(), Some("RID-1 no longer exists"));
        // Ok is the worker's started branch: the entry is settled, not
        // requeued with one attempt more.
        start_entry(&tasks_dir, entry.clone()).unwrap();
        settle_taken(&tasks_dir, &entry, None).unwrap();

        assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty());
        assert!(AgentQueueService::list_parked(&tasks_dir).unwrap().is_empty());
        assert!(!AgentJobService::active_jobs().iter().any(|(ticket, _)| ticket == "RID-1"), "no job started");
        assert!(crate::services::agent_active_jobs::list(&tasks_dir).iter().all(|job| job.ticket_id != "RID-1"), "no job started");
        assert!(matches!(crate::services::task_service::TaskService::get(&storage, "RID-1", None), Err(LoTaRError::TaskNotFound(_))));
        assert_eq!(files_under(&tasks_dir), files_before, "no ticket or comment was written");
    }

    /// A DONE-1 ticket with a @fix job queued for it; `done_first` sets it Done before the job is queued.
    fn queued_ticket_that_goes_done(dir: &Path, done_first: bool) -> (PathBuf, crate::storage::manager::Storage) {
        let tasks_dir = dir.join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: DONE\n").unwrap();
        let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
        let created = crate::services::task_service::TaskService::create(
            &mut storage,
            crate::api_types::TaskCreate { title: "Release v1".to_string(), project: Some("DONE".to_string()), ..Default::default() },
        )
        .unwrap();
        assert_eq!(created.id, "DONE-1");
        let set_done = |storage: &mut crate::storage::manager::Storage| {
            let patch = crate::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() };
            crate::services::task_service::TaskService::update(storage, "DONE-1", patch).unwrap();
        };
        if done_first {
            set_done(&mut storage);
        }
        let req = AgentJobCreateRequest { ticket_id: "DONE-1".into(), prompt: "Ship the release".into(), agent: Some("fix".into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        if !done_first {
            set_done(&mut storage);
        }
        (tasks_dir, storage)
    }

    /// DEV-1648: clearing the assignee takes the assignee's entry off the
    /// queue file at once and says so; a paused job's retry and a job queued
    /// while the ticket was nobody's stay.
    #[test]
    fn clearing_the_assignee_drops_only_the_entry_queued_for_it() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: CLR\n").unwrap();
        let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
        let req = AgentJobCreateRequest { ticket_id: "CLR-1".into(), prompt: "p".into(), agent: Some("fix".into()), ..Default::default() };
        let create = crate::api_types::TaskCreate { title: "Clear me".to_string(), project: Some("CLR".to_string()), ..Default::default() };
        crate::services::task_service::TaskService::create(&mut storage, create).unwrap();
        let mut assign = |assignee: &str| {
            let patch = crate::api_types::TaskUpdate { assignee: Some(assignee.into()), ..Default::default() };
            let context = crate::services::task_service::TaskUpdateContext::default();
            crate::services::task_service::TaskService::update_with_receipt(&mut storage, "CLR-1", patch, context).unwrap()
        };
        let waiting = || AgentQueueService::list_pending(&tasks_dir).unwrap();

        assert!(AgentQueueService::enqueue(&tasks_dir, req.clone()).unwrap());
        assert!(!waiting()[0].for_assignee, "the ticket is nobody's");
        assign("@fix");
        assert_eq!(assign("").dropped_job, None);
        assert_eq!(waiting().len(), 1, "a job started by hand stays");
        assert!(AgentQueueService::remove(&tasks_dir, "CLR-1").unwrap());

        assign("@fix");
        AgentQueueService::enqueue_entry(&tasks_dir, AgentQueueEntry::retry_of(&req, None, None)).unwrap();
        assert_eq!(assign("").dropped_job, None);
        assert_eq!(waiting().len(), 1, "a paused job's retry stays");
        assert!(AgentQueueService::remove(&tasks_dir, "CLR-1").unwrap());

        assign("@fix");
        assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        assert!(waiting()[0].for_assignee);
        let receipt = assign("");
        let text = "The queued @fix job left the queue without starting: CLR-1 was unassigned while it waited.";
        assert_eq!(receipt.dropped_job, Some(crate::api_types::DroppedJob { job_id: None, message: text.to_string() }));
        assert!(receipt.changed && receipt.deferred.is_none());
        assert_eq!(receipt.dto.comments.iter().map(|comment| comment.text.as_str()).collect::<Vec<_>>(), [text]);
        assert!(waiting().is_empty());
    }

    /// DEV-1692: a worker may take and drop the entry between an update's
    /// save and its hook. The update still reports the job, once; a later
    /// change doesn't.
    #[test]
    fn an_update_reports_the_entry_a_worker_dropped_for_it_first() {
        for later in [false, true] {
            let dir = tempdir().unwrap();
            let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue").to_str().unwrap());
            let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
            let tasks_dir = dir.path().join("tasks");
            std::fs::create_dir_all(tasks_dir.join("WDR")).unwrap();
            std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: WDR\n").unwrap();
            // The ticket as an update saves it, without its hook.
            let ticket = |assignee: &str, at: &str| {
                let history = format!("history:\n  - at: '{at}'\n    changes:\n      - field: assignee\n        old: '@fix'\n");
                let text = format!(
                    "title: t\nstatus: Todo\npriority: Medium\ntype: Feature\n{assignee}created: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n{history}"
                );
                std::fs::write(tasks_dir.join("WDR/1.yml"), text).unwrap();
            };
            ticket("assignee: '@fix'\n", "2026-01-01T00:00:00Z");
            let req = AgentJobCreateRequest { ticket_id: "WDR-1".into(), prompt: "p".into(), agent: Some("fix".into()), ..Default::default() };
            assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
            ticket("", "2026-01-02T00:00:00Z");
            let entry = dequeue_startable(&tasks_dir, &[]).unwrap().remove(0);
            assert!(!start_entry(&tasks_dir, entry.clone()).unwrap());
            settle_taken(&tasks_dir, &entry, None).unwrap();
            if later {
                ticket("", "2026-01-03T00:00:00Z");
            }
            let message = "The queued @fix job left the queue without starting: WDR-1 was unassigned while it waited.".to_string();
            let expected = (!later).then_some(crate::api_types::DroppedJob { job_id: None, message });
            assert_eq!(AgentQueueService::drop_unwanted(&tasks_dir, "WDR-1", true), expected, "later change: {later}");
            assert_eq!(AgentQueueService::drop_unwanted(&tasks_dir, "WDR-1", true), None);
        }
    }

    /// DEV-961: DEV-940's @fix job, queued while it was open, waited for
    /// credits, and started after the ticket was Done. The entry now leaves
    /// the queue unstarted and the ticket stays Done.
    #[test]
    fn an_entry_whose_ticket_went_done_while_it_waited_leaves_the_queue_without_starting() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (tasks_dir, storage) = queued_ticket_that_goes_done(dir.path(), false);

        let entry = dequeue_startable(&tasks_dir, &[]).unwrap().remove(0);
        assert_eq!(entry_ticket_done(&tasks_dir, &entry).as_deref(), Some("DONE-1 went Done while it waited"));
        start_entry(&tasks_dir, entry.clone()).unwrap();
        settle_taken(&tasks_dir, &entry, None).unwrap();

        assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty());
        assert!(!AgentJobService::active_jobs().iter().any(|(ticket, _)| ticket == "DONE-1"), "no job started");
        let task = crate::services::task_service::TaskService::get(&storage, "DONE-1", None).unwrap();
        assert_eq!(task.status.as_str(), "Done");
        let said: Vec<_> = task.comments.iter().map(|comment| comment.text.as_str()).collect();
        assert_eq!(said, ["The queued @fix job left the queue without starting: DONE-1 went Done while it waited."]);

        // A paused job's retry of the same ticket (DEV-948's case) stops too;
        // one that only makes its commit, in its worktree, still runs.
        let retry = with_ticket_created(&tasks_dir, &entry);
        assert_eq!(retry.queued_on_done, None);
        assert!(entry_ticket_done(&tasks_dir, &retry).is_some());
        let worktree = dir.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let commit_retry = AgentQueueEntry { commit_retry: Some(commit_retry_in(&worktree)), ..retry };
        assert_eq!(entry_ticket_done(&tasks_dir, &commit_retry), None);
    }

    /// DEV-1060: a job queued before its ticket became an Epic leaves the
    /// queue unstarted and says why; a commit-only retry still commits.
    #[test]
    fn an_entry_whose_ticket_became_an_epic_leaves_the_queue_without_starting() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: EPC\n").unwrap();
        let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
        let create = crate::api_types::TaskCreate { title: "Redesign".to_string(), project: Some("EPC".to_string()), ..Default::default() };
        let created = crate::services::task_service::TaskService::create(&mut storage, create).unwrap();
        let req = AgentJobCreateRequest { ticket_id: created.id.clone(), prompt: "Work it".into(), agent: Some("fix".into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
        let entry = dequeue_startable(&tasks_dir, &[]).unwrap().remove(0);
        assert_eq!(entry_ticket_epic(&tasks_dir, &entry), None, "a Feature starts");
        let patch = crate::api_types::TaskUpdate { task_type: Some("epic".into()), ..Default::default() };
        crate::services::task_service::TaskService::update(&mut storage, &created.id, patch).unwrap();

        start_entry(&tasks_dir, entry.clone()).unwrap();
        settle_taken(&tasks_dir, &entry, None).unwrap();

        assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty());
        assert!(!AgentJobService::active_jobs().iter().any(|(ticket, _)| *ticket == created.id), "no job started");
        let task = crate::services::task_service::TaskService::get(&storage, &created.id, None).unwrap();
        let said: Vec<_> = task.comments.iter().map(|comment| comment.text.as_str()).collect();
        assert_eq!(
            said,
            ["The queued @fix job left the queue without starting: EPC-1 is an Epic: it groups child tickets, and lotar starts no agent job for it."]
        );

        let worktree = dir.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let commit_retry = AgentQueueEntry { commit_retry: Some(commit_retry_in(&worktree)), ..entry };
        assert_eq!(entry_ticket_epic(&tasks_dir, &commit_retry), None, "the commit of a finished job still runs");
    }

    fn commit_retry_in(worktree: &Path) -> CommitRetry {
        CommitRetry {
            job_id: "job-1".into(),
            worktree_path: worktree.to_string_lossy().into_owned(),
            worktree_branch: None,
            checks_since: None,
            main_head_at_start: None,
        }
    }

    /// DEV-961: a signing retry whose worktree is gone would run the agent
    /// again on the old prompt, so on a ticket that went Done it leaves the
    /// queue at dispatch and the ticket stays Done.
    #[test]
    fn a_commit_retry_whose_worktree_is_gone_leaves_the_queue_of_a_done_ticket() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (tasks_dir, storage) = queued_ticket_that_goes_done(dir.path(), false);
        let queued = dequeue_startable(&tasks_dir, &[]).unwrap().remove(0);
        let entry = AgentQueueEntry { commit_retry: Some(commit_retry_in(&dir.path().join("removed-worktree"))), ..queued };

        assert_eq!(entry_ticket_done(&tasks_dir, &entry).as_deref(), Some("DONE-1 went Done while it waited"));
        start_entry(&tasks_dir, entry.clone()).unwrap();
        settle_taken(&tasks_dir, &entry, None).unwrap();

        assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty());
        assert!(!AgentJobService::active_jobs().iter().any(|(ticket, _)| ticket == "DONE-1"), "no job started");
        let task = crate::services::task_service::TaskService::get(&storage, "DONE-1", None).unwrap();
        assert_eq!(task.status.as_str(), "Done");
    }

    /// DEV-961: a follow-up queued on a Done ticket belongs to that
    /// completion; reopened and closed again, the ticket stops it.
    #[test]
    fn a_follow_up_queued_on_done_stops_when_the_ticket_is_closed_again() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (tasks_dir, mut storage) = queued_ticket_that_goes_done(dir.path(), true);
        assert_eq!(entry_ticket_done(&tasks_dir, &AgentQueueService::list_pending(&tasks_dir).unwrap()[0]), None);

        for status in ["Todo", "Done"] {
            let patch = crate::api_types::TaskUpdate { status: Some(status.into()), ..Default::default() };
            crate::services::task_service::TaskService::update(&mut storage, "DONE-1", patch).unwrap();
        }

        let entry = &AgentQueueService::list_pending(&tasks_dir).unwrap()[0];
        assert!(entry.queued_on_done.is_some());
        assert_eq!(entry_ticket_done(&tasks_dir, entry).as_deref(), Some("DONE-1 went Done while it waited"));
    }

    /// DEV-961: a job queued on a ticket that was Done already is an explicit follow-up and still starts.
    #[test]
    fn an_entry_queued_on_a_done_ticket_still_starts() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (tasks_dir, _storage) = queued_ticket_that_goes_done(dir.path(), true);

        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        assert!(pending[0].queued_on_done.is_some());
        assert_eq!(entry_ticket_done(&tasks_dir, &pending[0]), None);
    }

    /// DEV-961: asking again for a job whose entry waits since before its
    /// ticket went Done makes that entry the follow-up, which starts with
    /// the new request, not the one queued before.
    #[test]
    fn asking_again_on_a_done_ticket_keeps_the_waiting_entry_with_the_new_request() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let (tasks_dir, _storage) = queued_ticket_that_goes_done(dir.path(), false);
        assert!(entry_ticket_done(&tasks_dir, &AgentQueueService::list_pending(&tasks_dir).unwrap()[0]).is_some());

        let req = AgentJobCreateRequest {
            ticket_id: "DONE-1".into(),
            prompt: "New follow-up".into(),
            agent: Some("fix".into()),
            model: Some("new-model".into()),
            thread_name: Some("follow-up".into()),
            ..Default::default()
        };
        assert!(!AgentQueueService::enqueue(&tasks_dir, req).unwrap(), "one entry for the ticket");
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].queued_on_done.is_some());
        assert_eq!(entry_ticket_done(&tasks_dir, &pending[0]), None);
        let request = pending[0].request();
        assert_eq!(
            (request.prompt.as_str(), request.model.as_deref(), request.thread_name.as_deref()),
            ("New follow-up", Some("new-model"), Some("follow-up"))
        );
    }

    /// DEV-961: a ticket moved to another project after its job was queued
    /// is done by the completion rules of the project it moved to.
    #[test]
    fn an_entry_whose_ticket_moved_and_went_done_there_leaves_the_queue() {
        let dir = tempdir().unwrap();
        let _guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker_guard = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join("tasks");
        std::fs::create_dir_all(tasks_dir.join("DEST")).unwrap();
        std::fs::create_dir_all(tasks_dir.join("DONE")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: DONE\n").unwrap();
        std::fs::write(tasks_dir.join("DEST").join("config.yml"), "issue:\n  states: [Todo, InProgress, Shipped]\n  done_states: [Shipped]\n").unwrap();
        let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
        let created = crate::services::task_service::TaskService::create(
            &mut storage,
            crate::api_types::TaskCreate { title: "Release v1".to_string(), project: Some("DONE".to_string()), ..Default::default() },
        )
        .unwrap();
        let req = AgentJobCreateRequest { ticket_id: created.id.clone(), prompt: "Ship the release".into(), agent: Some("fix".into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());

        // Moved by hand, as `task move` refuses a ticket with a queued job.
        std::fs::rename(tasks_dir.join("DONE").join("1.yml"), tasks_dir.join("DEST").join("1.yml")).unwrap();
        assert!(crate::services::task_service::TaskService::record_move(&mut storage, &created.id, "DEST-1").unwrap().changed);
        let patch = crate::api_types::TaskUpdate { status: Some("Shipped".into()), ..Default::default() };
        crate::services::task_service::TaskService::update(&mut storage, "DEST-1", patch).unwrap();

        let entry = &AgentQueueService::list_pending(&tasks_dir).unwrap()[0];
        assert_eq!(entry.ticket_id, "DONE-1");
        assert_eq!(entry_ticket_done(&tasks_dir, entry).as_deref(), Some("DONE-1 went Shipped while it waited"));
    }

    /// Every file below `root`, sorted.
    fn files_under(root: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() { dirs.push(path) } else { files.push(path) }
            }
        }
        files.sort();
        files
    }

    /// DEV-1010: a tasks folder with claude and codex profiles for quota
    /// functions, and `count` tickets in Todo.
    fn quota_workspace(dir: &Path, profiles: &str, count: usize) -> PathBuf {
        let tasks_dir = dir.join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("TEST")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), format!("agents:\n{profiles}")).unwrap();
        std::fs::write(tasks_dir.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
        for id in 1..=count {
            std::fs::write(
                tasks_dir.join(format!("TEST/{id}.yml")),
                "title: Work\nstatus: Todo\npriority: High\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
            )
            .unwrap();
        }
        tasks_dir
    }

    fn quota_hold(provider: &str, function: Option<&str>, until: &str, reason: Option<&str>) -> HoldUpdate {
        HoldUpdate { provider: provider.into(), function: function.map(Into::into), until: until.into(), reason: reason.map(Into::into) }
    }

    fn queue_for(tasks_dir: &Path, ticket: &str, agent: &str) {
        let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), agent: Some(agent.into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(tasks_dir, req).unwrap());
    }

    fn taken_ids(taken: &[AgentQueueEntry]) -> Vec<&str> {
        taken.iter().map(|entry| entry.ticket_id.as_str()).collect()
    }

    const QUOTA_PROFILES: &str = "  research:\n    runner: claude\n    quota_function: Research\n  ops:\n    runner: claude\n    quota_function: ops\n  owner:\n    runner: claude\n  codex-research:\n    runner: codex\n    quota_function: research\n";

    /// DEV-1010: a Claude quota function's hold holds only that function's
    /// jobs on Claude: another function's, the owner's (no function) and
    /// the same function's on another provider start. The entry keeps the
    /// function it was queued with, also once its profile drops it, and
    /// the hold and the held entry show the function, reason and deadline.
    #[test]
    fn dev1010_a_function_hold_holds_only_its_functions_claude_jobs() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = quota_workspace(dir.path(), QUOTA_PROFILES, 5);
        for (ticket, agent) in [("TEST-1", "research"), ("TEST-2", "ops"), ("TEST-3", "owner"), ("TEST-4", "codex-research")] {
            queue_for(&tasks_dir, ticket, agent);
        }
        let queue: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(queue_file_path(&tasks_dir)).unwrap()).unwrap();
        assert_eq!(queue["pending"][0]["quota_function"], "research", "classified as queued, lowercase: {queue}");
        assert!(queue["pending"][2].get("quota_function").is_none(), "the owner's profile names none: {queue}");

        AgentQueueService::set_holds(&tasks_dir, vec![quota_hold("claudeAgent", Some("research"), "2099-12-01T16:00:00Z", Some("research share spent"))])
            .unwrap();
        // Its profile drops the function: the queued entry keeps it.
        std::fs::write(tasks_dir.join("config.yml"), format!("agents:\n{}", QUOTA_PROFILES.replace("    quota_function: Research\n", ""))).unwrap();

        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken_ids(&taken), ["TEST-2", "TEST-3", "TEST-4"]);
        let overview = AgentQueueService::overview(&tasks_dir).unwrap().to_api();
        let held = overview.pending.iter().find(|entry| entry.ticket_id == "TEST-1").unwrap();
        assert_eq!(held.waits_for, "waiting for the claude research quota hold until 2099-12-01T16:00:00+00:00: research share spent");
        let hold = &overview.provider_holds[0];
        assert_eq!(
            (hold.provider.as_str(), hold.function.as_deref(), hold.reason.as_deref(), hold.until.as_str()),
            ("claude", Some("research"), Some("research share spent"), "2099-12-01T16:00:00+00:00")
        );
        assert!(AgentQueueService::overview(&tasks_dir).unwrap().pauses[0].summary().contains("holding claude for quota function research until"));

        // A new job of the profile, now without a function, isn't held.
        queue_for(&tasks_dir, "TEST-5", "research");
        assert_eq!(taken_ids(&dequeue_startable(&tasks_dir, &[]).unwrap()), ["TEST-5"]);
        // A function hold never lends a held job a try.
        let research = JobScope { function: Some("research".into()), ..scope(true, "claude") };
        assert!(!AgentQueueService::take_held_try(&tasks_dir, "TEST-1", &research, |_| false, || panic!("a function hold grants no try")));
        assert!(AgentQueueService::holding(&tasks_dir, &scope(true, "claude")).is_none(), "the owner's work keeps its access");
    }

    /// DEV-1010: a provider's hold and a function's hold on it are two
    /// holds: releasing or replacing one leaves the other. A function hold
    /// ends at its deadline or its early release, and an older build, which
    /// reads only `holds` in the sidecar, doesn't see it.
    #[test]
    fn dev1010_function_and_provider_holds_combine_expire_and_release() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = quota_workspace(dir.path(), QUOTA_PROFILES, 3);
        let later = "2099-12-01T16:00:00Z";
        let past = "2000-01-01T00:00:00Z";
        AgentQueueService::set_holds(&tasks_dir, vec![quota_hold("claude", None, later, None), quota_hold("claude", Some("research"), later, Some("share"))])
            .unwrap();
        let sidecar: serde_json::Value = serde_json::from_slice(&std::fs::read(queue_file_path(&tasks_dir).with_extension("holds.json")).unwrap()).unwrap();
        assert_eq!(sidecar["holds"].as_array().map(Vec::len), Some(1), "{sidecar}");
        assert!(sidecar["holds"][0].get("function").is_none(), "{sidecar}");
        assert_eq!(sidecar["function_holds"][0]["function"], "research", "{sidecar}");
        queue_for(&tasks_dir, "TEST-1", "research");
        queue_for(&tasks_dir, "TEST-2", "owner");
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty());

        // The provider's hold goes; the function's stays.
        AgentQueueService::hold_provider(&tasks_dir, "claude", past).unwrap();
        assert_eq!(taken_ids(&dequeue_startable(&tasks_dir, &[]).unwrap()), ["TEST-2"]);
        let holds = AgentQueueService::overview(&tasks_dir).unwrap().to_api().provider_holds;
        assert_eq!(holds.iter().map(|hold| hold.function.as_deref()).collect::<Vec<_>>(), [Some("research")]);

        // Replacing the function's hold keeps one, with the new deadline and reason.
        AgentQueueService::set_holds(&tasks_dir, vec![quota_hold("claude", Some("research"), "2099-12-02T00:00:00Z", Some("new share"))]).unwrap();
        AgentQueueService::hold_provider(&tasks_dir, "claude", later).unwrap();
        let holds = AgentQueueService::overview(&tasks_dir).unwrap().to_api().provider_holds;
        assert_eq!(holds.len(), 2);
        let function = holds.iter().find(|hold| hold.function.is_some()).unwrap();
        assert_eq!((function.until.as_str(), function.reason.as_deref()), ("2099-12-02T00:00:00+00:00", Some("new share")));

        // Released early, the function's hold goes; the provider's holds its jobs.
        AgentQueueService::set_holds(&tasks_dir, vec![quota_hold("claude", Some("research"), past, None)]).unwrap();
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty());
        let overview = AgentQueueService::overview(&tasks_dir).unwrap().to_api();
        let held = overview.pending.iter().find(|entry| entry.ticket_id == "TEST-1").unwrap();
        assert!(held.waits_for.starts_with("waiting for the claude usage hold"), "{}", held.waits_for);
        AgentQueueService::hold_provider(&tasks_dir, "claude", past).unwrap();
        assert_eq!(taken_ids(&dequeue_startable(&tasks_dir, &[]).unwrap()), ["TEST-1"]);

        // At its deadline a function hold ends by itself.
        AgentQueueService::set_holds(&tasks_dir, vec![quota_hold("claude", Some("research"), later, None)]).unwrap();
        queue_for(&tasks_dir, "TEST-3", "research");
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty());
        with_locked_queue(&tasks_dir, |state| state.pauses.iter_mut().for_each(|pause| pause.next_try_at = past.into())).unwrap();
        assert!(AgentQueueService::pauses(&tasks_dir).is_empty());
        assert_eq!(taken_ids(&dequeue_startable(&tasks_dir, &[]).unwrap()), ["TEST-3"]);
    }

    /// DEV-1010: an update that fails, in any part, leaves every hold as it
    /// was.
    #[test]
    fn dev1010_a_failed_update_keeps_the_previous_hold() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = quota_workspace(dir.path(), QUOTA_PROFILES, 0);
        AgentQueueService::set_holds(&tasks_dir, vec![quota_hold("claude", Some("research"), "2099-12-01T16:00:00Z", Some("share"))]).unwrap();
        let before = serde_json::to_value(AgentQueueService::overview(&tasks_dir).unwrap().to_api().provider_holds).unwrap();
        for updates in [
            vec![quota_hold("claude", Some("ops"), "2099-12-01T16:00:00Z", None), quota_hold("claude", Some("research"), "tomorrow", None)],
            vec![quota_hold("claude", Some("research"), "2000-01-01T00:00:00Z", None), quota_hold("claude", Some("bad name"), "2099-12-01T16:00:00Z", None)],
            vec![quota_hold("claude", Some("research"), "2000-01-01T00:00:00Z", None), quota_hold("claude", Some("Research"), "2099-12-01T16:00:00Z", None)],
            vec![quota_hold("claude", Some("research"), "2000-01-01T00:00:00Z", Some(&"x".repeat(301)))],
        ] {
            assert!(AgentQueueService::set_holds(&tasks_dir, updates).is_err());
            let after = serde_json::to_value(AgentQueueService::overview(&tasks_dir).unwrap().to_api().provider_holds).unwrap();
            assert_eq!(after, before);
        }
    }

    /// DEV-1010: a job of a held function moves to its profile's usage
    /// fallback only when the fallback's provider doesn't hold that
    /// function too; a retry and an entry without a function keep or take
    /// the function.
    #[test]
    fn dev1010_a_fallback_must_pass_the_function_gate_for_its_provider() {
        let dir = tempdir().unwrap();
        let _queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let _worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let profiles = "  research:\n    runner: t3\n    provider: claudeAgent\n    model: sonnet\n    quota_function: research\n    usage_fallback:\n      provider: codex\n      model: gpt-6.2-sol\n";
        let tasks_dir = quota_workspace(dir.path(), profiles, 2);
        AgentQueueService::set_holds(&tasks_dir, vec![quota_hold("claude", Some("research"), "2099-12-01T16:00:00Z", None)]).unwrap();
        queue_for(&tasks_dir, "TEST-1", "research");
        let taken = dequeue_startable(&tasks_dir, &[]).unwrap();
        assert_eq!(taken_ids(&taken), ["TEST-1"]);
        assert_eq!(taken[0].fallback.as_ref().map(|fallback| fallback.provider.as_str()), Some("codex"));
        let retry = AgentQueueEntry::retry_of(&taken[0].request(), None, None);
        assert_eq!(retry.quota_function.as_deref(), Some("research"), "a retry keeps the function");

        AgentQueueService::set_holds(&tasks_dir, vec![quota_hold("codex", Some("research"), "2099-12-01T16:00:00Z", None)]).unwrap();
        queue_for(&tasks_dir, "TEST-2", "research");
        assert!(dequeue_startable(&tasks_dir, &[]).unwrap().is_empty(), "codex holds the function too");

        // An entry an older lotar queued, without a function, takes its profile's.
        let legacy = AgentJobCreateRequest { ticket_id: "TEST-2".into(), prompt: "p".into(), agent: Some("research".into()), ..Default::default() };
        assert_eq!(
            AgentJobService::queue_route(&tasks_dir, &legacy, &[], false, FallbackKeptOff::None, None, None).scope.function.as_deref(),
            Some("research")
        );
    }

    fn dev1186_queue(dir: &tempfile::TempDir) -> (EnvGuard, EnvGuard, PathBuf) {
        let queue = EnvGuard::set("LOTAR_AGENT_QUEUE_DIR", dir.path().to_str().unwrap());
        let worker = EnvGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let tasks_dir = dir.path().join(".tasks");
        let request =
            |ticket: &str| AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), runner: Some("command".into()), ..Default::default() };
        assert!(AgentQueueService::enqueue(&tasks_dir, request("TEST-1")).unwrap());
        assert!(AgentQueueService::enqueue(&tasks_dir, request("TEST-2")).unwrap());
        (queue, worker, tasks_dir)
    }

    fn dev1186_pending(tasks_dir: &Path) -> Vec<String> {
        AgentQueueService::list_pending(tasks_dir).unwrap().into_iter().map(|entry| entry.ticket_id).collect()
    }

    #[test]
    fn dev1186_a_queue_cut_mid_entry_loads_its_last_whole_copy() {
        let dir = tempdir().unwrap();
        let (_queue, _worker, tasks_dir) = dev1186_queue(&dir);
        let path = queue_file_path(&tasks_dir);
        let whole = std::fs::read(&path).unwrap();
        std::fs::write(&path, &whole[..whole.len() / 2]).unwrap();

        assert_eq!(dev1186_pending(&tasks_dir), ["TEST-1", "TEST-2"]);
        // The next write repairs the queue itself.
        assert!(AgentQueueService::remove(&tasks_dir, "TEST-1").unwrap());
        let repaired: AgentQueueState = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(repaired.pending.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["TEST-2"]);
    }

    #[test]
    fn dev1186_a_queue_emptied_by_a_cut_write_keeps_its_entries() {
        let dir = tempdir().unwrap();
        let (_queue, _worker, tasks_dir) = dev1186_queue(&dir);
        std::fs::write(queue_file_path(&tasks_dir), "").unwrap();

        assert_eq!(dev1186_pending(&tasks_dir), ["TEST-1", "TEST-2"]);
        assert!(may_have_pending(&tasks_dir, []));
    }

    #[test]
    fn dev1186_an_unreadable_queue_names_its_files_and_counts_as_pending() {
        let dir = tempdir().unwrap();
        let (_queue, _worker, tasks_dir) = dev1186_queue(&dir);
        let path = queue_file_path(&tasks_dir);
        std::fs::write(&path, "{\"version\":").unwrap();
        std::fs::write(backup_path(&path), "{").unwrap();

        let err = AgentQueueService::list_pending(&tasks_dir).unwrap_err().to_string();
        assert!(err.contains(&path.display().to_string()) && err.contains(&backup_path(&path).display().to_string()), "{err}");
        assert!(may_have_pending(&tasks_dir, []), "an exiting worker starts the next one");
        let folders = [tasks_dir.clone()];
        assert!(starts_next_worker(&folders, false, [Duration::ZERO; 4]), "the first worker's exit retries");
        assert!(!starts_next_worker(&folders, true, [Duration::ZERO; 4]), "the retry starts no further worker");
        assert!(AgentQueueService::flush(&tasks_dir).is_err(), "nothing overwrites a queue it can't read");
    }

    #[cfg(unix)]
    #[test]
    fn dev1240_a_pass_that_changes_nothing_leaves_the_queue_and_its_copy_untouched() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempdir().unwrap();
        let (_queue, _worker, tasks_dir) = dev1186_queue(&dir);
        let path = queue_file_path(&tasks_dir);
        let stamp = |path: &Path| std::fs::metadata(path).map(|meta| (meta.ino(), meta.mtime(), meta.mtime_nsec())).unwrap();
        let before = (stamp(&path), stamp(&backup_path(&path)), std::fs::read(&path).unwrap());
        std::thread::sleep(Duration::from_millis(20));

        with_locked_queue(&tasks_dir, |_| {}).unwrap();
        assert_eq!((stamp(&path), stamp(&backup_path(&path))), (before.0, before.1));
        assert!(std::fs::read(&path).unwrap() == before.2, "the queue's content is unchanged");

        // A change still writes both.
        assert!(AgentQueueService::remove(&tasks_dir, "TEST-1").unwrap());
        assert_ne!(stamp(&path), before.0);
        assert_ne!(stamp(&backup_path(&path)), before.1);
        assert_eq!(dev1186_pending(&tasks_dir), ["TEST-2"]);
    }
}
