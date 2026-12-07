//! The tasks folders this process serves as a `lotar serve` instance
//! (DEV-1145). Empty in every other process. An instance that serves more
//! than one folder also records them for the other processes: one queue
//! worker runs all their queues, with the instance's folder's limit.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

static SERVED: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

/// Record the folders this process serves, the instance's own first.
pub fn set_served(folders: &[PathBuf]) {
    let folders = folders.iter().map(|folder| folder.canonicalize().unwrap_or_else(|_| folder.clone())).collect();
    if let Ok(mut served) = SERVED.write() {
        *served = folders;
    }
}

/// The other folders this process serves, when it serves `tasks_dir`.
pub fn other_served(tasks_dir: &Path) -> Vec<PathBuf> {
    let here = tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf());
    let served = SERVED.read().map(|served| served.clone()).unwrap_or_default();
    if !served.contains(&here) {
        return Vec::new();
    }
    served.into_iter().filter(|folder| *folder != here).collect()
}

/// Which instance serves a folder, beside its queue: the instance's
/// process and every folder it serves, its own first.
#[derive(Serialize, Deserialize)]
struct InstanceRecord {
    pid: u32,
    started: Option<u64>,
    folders: Vec<PathBuf>,
}

fn record_path(tasks_dir: &Path) -> PathBuf {
    use crate::services::agent_queue_service::{canonical_tasks_dir, queue_dir, queue_hash};
    queue_dir().join(format!("instance-{}.json", queue_hash(&canonical_tasks_dir(tasks_dir))))
}

/// Record for each of `folders` that this process serves them all, the
/// instance's own first, so one worker runs their queues. One folder needs
/// no record: its worker is its own. A record outlives the process; readers
/// skip it once the process is gone.
pub fn record_instance(folders: &[PathBuf]) -> std::io::Result<()> {
    if folders.len() < 2 {
        return Ok(());
    }
    let pid = std::process::id();
    let folders: Vec<PathBuf> = folders.iter().map(|folder| crate::services::agent_queue_service::canonical_tasks_dir(folder)).collect();
    let record = InstanceRecord { pid, started: crate::services::agent_active_jobs::process_started(pid), folders: folders.clone() };
    let text = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
    for folder in &folders {
        let path = record_path(folder);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::storage::safety::atomic_write_bytes(&path, &text)?;
    }
    Ok(())
}

/// The folders whose queues one worker runs together with `tasks_dir`'s:
/// every folder a running instance serves with it, the instance's own
/// first; else `tasks_dir` alone.
pub fn worker_folders(tasks_dir: &Path) -> Vec<PathBuf> {
    let alone = || vec![tasks_dir.to_path_buf()];
    let Ok(text) = std::fs::read(record_path(tasks_dir)) else {
        return alone();
    };
    let Ok(record) = serde_json::from_slice::<InstanceRecord>(&text) else {
        return alone();
    };
    let here = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
    if record.folders.is_empty() || !record.folders.contains(&here) || !crate::services::agent_queue_service::taker_alive(record.pid, record.started) {
        return alone();
    }
    record.folders
}

/// The folder whose worker runs `tasks_dir`'s queue: its instance's own, or itself.
pub fn worker_folder(tasks_dir: &Path) -> PathBuf {
    worker_folders(tasks_dir).swap_remove(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_whose_instance_is_gone_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path()) };
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        assert_eq!(worker_folders(&second), std::slice::from_ref(&second), "no instance");

        record_instance(&[first.clone(), second.clone()]).unwrap();
        assert_eq!(worker_folder(&second), first.canonicalize().unwrap());

        let gone = InstanceRecord { pid: 0, started: None, folders: vec![first.canonicalize().unwrap(), second.canonicalize().unwrap()] };
        std::fs::write(record_path(&second), serde_json::to_vec(&gone).unwrap()).unwrap();
        assert_eq!(worker_folders(&second), std::slice::from_ref(&second), "its instance is gone");
        unsafe { std::env::remove_var("LOTAR_AGENT_QUEUE_DIR") };
    }
}
