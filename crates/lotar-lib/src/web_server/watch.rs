//! File watchers: task, sprint, queue and usage changes become server events.

use super::*;

pub(super) fn resolve_server_tasks_dir() -> Option<PathBuf> {
    TasksDirectoryResolver::resolve(None, None).ok().and_then(|resolver| resolver.absolute_path().ok())
}

/// Whether the tasks watcher is watching (or gave up), for the SSE ready event.
static WATCHER_SETTLED: (Mutex<bool>, std::sync::Condvar) = (Mutex::new(false), std::sync::Condvar::new());

/// Marks the tasks watcher settled when dropped: once it watches and holds
/// its snapshots, or on any early return.
struct WatcherSettled;

impl Drop for WatcherSettled {
    fn drop(&mut self) {
        if let Ok(mut settled) = WATCHER_SETTLED.0.lock() {
            *settled = true;
        }
        WATCHER_SETTLED.1.notify_all();
    }
}

pub(super) fn wait_for_watcher_settled(max: Duration) {
    let Ok(settled) = WATCHER_SETTLED.0.lock() else {
        return;
    };
    let _ = WATCHER_SETTLED.1.wait_timeout_while(settled, max, |settled| !*settled);
}

pub(super) fn start_tasks_watchers(hub: Option<&Arc<crate::routes::hub::Hub>>) {
    let settled = Arc::new(WatcherSettled);
    let queues: Vec<(String, PathBuf)> = match hub {
        Some(hub) => hub.repos().map(|(repo, root)| (repo.to_string(), root.to_path_buf())).collect(),
        None => resolve_server_tasks_dir().filter(|root| root.exists()).map(|root| (".".to_string(), root)).into_iter().collect(),
    };
    start_queue_watcher(queues);
    start_usage_watcher();
    if let Some(hub) = hub {
        for (index, root) in hub.roots().enumerate() {
            start_tasks_watcher(root.to_path_buf(), Arc::clone(&settled), Some(Arc::clone(hub)), index != 0);
        }
    } else if let Some(root) = resolve_server_tasks_dir().filter(|root| root.exists()) {
        start_tasks_watcher(root, settled, None, false);
    }
}

fn start_tasks_watcher(tasks_dir: PathBuf, settled: Arc<WatcherSettled>, hub: Option<Arc<crate::routes::hub::Hub>>, external: bool) {
    // Spawn a detached thread that owns the watcher
    std::thread::spawn(move || {
        // Channel for notify events forwarded from the watcher callback
        let (tx, rx) = std::sync::mpsc::channel();

        let mut watcher = match recommended_watcher({
            let tx = tx.clone();
            move |res| {
                let _ = tx.send(res);
            }
        }) {
            Ok(w) => w,
            Err(_) => return,
        };

        if watcher.configure(NotifyConfig::default()).is_err() {
            return;
        }

        // Content last announced per file: the native and the poll watcher
        // (and repeated notifications) report one change several times.
        // Seeded before watching, so files written before the server started
        // (FSEvents replays recent history) are not announced (DEV-638).
        // Job logs of jobs other processes run become their live events
        // (DEV-765); a log folder outside the tasks directory is watched too.
        let mut follower = crate::services::agent_job_service::LogFollower::new(&tasks_dir);
        let outside: Vec<PathBuf> = follower.dirs().filter(|dir| !dir.starts_with(&tasks_dir)).map(Path::to_path_buf).collect();
        let mut announced = seed_fingerprints(&tasks_dir, &follower);

        if watcher.watch(&tasks_dir, RecursiveMode::Recursive).is_err() {
            return;
        }
        let mut outside_watched = HashSet::new();
        for dir in &outside {
            // A remote folder is read-only, including its log directory.
            if !external {
                let _ = fs::create_dir_all(dir);
            }
            if watcher.watch(dir, RecursiveMode::NonRecursive).is_ok() {
                outside_watched.insert(dir.clone());
            }
        }

        let enable_poll =
            std::env::var("LOTAR_ENABLE_POLL_WATCH").map(|v| v != "0").unwrap_or_else(|_| matches!(std::env::var("LOTAR_TEST_FAST_IO"), Ok(ref v) if v == "1"));
        let mut poll_watcher: Option<PollWatcher> = None;
        if enable_poll {
            let interval = std::env::var("LOTAR_POLL_WATCH_INTERVAL_MS").ok().and_then(|s| s.parse::<u64>().ok()).map(|ms| ms.max(50)).unwrap_or(200);
            let cfg = NotifyConfig::default().with_poll_interval(Duration::from_millis(interval));
            if let Ok(mut poller) = PollWatcher::new(
                {
                    let tx = tx.clone();
                    move |res| {
                        let _ = tx.send(res);
                    }
                },
                cfg,
            ) && poller.watch(&tasks_dir, RecursiveMode::Recursive).is_ok()
            {
                for dir in &outside {
                    let _ = poller.watch(dir, RecursiveMode::NonRecursive);
                }
                poll_watcher = Some(poller);
            }
        }

        drop(tx);

        let order_storage = crate::storage::manager::Storage { root_path: tasks_dir.clone() };
        let mut order_snapshots = HashMap::new();
        if let Ok(order) = crate::services::task_order::get_order(&order_storage, None) {
            order_snapshots.insert(None, order.tasks);
        }
        if let Ok(records) = crate::services::sprint_service::SprintService::list(&order_storage) {
            for record in records {
                if let Ok(order) = crate::services::task_order::get_order(&order_storage, Some(record.id)) {
                    order_snapshots.insert(Some(record.id), order.tasks);
                }
            }
        }

        // Changes arrive in bursts (one write is a temp file, a rename and
        // a lock); handle them in short batches so each task, project and
        // sprint is announced once per burst (DEV-273).
        let mut sprint_members: HashMap<Option<u32>, HashSet<String>> =
            order_snapshots.iter().map(|(id, tasks)| (*id, tasks.iter().cloned().collect())).collect();
        drop(settled);
        loop {
            // External log directories can be created by their worker after
            // startup. Attach the watcher as soon as they appear.
            for dir in outside.iter().filter(|dir| !outside_watched.contains(*dir)).cloned().collect::<Vec<_>>() {
                if watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok() {
                    if let Some(poller) = &mut poll_watcher {
                        let _ = poller.watch(&dir, RecursiveMode::NonRecursive);
                    }
                    if let Ok(entries) = fs::read_dir(&dir) {
                        for entry in entries.flatten() {
                            for event in follower.changed(&entry.path()) {
                                emit_followed_event(&event, &tasks_dir, hub.as_deref());
                            }
                        }
                    }
                    outside_watched.insert(dir);
                }
            }
            let first = if outside_watched.len() == outside.len() {
                match rx.recv() {
                    Ok(event) => event,
                    Err(_) => break,
                }
            } else {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(event) => event,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            };
            let mut paths: Vec<PathBuf> = Vec::new();
            let mut collect = |res: notify::Result<notify::Event>| {
                if let Ok(event) = res
                    && matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_))
                {
                    for path in event.paths {
                        if !paths.contains(&path) {
                            paths.push(path);
                        }
                    }
                }
            };
            collect(first);
            let started = std::time::Instant::now();
            while started.elapsed() < WATCH_BATCH_MAX {
                match rx.recv_timeout(WATCH_BATCH_QUIET) {
                    Ok(res) => collect(res),
                    Err(_) => break,
                }
            }
            if let Some(hub) = &hub
                && paths.iter().any(|path| {
                    path == &tasks_dir
                        || (path.parent() == Some(tasks_dir.as_path())
                            && path.file_name().and_then(|name| name.to_str()).is_some_and(crate::storage::safety::is_valid_project_prefix))
                })
            {
                hub.refresh();
            }
            if external {
                paths.retain(|path| {
                    !path
                        .strip_prefix(&tasks_dir)
                        .ok()
                        .and_then(|relative| relative.iter().next())
                        .is_some_and(|part| part == "@sprints" || part == "@releases")
                });
            }
            process_watch_batch(&tasks_dir, &paths, &mut order_snapshots, &mut sprint_members, &mut announced, &mut follower, hub.as_deref());
        }

        drop(poll_watcher);
    });
}

/// Announce `agent_queue_changed` with the `repo` key of `GET /api/jobs`
/// when a served folder's queue changes (DEV-1005). Queues live outside the
/// tasks folders and a hold also ends by its deadline, so each queue is read
/// again on an interval and compared with its last reading. A failed read
/// keeps that reading; the next successful one is compared with it, and a
/// queue unreadable at startup is announced once it reads.
fn start_queue_watcher(queues: Vec<(String, PathBuf)>) {
    if queues.is_empty() {
        return;
    }
    let fast = matches!(std::env::var("LOTAR_TEST_FAST_IO"), Ok(ref v) if v == "1");
    let interval = Duration::from_millis(if fast { 100 } else { 1000 });
    std::thread::spawn(move || {
        use crate::services::agent_queue_service::AgentQueueService;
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
fn start_usage_watcher() {
    let fast = matches!(std::env::var("LOTAR_TEST_FAST_IO"), Ok(ref v) if v == "1");
    let interval = Duration::from_millis(if fast { 100 } else { 1000 });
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
pub(super) fn queue_changed<E>(last: &mut Option<Vec<u8>>, reading: Result<Vec<u8>, E>) -> bool {
    let Ok(reading) = reading else {
        return false;
    };
    let changed = last.as_ref() != Some(&reading);
    *last = Some(reading);
    changed
}

/// A watcher batch ends after this much quiet, or after `WATCH_BATCH_MAX`.
const WATCH_BATCH_QUIET: Duration = Duration::from_millis(40);

const WATCH_BATCH_MAX: Duration = Duration::from_millis(250);

fn emit_followed_event(event: &crate::api_events::ApiEvent, tasks_dir: &Path, hub: Option<&crate::routes::hub::Hub>) {
    // Two repos can configure the same log directory. Only the project's watcher emits its events.
    let owner = event.data.get("project").and_then(|project| project.as_str()).and_then(|project| hub?.project_owner(project));
    if owner.is_none_or(|owner| owner == tasks_dir) {
        crate::api_events::emit(event);
    }
}

/// Turn one batch of changed paths under the tasks directory into events.
pub(super) fn process_watch_batch(
    tasks_dir: &Path,
    paths: &[PathBuf],
    order_snapshots: &mut HashMap<Option<u32>, Vec<String>>,
    sprint_members: &mut HashMap<Option<u32>, HashSet<String>>,
    announced: &mut HashMap<PathBuf, u64>,
    follower: &mut crate::services::agent_job_service::LogFollower,
    hub: Option<&crate::routes::hub::Hub>,
) {
    let mut projects: Vec<String> = Vec::new();
    let mut tasks: Vec<(String, PathBuf)> = Vec::new();
    let mut sprints: Vec<Option<u32>> = Vec::new();
    let mut config_projects: Vec<Option<String>> = Vec::new();

    // FSEvents reports canonical paths (/private/var/... for /var/...), so
    // match the canonical tasks directory as well.
    let canonical = tasks_dir.canonicalize().ok();
    let mut pending: Vec<PathBuf> = paths.to_vec();
    let mut next = 0;
    while let Some(path) = pending.get(next).cloned() {
        next += 1;
        let path = &path;
        if follower.follows(path) {
            for event in follower.changed(path) {
                emit_followed_event(&event, tasks_dir, hub);
            }
            continue;
        }
        let Some(relative) = path.strip_prefix(tasks_dir).ok().or_else(|| canonical.as_deref().and_then(|dir| path.strip_prefix(dir).ok())) else {
            continue;
        };
        let parts: Vec<&str> = relative
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(part) => part.to_str(),
                _ => None,
            })
            .collect();
        // Lock files, temp files and transaction journals are dot-files.
        if parts.is_empty() || parts.iter().any(|part| part.starts_with('.')) {
            continue;
        }
        // Already announced with this exact content (or absence)?
        let fingerprint = file_fingerprint(path);
        if announced.get(relative) == Some(&fingerprint) {
            continue;
        }
        announced.insert(relative.to_path_buf(), fingerprint);
        // A new folder: inotify watches it only after its create event, so
        // files written into it before that are never reported (DEV-799).
        if path.is_dir()
            && let Ok(entries) = fs::read_dir(path)
        {
            for entry in entries.flatten() {
                if !pending.contains(&entry.path()) {
                    pending.push(entry.path());
                }
            }
        }
        let is_config = |name: &str| name == "config.yml" || name == "automation.yml";
        match parts.as_slice() {
            [file] if is_config(file) => {
                if !config_projects.contains(&None) {
                    config_projects.push(None);
                }
                continue;
            }
            [_] => continue, // other root files are not projects
            ["@releases", file] => {
                // A release file (DEV-393); its tickets change through their own files.
                if let Some(id) = file.strip_suffix(".yml").and_then(|stem| stem.parse::<u32>().ok()).filter(|id| *id > 0) {
                    crate::api_events::emit(&crate::api_events::ApiEvent {
                        kind: "release_changed".into(),
                        data: serde_json::json!({"id": id, "deleted": !path.exists()}),
                    });
                }
                continue;
            }
            ["@sprints", file] => {
                if let Some(stem) = file.strip_suffix(".yml") {
                    let container = if stem == "backlog" { Some(None) } else { stem.parse::<u32>().ok().filter(|id| *id > 0).map(Some) };
                    if let Some(container) = container
                        && !sprints.contains(&container)
                    {
                        sprints.push(container);
                    }
                }
                continue;
            }
            _ => {}
        }
        let project = parts[0];
        if project.starts_with('@') || !crate::storage::safety::is_valid_project_prefix(project) {
            continue;
        }
        if !projects.iter().any(|known| known == project) {
            projects.push(project.to_string());
        }
        if parts.len() == 2 && is_config(parts[1]) {
            let scope = Some(project.to_string());
            if !config_projects.contains(&scope) {
                config_projects.push(scope);
            }
            continue;
        }
        if let Some(task) = crate::storage::layout::parse_relative(relative) {
            let id = task.id();
            if !tasks.iter().any(|(known, _)| *known == id) {
                tasks.push((id, path.clone()));
            }
        }
    }

    for (id, path) in &tasks {
        emit_watched_task(tasks_dir, id, path);
    }
    for container in sprints {
        emit_watched_sprint(tasks_dir, container, order_snapshots, sprint_members);
    }
    if !config_projects.is_empty() && !crate::api_events::is_recent_own_config_write() {
        for project in config_projects {
            crate::api_events::emit(&crate::api_events::ApiEvent {
                kind: "config_updated".to_string(),
                data: match project {
                    Some(project) => serde_json::json!({ "project": project }),
                    None => serde_json::json!({}),
                },
            });
        }
    }
    for project in projects {
        crate::api_events::emit(&crate::api_events::ApiEvent { kind: "project_changed".to_string(), data: serde_json::json!({ "name": project }) });
    }
}

/// Fingerprints of every watched file and directory under `tasks_dir`,
/// keyed by relative path; dot-entries are skipped as the watcher skips them,
/// and the job logs the follower reads.
pub(super) fn seed_fingerprints(tasks_dir: &Path, follower: &crate::services::agent_job_service::LogFollower) -> HashMap<PathBuf, u64> {
    let mut fingerprints = HashMap::new();
    let mut pending = vec![tasks_dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') || follower.dirs().any(|dir| dir == path) {
                continue;
            }
            if let Ok(relative) = path.strip_prefix(tasks_dir) {
                fingerprints.insert(relative.to_path_buf(), file_fingerprint(&path));
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(path);
            }
        }
    }
    fingerprints
}

/// Content fingerprint of a watched file; directories and missing files
/// get fixed markers.
fn file_fingerprint(path: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    match fs::read(path) {
        Ok(bytes) => {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut hasher);
            hasher.finish()
        }
        Err(_) if path.is_dir() => 1,
        Err(_) => 0,
    }
}

/// Announce a changed task file: deleted, unreadable, or updated. The
/// file is parsed directly (no full task lookup), and a change this server
/// already announced with a full DTO is not repeated.
fn emit_watched_task(tasks_dir: &Path, id: &str, path: &Path) {
    let emit = |kind: &str| {
        crate::api_events::emit(&crate::api_events::ApiEvent { kind: kind.to_string(), data: serde_json::json!({ "id": id }) });
    };
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(_) => {
            // Moved into or out of `@archive` (or another folder): still
            // stored somewhere means updated, not deleted.
            let still_stored = crate::storage::TaskId::parse(id).is_ok_and(|parsed| !parsed.locate(tasks_dir).is_empty());
            emit(if still_stored { "task_updated" } else { "task_deleted" });
            return;
        }
    };
    match serde_yaml_ng::from_str::<crate::storage::task::Task>(&content) {
        Ok(task) => {
            if !crate::api_events::is_own_task_write(id, &task.modified) {
                emit("task_updated");
            }
        }
        Err(err) => {
            // task_error for the notification, task_updated so UIs refresh.
            crate::api_events::emit_task_error(id, &err.to_string());
            emit("task_updated");
        }
    }
}

/// Announce a changed sprint or backlog file: `task_order_changed` when the
/// order changed, `sprint_changed` for a numeric sprint, and `task_updated`
/// for every task that joined or left it (their DTO `sprints` changed).
fn emit_watched_sprint(
    tasks_dir: &Path,
    container: Option<u32>,
    order_snapshots: &mut HashMap<Option<u32>, Vec<String>>,
    sprint_members: &mut HashMap<Option<u32>, HashSet<String>>,
) {
    let storage = crate::storage::manager::Storage { root_path: tasks_dir.to_path_buf() };
    let order = crate::services::task_order::get_order(&storage, container).ok().map(|order| order.tasks);
    if let Some(tasks) = order.as_ref()
        && order_snapshots.get(&container) != Some(tasks)
    {
        crate::api_events::emit(&crate::api_events::ApiEvent {
            kind: "task_order_changed".into(),
            data: serde_json::json!({"sprint_id": container, "tasks": tasks}),
        });
    }
    let Some(sprint_id) = container else {
        if let Some(tasks) = order {
            order_snapshots.insert(None, tasks);
        }
        return;
    };
    let now: HashSet<String> = order.iter().flatten().cloned().collect();
    let before = sprint_members.remove(&container).unwrap_or_default();
    crate::api_events::emit(&crate::api_events::ApiEvent {
        kind: "sprint_changed".into(),
        data: serde_json::json!({"id": sprint_id, "deleted": order.is_none()}),
    });
    let mut changed: Vec<&String> = before.symmetric_difference(&now).collect();
    changed.sort();
    for id in changed {
        crate::api_events::emit(&crate::api_events::ApiEvent { kind: "task_updated".into(), data: serde_json::json!({ "id": id }) });
    }
    match order {
        Some(tasks) => {
            order_snapshots.insert(container, tasks);
            sprint_members.insert(container, now);
        }
        None => {
            order_snapshots.remove(&container);
        }
    }
}
