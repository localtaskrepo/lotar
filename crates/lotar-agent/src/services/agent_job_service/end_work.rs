//! The work a job's thread does after its end event (DEV-969): end rules,
//! T3 Code threads, worktree cleanup. A merge job's end work once ran for
//! about 13 minutes after `agent_job_completed` and left no line in the
//! job's log, so nobody could tell which step it waited on. Each step is
//! named here: one still running after `still_after` says so in the log
//! while it runs, and end work that took `report_after` or longer ends with
//! a line naming its slow steps.

use super::{flush_event_log, record_and_emit, update_job};
use crate::services::automation_service::format_duration;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A step running this long is named in the job's log while it runs.
const STILL_AFTER: Duration = Duration::from_secs(5 * 60);
/// End work this long ends with a line in the job's log.
const REPORT_AFTER: Duration = Duration::from_secs(60);

pub(super) struct EndWork {
    job_id: String,
    started: Instant,
    report_after: Duration,
    current: Arc<Mutex<(&'static str, Instant)>>,
    steps: Vec<(&'static str, Duration)>,
    // Dropping it stops the watch.
    _stop: mpsc::Sender<()>,
}

impl EndWork {
    pub(super) fn start(job_id: &str) -> Self {
        // A test that can't take a minute sets the report's threshold in milliseconds.
        let report_after =
            std::env::var("LOTAR_TEST_END_WORK_REPORT_MS").ok().and_then(|ms| ms.trim().parse().ok()).map_or(REPORT_AFTER, Duration::from_millis);
        Self::with_limits(job_id, STILL_AFTER, report_after)
    }

    fn with_limits(job_id: &str, still_after: Duration, report_after: Duration) -> Self {
        let started = Instant::now();
        let current = Arc::new(Mutex::new(("", started)));
        let (stop, stopped) = mpsc::channel::<()>();
        let watched = Arc::clone(&current);
        let watched_job = job_id.to_string();
        let watch = move || {
            let mut named: Option<(&'static str, Instant)> = None;
            while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(still_after / 4) {
                let (step, since) = *watched.lock().unwrap_or_else(PoisonError::into_inner);
                if step.is_empty() || since.elapsed() < still_after || named == Some((step, since)) {
                    continue;
                }
                named = Some((step, since));
                let note = format!("The job's end work still runs {step} after {}.", format_duration(since.elapsed()));
                update_job(&watched_job, |state| {
                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                });
            }
        };
        // A watch that can't start leaves the end work as it was: unwatched.
        let _ = std::thread::Builder::new().name("lotar-end-work".into()).spawn(watch);
        Self { job_id: job_id.to_string(), started, report_after, current, steps: Vec::new(), _stop: stop }
    }

    /// Run `work` as the step `name`.
    pub(super) fn step<T>(&mut self, name: &'static str, work: impl FnOnce() -> T) -> T {
        let since = Instant::now();
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = (name, since);
        let result = work();
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = ("", Instant::now());
        self.steps.push((name, since.elapsed()));
        result
    }

    /// The end work is done: a line in the job's log when it took long.
    pub(super) fn finish(self) {
        let took = self.started.elapsed();
        if took < self.report_after {
            return;
        }
        // The steps that took a share of it worth naming, slowest first.
        let mut slow: Vec<_> = self.steps.iter().filter(|(_, step)| step.as_secs_f64() * 100.0 >= took.as_secs_f64()).collect();
        slow.sort_by_key(|(_, took)| std::cmp::Reverse(*took));
        let steps = slow.iter().take(3).map(|(name, took)| format!("{name} {}", format_duration(*took))).collect::<Vec<_>>().join(", ");
        let note = format!("The job's end work took {}: {steps}.", format_duration(took));
        update_job(&self.job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
        flush_event_log();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::agent_job_service::{JOB_REGISTRY, tests::unit_job_state};

    fn messages(job_id: &str) -> Vec<String> {
        let registry = JOB_REGISTRY.lock().unwrap();
        registry.jobs[job_id].events.iter().filter_map(|event| event.message.clone()).collect()
    }

    #[test]
    fn a_long_step_is_named_while_it_runs_and_when_the_end_work_ends() {
        let job_id = format!("job-dev969-{}", std::process::id());
        JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.clone(), unit_job_state(&job_id));
        let mut end = EndWork::with_limits(&job_id, Duration::from_millis(80), Duration::from_millis(50));
        end.step("the end rules", || ());
        // The step runs until the watcher named it, so the test waits on no scheduling window.
        let during = end.step("the worktree cleanup", || {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let during = messages(&job_id);
                if during.iter().any(|message| message.contains("still runs")) || Instant::now() > deadline {
                    // A second look past `still_after` must not name it again.
                    std::thread::sleep(Duration::from_millis(200));
                    return messages(&job_id);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        end.finish();

        let still: Vec<_> = during.iter().filter(|message| message.contains("still runs")).collect();
        assert_eq!(still.len(), 1, "named once while it runs: {during:?}");
        assert!(still[0].starts_with("The job's end work still runs the worktree cleanup after "), "{}", still[0]);
        let last = messages(&job_id).pop().unwrap();
        assert!(last.starts_with("The job's end work took "), "{last}");
        assert!(last.contains(": the worktree cleanup ") && !last.contains("the end rules"), "{last}");
    }

    #[test]
    fn quick_end_work_leaves_no_line() {
        let job_id = format!("job-dev969-quick-{}", std::process::id());
        JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.clone(), unit_job_state(&job_id));
        let mut end = EndWork::with_limits(&job_id, Duration::from_secs(60), Duration::from_secs(60));
        end.step("the end rules", || ());
        end.finish();
        assert!(messages(&job_id).is_empty());
    }
}
