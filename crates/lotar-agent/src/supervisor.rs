//! What `lotar serve` runs beside its web server for agent jobs (DEV-1214):
//! recovery of orphaned jobs, the periodic looks, the hold logs, the queue
//! workers and the watchers that turn queue and usage changes into server
//! events. The instance's process (DEV-1145) starts it once.

use crate::services::agent_job_service::AgentJobService;
use crate::services::agent_queue_service::AgentQueueService;
use crate::services::{instance, queue_stall};
use std::path::PathBuf;
use std::time::Duration;

/// What the supervisor looks after.
pub struct Supervision {
    /// Every folder the server serves; their jobs and queues.
    pub folders: Vec<PathBuf>,
    /// The folder `serve` started in; its log holds the memory and disk holds.
    pub home: PathBuf,
    /// The server's own address, recorded again when another server left a folder.
    pub url: String,
    /// Exit once the lotar binary is replaced, so a service manager starts the new one (DEV-305).
    pub exit_on_upgrade: bool,
}

/// Start looking after the agent jobs of `supervision.folders`. Returns the
/// warnings `serve` prints: a queue that can't be read or whose worker
/// can't start, a binary it can't watch.
pub fn start(supervision: &Supervision) -> Vec<String> {
    let Supervision { folders, home, url, exit_on_upgrade } = supervision;
    let mut warnings = Vec::new();
    // Jobs of a worker or server that exited before they ended (DEV-378),
    // now and every 30 s while the server runs (DEV-944); threads T3 Code
    // runs again with no job: T3 Code may come back later (DEV-626).
    for tasks_dir in folders {
        AgentJobService::recover_orphaned_jobs(tasks_dir);
    }
    let watched = folders.clone();
    let url = url.clone();
    std::thread::spawn(move || {
        loop {
            for tasks_dir in &watched {
                AgentJobService::adopt_resumed_t3_threads(tasks_dir);
            }
            std::thread::sleep(Duration::from_secs(30));
            // A folder another server took over and left (DEV-1298).
            if let Err(err) = instance::reclaim_instance(&watched, Some(&url)) {
                eprintln!("Cannot record the served folders again: {err}");
            }
            for tasks_dir in &watched {
                AgentJobService::recover_orphaned_jobs(tasks_dir);
                // A worker that died leaves its entries waiting: the next
                // one starts them (DEV-1186).
                let _ = AgentQueueService::resume(tasks_dir);
            }
        }
    });
    // Queue stalls (DEV-1479): one look over the served folders a minute.
    let looked = folders.clone();
    std::thread::spawn(move || {
        loop {
            queue_stall::check(&looked);
            std::thread::sleep(queue_stall::LOOK_EVERY);
        }
    });
    #[cfg(feature = "machine")]
    log_holds(home.clone());
    #[cfg(not(feature = "machine"))]
    let _ = home;
    // Entries a killed worker left behind start now, not at the next
    // enqueue (DEV-592).
    for tasks_dir in folders {
        match AgentQueueService::resume(tasks_dir) {
            Ok(outcome) => {
                if let Some(err) = outcome.error {
                    warnings.push(format!("Cannot start the agent queue worker of {} for {} queued entries: {err}", tasks_dir.display(), outcome.pending));
                }
            }
            Err(err) => warnings.push(format!("Cannot read the agent queue of {}: {err}", tasks_dir.display())),
        }
    }
    // A service manager's stop leaves the jobs this server held for the
    // next process, as an upgrade exit does (DEV-1454).
    AgentJobService::hand_jobs_back_on_termination();
    // Same watcher and exit as lotar mcp's default autoreload.
    if *exit_on_upgrade && !AgentJobService::exit_when_binary_replaced() {
        warnings.push("Cannot watch the lotar binary; --exit-on-upgrade has no effect".to_string());
    }
    warnings
}

/// Memory and disk holds and the disk gate's cleanups, whichever process
/// decided them, in this server's log (DEV-827, DEV-837): the worker's
/// stderr goes nowhere.
#[cfg(feature = "machine")]
fn log_holds(tasks_dir: PathBuf) {
    use crate::services::{disk_gate, memory_gate};
    std::thread::spawn(move || {
        let mut memory = memory_gate::HoldLog::new();
        let mut disk = disk_gate::HoldLog::new(&tasks_dir);
        loop {
            for line in memory.poll(&tasks_dir).into_iter().chain(disk.poll(&tasks_dir)) {
                eprintln!("{line}");
            }
            std::thread::sleep(Duration::from_secs(memory_gate::HELD_RECHECK_SECS.min(disk_gate::HELD_RECHECK_SECS)));
        }
    });
}

/// How often the watchers read again; fast in tests.
fn watch_interval() -> Duration {
    let fast = matches!(std::env::var("LOTAR_TEST_FAST_IO"), Ok(ref v) if v == "1");
    Duration::from_millis(if fast { 100 } else { 1000 })
}

/// Announce `agent_queue_changed` with the `repo` key of `GET /api/jobs`
/// when a served folder's queue changes (DEV-1005). `queues` pairs that key
/// with the folder. Queues live outside the tasks folders and a hold also
/// ends by its deadline, so each queue is read again on an interval and
/// compared with its last reading. A failed read keeps that reading; the
/// next successful one is compared with it, and a queue unreadable at
/// startup is announced once it reads.
pub fn watch_queues(queues: Vec<(String, PathBuf)>) {
    if queues.is_empty() {
        return;
    }
    let interval = watch_interval();
    std::thread::spawn(move || {
        let mut seen: Vec<Option<Vec<u8>>> = queues.iter().map(|(_, root)| AgentQueueService::observe(root).ok()).collect();
        loop {
            std::thread::sleep(interval);
            for ((repo, root), last) in queues.iter().zip(seen.iter_mut()) {
                if queue_changed(last, AgentQueueService::observe(root)) {
                    crate::api_events::emit_agent_queue_changed(repo);
                }
            }
        }
    });
}

/// Announce `usage_changed` when the machine-wide `usage.json` changes
/// (DEV-1475): any server or job on this machine writes it, so it is read
/// again on an interval. Its size and modification time stand for its
/// content; a missing file reads as none.
#[cfg(feature = "machine")]
pub fn watch_usage() {
    let interval = watch_interval();
    let path = crate::services::provider_usage::file_path();
    std::thread::spawn(move || {
        let stamp = || std::fs::metadata(&path).ok().map(|meta| (meta.len(), meta.modified().ok()));
        let mut last = stamp();
        loop {
            std::thread::sleep(interval);
            let now = stamp();
            if now != last {
                last = now;
                crate::api_events::emit_usage_changed();
            }
        }
    });
}

/// Whether a queue reading differs from the last one, which it replaces. A
/// failed reading keeps the last one and changes nothing.
fn queue_changed<E>(last: &mut Option<Vec<u8>>, reading: Result<Vec<u8>, E>) -> bool {
    let Ok(reading) = reading else {
        return false;
    };
    let changed = last.as_ref() != Some(&reading);
    *last = Some(reading);
    changed
}

#[cfg(test)]
mod tests {
    use super::queue_changed;

    #[test]
    fn queue_changed_keeps_the_last_reading_through_a_failed_one() {
        let mut last = None;
        // A queue unreadable at startup is announced once it reads.
        assert!(queue_changed(&mut last, Ok::<_, ()>(b"a".to_vec())));
        assert!(!queue_changed(&mut last, Ok::<_, ()>(b"a".to_vec())));
        assert!(!queue_changed(&mut last, Err(())));
        assert_eq!(last.as_deref(), Some(&b"a"[..]));
        assert!(!queue_changed(&mut last, Ok::<_, ()>(b"a".to_vec())));
        assert!(!queue_changed(&mut last, Err(())));
        assert!(queue_changed(&mut last, Ok::<_, ()>(b"b".to_vec())));
    }
}
