//! Checks that fail because the machine is overloaded (DEV-2312): tests time
//! out, and so they do in the rerun right after. A merge agent only runs them
//! again, so lotar waits until the load has fallen and does that itself.

use super::rerun::{Again, Failures, WaitFor, wait_limit};
use super::*;
use crate::services::text::duration_text;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Instant;

/// A 1-minute load over this many times the CPU cores overloads a check. The
/// job gate's limit is no measure: it is where new jobs stop (4 per core),
/// while checks timed out from about 2 per core on (DEV-2312).
const OVERLOAD_PER_CORE: f64 = 2.0;
/// How often a running check's load is read.
const SAMPLE: Duration = Duration::from_secs(10);
/// How long a merge waits for the load to fall, unless `WAIT_ENV` sets it.
const WAIT: Duration = Duration::from_hours(1);
const WAIT_ENV: &str = "LOTAR_MERGE_LOAD_WAIT";

/// The highest 1-minute load during a run of a check.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PeakLoad {
    load: f64,
    cores: usize,
}

impl PeakLoad {
    #[cfg(feature = "machine")]
    fn now(tasks_dir: &Path) -> Option<Self> {
        crate::services::memory_gate::machine_load(tasks_dir).map(|load| Self { load: load.one_minute, cores: load.cores })
    }

    /// Only feature `machine` reads the load.
    #[cfg(not(feature = "machine"))]
    fn now(_tasks_dir: &Path) -> Option<Self> {
        None
    }

    fn limit(self) -> f64 {
        OVERLOAD_PER_CORE * self.cores as f64
    }

    pub(super) fn is_overload(self) -> bool {
        self.load > self.limit()
    }

    /// ` (1-minute load up to 44 on 14 cores)`.
    pub(super) fn note(self) -> String {
        format!(" (1-minute load up to {:.0} on {} cores)", self.load, self.cores)
    }
}

/// `run`'s result and the highest load meanwhile; `None` where it can't be read.
pub(super) fn measured<T>(tasks_dir: &Path, run: impl FnOnce() -> T) -> (T, Option<PeakLoad>) {
    std::thread::scope(|scope| {
        let (running, ended) = channel::<()>();
        let sampler = scope.spawn(move || {
            let mut peak: Option<PeakLoad> = None;
            loop {
                let last = !matches!(ended.recv_timeout(if peak.is_some() { SAMPLE } else { Duration::ZERO }), Err(RecvTimeoutError::Timeout));
                let now = PeakLoad::now(tasks_dir)?;
                peak = Some(peak.filter(|peak| peak.load > now.load).unwrap_or(now));
                if last {
                    return peak;
                }
            }
        });
        let result = run();
        drop(running);
        (result, sampler.join().ok().flatten())
    })
}

/// The load of each failed run of a check, in order.
pub(super) struct Loads(pub Vec<Option<PeakLoad>>);

impl Loads {
    /// The last run's load when the machine was overloaded in the last two: a
    /// run that failed without overload shows a failure of the work.
    fn overload(&self) -> Option<PeakLoad> {
        match self.0.as_slice() {
            [.., Some(before), Some(last)] if before.is_overload() && last.is_overload() => Some(*last),
            _ => None,
        }
    }

    /// ` (highest 1-minute load on 14 cores: 40 in run 1, 44 in run 2)`;
    /// empty where the load couldn't be read.
    pub(super) fn note(&self) -> String {
        let Some(cores) = self.0.iter().flatten().map(|load| load.cores).next() else { return String::new() };
        let runs = self.0.iter().enumerate().filter_map(|(run, load)| Some(format!("{:.0} in run {}", (*load)?.load, run + 1)));
        format!(" (highest 1-minute load on {cores} cores: {})", runs.collect::<Vec<_>>().join(", "))
    }
}

impl Merge<'_> {
    /// Whether to run the check again because the machine was overloaded in
    /// its last two failed runs: after a wait for the load to fall.
    pub(super) fn again_for_load(&mut self, failures: &Failures<'_>) -> Result<Option<Again>, Stop> {
        let command = failures.command;
        let limit = wait_limit(WAIT_ENV, WAIT);
        let Some(overload) = failures.loads.overload().filter(|_| !limit.is_zero()) else { return Ok(None) };
        let calm = overload.limit();
        let why = format!("The check `{command}` failed twice while the machine was overloaded{}", failures.loads.note());
        let since = Instant::now();
        let mut last = overload.load;
        let what = format!("for the load to fall to {calm:.0}");
        let waited = self.wait_for(failures, &WaitFor { what: &what, why: &why, since, limit }, &mut |merge| {
            // A load that can't be read any more holds nothing up.
            let now = PeakLoad::now(merge.tasks_dir);
            last = now.map_or(last, |now| now.load);
            Ok(now.is_none_or(|now| !now.is_overload()))
        })?;
        if !waited {
            return Err(hand_off(format!(
                "the check `{command}` failed twice while the machine was overloaded, and the load was still {last:.0} after a wait of {} for it to fall to {calm:.0} (at most {}, `{WAIT_ENV}`){}",
                duration_text(since.elapsed()),
                duration_text(limit),
                failures.quoted()
            )));
        }
        Ok(Some(Again {
            failed: ", and again after a wait for the load to fall".to_string(),
            passed: "while the machine was overloaded, then passed when run again after the load had fallen".to_string(),
            reason: "run again after a wait for the load to fall",
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loads(loads: &[Option<f64>]) -> Loads {
        Loads(loads.iter().map(|load| load.map(|load| PeakLoad { load, cores: 14 })).collect())
    }

    #[test]
    fn the_last_two_failed_runs_both_need_an_overload() {
        for (runs, overloaded) in [
            (&[Some(30.0), Some(44.0)][..], true),
            (&[Some(30.0), Some(28.0)], false),
            (&[Some(20.0), Some(44.0)], false),
            (&[None, Some(44.0)], false),
            (&[Some(44.0), None], false),
            (&[Some(20.0), Some(30.0), Some(30.0)], true),
        ] {
            assert_eq!(loads(runs).overload().is_some(), overloaded, "{runs:?}");
        }
    }

    #[test]
    fn the_note_names_the_load_of_each_run_that_has_one() {
        assert_eq!(loads(&[Some(40.4), None, Some(44.0)]).note(), " (highest 1-minute load on 14 cores: 40 in run 1, 44 in run 3)");
        assert_eq!(loads(&[None, None]).note(), "");
    }
}
