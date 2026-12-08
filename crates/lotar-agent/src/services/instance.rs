//! The tasks folders this process serves as a `lotar serve` instance
//! (DEV-1145). Empty in every other process. The instance records its
//! address and folders for the other processes: the CLI and MCP server send
//! their writes to it (DEV-1030), and when it serves more than one folder,
//! one queue worker runs all their queues, with the instance's folder's limit.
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
/// process, its address and every folder it serves, its own first.
#[derive(Serialize, Deserialize)]
struct InstanceRecord {
    pid: u32,
    started: Option<u64>,
    folders: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

fn record_path(tasks_dir: &Path) -> PathBuf {
    use crate::services::agent_queue_service::{canonical_tasks_dir, queue_dir, queue_hash};
    queue_dir().join(format!("instance-{}.json", queue_hash(&canonical_tasks_dir(tasks_dir))))
}

/// Record for each of `folders` that this process serves them all at `url`,
/// the instance's own first, so one worker runs their queues and other
/// processes write through the instance. A record outlives the process;
/// readers skip it once the process is gone.
pub fn record_instance(folders: &[PathBuf], url: Option<&str>) -> std::io::Result<()> {
    let pid = std::process::id();
    let folders: Vec<PathBuf> = folders.iter().map(|folder| crate::services::agent_queue_service::canonical_tasks_dir(folder)).collect();
    let record =
        InstanceRecord { pid, started: crate::services::agent_active_jobs::process_started(pid), folders: folders.clone(), url: url.map(str::to_string) };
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
    match live_record(tasks_dir) {
        Some(record) if record.folders.len() > 1 => record.folders,
        _ => vec![tasks_dir.to_path_buf()],
    }
}

/// The record of the running instance that serves `tasks_dir`.
fn live_record(tasks_dir: &Path) -> Option<InstanceRecord> {
    let text = std::fs::read(record_path(tasks_dir)).ok()?;
    let record = serde_json::from_slice::<InstanceRecord>(&text).ok()?;
    let here = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
    (record.folders.contains(&here) && crate::services::agent_queue_service::taker_alive(record.pid, record.started)).then_some(record)
}

/// The address of the running instance that serves `tasks_dir`, when this
/// process isn't that instance: the CLI and the MCP server write through it
/// (DEV-1030).
pub fn instance_url(tasks_dir: &Path) -> Option<String> {
    let record = live_record(tasks_dir)?;
    if record.pid == std::process::id() {
        return None;
    }
    record.url.filter(|url| !url.trim().is_empty())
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

        record_instance(&[first.clone(), second.clone()], Some("http://127.0.0.1:1")).unwrap();
        assert_eq!(worker_folder(&second), first.canonicalize().unwrap());
        assert_eq!(instance_url(&second), None, "this process is the instance");

        let gone = InstanceRecord {
            pid: 0,
            started: None,
            folders: vec![first.canonicalize().unwrap(), second.canonicalize().unwrap()],
            url: Some("http://127.0.0.1:1".into()),
        };
        std::fs::write(record_path(&second), serde_json::to_vec(&gone).unwrap()).unwrap();
        assert_eq!(worker_folders(&second), std::slice::from_ref(&second), "its instance is gone");
        assert_eq!(instance_url(&second), None, "its instance is gone");
        unsafe { std::env::remove_var("LOTAR_AGENT_QUEUE_DIR") };
    }
}
