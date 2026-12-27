//! Server-sent events: the `/api/events` stream with debounced, coalesced events.

use super::*;

pub(super) fn handle_sse_connection(mut stream: &TcpStream, query: &HashMap<String, String>, hub: Option<Arc<crate::routes::hub::Hub>>) {
    use std::time::{Duration, Instant};

    // A prefix two served folders hold fails closed, as every hub request does.
    if let Some(conflict) = hub.as_ref().and_then(|hub| hub.conflict()) {
        let body = serde_json::json!({"error": {"code": "CONFLICT", "message": conflict}}).to_string();
        write_json_error(stream, 409, &body);
        return;
    }

    let debounce_ms = query
        .get("debounce_ms")
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| std::env::var("LOTAR_SSE_DEBOUNCE_MS").ok().and_then(|s| s.parse::<u64>().ok()))
        .unwrap_or(100);
    let kinds_filter: Option<Vec<String>> =
        query.get("kinds").or_else(|| query.get("topic")).map(|s| s.split(',').filter(|p| !p.is_empty()).map(|p| p.trim().to_string()).collect());
    let project_filter: Option<String> = query.get("project").cloned();

    let rx = crate::api_events::subscribe();
    let fast = std::env::var("LOTAR_TEST_FAST_IO").ok().as_deref() == Some("1");
    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n";

    // Send headers and initial retry hint
    let mut initial = String::with_capacity(headers.len() + 14);
    initial.push_str(headers);
    initial.push_str("retry: 1000\n\n");
    let _ = stream.write_all(initial.as_bytes());
    let _ = stream.flush();

    // Optional readiness event for tests
    let allow_ready = std::env::var("LOTAR_SSE_READY").ok().as_deref() == Some("1");
    if allow_ready && query.get("ready").map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false) {
        // Ready means the watcher reports what the client changes next
        // (DEV-585): wait until it watches, or gave up.
        wait_for_watcher_settled(Duration::from_secs(5));
        let _ = stream.write_all(b"event: ready\ndata: {}\n\n");
        let _ = stream.flush();

        // If a project filter is active and client is interested in project_changed,
        // emit a synthetic snapshot event to avoid races with watcher startup.
        if let Some(proj_name) = project_filter.as_ref() {
            let wants_project_changed = match &kinds_filter {
                None => true,
                Some(kinds) => kinds.iter().any(|k| k.eq_ignore_ascii_case("project_changed")),
            };
            if wants_project_changed
                && crate::storage::safety::is_valid_project_prefix(proj_name)
                && let Some(tasks_dir) = project_tasks_dir(hub.as_deref(), proj_name)
                && let Some(folder) = crate::utils::project::project_folder(proj_name, &tasks_dir)
            {
                // Emit via bus (picked up by forwarder) and also write one immediate event inline.
                let data = serde_json::json!({ "name": folder });
                let inline = format!("event: project_changed\ndata: {data}\n\n");
                crate::api_events::emit(&crate::api_events::ApiEvent { kind: "project_changed".to_string(), data });
                let _ = stream.write_all(inline.as_bytes());
                let _ = stream.flush();
            }
        }
    }

    // The count of tickets waiting for the server's user spans projects (DEV-1480).
    let waiting_dir = (project_filter.is_none() && kinds_filter.as_ref().is_none_or(|kinds| kinds.iter().any(|k| k.eq_ignore_ascii_case(WAITING_FOR_YOU))))
        .then(resolve_server_tasks_dir)
        .flatten();

    // Spawn a thread to forward events
    let Ok(mut stream_clone) = stream.try_clone() else {
        return;
    };
    std::thread::spawn(move || {
        let mut buffer: Vec<crate::api_events::ApiEvent> = Vec::new();
        let mut deadline: Option<Instant> = None;
        let debounce = Duration::from_millis(if fast { debounce_ms.min(20) } else { debounce_ms });
        let heartbeat_every = if fast { Duration::from_secs(2) } else { Duration::from_secs(15) };
        let mut waiting_sent = None;
        let mut recount = waiting_dir.is_some();
        if recount {
            deadline = Some(Instant::now());
        }
        loop {
            let timeout = match deadline {
                Some(d) => {
                    let now = Instant::now();
                    if d <= now { Duration::from_millis(0) } else { d - now }
                }
                None => heartbeat_every,
            };

            match rx.recv_timeout(timeout) {
                Ok(evt) => {
                    // While two folders hold one prefix, no event can name its folder.
                    if hub.as_ref().is_some_and(|hub| hub.conflict().is_some()) {
                        // Count again once the prefix has one folder.
                        recount = waiting_dir.is_some();
                        continue;
                    }
                    if waiting_dir.is_some() && matches!(evt.kind.as_str(), "task_created" | "task_updated" | "task_deleted" | "config_updated") {
                        recount = true;
                        deadline = Some(flush_deadline(deadline, Instant::now(), debounce));
                    }
                    if let Some(ref kinds) = kinds_filter
                        && !kinds.iter().any(|k| k.eq_ignore_ascii_case(&evt.kind))
                    {
                        continue;
                    }
                    if let Some(ref pf) = project_filter {
                        // The tasks folder is read only for a name in another letter case.
                        let is_filtered = |name: &str| {
                            let folder = |prefix: &str| {
                                project_tasks_dir(hub.as_deref(), pf).and_then(|tasks_dir| crate::utils::project::project_folder(prefix, &tasks_dir))
                            };
                            name == pf || (name.to_lowercase() == pf.to_lowercase() && folder(name) == folder(pf))
                        };
                        let matches_project = match evt.kind.as_str() {
                            // Filesystem watcher emits { name: <PROJECT> }
                            "project_changed" => evt.data.get("name").and_then(|v| v.as_str()).is_some_and(is_filtered),
                            // Sync events include { project: <PREFIX> }
                            "sync_started" | "sync_progress" | "sync_completed" | "sync_failed" => {
                                evt.data.get("project").and_then(|v| v.as_str()).is_some_and(is_filtered)
                            }
                            // Agent jobs carry the ticket they work on.
                            kind if kind.starts_with("agent_job_") => evt
                                .data
                                .get("ticket_id")
                                .and_then(|v| v.as_str())
                                .and_then(|id| crate::storage::TaskId::parse(id).ok())
                                .is_some_and(|parsed| is_filtered(&parsed.project)),
                            // Config changes name their project, or none for
                            // workspace-wide config, which concerns every
                            // project. Order and sprint changes span projects.
                            "config_updated" => evt.data.get("project").and_then(|v| v.as_str()).is_none_or(is_filtered),
                            "task_order_changed" | "sprint_changed" | "release_changed" | "agent_queue_changed" | "usage_changed" => true,
                            // Task events include { id: "PREFIX-N" }; compare
                            // against the canonical ID prefix (final numeric
                            // suffix split) so hyphenated prefixes match.
                            _ => evt
                                .data
                                .get("id")
                                .and_then(|v| v.as_str())
                                .and_then(|id_str| crate::storage::TaskId::parse(id_str).ok())
                                .is_some_and(|parsed| is_filtered(&parsed.project)),
                        };
                        if !matches_project {
                            continue;
                        }
                    }
                    deadline = Some(flush_deadline(deadline, Instant::now(), debounce));
                    coalesce_into(&mut buffer, evt);
                    if buffer.len() >= MAX_SSE_BUFFER {
                        deadline = Some(Instant::now());
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // A collision that appeared while events waited voids them too.
                    let conflict = hub.as_ref().is_some_and(|hub| hub.conflict().is_some());
                    if conflict {
                        buffer.clear();
                        deadline = None;
                    }
                    if recount
                        && !conflict
                        && let Some(dir) = waiting_dir.as_deref()
                    {
                        recount = false;
                        let waiting = match &hub {
                            Some(hub) => hub.waiting_for_you(),
                            None => crate::services::status_feed::waiting_for_you([dir], |_, _| true),
                        };
                        if waiting_sent.as_ref() != Some(&waiting) {
                            buffer.push(crate::api_events::ApiEvent {
                                kind: WAITING_FOR_YOU.into(),
                                data: serde_json::to_value(&waiting).unwrap_or(serde_json::Value::Null),
                            });
                            waiting_sent = Some(waiting);
                        }
                        deadline = None;
                    }
                    if !buffer.is_empty() {
                        for evt in buffer.drain(..) {
                            let line = format!("event: {}\ndata: {}\n\n", evt.kind, serde_json::to_string(&evt.data).unwrap_or("null".to_string()));
                            if stream_clone.write_all(line.as_bytes()).is_err() {
                                return;
                            }
                        }
                        let _ = stream_clone.flush();
                        deadline = None;
                    } else {
                        if stream_clone.write_all(b":heartbeat\n\n").is_err() {
                            return;
                        }
                        let _ = stream_clone.flush();
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
}

/// The tasks folder that holds `project`: on a hub its owner's, else the server's own.
fn project_tasks_dir(hub: Option<&crate::routes::hub::Hub>, project: &str) -> Option<PathBuf> {
    hub.and_then(|hub| hub.project_owner(project).map(Path::to_path_buf)).or_else(resolve_server_tasks_dir)
}

/// The SSE event with the count of tickets waiting for the server's user (DEV-1480).
const WAITING_FOR_YOU: &str = "waiting_for_you";

/// Flush early once a client has this many events waiting.
const MAX_SSE_BUFFER: usize = 500;

/// When a client's buffered events go out. The window opens with the first
/// buffered event and is not pushed back by later ones, so a steady stream is
/// still delivered every `debounce` (DEV-273).
pub(super) fn flush_deadline(open: Option<std::time::Instant>, now: std::time::Instant, debounce: Duration) -> std::time::Instant {
    open.unwrap_or(now + debounce)
}

/// Add `evt` to an SSE buffer, merging repeated task_updated and
/// project_changed events for the same task or project: an id-only echo
/// never replaces a full DTO already waiting, and a newer full DTO
/// replaces an older one in place.
pub(super) fn coalesce_into(buffer: &mut Vec<crate::api_events::ApiEvent>, evt: crate::api_events::ApiEvent) {
    let key_field = match evt.kind.as_str() {
        "task_updated" => "id",
        "project_changed" => "name",
        "agent_queue_changed" => "repo",
        _ => {
            buffer.push(evt);
            return;
        }
    };
    let key = evt.data.get(key_field).and_then(|v| v.as_str());
    let Some(existing) =
        buffer.iter_mut().find(|queued| queued.kind == evt.kind && queued.data.get(key_field).and_then(|v| v.as_str()) == key && key.is_some())
    else {
        buffer.push(evt);
        return;
    };
    let is_full = |data: &serde_json::Value| data.as_object().is_some_and(|map| map.len() > 1);
    if is_full(&evt.data) || !is_full(&existing.data) {
        *existing = evt;
    }
}
