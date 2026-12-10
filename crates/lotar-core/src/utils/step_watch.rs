//! Name a step that keeps a run waiting (DEV-1316): a replay killed at its
//! time limit said nothing about where it hung. A step still running after
//! [`FIRST_REPORT`] says so on stderr, again every [`REPEAT`], and how long
//! it took once it ends. Shorter steps print nothing.

use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

/// How long a step runs before it is named.
pub const FIRST_REPORT: Duration = Duration::from_secs(10);
/// How often a step still running is named again.
pub const REPEAT: Duration = Duration::from_secs(30);

struct Watched {
    id: u64,
    label: String,
    started: Instant,
    reported: Option<Instant>,
}

static WATCHED: Mutex<Vec<Watched>> = Mutex::new(Vec::new());
static NEXT_ID: Mutex<u64> = Mutex::new(0);
static WATCHER: Once = Once::new();

/// A step being watched; dropping it ends the watch.
#[must_use = "the watch ends when this is dropped"]
pub struct StepWatch {
    id: u64,
}

/// Watch `step`, done for `subject` (a ticket, or `None`), until the
/// returned guard drops.
pub fn watch(subject: Option<&str>, step: &str) -> StepWatch {
    let label = match subject {
        Some(subject) => format!("{subject}: waiting for {step}"),
        None => format!("waiting for {step}"),
    };
    let id = {
        let mut next = NEXT_ID.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *next += 1;
        *next
    };
    WATCHED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(Watched { id, label, started: Instant::now(), reported: None });
    WATCHER.call_once(|| {
        let _ = std::thread::Builder::new().name("lotar-step-watch".into()).spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                for line in due_reports(Instant::now()) {
                    eprintln!("[lotar][warn] {line}");
                }
            }
        });
    });
    StepWatch { id }
}

impl Drop for StepWatch {
    fn drop(&mut self) {
        let mut watched = WATCHED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(index) = watched.iter().position(|item| item.id == self.id) else {
            return;
        };
        let item = watched.remove(index);
        drop(watched);
        if item.reported.is_some() {
            let label = item.label.replacen("waiting for ", "", 1);
            eprintln!("[lotar][warn] {label} took {} s", item.started.elapsed().as_secs());
        }
    }
}

/// Whether a step started at `started`, last named at `reported`, is due
/// to be named at `now`.
fn due(started: Instant, reported: Option<Instant>, now: Instant) -> bool {
    match reported {
        None => now.duration_since(started) >= FIRST_REPORT,
        Some(at) => now.duration_since(at) >= REPEAT,
    }
}

/// The lines for the steps due at `now`, marked as named.
fn due_reports(now: Instant) -> Vec<String> {
    let mut watched = WATCHED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    watched
        .iter_mut()
        .filter(|item| due(item.started, item.reported, now))
        .map(|item| {
            item.reported = Some(now);
            format!("{} ({} s so far)", item.label, now.duration_since(item.started).as_secs())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_named_after_ten_seconds_then_every_thirty() {
        let start = Instant::now();
        assert!(!due(start, None, start + Duration::from_secs(9)));
        assert!(due(start, None, start + FIRST_REPORT));
        let named = start + FIRST_REPORT;
        assert!(!due(start, Some(named), named + Duration::from_secs(29)));
        assert!(due(start, Some(named), named + REPEAT));
    }

    #[test]
    fn a_running_step_is_reported_with_its_subject_and_a_finished_one_leaves() {
        let guard = watch(Some("TEST-1"), "the agent queue lock");
        let lines = due_reports(Instant::now() + FIRST_REPORT + Duration::from_secs(1));
        assert!(lines.iter().any(|line| line.starts_with("TEST-1: waiting for the agent queue lock (")), "{lines:?}");
        drop(guard);
        let left = WATCHED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().any(|item| item.label.starts_with("TEST-1:"));
        assert!(!left, "the finished step is still watched");
    }
}
