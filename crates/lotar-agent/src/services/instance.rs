//! The on-disk record of a `lotar serve` instance (DEV-1145), for the other
//! processes: its address and folders. The CLI and MCP server send their
//! writes to it (DEV-1030), and when it serves more than one folder, one
//! queue worker runs all their queues, with the instance's folder's limit.
//! The serving process's own list of served folders is `config::instance`
//! (DEV-1164).
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Which instance serves a folder, beside its queue: the instance's
/// process, its address, every folder it serves, its own first, and the
/// instance that served it when it started (DEV-1304).
#[derive(Serialize, Deserialize)]
struct InstanceRecord {
    pid: u32,
    started: Option<u64>,
    folders: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layer: Option<PathBuf>,
    /// `--config` had a say in `folders`, so they count as recorded (DEV-1706).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    overridden: bool,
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
    write_records(folders, url, false)
}

/// Record again each of `folders` whose record no running process holds:
/// another server that started on one of them replaced this instance's
/// record and has exited since (DEV-1298). A folder another running server
/// holds stays with it.
pub fn reclaim_instance(folders: &[PathBuf], url: Option<&str>) -> std::io::Result<()> {
    write_records(folders, url, true)
}

fn write_records(folders: &[PathBuf], url: Option<&str>, only_unheld: bool) -> std::io::Result<()> {
    let pid = std::process::id();
    let folders: Vec<PathBuf> = folders.iter().map(|folder| crate::services::agent_queue_service::canonical_tasks_dir(folder)).collect();
    let record = InstanceRecord {
        pid,
        started: crate::services::agent_active_jobs::own_started(),
        folders: folders.clone(),
        url: url.map(str::to_string),
        layer: crate::config::instance::registered_layer(),
        overridden: crate::config::instance::start_overridden(),
    };
    let text = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
    for folder in &folders {
        if only_unheld && live_record(folder).is_some() {
            continue;
        }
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
    record(tasks_dir).filter(|record| crate::services::agent_active_jobs::owner_alive(record.pid, record.started))
}

/// The process of the running server that serves `tasks_dir` (DEV-1753).
pub(crate) fn running_server(tasks_dir: &Path) -> Option<u32> {
    live_record(tasks_dir).map(|record| record.pid)
}

/// Whether a server served `tasks_dir`, running or not.
pub fn had_server(tasks_dir: &Path) -> bool {
    record(tasks_dir).is_some()
}

/// The last record of an instance that served `tasks_dir`, running or not.
fn record(tasks_dir: &Path) -> Option<InstanceRecord> {
    let text = std::fs::read(record_path(tasks_dir)).ok()?;
    let record = serde_json::from_slice::<InstanceRecord>(&text).ok()?;
    let here = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
    record.folders.contains(&here).then_some(record)
}

/// The instance's own folder and start layer in the last record of an
/// instance that served `tasks_dir`, also once it stopped: how a shell finds
/// the instance's config and shared rules without `LOTAR_INSTANCE_DIR`
/// (DEV-1304). The instance's `server.serve` decides whether it still serves
/// the folder, or the recorded folders when it started with `--config` for them.
pub fn recorded_instance(tasks_dir: &Path) -> Option<crate::config::instance::Recorded> {
    let record = record(tasks_dir)?;
    let instance = record.folders.first()?.clone();
    Some(crate::config::instance::Recorded { instance, layer: record.layer, folders: record.overridden.then_some(record.folders) })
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

/// The address of the running instance that serves `tasks_dir`, also this process.
pub fn served_url(tasks_dir: &Path) -> Option<String> {
    live_record(tasks_dir)?.url.filter(|url| !url.trim().is_empty())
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
            layer: None,
            overridden: false,
        };
        std::fs::write(record_path(&second), serde_json::to_vec(&gone).unwrap()).unwrap();
        assert_eq!(worker_folders(&second), std::slice::from_ref(&second), "its instance is gone");
        assert_eq!(instance_url(&second), None, "its instance is gone");
        unsafe { std::env::remove_var("LOTAR_AGENT_QUEUE_DIR") };
    }

    /// DEV-1298: a hub serves two folders, another server starts on one of
    /// them and exits; the hub's recovery pass records the folder again.
    #[test]
    fn a_folder_another_server_held_returns_to_the_hub_once_it_exits() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path()) };
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let hub = "http://127.0.0.1:48541";
        let folders = [a.clone(), b.clone()];

        // 1. The hub serves a and b.
        record_instance(&folders, Some(hub)).unwrap();
        assert_eq!(live_record(&a).map(|record| record.pid), Some(std::process::id()));

        // 2. Another server starts on a: its record replaces the hub's.
        let mut other = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let other_pid = other.id();
        let started = crate::services::agent_active_jobs::process_started(other_pid);
        let record = InstanceRecord {
            pid: other_pid,
            started,
            folders: vec![a.canonicalize().unwrap()],
            url: Some("http://127.0.0.1:48542".into()),
            layer: None,
            overridden: false,
        };
        std::fs::write(record_path(&a), serde_json::to_vec(&record).unwrap()).unwrap();
        assert_eq!(instance_url(&a).as_deref(), Some("http://127.0.0.1:48542"));
        reclaim_instance(&folders, Some(hub)).unwrap();
        assert_eq!(instance_url(&a).as_deref(), Some("http://127.0.0.1:48542"), "a running server keeps its folder");

        // 3. It exits: the hub's next pass records a again.
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(live_record(&a).is_none(), "the other server is gone");
        reclaim_instance(&folders, Some(hub)).unwrap();
        let record = live_record(&a).expect("the hub serves a again");
        assert_eq!((record.pid, record.url.as_deref()), (std::process::id(), Some(hub)));
        assert_eq!(worker_folder(&a), a.canonicalize().unwrap());
        assert_eq!(worker_folders(&b), [a.canonicalize().unwrap(), b.canonicalize().unwrap()]);
        unsafe { std::env::remove_var("LOTAR_AGENT_QUEUE_DIR") };
    }
}
