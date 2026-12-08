//! The load supervisor (DEV-1233): how many jobs this Mac runs follows its
//! load, the way TCP adapts its send rate. Each minute it reads the 1-minute
//! load average and the memory gate: while both are fine it allows one job
//! more than run now, else half of them, at least one.
//! `agent.worktree.max_parallel_jobs` stays the ceiling and the memory gate
//! the hard limit. As the allowance grows from the jobs that run, a cold
//! start or a quiet spell starts one job a minute, not the whole queue at
//! once on a 5-minute average that still reads low.
//!
//! The allowance is kept next to the queue file, so every process that
//! starts jobs for the folder reads the same one.

use crate::utils::time::{self, Rfc3339};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How often the allowance changes.
const STEP_SECS: i64 = 60;

/// How many jobs this Mac may run now, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowance {
    pub jobs: usize,
    pub why: String,
    adjusted_at: String,
}

/// The allowance for this Mac with `running` jobs, under `ceiling`
/// (`agent.worktree.max_parallel_jobs`); `None` while the memory gate or its
/// load reading is off, or the load can't be read: then only the ceiling
/// counts. Reads the load once a minute.
pub fn allowance(tasks_dir: &Path, running: usize, ceiling: Option<usize>) -> Option<Allowance> {
    let path = state_path(tasks_dir);
    let previous: Option<Allowance> = std::fs::read_to_string(&path).ok().and_then(|raw| serde_json::from_str(&raw).ok());
    let now = Timestamp::now();
    if let Some(previous) = previous.as_ref().filter(|previous| adjusted_at(previous).is_some_and(|at| now - at < SignedDuration::from_secs(STEP_SECS))) {
        return Some(previous.clone());
    }
    let (load, limit, hold) = crate::services::memory_gate::load_now(tasks_dir)?;
    let overloaded = match hold {
        Some(hold) => Some(hold.reason),
        None => (load.one_minute > limit).then(|| format!("1-minute load {:.1} over {limit:.0} on {} cores", load.one_minute, load.cores)),
    };
    let next = step(previous.as_ref(), running, ceiling, overloaded, &format!("1-minute load {:.1} of {limit:.0}", load.one_minute), now);
    let _ = crate::storage::safety::atomic_write_file(&path, &serde_json::to_string_pretty(&next).unwrap_or_default());
    Some(next)
}

/// The next allowance: half of the jobs it let run when `overloaded` says
/// why, else one more than they; never more than `ceiling`, at least one.
fn step(previous: Option<&Allowance>, running: usize, ceiling: Option<usize>, overloaded: Option<String>, load: &str, now: Timestamp) -> Allowance {
    let used = previous.map_or(running, |previous| previous.jobs.min(running));
    let (jobs, why) = match overloaded {
        Some(reason) => ((used / 2).max(1), format!("halved: {reason}")),
        None => (used + 1, format!("one more each minute while load and memory are normal; {load}")),
    };
    Allowance { jobs: jobs.min(ceiling.unwrap_or(usize::MAX)), why, adjusted_at: now.to_rfc3339_z() }
}

fn adjusted_at(allowance: &Allowance) -> Option<Timestamp> {
    time::parse_rfc3339(&allowance.adjusted_at).ok()
}

fn state_path(tasks_dir: &Path) -> PathBuf {
    use crate::services::agent_queue_service::{canonical_tasks_dir, queue_dir, queue_hash};
    // A `lotar serve` instance's folders share one Mac (DEV-1145).
    let folder = crate::services::instance::worker_folder(tasks_dir);
    queue_dir().join(format!("load-supervisor-{}.json", queue_hash(&canonical_tasks_dir(&folder))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minutes: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + minutes * 60).unwrap()
    }

    /// A minute of the supervisor: the queue starts what the allowance lets.
    fn minute(previous: Option<&Allowance>, running: &mut usize, queued: &mut usize, overloaded: Option<&str>, now: i64) -> Allowance {
        let next = step(previous, *running, Some(9), overloaded.map(str::to_string), "1-minute load 10.0 of 56", at(now));
        let starts = next.jobs.saturating_sub(*running).min(*queued);
        *running += starts;
        *queued -= starts;
        next
    }

    #[test]
    fn a_burst_after_a_restart_starts_one_job_a_minute() {
        // 2026-12-08: 9 jobs queued at the restart started within 30 s.
        let (mut running, mut queued) = (0, 9);
        let mut allowance = minute(None, &mut running, &mut queued, None, 0);
        assert_eq!((allowance.jobs, running), (1, 1));
        for now in 1..=8 {
            allowance = minute(Some(&allowance), &mut running, &mut queued, None, now);
            assert_eq!(running, now as usize + 1, "minute {now}");
        }
        assert_eq!((running, queued), (9, 0));
        // max_parallel_jobs stays the ceiling.
        assert_eq!(minute(Some(&allowance), &mut running, &mut queued, None, 9).jobs, 9);
    }

    #[test]
    fn overload_halves_the_allowance_and_it_grows_back_one_a_minute() {
        let full = Allowance { jobs: 8, why: String::new(), adjusted_at: at(0).to_rfc3339_z() };
        let halved = step(Some(&full), 8, Some(9), Some("1-minute load 80.0 over 56 on 14 cores".to_string()), "", at(1));
        assert_eq!(halved.jobs, 4);
        assert_eq!(halved.why, "halved: 1-minute load 80.0 over 56 on 14 cores");
        let again = step(Some(&halved), 8, Some(9), Some("macOS reports memory pressure warn".to_string()), "", at(2));
        let floor = step(Some(&again), 8, Some(9), Some("still".to_string()), "", at(3));
        assert_eq!((again.jobs, floor.jobs), (2, 1));
        // The 8 running jobs go on; none starts until fewer run than allowed.
        let grows = step(Some(&floor), 8, Some(9), None, "1-minute load 30.0 of 56", at(4));
        assert_eq!(grows.jobs, 2);
        assert_eq!(grows.why, "one more each minute while load and memory are normal; 1-minute load 30.0 of 56");
    }

    #[test]
    fn a_quiet_spell_does_not_let_the_whole_queue_start() {
        // An allowance of 9 left from busy hours; 1 job runs after a quiet spell.
        let busy = Allowance { jobs: 9, why: String::new(), adjusted_at: at(0).to_rfc3339_z() };
        assert_eq!(step(Some(&busy), 1, Some(9), None, "", at(60)).jobs, 2);
        // Without a ceiling the allowance still follows the running jobs.
        assert_eq!(step(None, 20, None, None, "", at(0)).jobs, 21);
    }
}
