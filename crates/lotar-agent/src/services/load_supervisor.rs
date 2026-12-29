//! The load supervisor (DEV-1233): how many jobs this machine runs follows its
//! load, the way TCP adapts its send rate. Each minute it reads the 1-minute
//! load average, the CPU use over the last minute and the memory gate: while
//! they are fine it allows one job more than run now, else half of them, at
//! least one. A load over the limit counts only while the CPU was busy
//! (DEV-1284): the load also counts threads waiting on disk.
//! `agent.worktree.max_parallel_jobs` stays each folder's ceiling and the
//! memory gate the hard limit. As the allowance grows from the jobs that
//! run, a cold start or a quiet spell starts one job a minute, not the
//! whole queue at once on a 5-minute average that still reads low.
//!
//! The load is the whole Mac's, so is the allowance (DEV-1242): one state
//! file in the queue directory, which every process that starts jobs, for
//! any tasks folder, reads; it counts every folder's running jobs.
//!
//! Under sustained overload (DEV-1241) it also pauses running jobs: after
//! [`PAUSE_AFTER_SECS`] of halved steps with more jobs running unpaused
//! than it allows, each step names the newest pausable job paused, and the
//! process that runs it stops its processes (SIGSTOP). A severe load, over
//! [`SEVERE_TIMES_LIMIT`] times the limit whatever the CPU use, waits for
//! nothing (DEV-2234): its first step pauses down to the allowance at once.
//! Each step with a normal load resumes the paused job that started first.
//!
//! A `light` profile's jobs (DEV-1266) add almost no CPU here: they neither
//! count against the allowance nor pause (DEV-1269).

use crate::services::memory_gate::{CpuUse, LoadNow};
use crate::utils::time::{self, Rfc3339};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How often the allowance changes.
const STEP_SECS: i64 = 60;

/// How long the load stays over the limit before running jobs pause, unless
/// it is severe.
const PAUSE_AFTER_SECS: i64 = 5 * 60;

/// A 1-minute load over this many times the limit is severe: running jobs
/// pause at once. With the default limit of 4 per core it is 6, short of the
/// 8 per core the load must not reach (DEV-2234).
const SEVERE_TIMES_LIMIT: f64 = 1.5;

/// Why the load is too high, and whether it is severe.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Overload {
    reason: String,
    severe: bool,
}

/// How many jobs this machine may run now, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowance {
    pub jobs: usize,
    pub why: String,
    adjusted_at: String,
    /// Since when each step was overloaded, `None` after a normal one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overloaded_since: Option<String>,
    /// The running jobs it paused, in the order it paused them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paused: Vec<Paused>,
}

/// A running job the supervisor paused (DEV-1241).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paused {
    pub job_id: String,
    pub ticket_id: String,
    pub since: String,
    pub why: String,
}

/// A job that runs on this machine, as the supervisor sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub job_id: String,
    pub ticket_id: String,
    pub started_at: String,
    /// Not a merge, not in a merge step, not starting its session.
    pub pausable: bool,
    /// A `light` profile's job: the allowance doesn't count it (DEV-1269).
    pub light: bool,
}

/// Of `running` jobs, those the allowance counts: all but the `light` ones
/// among `jobs`, their records.
pub fn counted(running: usize, jobs: &[Running]) -> usize {
    running.saturating_sub(jobs.iter().filter(|job| job.light).count())
}

/// The allowance for this machine with `running` jobs of every tasks folder, of
/// which `jobs` have records; `light` ones don't count; `None` while `tasks_dir`'s memory gate or its
/// load reading is off, or the load can't be read: then only the ceilings
/// count, and no job stays paused. Reads the load once a minute.
pub fn allowance(tasks_dir: &Path, running: usize, jobs: &[Running]) -> Option<Allowance> {
    let path = state_path();
    let previous = read(&path);
    let now = Timestamp::now();
    if let Some(previous) = previous.as_ref().filter(|previous| adjusted_at(previous).is_some_and(|at| now - at < SignedDuration::from_secs(STEP_SECS))) {
        return Some(previous.clone());
    }
    let Some(now_read) = crate::services::memory_gate::load_now(tasks_dir) else {
        if let Some(previous) = previous.filter(|previous| !previous.paused.is_empty()) {
            let _ = write(&path, &Allowance { paused: Vec::new(), ..previous });
        }
        return None;
    };
    let (overloaded, load) = overload(&now_read);
    let next = step(previous.as_ref(), running, jobs, overloaded.as_ref(), &load, now);
    let _ = write(&path, &next);
    Some(next)
}

/// Why the load is too high, if it is: a severe 1-minute load whatever the
/// CPU use, else the memory gate's hold, else a 1-minute load over the limit
/// with the CPU busy (or its use unknown); and the load as the allowance's
/// reason names it.
fn overload(read: &LoadNow) -> (Option<Overload>, String) {
    let LoadNow { load, limit, cpu, hold } = read;
    let busy = cpu.map(|cpu| format!(", {}", cpu.describe())).unwrap_or_default();
    let over = |line: f64, of: &str| format!("1-minute load {:.1} over {line:.0}{of} on {} cores{busy}", load.one_minute, load.cores);
    let severe_line = SEVERE_TIMES_LIMIT * limit;
    let overloaded = if load.one_minute > severe_line {
        Some(Overload { reason: over(severe_line, &format!(" ({SEVERE_TIMES_LIMIT} times the limit)")), severe: true })
    } else if let Some(hold) = hold {
        Some(Overload { reason: hold.reason.clone(), severe: false })
    } else {
        (load.one_minute > *limit && CpuUse::is_busy(*cpu)).then(|| Overload { reason: over(*limit, ""), severe: false })
    };
    (overloaded, format!("1-minute load {:.1} of {limit:.0}{busy}", load.one_minute))
}

/// The jobs the supervisor has paused, as its last step left them.
pub fn paused() -> Vec<Paused> {
    read(&state_path()).map(|allowance| allowance.paused).unwrap_or_default()
}

/// The allowance its last step left, while that step is recent: an older
/// one is from before the load reading was switched off (DEV-1326).
pub fn current() -> Option<Allowance> {
    read(&state_path()).filter(|allowance| adjusted_at(allowance).is_some_and(|at| Timestamp::now() - at < SignedDuration::from_secs(2 * STEP_SECS)))
}

impl Allowance {
    pub fn to_api(&self) -> crate::api_types::AgentLoadAllowance {
        crate::api_types::AgentLoadAllowance {
            jobs: self.jobs,
            why: self.why.clone(),
            adjusted_at: self.adjusted_at.clone(),
            overloaded_since: self.overloaded_since.clone(),
        }
    }
}

impl Paused {
    pub fn to_api(&self) -> crate::api_types::AgentLoadPaused {
        crate::api_types::AgentLoadPaused { job_id: self.job_id.clone(), ticket_id: self.ticket_id.clone(), since: self.since.clone(), why: self.why.clone() }
    }
}

fn read(path: &Path) -> Option<Allowance> {
    std::fs::read_to_string(path).ok().and_then(|raw| serde_json::from_str(&raw).ok())
}

fn write(path: &Path, allowance: &Allowance) -> std::io::Result<()> {
    crate::storage::safety::atomic_write_file(path, &serde_json::to_string_pretty(allowance).unwrap_or_default())
}

/// The next allowance: half of the jobs it let run when `overloaded` says
/// why, else one more than they, at least one. Each folder's ceiling
/// applies where it starts jobs: here one folder's would cap them all.
/// Overloaded for [`PAUSE_AFTER_SECS`] with more `jobs` running unpaused
/// than that, it pauses the newest pausable one, or with a severe load at
/// once as many of the newest as run over it; with a normal load it
/// resumes the paused job that started first. Jobs that ended leave the
/// paused list. `light` jobs count in neither.
fn step(previous: Option<&Allowance>, running: usize, jobs: &[Running], overloaded: Option<&Overload>, load: &str, now: Timestamp) -> Allowance {
    let running = counted(running, jobs);
    let used = previous.map_or(running, |previous| previous.jobs.min(running));
    let overloaded_since = overloaded.as_ref().map(|_| previous.and_then(|previous| previous.overloaded_since.clone()).unwrap_or_else(|| now.to_rfc3339_z()));
    let (allowed, why) = match overloaded {
        Some(over) => ((used / 2).max(1), format!("halved: {}", over.reason)),
        None => (used + 1, format!("one more each minute while load and memory are normal; {load}")),
    };
    let started = |job_id: &str| jobs.iter().find(|job| job.job_id == job_id).map(|job| job.started_at.clone());
    let mut paused: Vec<Paused> =
        previous.map(|previous| previous.paused.iter().filter(|paused| started(&paused.job_id).is_some()).cloned().collect()).unwrap_or_default();
    let unpaused = running.saturating_sub(paused.len());
    let over_for = overloaded_since.as_deref().and_then(|since| time::parse_rfc3339(since).ok()).map(|since| now - since);
    match (overloaded, over_for) {
        (Some(Overload { reason, severe }), Some(over_for)) if (*severe || over_for >= SignedDuration::from_secs(PAUSE_AFTER_SECS)) && unpaused > allowed => {
            let (most, lasted) = if *severe { (unpaused - allowed, String::new()) } else { (1, format!(" for {} min", over_for.as_mins())) };
            let mut newest: Vec<_> = jobs.iter().filter(|job| job.pausable && !paused.iter().any(|paused| paused.job_id == job.job_id)).collect();
            newest.sort_by(|a, b| b.started_at.cmp(&a.started_at));
            let why = format!("{reason}{lasted}; it allows {allowed} jobs and {unpaused} ran");
            paused.extend(newest.into_iter().take(most).map(|job| Paused {
                job_id: job.job_id.clone(),
                ticket_id: job.ticket_id.clone(),
                since: now.to_rfc3339_z(),
                why: why.clone(),
            }));
        }
        (None, _) => {
            if let Some(first) = paused.iter().enumerate().min_by_key(|(_, paused)| started(&paused.job_id)).map(|(index, _)| index) {
                paused.remove(first);
            }
        }
        _ => {}
    }
    Allowance { jobs: allowed, why, adjusted_at: now.to_rfc3339_z(), overloaded_since, paused }
}

fn adjusted_at(allowance: &Allowance) -> Option<Timestamp> {
    time::parse_rfc3339(&allowance.adjusted_at).ok()
}

pub(crate) fn state_path() -> PathBuf {
    crate::services::agent_queue_service::queue_dir().join("load-supervisor.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minutes: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + minutes * 60).unwrap()
    }

    fn allowed(jobs: usize, now: Timestamp) -> Allowance {
        Allowance { jobs, why: String::new(), adjusted_at: now.to_rfc3339_z(), overloaded_since: None, paused: Vec::new() }
    }

    /// Job `n` of ticket `T-n`, started at minute `n`.
    fn job(n: i64, pausable: bool) -> Running {
        Running { job_id: format!("job-{n}"), ticket_id: format!("T-{n}"), started_at: at(n - 100).to_rfc3339_z(), pausable, light: false }
    }

    fn over(reason: &str) -> Overload {
        Overload { reason: reason.to_string(), severe: false }
    }

    /// A reading on 14 cores with the limit at 56.
    fn reading(one_minute: f64, cpu: Option<f64>) -> LoadNow {
        LoadNow {
            load: crate::services::memory_gate::Load { one_minute, five_minutes: 60.0, cores: 14 },
            limit: 56.0,
            cpu: cpu.map(|percent| CpuUse { percent, secs: 60 }),
            hold: None,
        }
    }

    fn paused_ids(allowance: &Allowance) -> Vec<&str> {
        allowance.paused.iter().map(|paused| paused.job_id.as_str()).collect()
    }

    /// A minute of the supervisor: the queue starts what the allowance lets.
    fn minute(previous: Option<&Allowance>, running: &mut usize, queued: &mut usize, overloaded: Option<&Overload>, now: i64) -> Allowance {
        let next = step(previous, *running, &[], overloaded, "1-minute load 10.0 of 56", at(now));
        let starts = next.jobs.saturating_sub(*running).min(*queued);
        *running += starts;
        *queued -= starts;
        next
    }

    /// DEV-1284: a 1-minute load over the limit with the CPU idle (disk
    /// waits) lets the allowance grow; with the CPU busy it halves.
    #[test]
    fn a_high_load_overloads_only_while_the_cpu_is_busy() {
        let read = |cpu: Option<f64>| reading(74.0, cpu);
        assert_eq!(overload(&read(Some(45.0))), (None, "1-minute load 74.0 of 56, CPU 45% busy over 1 min".to_string()));
        assert_eq!(overload(&read(Some(92.0))).0, Some(over("1-minute load 74.0 over 56 on 14 cores, CPU 92% busy over 1 min")));
        // Unknown CPU use: the load alone decides, as before.
        assert_eq!(overload(&read(None)).0, Some(over("1-minute load 74.0 over 56 on 14 cores")));
        // The ramp stays one job a minute while the CPU is idle.
        let (overloaded, load) = overload(&read(Some(45.0)));
        let next = step(Some(&allowed(3, at(0))), 3, &[], overloaded.as_ref(), &load, at(1));
        assert_eq!(next.jobs, 4);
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
        // One more than run; max_parallel_jobs caps each folder where it starts jobs.
        assert_eq!(minute(Some(&allowance), &mut running, &mut queued, None, 9).jobs, 10);
    }

    #[test]
    fn overload_halves_the_allowance_and_it_grows_back_one_a_minute() {
        let full = allowed(8, at(0));
        let halved = step(Some(&full), 8, &[], Some(&over("1-minute load 80.0 over 56 on 14 cores")), "", at(1));
        assert_eq!(halved.jobs, 4);
        assert_eq!(halved.why, "halved: 1-minute load 80.0 over 56 on 14 cores");
        let again = step(Some(&halved), 8, &[], Some(&over("macOS reports memory pressure warn")), "", at(2));
        let floor = step(Some(&again), 8, &[], Some(&over("still")), "", at(3));
        assert_eq!((again.jobs, floor.jobs), (2, 1));
        // The 8 running jobs go on; none starts until fewer run than allowed.
        let grows = step(Some(&floor), 8, &[], None, "1-minute load 30.0 of 56", at(4));
        assert_eq!(grows.jobs, 2);
        assert_eq!(grows.why, "one more each minute while load and memory are normal; 1-minute load 30.0 of 56");
    }

    #[test]
    fn a_quiet_spell_does_not_let_the_whole_queue_start() {
        // An allowance of 9 left from busy hours; 1 job runs after a quiet spell.
        let busy = allowed(9, at(0));
        assert_eq!(step(Some(&busy), 1, &[], None, "", at(60)).jobs, 2);
        // The allowance follows the running jobs.
        assert_eq!(step(None, 20, &[], None, "", at(0)).jobs, 21);
    }

    /// DEV-1241: on 2026-12-08 the load stayed at 60-70 on 14 cores for
    /// hours with the running jobs going on. After 5 minutes of overload the
    /// newest pausable job pauses, one a minute, while more run unpaused
    /// than allowed; merges and jobs in a merge step never.
    #[test]
    fn sustained_overload_pauses_the_newest_job_one_a_minute() {
        let jobs = [job(1, true), job(2, true), job(3, true), job(4, false)];
        let over = over("1-minute load 80.0 over 56 on 14 cores");
        let mut allowance = allowed(4, at(0));
        for minute in 1..=5 {
            allowance = step(Some(&allowance), 4, &jobs, Some(&over), "", at(minute));
            assert!(allowance.paused.is_empty(), "minute {minute}: not yet sustained");
        }
        assert_eq!(allowance.overloaded_since.as_deref(), Some(at(1).to_rfc3339_z().as_str()));
        allowance = step(Some(&allowance), 4, &jobs, Some(&over), "", at(6));
        assert_eq!(paused_ids(&allowance), ["job-3"], "the newest pausable job; job-4 is a merge");
        assert_eq!(allowance.paused[0].why, "1-minute load 80.0 over 56 on 14 cores for 5 min; it allows 1 jobs and 4 ran");
        assert_eq!(allowance.paused[0].ticket_id, "T-3");
        allowance = step(Some(&allowance), 4, &jobs, Some(&over), "", at(7));
        allowance = step(Some(&allowance), 4, &jobs, Some(&over), "", at(8));
        assert_eq!(paused_ids(&allowance), ["job-3", "job-2", "job-1"]);
        // Nothing left to pause: the merge runs on.
        allowance = step(Some(&allowance), 4, &jobs, Some(&over), "", at(9));
        assert_eq!(paused_ids(&allowance).len(), 3);
    }

    /// No more pauses once no more run unpaused than allowed.
    #[test]
    fn overload_pauses_only_down_to_the_allowance() {
        let jobs = [job(1, true), job(2, true)];
        let mut allowance = Allowance { overloaded_since: Some(at(0).to_rfc3339_z()), ..allowed(4, at(5)) };
        allowance = step(Some(&allowance), 2, &jobs, Some(&over("over")), "", at(6));
        assert_eq!((allowance.jobs, paused_ids(&allowance)), (1, vec!["job-2"]));
        allowance = step(Some(&allowance), 2, &jobs, Some(&over("over")), "", at(7));
        assert_eq!(paused_ids(&allowance), ["job-2"], "one runs unpaused, as allowed");
    }

    /// Light jobs (DEV-1269) count in neither the allowance nor the pauses:
    /// under overload only the heavy jobs over the allowance pause, and once
    /// the load is normal a fix job starts when fewer heavy jobs run than
    /// allowed, however many light ones run.
    #[test]
    fn light_jobs_count_in_neither_the_allowance_nor_the_pauses() {
        let light = |n| Running { light: true, ..job(n, false) };
        let jobs = [light(1), light(2), light(3), job(4, true), job(5, true)];
        let mut allowance = Allowance { overloaded_since: Some(at(0).to_rfc3339_z()), ..allowed(4, at(5)) };
        allowance = step(Some(&allowance), 5, &jobs, Some(&over("over")), "", at(6));
        assert_eq!((allowance.jobs, paused_ids(&allowance)), (1, vec!["job-5"]));
        assert!(allowance.paused[0].why.ends_with("it allows 1 jobs and 2 ran"), "{}", allowance.paused[0].why);
        allowance = step(Some(&allowance), 5, &jobs, Some(&over("over")), "", at(7));
        assert_eq!(paused_ids(&allowance), ["job-5"], "job-4 runs unpaused, as allowed");
        allowance = step(Some(&allowance), 5, &jobs, None, "", at(8));
        assert!(allowance.paused.is_empty());
        assert_eq!((allowance.jobs, counted(5, &jobs)), (2, 2), "two heavy jobs run: a fix job waits");
        allowance = step(Some(&allowance), 5, &jobs, None, "", at(9));
        assert!(counted(5, &jobs) < allowance.jobs, "a fix job starts");
    }

    /// A normal load resumes one paused job a minute, the one that started
    /// first; a paused job that ended drops out; an overloaded minute after
    /// a normal one starts the 5 minutes over.
    #[test]
    fn a_normal_load_resumes_the_job_that_started_first() {
        let jobs = [job(1, true), job(2, true), job(3, true)];
        let pause = |job: &Running| Paused { job_id: job.job_id.clone(), ticket_id: job.ticket_id.clone(), since: at(0).to_rfc3339_z(), why: String::new() };
        let previous =
            Allowance { overloaded_since: Some(at(0).to_rfc3339_z()), paused: vec![pause(&jobs[2]), pause(&jobs[1]), pause(&jobs[0])], ..allowed(1, at(10)) };
        let normal = step(Some(&previous), 3, &jobs, None, "1-minute load 30.0 of 56", at(11));
        assert_eq!(paused_ids(&normal), ["job-3", "job-2"]);
        assert_eq!(normal.overloaded_since, None);
        let gone = step(Some(&normal), 2, &jobs[..2], Some(&over("over")), "", at(12));
        assert_eq!(paused_ids(&gone), ["job-2"], "job-3 ended; overloaded again, but not for 5 minutes");
        assert!(step(Some(&gone), 2, &jobs[..2], None, "", at(13)).paused.is_empty());
    }

    /// DEV-2234: over 1.5 times the limit the load is severe, whatever the
    /// CPU use and whether or not the gate holds; at the line it isn't.
    #[test]
    fn a_load_over_the_severe_line_overloads_whatever_the_cpu_use() {
        use crate::services::memory_gate::{Gate, MemoryHold};
        let severe = |reason: &str| Some(Overload { reason: reason.to_string(), severe: true });
        assert_eq!(overload(&reading(84.0, Some(45.0))).0, None);
        assert_eq!(overload(&reading(84.0, Some(92.0))).0.map(|over| over.severe), Some(false));
        assert_eq!(overload(&reading(84.1, Some(45.0))).0, severe("1-minute load 84.1 over 84 (1.5 times the limit) on 14 cores, CPU 45% busy over 1 min"));
        let hold = MemoryHold { reason: "macOS reports memory pressure warn".to_string(), since: at(0), gate: Gate::Memory };
        let held = LoadNow { hold: Some(hold), ..reading(134.0, None) };
        assert_eq!(overload(&held).0, severe("1-minute load 134.0 over 84 (1.5 times the limit) on 14 cores"));
        let held = LoadNow { load: reading(30.0, None).load, ..held };
        assert_eq!(overload(&held).0, Some(over("macOS reports memory pressure warn")));
    }

    /// A severe load pauses in its first step, down to the allowance, newest
    /// first; never a merge.
    #[test]
    fn a_severe_load_pauses_down_to_the_allowance_at_once() {
        let jobs = [job(1, true), job(2, true), job(3, true), job(4, true), job(5, true), job(6, false)];
        let severe = Overload { reason: "1-minute load 90.0 over 84".to_string(), severe: true };
        let next = step(Some(&allowed(7, at(0))), 6, &jobs, Some(&severe), "", at(1));
        assert_eq!((next.jobs, paused_ids(&next)), (3, vec!["job-5", "job-4", "job-3"]));
        assert_eq!(next.paused[0].why, "1-minute load 90.0 over 84; it allows 3 jobs and 6 ran");
        // Back under the line but over the limit: the 5-minute wait applies.
        let next = step(Some(&next), 6, &jobs, Some(&over("over")), "", at(2));
        assert_eq!((next.jobs, next.paused.len()), (1, 3));
    }

    /// 2026-12-26: a load of 134 on 14 cores ended its hold within 3 minutes,
    /// before any job paused. Here 13 jobs and a merge would drive the load
    /// to 140; it falls under the limit within 10 minutes and stays under 112.
    #[test]
    fn an_overload_by_running_jobs_falls_under_the_limit_within_ten_minutes() {
        let jobs: Vec<Running> = (1..=14).map(|n| job(n, n != 14)).collect();
        let (mut load, mut peak, mut under) = (50.0_f64, 0.0_f64, None);
        let mut allowance = allowed(14, at(0));
        for minute in 1..=10 {
            // The 1-minute average closes 63% of the gap in a minute.
            let driven = 10.0 * (jobs.len() - allowance.paused.len()) as f64;
            load += (driven - load) * 0.63;
            peak = peak.max(load);
            let (overloaded, text) = overload(&reading(load, Some(75.0)));
            allowance = step(Some(&allowance), jobs.len(), &jobs, overloaded.as_ref(), &text, at(minute));
            if load < 56.0 {
                under = under.or(Some(minute));
            }
        }
        assert!(peak < 112.0, "peak {peak}");
        assert!(under.is_some(), "still {load} after 10 minutes");
    }

    /// The state written before DEV-1241 still reads.
    #[test]
    fn reads_an_allowance_without_pauses() {
        let old: Allowance = serde_json::from_str(r#"{"jobs":3,"why":"x","adjusted_at":"2026-12-08T20:00:00Z"}"#).unwrap();
        assert_eq!((old.jobs, old.paused, old.overloaded_since), (3, Vec::new(), None));
    }
}
