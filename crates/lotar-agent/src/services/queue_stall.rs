//! Queue stall detection (DEV-1479): `lotar serve` looks at its folders'
//! queues every minute. Work that could start waits and fewer jobs run than
//! `agent.stall.running` is a stall; held at every look for
//! `agent.stall.minutes`, `/api/status` and `/api/jobs` carry it as `stall`
//! and `on.queue_stall` fires once, on the first ticket that could start. The
//! first clear look after that fires `on.queue_moving` on the same ticket.
//! A stall whose waiting jobs all wait for provider holds the last fired
//! stall already named (same provider, not extended) fires nothing; a new
//! provider, a later end or another wait fires as usual. The state
//! sits in a file beside the primary folder's queue, so a restart keeps a
//! fired stall; looks more than `FRESH_MS` apart start the count over (DEV-1484).

use crate::api_types::{QueueStall, QueueStallHold, QueueStallWait};
use crate::config::AgentConfigExt;
use crate::config::types::AgentStallConfig;
use crate::services::agent_queue_service::{AgentQueueService, QueueOverview, canonical_tasks_dir, queue_dir, queue_hash};
use crate::services::automation_service::{AutomationEvent, AutomationService};
use crate::services::task_service::TaskService;
use crate::storage::manager::Storage;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How often `lotar serve` looks.
pub const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
/// A last look older than this says nothing about now (the server stopped).
const FRESH_MS: i64 = 5 * 60_000;
const RUNNING_JOB: &str = "its ticket's running job";

/// A provider usage hold waiting jobs wait for.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Hold {
    pub provider: String,
    pub until: String,
    pub until_ms: i64,
}

/// One look at the queues.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Look {
    pub at_ms: i64,
    /// Waiting entries that could start: not those waiting for their ticket's running or earlier job.
    pub queued: usize,
    pub running: usize,
    /// Fewer running than this while work waits is a stall.
    pub threshold: usize,
    /// What they wait for, in a few words, most first.
    pub waits: Vec<(String, usize)>,
    pub holds: Vec<Hold>,
    /// Some waiting entry waits for something other than a provider hold.
    pub other_waits: bool,
    /// The first entry that could start: the folder and ticket the rules fire on.
    pub first: Option<Target>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Target {
    pub folder: PathBuf,
    pub ticket: String,
}

impl Look {
    pub fn stalled(&self) -> bool {
        self.threshold > 0 && self.queued > 0 && self.running < self.threshold
    }

    /// Every waiting entry waits for a provider hold the fired stall already named.
    fn reported_only(&self, reported: &[Hold]) -> bool {
        !self.other_waits
            && !self.holds.is_empty()
            && self.holds.iter().all(|hold| reported.iter().any(|seen| seen.provider == hold.provider && hold.until_ms <= seen.until_ms))
    }
}

/// The state file: since when every look was stalled, the ticket the fired
/// stall's rules ran on, the holds it named, and the last look.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct State {
    pub since_ms: Option<i64>,
    pub fired: Option<Target>,
    pub reported: Vec<Hold>,
    pub last: Option<Look>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Wait,
    /// Fire `on.queue_stall`.
    Stall,
    /// Fire `on.queue_moving` on the ticket the stall fired on.
    Moving(Target),
}

/// What to keep from this look, and what to do now.
pub fn next(mut state: State, look: &Look, minutes: u64) -> (State, Step) {
    let now_ms = look.at_ms;
    // A gap in looks (the server stopped) says nothing about the queue then: the stall starts over, `fired` stays.
    if state.last.as_ref().is_none_or(|last| now_ms - last.at_ms > FRESH_MS) {
        state.since_ms = None;
    }
    state.last = Some(look.clone());
    if !look.stalled() {
        state.since_ms = None;
        return match state.fired.take() {
            Some(target) => (state, Step::Moving(target)),
            None => (state, Step::Wait),
        };
    }
    let since = *state.since_ms.get_or_insert(now_ms);
    let held = now_ms - since >= minutes_ms(minutes);
    // Once per stall; one that only waits for holds a fired stall named stays shown but fires nothing.
    if !held || state.fired.is_some() || look.reported_only(&state.reported) {
        return (state, Step::Wait);
    }
    let Some(target) = look.first.clone() else { return (state, Step::Wait) };
    state.fired = Some(target);
    state.reported = look.holds.clone();
    (state, Step::Stall)
}

fn minutes_ms(minutes: u64) -> i64 {
    i64::try_from(minutes).unwrap_or(i64::MAX / 60_000).saturating_mul(60_000)
}

/// What a waiting entry waits for, in a few words.
pub fn wait_label(waits_for: &str) -> String {
    let text = waits_for.trim();
    let rest = text.strip_prefix("waiting for ").unwrap_or(text);
    if text.is_empty() || text.starts_with("starting") {
        return "starting".to_string();
    }
    if text.contains("check lock") {
        return "the check lock".to_string();
    }
    if text.contains("running job") || text.contains("earlier job") {
        return RUNNING_JOB.to_string();
    }
    if let Some(slot) = rest.strip_prefix("a free ") {
        return format!("a free {}", slot.split(" (").next().unwrap_or(slot).trim());
    }
    if let Some((hold, _)) = rest.strip_prefix("the ").and_then(|rest| rest.split_once(" hold until ")) {
        return format!("the {hold} hold");
    }
    rest.split([':', ';']).next().unwrap_or(rest).split(" (").next().unwrap_or(rest).trim().to_string()
}

/// "waiting for the claude usage hold until 2036-12-08T16:00:00+00:00[: …]" → the claude hold.
fn provider_hold(waits_for: &str) -> Option<Hold> {
    let rest = waits_for.trim().strip_prefix("waiting for ")?;
    let (kind, after) = rest.strip_prefix("the ")?.split_once(" hold until ")?;
    let provider = kind.strip_suffix(" usage").or_else(|| kind.split_once(' ').map(|(provider, _)| provider))?.trim();
    if provider.is_empty() {
        return None;
    }
    let end = after.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '+' | '-'))).unwrap_or(after.len());
    let until = after[..end].trim_end_matches(['.', ':', '-', '+']);
    let until_ms = until.parse::<Timestamp>().ok()?.as_millisecond();
    Some(Hold { provider: provider.to_string(), until: until.to_string(), until_ms })
}

/// One folder's queue, as a look reads it.
#[derive(Debug, Default)]
pub struct FolderQueue {
    pub folder: PathBuf,
    pub running: usize,
    pub max_parallel: Option<usize>,
    /// Each waiting entry's ticket and what it waits for, in start order.
    pub waiting: Vec<(String, String)>,
}

impl FolderQueue {
    fn from_overview(folder: &Path, overview: &QueueOverview) -> Self {
        Self {
            folder: folder.to_path_buf(),
            running: overview.stats.running,
            max_parallel: overview.stats.max_parallel,
            waiting: overview.pending.iter().map(|queued| (queued.entry.ticket_id.clone(), queued.waits_for.clone())).collect(),
        }
    }
}

/// A look over the folders' queues.
pub fn look(queues: &[FolderQueue], config: &AgentStallConfig, now_ms: i64) -> Look {
    let running = queues.iter().map(|queue| queue.running).sum();
    // The served folders share the primary's global limit (DEV-1145): count it once (DEV-1483).
    let max_parallel = queues.first().and_then(|queue| queue.max_parallel);
    let threshold = max_parallel.map_or(config.running, |max| config.running.min(max));
    let mut look = Look { at_ms: now_ms, running, threshold, ..Look::default() };
    for queue in queues {
        for (ticket, waits_for) in &queue.waiting {
            let label = wait_label(waits_for);
            if label == RUNNING_JOB {
                continue;
            }
            look.queued += 1;
            if look.first.is_none() {
                look.first = Some(Target { folder: queue.folder.clone(), ticket: ticket.clone() });
            }
            match look.waits.iter_mut().find(|(seen, _)| *seen == label) {
                Some((_, count)) => *count += 1,
                None => look.waits.push((label, 1)),
            }
            match provider_hold(waits_for) {
                Some(hold) => match look.holds.iter_mut().find(|seen| seen.provider == hold.provider) {
                    Some(seen) if hold.until_ms > seen.until_ms => *seen = hold,
                    Some(_) => {}
                    None => look.holds.push(hold),
                },
                None => look.other_waits = true,
            }
        }
    }
    look.holds.sort_by(|a, b| a.provider.cmp(&b.provider));
    look.waits.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    look
}

/// The stall `/api/status` and `/api/jobs` show: held for `minutes` at a fresh look.
pub fn view(state: &State, now_ms: i64, minutes: u64) -> Option<QueueStall> {
    let since = state.since_ms?;
    let last = state.last.as_ref().filter(|last| last.stalled() && now_ms - last.at_ms <= FRESH_MS)?;
    let held_ms = now_ms - since;
    if held_ms < minutes_ms(minutes) {
        return None;
    }
    Some(QueueStall {
        since: timestamp(since),
        minutes: u64::try_from(held_ms / 60_000).unwrap_or_default(),
        running: last.running,
        threshold: last.threshold,
        queued: last.queued,
        waits: last.waits.iter().map(|(waits_for, count)| QueueStallWait { waits_for: waits_for.clone(), count: *count }).collect(),
        holds: last.holds.iter().map(|hold| QueueStallHold { provider: hold.provider.clone(), until: hold.until.clone() }).collect(),
        checked_at: timestamp(last.at_ms),
    })
}

fn timestamp(ms: i64) -> String {
    Timestamp::from_millisecond(ms).map(|at| at.to_string()).unwrap_or_default()
}

/// The state file beside the primary folder's queue.
fn state_path(primary: &Path) -> PathBuf {
    let hash = queue_hash(&canonical_tasks_dir(primary));
    queue_dir().join(format!("stall-{hash}.json"))
}

pub fn read_state(primary: &Path) -> State {
    std::fs::read(state_path(primary)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn write_state(primary: &Path, state: &State) -> std::io::Result<()> {
    let path = state_path(primary);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, path)
}

fn stall_config(primary: &Path) -> AgentStallConfig {
    crate::config::resolution::load_and_merge_configs(Some(primary)).map(|config| config.agent().agent_stall.clone()).unwrap_or_default()
}

/// The stall to show for the folders served with `primary` first.
pub fn current(primary: &Path) -> Option<QueueStall> {
    let config = stall_config(primary);
    if config.running == 0 {
        return None;
    }
    view(&read_state(primary), Timestamp::now().as_millisecond(), config.minutes)
}

/// One look over the served folders (primary first): keep it, and fire the rules it calls for.
pub fn check(folders: &[PathBuf]) {
    let Some(primary) = folders.first() else { return };
    let config = stall_config(primary);
    if config.running == 0 {
        return;
    }
    let mut queues = Vec::with_capacity(folders.len());
    let read_once = super::agent_active_jobs::read_once();
    for (index, folder) in folders.iter().enumerate() {
        let overview = if index == 0 { AgentQueueService::status_overview(folder) } else { AgentQueueService::external_overview(folder) };
        match overview {
            Ok(overview) => queues.push(FolderQueue::from_overview(folder, &overview)),
            // No queue read is no look: nothing changes.
            Err(err) => {
                eprintln!("[lotar][warn] The queue stall check could not read {}: {err}", folder.display());
                return;
            }
        }
    }
    drop(read_once);
    let look = look(&queues, &config, Timestamp::now().as_millisecond());
    let (state, step) = next(read_state(primary), &look, config.minutes);
    if let Err(err) = write_state(primary, &state) {
        eprintln!("[lotar][warn] The queue stall check could not save its state: {err}");
    }
    let (event, target) = match step {
        Step::Wait => return,
        Step::Stall => match &state.fired {
            Some(target) => {
                // For the notifications (DEV-2529), with or without a rule on the stall.
                crate::api_events::emit(&crate::api_events::ApiEvent {
                    kind: "agent_queue_stalled".into(),
                    data: serde_json::json!({"ticket_id": target.ticket, "queued": look.queued, "running": look.running}),
                });
                (AutomationEvent::QueueStall, target.clone())
            }
            None => return,
        },
        Step::Moving(target) => (AutomationEvent::QueueMoving, target),
    };
    fire(event, &target, &look, state.since_ms);
}

fn fire(event: AutomationEvent, target: &Target, look: &Look, since_ms: Option<i64>) {
    let mut storage = Storage::new(&target.folder);
    let task = match TaskService::get(&storage, &target.ticket, None) {
        Ok(task) => task,
        Err(err) => {
            eprintln!("[lotar][warn] The queue stall check could not read {}: {err}", target.ticket);
            return;
        }
    };
    let waits = look
        .waits
        .iter()
        .map(|(label, count)| if label == "starting" { format!("{count} starting") } else { format!("{count} for {label}") })
        .collect::<Vec<_>>()
        .join(", ");
    let minutes = since_ms.map(|since| (look.at_ms - since) / 60_000).unwrap_or_default();
    let [stall_since, stall_minutes, stall_running, stall_queued, stall_waits] = crate::automation::template::STALL_VARIABLES;
    let vars = [
        (stall_since, since_ms.map(timestamp).unwrap_or_default()),
        (stall_minutes, minutes.to_string()),
        (stall_running, look.running.to_string()),
        (stall_queued, look.queued.to_string()),
        (stall_waits, waits),
    ];
    if let Err(err) = AutomationService::apply_task_event(&mut storage, event, &task, None, &vars) {
        eprintln!("[lotar][warn] The {event} rules on {} failed: {err}", target.ticket);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;

    fn target() -> Target {
        Target { folder: PathBuf::from("/tasks"), ticket: "DEV-1".into() }
    }

    fn stalled_at(at_ms: i64) -> Look {
        Look { at_ms, queued: 1, running: 0, threshold: 2, other_waits: true, first: Some(target()), ..Look::default() }
    }

    fn clear_at(at_ms: i64) -> Look {
        Look { at_ms, queued: 0, running: 2, threshold: 2, ..Look::default() }
    }

    fn hold_at(at_ms: i64, holds: &[(&str, i64)], other_waits: bool) -> Look {
        Look {
            at_ms,
            queued: holds.len() + usize::from(other_waits),
            running: 0,
            threshold: 2,
            holds: holds.iter().map(|(provider, until_ms)| Hold { provider: (*provider).into(), until: String::new(), until_ms: *until_ms }).collect(),
            other_waits,
            first: Some(target()),
            ..Look::default()
        }
    }

    /// Looks every minute after the last look up to `until_ms`, as `lotar serve` does: each one before the last waits.
    fn every_minute(mut state: State, until_ms: i64, look: impl Fn(i64) -> Look) -> (State, Step) {
        let mut at = state.last.as_ref().map_or(until_ms, |last| last.at_ms + MIN);
        loop {
            let step;
            (state, step) = next(state, &look(at), 30);
            if at >= until_ms {
                return (state, step);
            }
            assert_eq!(step, Step::Wait, "look at minute {}", at / MIN);
            at += MIN;
        }
    }

    #[test]
    fn a_stall_held_30_minutes_fires_once() {
        let (state, step) = next(State::default(), &stalled_at(0), 30);
        assert_eq!((state.since_ms, step), (Some(0), Step::Wait));
        let (state, step) = every_minute(state, 29 * MIN, stalled_at);
        assert_eq!(step, Step::Wait);
        let (state, step) = next(state, &stalled_at(30 * MIN), 30);
        assert_eq!((step, &state.fired), (Step::Stall, &Some(target())));
        let (_, step) = every_minute(state, 5 * 60 * MIN, stalled_at);
        assert_eq!(step, Step::Wait, "no second event while it goes on");
    }

    #[test]
    fn a_clear_look_in_between_starts_the_30_minutes_over() {
        let (state, _) = every_minute(State::default(), 0, stalled_at);
        let (state, _) = every_minute(state, 19 * MIN, stalled_at);
        let (state, _) = every_minute(state, 24 * MIN, clear_at);
        let (state, step) = next(state, &stalled_at(25 * MIN), 30);
        assert_eq!((state.since_ms, step), (Some(25 * MIN), Step::Wait));
        assert_eq!(every_minute(state, 54 * MIN, stalled_at).1, Step::Wait);
    }

    #[test]
    fn a_gap_in_looks_starts_the_stall_over_and_keeps_a_fired_stall() {
        let (state, _) = every_minute(State::default(), 0, stalled_at);
        let (state, _) = every_minute(state, 10 * MIN, stalled_at);
        // The server stops for an hour; its first look sees the same stall.
        let (state, step) = next(state, &stalled_at(70 * MIN), 30);
        assert_eq!((state.since_ms, step), (Some(70 * MIN), Step::Wait), "the downtime does not count");
        let (state, step) = every_minute(state, 99 * MIN, stalled_at);
        assert_eq!(step, Step::Wait);
        let (state, step) = next(state, &stalled_at(100 * MIN), 30);
        assert_eq!(step, Step::Stall, "30 minutes of looks after the gap");

        // A gap after the stall fired: the clock starts over, the fired stall stays.
        let (state, step) = next(state, &stalled_at(200 * MIN), 30);
        assert_eq!((state.since_ms, &state.fired, step), (Some(200 * MIN), &Some(target()), Step::Wait));
        assert_eq!(every_minute(state.clone(), 240 * MIN, stalled_at).1, Step::Wait, "no second event");
        assert_eq!(next(state, &clear_at(201 * MIN), 30).1, Step::Moving(target()));

        let (state, _) = every_minute(State::default(), 0, stalled_at);
        let (state, _) = every_minute(state, 5 * MIN, stalled_at);
        assert_eq!(next(state, &stalled_at(10 * MIN), 30).0.since_ms, Some(0), "5 minutes between looks is no gap");
        let no_last = State { since_ms: Some(0), ..State::default() };
        assert_eq!(next(no_last, &stalled_at(60 * MIN), 30).0.since_ms, Some(60 * MIN), "no last look: starts over");
    }

    #[test]
    fn the_first_clear_look_after_a_fired_stall_says_moving_on_the_same_ticket() {
        let state = State { since_ms: Some(0), fired: Some(target()), last: Some(stalled_at(39 * MIN)), ..State::default() };
        let (state, step) = next(state, &clear_at(40 * MIN), 30);
        assert_eq!((state.since_ms, &state.fired, step), (None, &None, Step::Moving(target())));
        assert_eq!(next(state, &clear_at(41 * MIN), 30).1, Step::Wait, "moving once");
        assert_eq!(next(State::default(), &clear_at(0), 30).1, Step::Wait, "no stall fired: nothing to say");
    }

    #[test]
    fn a_reported_provider_hold_does_not_fire_but_a_new_longer_or_other_wait_does() {
        let reported = State { reported: vec![Hold { provider: "claude".into(), until: String::new(), until_ms: 1000 }], ..State::default() };
        let claude = |at| hold_at(at, &[("claude", 1000)], false);
        let (state, step) = next(reported.clone(), &claude(0), 30);
        assert_eq!((state.since_ms, step), (Some(0), Step::Wait));
        let (state, step) = every_minute(state, 40 * MIN, claude);
        assert_eq!((state.since_ms, &state.fired, step), (Some(0), &None, Step::Wait), "same provider and until: no event, still tracked");
        assert!(view(&state, 40 * MIN, 30).is_some(), "the status still shows the stall");
        let (_, step) = next(state, &hold_at(41 * MIN, &[("codex", 1000)], false), 30);
        assert_eq!(step, Step::Stall, "a new hold during a long known-hold stall fires at once");

        for (why, holds, other) in
            [("new provider hold", &[("codex", 1000)], false), ("longer hold", &[("claude", 2000)], false), ("other wait", &[("claude", 1000)], true)]
        {
            let (state, step) = next(reported.clone(), &hold_at(0, holds, other), 30);
            assert_eq!((state.since_ms, step), (Some(0), Step::Wait), "{why}");
            assert_eq!(every_minute(state, 30 * MIN, |at| hold_at(at, holds, other)).1, Step::Stall, "{why}");
        }
    }

    fn overview(folder: &str, running: usize, max_parallel: Option<usize>, waits: &[(&str, &str)]) -> FolderQueue {
        FolderQueue {
            folder: PathBuf::from(folder),
            running,
            max_parallel,
            waiting: waits.iter().map(|(ticket, waits_for)| ((*ticket).to_string(), (*waits_for).to_string())).collect(),
        }
    }

    #[test]
    fn a_look_counts_what_could_start_and_says_what_it_waits_for() {
        let hold = "waiting for the gemini usage hold until 2099-12-13T04:00:00+00:00: usage limit";
        let primary = overview("/a", 1, None, &[("DEV-0", "waiting for its ticket's running job job-1"), ("DEV-2", hold)]);
        let other =
            overview("/b", 0, None, &[("STD-1", hold), ("STD-2", "starting"), ("STD-3", "waiting for the T3 Code thread t of its ticket's earlier job")]);
        let config = AgentStallConfig::default();
        let look = look(&[primary, other], &config, 0);
        assert_eq!((look.queued, look.running, look.threshold, look.stalled()), (3, 1, 2, true), "{look:?}");
        assert_eq!(look.waits, vec![("the gemini usage hold".to_string(), 2), ("starting".to_string(), 1)]);
        assert_eq!(look.holds.len(), 1);
        assert_eq!((look.holds[0].provider.as_str(), look.holds[0].until.as_str()), ("gemini", "2099-12-13T04:00:00+00:00"));
        assert!(look.other_waits);
        assert_eq!(look.first, Some(Target { folder: PathBuf::from("/a"), ticket: "DEV-2".into() }));

        let only_running_job = overview("/a", 0, None, &[("DEV-0", "waiting for its ticket's running job job-1")]);
        assert!(!super::look(&[only_running_job], &config, 0).stalled());
        let moving = overview("/a", 2, None, &[("DEV-2", hold)]);
        assert!(!super::look(&[moving], &config, 0).stalled(), "2 running is moving");
    }

    #[test]
    fn a_lower_max_parallel_wins_over_the_running_threshold() {
        let config = AgentStallConfig { running: 3, minutes: 30 };
        let busy = overview("/a", 1, Some(1), &[("DEV-2", "waiting for a free slot (1 of 1 busy)")]);
        let look = look(&[busy], &config, 0);
        assert_eq!((look.threshold, look.stalled()), (1, false), "1 of 1 running is not a stall");
        let idle = overview("/a", 0, Some(1), &[("DEV-2", "starting")]);
        assert!(super::look(&[idle], &config, 0).stalled());
        let off = AgentStallConfig { running: 0, minutes: 30 };
        assert!(!super::look(&[overview("/a", 0, None, &[("DEV-2", "starting")])], &off, 0).stalled(), "running 0: off");
    }

    #[test]
    fn a_hub_counts_the_global_limit_once() {
        let config = AgentStallConfig { running: 5, minutes: 30 };
        let slot = "waiting for a free slot (3 of the global agent.worktree.max_parallel_jobs 3 running)";
        let full = [overview("/a", 3, Some(3), &[("DEV-2", slot)]), overview("/b", 0, Some(3), &[("STD-1", slot)])];
        let look = look(&full, &config, 0);
        assert_eq!((look.threshold, look.stalled()), (3, false), "3 of the global 3 running is not a stall");
        let short = [overview("/a", 2, Some(3), &[("DEV-2", "starting")]), overview("/b", 0, Some(3), &[])];
        assert!(super::look(&short, &config, 0).stalled(), "2 of 3 is");
        let unlimited = [overview("/a", 3, None, &[("DEV-2", "starting")]), overview("/b", 0, Some(1), &[])];
        assert_eq!(super::look(&unlimited, &config, 0).threshold, 5, "no global limit: no cap");
    }

    #[test]
    fn the_status_shows_a_stall_held_30_minutes_from_a_fresh_look() {
        let at = 100 * MIN;
        let state = State { since_ms: Some(at - 47 * MIN), last: Some(stalled_at(at - 2 * MIN)), ..State::default() };
        let shown = view(&state, at, 30).expect("shown");
        assert_eq!((shown.minutes, shown.queued, shown.running, shown.threshold), (47, 1, 0, 2));
        assert!(view(&State { since_ms: Some(at - 20 * MIN), ..state.clone() }, at, 30).is_none(), "under 30 minutes");
        assert!(view(&state, at + 20 * MIN, 30).is_none(), "an old look");
        assert!(view(&State { since_ms: None, ..state }, at, 30).is_none());
    }

    #[test]
    fn wait_labels_name_the_cause_in_a_few_words() {
        assert_eq!(wait_label("waiting for a free slot (2 of 2 busy)"), "a free slot");
        assert_eq!(wait_label("waiting for the codex review quota hold until 2099-01-01T00:00:00Z: x"), "the codex review quota hold");
        assert_eq!(wait_label("waiting for the check lock held by DEV-1"), "the check lock");
        assert_eq!(wait_label("waiting for disk space: 3 GB free"), "disk space");
        let quota = provider_hold("waiting for the codex review quota hold until 2099-01-01T00:00:00Z: x").expect("hold");
        assert_eq!(quota.provider, "codex");
    }
}
