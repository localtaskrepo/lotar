use crate::common::env_mutex::{EnvVarGuard, lock_var};
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::routes;
use lotar::utils::time;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

// Test-time acceleration helpers
fn fast_net() -> bool {
    std::env::var("LOTAR_TEST_FAST_NET").ok().as_deref() == Some("1")
}

fn net_timeout() -> std::time::Duration {
    if fast_net() { std::time::Duration::from_millis(500) } else { std::time::Duration::from_millis(1500) }
}

// Upper bound for a whole request/response exchange. Generous so a loaded
// machine (full suite, other worktrees' runs) still gets its response; a real
// hang still fails the test with a clear message instead of a stalled run.
const RESPONSE_DEADLINE: Duration = Duration::from_secs(15);

// Read into `buf`, waiting until `deadline` for data. Returns 0 on EOF.
fn read_until_deadline(stream: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> usize {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "no response from test server within {RESPONSE_DEADLINE:?}");
        match stream.set_read_timeout(Some(remaining)) {
            Ok(()) => {}
            // macOS refuses setsockopt with EINVAL once the socket is shut down in
            // both directions, e.g. after the server answered 411/503 and closed.
            // The read below then returns what is left without blocking.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
            Err(e) => panic!("setting read timeout failed: {e}"),
        }
        match stream.read(buf) {
            Ok(n) => return n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
            Err(e) => panic!("reading test server response failed: {e}"),
        }
    }
}

fn mk_req(method: &str, path: &str, query: &[(&str, &str)], body: Value) -> HttpRequest {
    let mut q = HashMap::new();
    for (k, v) in query {
        q.insert((*k).to_string(), (*v).to_string());
    }
    HttpRequest { method: method.to_string(), path: path.to_string(), query: q, headers: HashMap::new(), body: serde_json::to_vec(&body).unwrap() }
}

// Test server fixture owning its listener for the whole lifecycle.
//
// The listener is bound BEFORE the server thread is spawned, so the port is
// genuinely owned: there is no probe-then-bind race, readiness cannot be
// mistaken (TCP connect succeeds against the bound socket via the backlog),
// and a bind failure is reported synchronously without leaking a thread.
#[derive(Debug)]
struct TestServer {
    port: u16,
    handle: Option<thread::JoinHandle<()>>,
    done: std::sync::mpsc::Receiver<()>,
}

fn start_server() -> TestServer {
    start_server_on(0).expect("test server should bind an ephemeral port")
}

fn start_server_on(port: u16) -> Result<TestServer, String> {
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("bind 127.0.0.1:{port} failed: {e}"))?;
    let port = listener.local_addr().unwrap().port();

    // Enable fast IO/heartbeat paths inside the server during tests, plus
    // faster client-side network timeouts for this process.
    unsafe {
        std::env::set_var("LOTAR_TEST_FAST_IO", "1");
        std::env::set_var("LOTAR_ALLOW_TEST_STOP", "1");
        std::env::set_var("LOTAR_TEST_FAST_NET", "1");
    }

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        let mut api = ApiServer::new();
        routes::initialize(&mut api);
        lotar::web_server::serve_listener(&api, listener, &lotar::web_server::WebServerConfig::default());
        let _ = done_tx.send(());
    });

    wait_for_server_ready(port, Duration::from_millis(750))?;
    Ok(TestServer { port, handle: Some(handle), done: done_rx })
}

fn wait_for_server_ready(port: u16, max_wait: Duration) -> Result<(), String> {
    let start = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(_) => return Ok(()),
            Err(e) => {
                if start.elapsed() > max_wait {
                    return Err(format!("server on port {port} never became reachable within {max_wait:?}: {e}"));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

impl TestServer {
    fn port(&self) -> u16 {
        self.port
    }

    fn stop(&mut self) {
        request_stop(self.port);
        // Join the accept-loop thread with a bound so a broken teardown fails
        // the test deterministically instead of leaking the thread.
        if self.done.recv_timeout(Duration::from_secs(5)).is_err() {
            panic!("server thread on port {} did not exit after stop request", self.port);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        // Safety net for tests that forget to call stop(): best-effort
        // shutdown without panicking inside drop.
        if self.handle.is_some() {
            request_stop(self.port);
            let _ = self.done.recv_timeout(Duration::from_secs(5));
            let _ = self.handle.take().map(|handle| handle.join());
        }
    }
}

fn request_stop(port: u16) {
    if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        let req = "GET /__test/stop HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let _ = stream.write_all(req.as_bytes());
        let _ = stream.flush();
        let mut tmp = [0u8; 256];
        let _ = stream.read(&mut tmp);
    }
    // Wake the accept loop: the stop flag is checked at the top of the loop
    // body, so one extra connection after the stop request lets the server
    // thread observe the flag, drop the listener, and exit.
    let _ = TcpStream::connect(("127.0.0.1", port));
}

fn http_post_json(port: u16, path_and_query: &str, body: &str) -> (u16, Vec<u8>) {
    http_post_json_with_origin(port, path_and_query, body, None)
}

fn http_post_json_with_origin(port: u16, path_and_query: &str, body: &str, origin: Option<&str>) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let deadline = Instant::now() + RESPONSE_DEADLINE;
    let origin_header = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        path_and_query,
        origin_header,
        body.len(),
        body
    );
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();

    // Read headers first
    let mut header_buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = read_until_deadline(&mut stream, &mut tmp, deadline);
        if n == 0 {
            break;
        }
        header_buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = header_buf.windows(4).position(|w| w == b"\r\n\r\n") {
            // Split headers and leftover body bytes
            let body_leftover = header_buf.split_off(pos + 4);
            let headers_text = String::from_utf8_lossy(&header_buf);
            let status = headers_text.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
            let content_length = headers_text
                .lines()
                .find_map(|l| l.split_once(":").map(|(k, v)| (k.trim(), v.trim())))
                .and_then(|_| {
                    headers_text
                        .lines()
                        .filter_map(|l| l.split_once(":").map(|(k, v)| (k.trim(), v.trim())))
                        .find(|(k, _)| k.eq_ignore_ascii_case("Content-Length"))
                        .and_then(|(_, v)| v.parse::<usize>().ok())
                })
                .unwrap_or(0);

            // Read exact remaining bytes for body
            let mut body_bytes = body_leftover;
            while body_bytes.len() < content_length {
                let n = read_until_deadline(&mut stream, &mut tmp, deadline);
                if n == 0 {
                    break;
                }
                body_bytes.extend_from_slice(&tmp[..n]);
            }
            body_bytes.truncate(content_length);
            return (status, body_bytes);
        }
        if header_buf.len() > 64 * 1024 {
            break; // safety cap
        }
    }
    (0, Vec::new())
}

fn http_get_bytes(port: u16, path: &str) -> (u16, HashMap<String, String>, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(net_timeout())).unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();

    // Read headers first
    let mut header_buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp).unwrap_or(0);
        if n == 0 {
            break;
        }
        header_buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = header_buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let mut headers = HashMap::new();
            let body_leftover = header_buf.split_off(pos + 4);
            let headers_text = String::from_utf8_lossy(&header_buf);
            // Parse status
            let status = headers_text.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
            // Collect headers map
            for line in headers_text.lines().skip(1) {
                if line.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(":") {
                    headers.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
            let content_length = headers.get("Content-Length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            // Read exact remaining bytes for body
            let mut body_bytes = body_leftover;
            while body_bytes.len() < content_length {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                body_bytes.extend_from_slice(&tmp[..n]);
            }
            body_bytes.truncate(content_length);
            return (status, headers, body_bytes);
        }
        if header_buf.len() > 64 * 1024 {
            break;
        }
    }
    (0, HashMap::new(), Vec::new())
}

#[test]
fn rest_create_and_update_supports_me_alias() {
    // Use EnvVarGuard instead of manual set/remove
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _guard_silent = EnvVarGuard::set("LOTAR_TEST_SILENT", "1");

    // Configure identity for deterministic @me
    std::fs::write(
        lotar::utils::paths::global_config_path(&tasks_dir),
        "default.project: REST\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug, Chore]\nissue.priorities: [Low, Medium, High]\ndefault.reporter: erin\n",
    )
    .unwrap();

    let mut server = start_server();
    let port = server.port();

    // Create task with @me as assignee
    let create_body = json!({
        "title": "REST @me",
        "project": "REST",
        "assignee": "@me"
    });
    let (status, body) = http_post_json(port, "/api/tasks/add?project=REST", &create_body.to_string());
    assert_eq!(status, 201, "create should succeed");
    let env: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let data = env.get("data").cloned().unwrap_or(json!({}));
    let id = data.get("id").and_then(|v| v.as_str()).unwrap().to_string();
    assert_eq!(data.get("assignee").and_then(|v| v.as_str()), Some("erin"));

    // Update via REST with @me for reporter
    let patch = json!({
        "id": id,
        "reporter": "@me"
    });
    let (status, body) = http_post_json(port, "/api/tasks/update", &patch.to_string());
    assert_eq!(status, 200, "update should succeed");
    let env: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let data = env.get("data").cloned().unwrap_or(json!({}));
    assert_eq!(data.get("reporter").and_then(|v| v.as_str()), Some("erin"));

    server.stop();

    // Env restored by guards
}

#[test]
fn api_sprint_assignment_and_backlog() {
    let _guard_fast = EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    // Minimal config to support task writes
    std::fs::write(
        lotar::utils::paths::global_config_path(&tasks_dir),
        "default.project: API\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug]\nissue.priorities: [Low, Medium, High]\n",
    )
    .unwrap();

    let mut storage = lotar::storage::manager::Storage::new(&tasks_dir.clone());
    let mut sprint = lotar::storage::sprint::Sprint::default();
    sprint.plan = Some(lotar::storage::sprint::SprintPlan { label: Some("Iteration 1".into()), ..Default::default() });
    sprint.actual = Some(lotar::storage::sprint::SprintActual { started_at: Some(time::now_rfc3339()), ..Default::default() });
    let created = lotar::services::sprint_service::SprintService::create(&mut storage, sprint, None).expect("create sprint");
    let sprint_id = created.record.id;

    let task_a = lotar::services::task_service::TaskService::create(
        &mut storage,
        lotar::api_types::TaskCreate { title: "Sprint API A".into(), project: Some("API".into()), ..lotar::api_types::TaskCreate::default() },
    )
    .expect("task a");
    let task_b = lotar::services::task_service::TaskService::create(
        &mut storage,
        lotar::api_types::TaskCreate { title: "Sprint API B".into(), project: Some("API".into()), ..lotar::api_types::TaskCreate::default() },
    )
    .expect("task b");
    let task_c = lotar::services::task_service::TaskService::create(
        &mut storage,
        lotar::api_types::TaskCreate { title: "Sprint API Backlog".into(), project: Some("API".into()), ..lotar::api_types::TaskCreate::default() },
    )
    .expect("task c");
    drop(storage);

    let mut api = ApiServer::new();
    routes::initialize(&mut api);

    let list_req = mk_req("GET", "/api/sprints/list", &[], json!({}));
    let list_resp = api.handle_request(&list_req);
    assert_eq!(list_resp.status, 200, "list should succeed");
    let list_json: serde_json::Value = serde_json::from_slice(&list_resp.body).unwrap();
    let list_data = list_json.get("data").expect("list data");
    assert_eq!(list_data.get("count").and_then(|v| v.as_u64()), Some(1), "should report one sprint");
    let sprints = list_data.get("sprints").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert_eq!(sprints.len(), 1, "expected single sprint in list");
    let sprint_entry = &sprints[0];
    assert_eq!(sprint_entry.get("id").and_then(|v| v.as_u64()), Some(sprint_id as u64));
    assert_eq!(sprint_entry.get("display_name").and_then(|v| v.as_str()), Some("Iteration 1"));
    assert_eq!(sprint_entry.get("state").and_then(|v| v.as_str()), Some("active"));

    let add_body = json!({
        "sprint": sprint_id,
        "tasks": [task_a.id, task_b.id]
    });
    let add_req = mk_req("POST", "/api/sprints/add", &[], add_body);
    let add_resp = api.handle_request(&add_req);
    assert_eq!(add_resp.status, 200);
    let add_json: serde_json::Value = serde_json::from_slice(&add_resp.body).unwrap();
    let add_data = add_json.get("data").unwrap();
    let modified = add_data.get("modified").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert_eq!(modified.len(), 2);

    let storage = lotar::storage::manager::Storage::new(&tasks_dir.clone());
    let assigned_a = lotar::services::task_service::TaskService::get(&storage, &task_a.id, None).expect("task a assigned");
    assert_eq!(assigned_a.sprints, vec![sprint_id]);
    let assigned_b = lotar::services::task_service::TaskService::get(&storage, &task_b.id, None).expect("task b assigned");
    assert_eq!(assigned_b.sprints, vec![sprint_id]);
    drop(storage);

    let backlog_req = mk_req("GET", "/api/sprints/backlog", &[("project", "API")], json!({}));
    let backlog_resp = api.handle_request(&backlog_req);
    assert_eq!(backlog_resp.status, 200);
    let backlog_json: serde_json::Value = serde_json::from_slice(&backlog_resp.body).unwrap();
    let backlog_tasks = backlog_json.get("data").and_then(|d| d.get("tasks")).and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert_eq!(backlog_tasks.len(), 1);
    assert_eq!(backlog_tasks[0].get("id").and_then(|v| v.as_str()), Some(task_c.id.as_str()));

    let remove_body = json!({
        "sprint": sprint_id,
        "tasks": [task_a.id]
    });
    let remove_req = mk_req("POST", "/api/sprints/remove", &[], remove_body);
    let remove_resp = api.handle_request(&remove_req);
    assert_eq!(remove_resp.status, 200);
    let remove_json: serde_json::Value = serde_json::from_slice(&remove_resp.body).unwrap();
    let removed = remove_json.get("data").and_then(|d| d.get("modified")).and_then(|v| v.as_array()).cloned().unwrap_or_default();
    assert_eq!(removed, vec![serde_json::Value::String(task_a.id.clone())]);

    let storage = lotar::storage::manager::Storage::new(&tasks_dir);
    let updated_a = lotar::services::task_service::TaskService::get(&storage, &task_a.id, None).expect("task a after remove");
    assert!(updated_a.sprints.is_empty());
}

fn open_sse(port: u16, query: &str) -> (TcpStream, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(net_timeout())).unwrap();
    let suffix = if query.is_empty() { String::new() } else { format!("?{query}") };
    let path = format!("/api/events{suffix}");
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut header_buf = [0u8; 1024];
    let mut collected = Vec::new();
    let deadline = Instant::now() + RESPONSE_DEADLINE;
    loop {
        let n = read_until_deadline(&mut stream, &mut header_buf, deadline);
        if n == 0 {
            break;
        }
        collected.extend_from_slice(&header_buf[..n]);
        if let Some(pos) = collected.windows(4).position(|w| w == b"\r\n\r\n") {
            let leftover = collected.split_off(pos + 4);
            // read_sse_events polls with short reads against its own budget.
            stream.set_read_timeout(Some(net_timeout())).unwrap();
            return (stream, leftover);
        }
    }
    (stream, Vec::new())
}

fn read_sse_events(stream: &mut TcpStream, max_events: usize, timeout: Duration, mut buf: Vec<u8>) -> Vec<(String, String)> {
    let start = Instant::now();
    let mut events = Vec::new();
    while events.len() < max_events && start.elapsed() < timeout {
        let mut tmp = [0u8; 4096];
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                drain_sse_frames(&mut buf, &mut events);
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                } else {
                    break;
                }
            }
        }
    }
    events
}

/// Move the complete frames at the start of `buf` into `events`.
fn drain_sse_frames(buf: &mut Vec<u8>, events: &mut Vec<(String, String)>) {
    while let Some(pos) = buf.windows(2).position(|w| w == b"\n\n" || w == b"\r\n\r\n") {
        let chunk = buf.drain(..pos + 2).collect::<Vec<u8>>();
        let text = String::from_utf8_lossy(&chunk);
        let mut kind = String::new();
        let mut data = String::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("event: ") {
                kind = rest.trim().to_string();
            }
            if let Some(rest) = line.strip_prefix("data: ") {
                data = rest.trim().to_string();
            }
        }
        if !kind.is_empty() {
            events.push((kind, data));
        }
    }
}

/// Read SSE events until `done` holds for everything read so far, or
/// `timeout` passes; for events whose arrival time depends on machine load.
fn read_sse_until(stream: &mut TcpStream, timeout: Duration, mut buf: Vec<u8>, done: impl Fn(&[(String, String)]) -> bool) -> Vec<(String, String)> {
    let deadline = Instant::now() + timeout;
    let mut events = Vec::new();
    drain_sse_frames(&mut buf, &mut events);
    while !done(&events) && Instant::now() < deadline {
        let mut tmp = [0u8; 4096];
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                drain_sse_frames(&mut buf, &mut events);
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    events
}

/// Generous budget for watcher events on a busy machine (DEV-585).
const WATCH_EVENT_DEADLINE: Duration = Duration::from_secs(15);

fn http_options(port: u16, path: &str) -> (u16, HashMap<String, String>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let to = if fast_net() { Duration::from_millis(400) } else { Duration::from_millis(1000) };
    stream.set_read_timeout(Some(to)).unwrap();
    let req = format!("OPTIONS {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();
    // Read only headers; OPTIONS has no body
    let mut header_buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp).unwrap_or(0);
        if n == 0 {
            break;
        }
        header_buf.extend_from_slice(&tmp[..n]);
        if header_buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let resp = String::from_utf8_lossy(&header_buf);
    let mut lines = resp.lines();
    let status = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let mut headers = HashMap::new();
    for line in lines {
        if line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(":") {
            headers.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    (status, headers)
}

#[test]
fn non_ascii_query_values_match_over_http() {
    // DEV-256: percent-encoded UTF-8 used to decode as Latin-1, so these
    // searches and filters returned nothing.
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    let project_dir = tasks_dir.join("DEMO");
    std::fs::create_dir_all(&project_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    std::fs::write(
        project_dir.join("1.yml"),
        "title: Café über\nstatus: Todo\npriority: Low\ntype: Feature\nassignee: José\ntags: [über]\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
    )
    .unwrap();

    let mut server = start_server();
    let port = server.port();
    for query in ["q=Caf%C3%A9", "assignee=Jos%C3%A9", "tags=%C3%BCber", "query=assignee%3AJos%C3%A9"] {
        let (status, _headers, body) = http_get_bytes(port, &format!("/api/tasks/list?{query}"));
        assert_eq!(status, 200, "{query}");
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["data"]["total"], 1, "{query} should match: {json}");
    }
    server.stop();
}

#[test]
fn api_list_reflects_external_file_edits_immediately() {
    let _guard_fast = EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    let project_dir = tasks_dir.join("LIVE");
    std::fs::create_dir_all(&project_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    std::fs::write(
        project_dir.join("1.yml"),
        "title: before external edit\nstatus: Todo\npriority: low\ntask_type: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
    )
    .unwrap();

    let mut api = ApiServer::new();
    routes::initialize(&mut api);

    let list_titles = |api: &ApiServer| -> Vec<String> {
        let resp = api.handle_request(&mk_req("GET", "/api/tasks/list", &[], serde_json::Value::Null));
        assert_eq!(resp.status, 200);
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        body["data"]["tasks"].as_array().unwrap().iter().map(|t| t["title"].as_str().unwrap_or_default().to_string()).collect()
    };

    // Prime every cache with a couple of identical reads.
    assert_eq!(list_titles(&api), vec!["before external edit".to_string()], "first read must see the on-disk task");
    assert_eq!(list_titles(&api), vec!["before external edit".to_string()]);

    // Edit the file behind the server's back, then read again immediately.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(
        project_dir.join("1.yml"),
        "title: after external edit\nstatus: Todo\npriority: low\ntask_type: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:01:00Z\ntags: []\n",
    )
    .unwrap();

    assert_eq!(list_titles(&api), vec!["after external edit".to_string()], "external edits must be visible on the very next request, with no TTL window");
}

#[test]
fn task_creation_waits_for_fragmented_body_with_case_insensitive_content_length() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let mut server = start_server();
    let port = server.port();

    for header in ["Content-Length", "content-length", "cOnTeNt-LeNgTh"] {
        let body = json!({
            "title": "Task with fragmented request body",
            "project": "TEST",
            "description": "details ".repeat(512),
        })
        .to_string();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        write!(stream, "POST /api/tasks/add HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n{header}: {}\r\n\r\n", body.len()).unwrap();
        // A response before the body arrives means the declared length was ignored.
        let mut byte = [0u8; 1];
        let early = stream.read(&mut byte);
        assert!(
            matches!(early, Err(ref error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)),
            "server must wait for the body with {header}, got {early:?}"
        );
        stream.write_all(body.as_bytes()).unwrap();
        let deadline = Instant::now() + RESPONSE_DEADLINE;
        let mut raw = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = read_until_deadline(&mut stream, &mut tmp, deadline);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&tmp[..n]);
        }
        let response = String::from_utf8(raw).unwrap();
        assert!(response.starts_with("HTTP/1.1 201"), "{response}");
        let (_, payload) = response.split_once("\r\n\r\n").unwrap();
        let created: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(created["data"]["description"], "details ".repeat(512));
    }

    server.stop();
}

#[test]
fn api_add_list_get_delete_roundtrip() {
    // Speed up IO handling in server during tests and serialize env
    let _guard_fast = EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1");
    // Isolate tasks dir via env var
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut api = ApiServer::new();
    routes::initialize(&mut api);

    // Add a task
    let add_body = json!({
        "title": "Test task via API",
        "priority": "High",
        "type": "feature",
        "tags": ["api", "test"],
        "fields": {"foo": "bar"}
    });
    let resp = api.handle_request(&mk_req("POST", "/api/tasks/add", &[("project", "TEST")], add_body));
    assert_eq!(resp.status, 201, "add status");
    let added: Value = serde_json::from_slice(&resp.body).unwrap();
    let id = added["data"]["id"].as_str().unwrap().to_string();

    // List (scoped to the created task's project for determinism)
    let prefix = "TEST".to_string();
    // Sanity: ensure the file exists under the LOTAR_TASKS_DIR/prefix
    let project_dir = tasks_dir.join(&prefix);
    let mut yml_count = 0;
    if let Ok(entries) = std::fs::read_dir(&project_dir) {
        for e in entries.flatten() {
            if e.path().extension().and_then(|s| s.to_str()).is_some_and(|ext| ext == "yml") {
                yml_count += 1;
            }
        }
    }
    assert!(yml_count >= 1, "expected at least one yml in {project_dir:?}");
    let resp = api.handle_request(&mk_req("GET", "/api/tasks/list", &[("project", &prefix)], json!({})));
    assert_eq!(resp.status, 200, "list status");
    let listed: Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(listed["data"]["tasks"].is_array());
    assert!(listed["data"]["total"].as_u64().unwrap_or(0) >= 1);

    // Get
    let resp = api.handle_request(&mk_req("GET", "/api/tasks/get", &[("id", &id)], json!({})));
    assert_eq!(resp.status, 200, "get status");
    let got: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(got["data"]["id"].as_str().unwrap(), id);

    // Delete
    let del_body = json!({"id": id});
    let resp = api.handle_request(&mk_req("POST", "/api/tasks/delete", &[], del_body));
    assert_eq!(resp.status, 200, "delete status");
    let deleted: Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(deleted["data"]["deleted"].as_bool().unwrap());

    // Restored by guards
}

#[test]
fn api_comment_update_edits_existing_comment() {
    let _guard_fast = EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1");
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut api = ApiServer::new();
    routes::initialize(&mut api);

    // Create a task to attach comments to
    let add_body = json!({
        "title": "Comment editing",
        "project": "EDIT",
    });
    let resp = api.handle_request(&mk_req("POST", "/api/tasks/add", &[], add_body));
    assert_eq!(resp.status, 201, "task creation status");
    let created: Value = serde_json::from_slice(&resp.body).unwrap();
    let id = created["data"]["id"].as_str().unwrap().to_string();

    // Add initial comment
    let resp = api.handle_request(&mk_req("POST", "/api/tasks/comment", &[], json!({ "id": id, "text": "Initial note" })));
    assert_eq!(resp.status, 200, "add comment status");
    let with_comment: Value = serde_json::from_slice(&resp.body).unwrap();
    let comment_text = with_comment["data"]["comments"][0]["text"].as_str().unwrap();
    assert_eq!(comment_text, "Initial note");

    // Edit the comment
    let resp = api.handle_request(&mk_req("POST", "/api/tasks/comment/update", &[], json!({ "id": id, "index": 0, "text": " Edited note " })));
    assert_eq!(resp.status, 200, "edit comment status");
    let updated: Value = serde_json::from_slice(&resp.body).unwrap();
    let updated_text = updated["data"]["comments"][0]["text"].as_str().unwrap();
    assert_eq!(updated_text, "Edited note", "comment text should be trimmed and updated");
    let history = updated["data"]["history"].as_array().cloned().unwrap_or_default();
    let last_change = history.last().expect("history entry for comment edit");
    let change_field = last_change["changes"][0]["field"].as_str().unwrap();
    assert_eq!(change_field, "comment#1");
    assert_eq!(last_change["changes"][0]["old"].as_str().unwrap(), "Initial note");
    assert_eq!(last_change["changes"][0]["new"].as_str().unwrap(), "Edited note");

    // Invalid index should be rejected
    let resp = api.handle_request(&mk_req("POST", "/api/tasks/comment/update", &[], json!({ "id": id, "index": 5, "text": "Nope" })));
    assert_eq!(resp.status, 400, "invalid index should fail");
}

#[test]
fn api_config_show_set() {
    // Guard tasks dir env var
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut api = ApiServer::new();
    routes::initialize(&mut api);

    // Show resolved config
    let resp = api.handle_request(&mk_req("GET", "/api/config/show", &[], json!({})));
    assert_eq!(resp.status, 200);
    let show: Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(show["data"].is_object());

    // Set and then show
    let set_body = json!({"values": {"default_project": "DEMO"}, "global": true});
    let resp = api.handle_request(&mk_req("POST", "/api/config/set", &[], set_body));
    assert_eq!(resp.status, 200);

    let resp = api.handle_request(&mk_req("GET", "/api/config/show", &[], json!({})));
    assert_eq!(resp.status, 200);
    let show2: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(show2["data"]["default_project"].as_str().unwrap(), "DEMO");
    assert!(show2["data"].get("default_prefix").is_none());

    // Restored by guard
}

#[test]
fn api_options_preflight_returns_204_and_cors_headers() {
    let mut server = start_server();
    let port = server.port();
    let (status, headers) = http_options(port, "/api/tasks/list");
    assert_eq!(status, 204);
    assert_eq!(headers.get("Access-Control-Allow-Origin").map(|s| s.as_str()), None, "wildcard CORS must not be advertised");
    let methods = headers.get("Access-Control-Allow-Methods").cloned().unwrap_or_default();
    assert!(methods.contains("GET") && methods.contains("POST") && methods.contains("OPTIONS"));
    let allow_headers = headers.get("Access-Control-Allow-Headers").cloned().unwrap_or_default();
    assert!(allow_headers.to_ascii_lowercase().contains("content-type"));
    server.stop();
}

#[test]
fn mutating_requests_with_foreign_origin_are_rejected() {
    let mut server = start_server();
    let port = server.port();
    let (status, _body) = http_post_json_with_origin(port, "/api/tasks/add?project=DEMO", r#"{"title":"drive-by"}"#, Some("https://evil.example"));
    assert_eq!(status, 403, "cross-origin mutation must be rejected");
    server.stop();
}

/// Send one raw request and return (status, lowercased header text).
fn raw_request(port: u16, request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let deadline = Instant::now() + RESPONSE_DEADLINE;
    loop {
        let n = read_until_deadline(&mut stream, &mut tmp, deadline);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    (status, text.to_ascii_lowercase())
}

#[test]
fn rebound_host_headers_are_rejected_for_every_route() {
    // DEV-254: a DNS-rebinding page sends matching Origin and Host values
    // for its own domain; the Host allowlist must reject it everywhere.
    let mut server = start_server();
    let port = server.port();
    let body = r#"{"title":"drive-by"}"#;
    let requests = [
        format!("GET /api/tasks/list HTTP/1.1\r\nHost: attacker.example:{port}\r\n\r\n"),
        format!("GET /api/events HTTP/1.1\r\nHost: attacker.example:{port}\r\n\r\n"),
        format!("GET / HTTP/1.1\r\nHost: attacker.example:{port}\r\n\r\n"),
        format!(
            "POST /api/tasks/add?project=DEMO HTTP/1.1\r\nHost: attacker.example:{port}\r\nOrigin: http://attacker.example:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    ];
    for request in &requests {
        let (status, _) = raw_request(port, request);
        assert_eq!(status, 403, "rebound request must be rejected: {request}");
    }

    for host in ["localhost", "127.0.0.1", "[::1]"] {
        let (status, _) = raw_request(port, &format!("GET /api/openapi.json HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n"));
        assert_eq!(status, 200, "loopback host {host} must be served");
    }
    server.stop();
}

#[test]
fn responses_forbid_cross_site_framing() {
    let mut server = start_server();
    let port = server.port();
    let (_, headers) = raw_request(port, "GET /api/tasks/list HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert!(headers.contains("x-frame-options: sameorigin"), "{headers}");
    assert!(headers.contains("frame-ancestors 'self'"), "{headers}");
    assert!(headers.contains("x-content-type-options: nosniff"), "{headers}");
    server.stop();
}

#[test]
fn read_until_deadline_returns_eof_on_a_socket_shut_down_both_ways() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (peer, _) = listener.accept().unwrap();
    // On macOS this makes set_read_timeout fail with EINVAL, as a peer close racing it did.
    // Shut down while the peer is alive: after its close, shutdown answers ENOTCONN and
    // set_read_timeout succeeds, so the EINVAL branch would go untested.
    stream.shutdown(std::net::Shutdown::Both).unwrap();
    drop(peer);
    #[cfg(target_os = "macos")]
    assert_eq!(stream.set_read_timeout(Some(RESPONSE_DEADLINE)).unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    let mut buf = [0u8; 16];
    assert_eq!(read_until_deadline(&mut stream, &mut buf, Instant::now() + RESPONSE_DEADLINE), 0);
}

#[test]
fn chunked_bodies_get_411_and_overload_gets_503() {
    // DEV-276: chunked bodies were read as empty, and connections over
    // the limit were reset without a response.
    let mut server = start_server();
    let port = server.port();
    let (status, _) = raw_request(
        port,
        "POST /api/tasks/add HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n5\r\n{\"a\":\r\n0\r\n\r\n",
    );
    assert_eq!(status, 411);

    // Hold the connection limit with idle sockets, then ask once more.
    let idle: Vec<TcpStream> = (0..64).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(200));
    let (status, headers) = raw_request(port, "GET /api/openapi.json HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    assert_eq!(status, 503, "{headers}");
    assert!(headers.contains("retry-after"), "{headers}");
    drop(idle);
    server.stop();
}

#[test]
fn shutdown_endpoint_is_not_exposed() {
    let mut server = start_server();
    let port = server.port();
    {
        let _guard = EnvVarGuard::clear("LOTAR_ALLOW_TEST_STOP");
        for path in ["/shutdown", "/__test/stop"] {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.set_read_timeout(Some(net_timeout())).unwrap();
            let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
            stream.write_all(req.as_bytes()).unwrap();
            stream.flush().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 512];
            loop {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let text = String::from_utf8_lossy(&buf);
            assert!(!text.contains("stopping"), "{path} must not stop the server without LOTAR_ALLOW_TEST_STOP=1");
        }
    }
    server.stop();
}

#[test]
fn sse_initial_retry_hint_is_sent() {
    let mut server = start_server();
    let port = server.port();
    let (mut stream, mut leftover) = open_sse(port, "");
    if leftover.is_empty() {
        // Read a bit more to capture any small write coalescing differences
        let mut tmp = [0u8; 256];
        let _ = stream.read(&mut tmp).unwrap_or(0);
        leftover.extend_from_slice(&tmp);
    }
    let text = String::from_utf8_lossy(&leftover);
    assert!(text.contains("retry: 1000"), "leftover did not contain retry hint: {text}");
    server.stop();
}

#[test]
fn static_files_reject_dot_segment_traversal() {
    let mut server = start_server();
    let port = server.port();
    for path in ["/../../Cargo.toml", "/assets/../../../../Cargo.toml", "/a/../../web/index.html"] {
        let (status, _headers, body) = http_get_bytes(port, path);
        let text = String::from_utf8_lossy(&body);
        assert_eq!(status, 404, "dot-segment path {path} must not resolve");
        assert!(!text.contains("[package]"), "{path} leaked repo file");
    }
    server.stop();
}

#[test]
fn sse_headers_do_not_allow_cross_origin() {
    let mut server = start_server();
    let port = server.port();
    let (_stream, leftover) = open_sse(port, "");
    let text = String::from_utf8_lossy(&leftover);
    assert!(!text.to_ascii_lowercase().contains("access-control-allow-origin"), "SSE response advertises wildcard CORS: {text}");
    server.stop();
}

#[test]
fn show_file_diff_rejects_option_style_commit() {
    use lotar::services::git_history::GitHistory;
    use std::path::Path;

    let evil_file = std::env::temp_dir().join(format!("lotar-git-pwn-{}", std::process::id()));
    let _ = std::fs::remove_file(&evil_file);
    let commit_arg = format!("--output={}", evil_file.display());

    let result = GitHistory::show_file_diff(Path::new("."), &commit_arg, Path::new(".tasks/DEV/1.yml"));
    match result {
        Ok(diff) => panic!("option-style commit must not succeed: {diff}"),
        Err(message) => assert!(message.contains("Invalid commit reference"), "expected explicit rejection, got: {message}"),
    }
    assert!(!evil_file.exists(), "git wrote attacker-controlled output file");
}

/// The owner removed these unused routes on 2026-12-20 (DEV-1216): they
/// answer like any unknown API route.
#[test]
fn removed_routes_answer_not_found() {
    let mut server = start_server();
    let port = server.port();
    for path in ["/api/activity/authors", "/api/activity/changed_tasks", "/api/tasks/commit_diff?id=DEV-1&commit=HEAD", "/api/tasks/stream"] {
        let (status, _headers, body) = http_get_bytes(port, path);
        assert_eq!(status, 404, "{path} must be gone, got {status}: {}", String::from_utf8_lossy(&body));
    }
    server.stop();
}

#[test]
fn git_history_rejects_unsafe_git_revs() {
    use lotar::services::git_history::GitHistory;
    assert!(GitHistory::ensure_safe_git_rev("abc123").is_ok());
    assert!(GitHistory::ensure_safe_git_rev("HEAD~1").is_ok());
    assert!(GitHistory::ensure_safe_git_rev("--output=/tmp/x").is_err());
    assert!(GitHistory::ensure_safe_git_rev("-c core.pager=cat").is_err());
    assert!(GitHistory::ensure_safe_git_rev("").is_err());
    assert!(GitHistory::ensure_safe_git_rev("main\nNUL").is_err());
}

#[test]
fn openapi_spec_served() {
    let mut server = start_server();
    let port = server.port();
    let (status, headers, body) = http_get_bytes(port, "/api/openapi.json");
    assert_eq!(status, 200);
    assert_eq!(headers.get("Content-Type").map(|s| s.as_str()), Some("application/json"));
    let resp_body = String::from_utf8_lossy(&body);
    // Check that a couple of known paths are present
    assert!(resp_body.contains("\"/api/tasks/add\""));
    assert!(resp_body.contains("\"/api/events\""));
    server.stop();
}

#[test]
fn api_list_accepts_plain_custom_field_filters_and_me() {
    // Ensure isolated tasks dir with guard
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    // Set declared custom field 'sprint' globally to allow plain usage
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    // Configure custom_fields
    let set_body = json!({"values": {"custom_fields": "sprint,release"}, "global": true});
    let resp = api.handle_request(&mk_req("POST", "/api/config/set", &[], set_body));
    assert_eq!(resp.status, 200, "config set");

    // Create tasks across two projects with assignees and custom fields
    std::fs::create_dir_all(tasks_dir.join("OTHER")).unwrap();
    let add = |project: &str, title: &str, assignee: Option<&str>, sprint: &str| {
        serde_json::json!({
            "title": title,
            "project": project,
            "assignee": assignee,
            "fields": {"sprint": sprint}
        })
    };

    let r1 = api.handle_request(&mk_req("POST", "/api/tasks/add", &[], add("TEST", "A", Some("alice"), "W35")));
    assert_eq!(r1.status, 201);
    let r2 = api.handle_request(&mk_req("POST", "/api/tasks/add", &[], add("TEST", "B", Some("bob"), "W36")));
    assert_eq!(r2.status, 201);
    let r3 = api.handle_request(&mk_req("POST", "/api/tasks/add", &[], add("OTHER", "C", Some("alice"), "w35")));
    assert_eq!(r3.status, 201);

    let created_a: Value = serde_json::from_slice(&r1.body).unwrap();
    let task_a_id = created_a["data"]["id"].as_str().unwrap().to_string();
    let status_resp = api.handle_request(&mk_req("POST", "/api/tasks/status", &[], json!({"id": task_a_id, "status": "InProgress"})));
    assert_eq!(status_resp.status, 200);

    let resp = api.handle_request(&mk_req("GET", "/api/tasks/list", &[("project", "TEST"), ("status", "InProgress")], json!({})));
    assert_eq!(resp.status, 200, "filtering by InProgress should succeed");
    let filtered: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(filtered["data"]["total"].as_u64().unwrap_or(0), 1);
    assert_eq!(filtered["data"]["tasks"].as_array().map(|a| a.len()).unwrap_or(0), 1);

    // List by custom field directly: ?sprint=W35 should match case-insensitively
    let resp = api.handle_request(&mk_req("GET", "/api/tasks/list", &[("project", "TEST"), ("sprint", "W35")], json!({})));
    assert_eq!(resp.status, 200);
    let list: Value = serde_json::from_slice(&resp.body).unwrap();
    let count = list["data"]["total"].as_u64().unwrap_or(0);
    assert_eq!(count, 1, "expected one TEST task with sprint W35");

    // CSV and fuzzy matching: W35 should match w-35 via normalization
    let resp = api.handle_request(&mk_req("GET", "/api/tasks/list", &[("project", "TEST"), ("sprint", "W35,w-99")], json!({})));
    assert_eq!(resp.status, 200);
    let list2: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(list2["data"]["total"].as_u64().unwrap_or(0), 1);

    // Assignee @me resolution: set default reporter/assignee identity to alice by creating config
    // We'll simulate identity resolution falling back to system username by setting assignee explicitly and querying @me
    let resp = api.handle_request(&mk_req("GET", "/api/tasks/list", &[("project", "TEST"), ("assignee", "@me")], json!({})));
    // We can't control identity in this unit test; ensure it doesn't 500 and returns a list
    assert_eq!(resp.status, 200);
    let _ = serde_json::from_slice::<Value>(&resp.body).unwrap();

    // Restored by guard
}

#[test]
fn api_list_supports_fuzzy_tag_filters() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut api = ApiServer::new();
    routes::initialize(&mut api);

    let add = |title: &str, tags: &[&str]| {
        json!({
            "title": title,
            "project": "TEST",
            "tags": tags,
        })
    };

    let add_one = |title: &str, tags: &[&str]| api.handle_request(&mk_req("POST", "/api/tasks/add", &[], add(title, tags)));

    let r1 = add_one("DevOps upgrade", &["DevOps", "backend"]);
    assert_eq!(r1.status, 201);
    let r2 = add_one("Frontend polish", &["frontend"]);
    assert_eq!(r2.status, 201);
    let r3 = add_one("Database tuning", &["db", "storage"]);
    assert_eq!(r3.status, 201);

    let ids_from = |resp: &serde_json::Value| -> Vec<String> {
        resp["data"]["tasks"].as_array().into_iter().flatten().filter_map(|v| v["id"].as_str().map(|s| s.to_string())).collect()
    };

    let resp_ops = api.handle_request(&mk_req("GET", "/api/tasks/list", &[("project", "TEST"), ("tags", "ops")], json!({})));
    assert_eq!(resp_ops.status, 200);
    let parsed_ops: Value = serde_json::from_slice(&resp_ops.body).unwrap();
    let ops_ids = ids_from(&parsed_ops);
    assert_eq!(parsed_ops["data"]["total"].as_u64().unwrap_or(0), 1);
    assert!(ops_ids.iter().any(|id| id.starts_with("TEST-")));

    let resp_case = api.handle_request(&mk_req("GET", "/api/tasks/list", &[("project", "TEST"), ("tags", "DEVOPS")], json!({})));
    assert_eq!(resp_case.status, 200);
    let parsed_case: Value = serde_json::from_slice(&resp_case.body).unwrap();
    let case_ids = ids_from(&parsed_case);
    assert_eq!(case_ids, ops_ids);

    let resp_partial = api.handle_request(&mk_req("GET", "/api/tasks/list", &[("project", "TEST"), ("tags", "front")], json!({})));
    assert_eq!(resp_partial.status, 200);
    let parsed_partial: Value = serde_json::from_slice(&resp_partial.body).unwrap();
    assert_eq!(parsed_partial["data"]["total"].as_u64().unwrap_or(0), 1);
    let partial_ids = ids_from(&parsed_partial);
    assert_ne!(partial_ids, ops_ids);
}

// Merged from sse_events_test.rs
#[test]
fn sse_events_with_kinds_and_project_filter() {
    // Guard tasks dir
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("OTHER")).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    // Enable explicit ready event for faster startup sync
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");

    let mut server = start_server();
    let port = server.port();

    let (mut sse, leftover) = open_sse(port, "debounce_ms=10&kinds=task_created&project=TEST&ready=1");

    // The last TEST event ends the read: OTHER's would have come before it.
    let create = |project: &str| {
        let (status, body) = http_post_json(port, &format!("/api/tasks/add?project={project}"), &json!({"title": "A", "priority": "High"}).to_string());
        assert_eq!(status, 201, "{project} task creation must succeed");
        let created: Value = serde_json::from_slice(&body).expect("created task JSON");
        created["data"]["id"].as_str().expect("created task ID").to_string()
    };
    let first = create("TEST");
    create("OTHER");
    let last = create("TEST");

    let id = |data: &str| serde_json::from_str::<Value>(data).expect("event JSON")["id"].as_str().unwrap_or_default().to_string();
    let events = read_sse_until(&mut sse, WATCH_EVENT_DEADLINE, leftover, |events| events.iter().any(|(_, data)| id(data) == last));
    let created: Vec<_> = events.iter().filter(|(kind, _)| kind == "task_created").map(|(_, data)| id(data)).collect();
    assert_eq!(created, [first, last], "only the TEST events should pass: {events:?}");

    // Restored by guard
    server.stop();
}

/// DEV-2156: `project=ab` gets the events of project `AB`; when both exist,
/// each spelling gets its own.
#[test]
fn sse_project_filter_takes_any_letter_case() {
    use lotar::api_events::{ApiEvent, emit};
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("AB")).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");
    let mut server = start_server();
    let port = server.port();

    // One event of each shape for `project`, then the one every stream gets.
    let emit_all = |project: &str| {
        let id = format!("{project}-1");
        for (kind, data) in [
            ("task_created", json!({"id": id})),
            ("agent_job_started", json!({"id": "job-1", "ticket_id": id})),
            ("config_updated", json!({"project": project})),
            ("sync_started", json!({"project": project})),
            ("project_changed", json!({"name": project})),
        ] {
            emit(&ApiEvent { kind: kind.into(), data });
        }
    };
    let finish = || emit(&ApiEvent { kind: "usage_changed".into(), data: json!({}) });
    let kinds = "task_created,agent_job_started,config_updated,sync_started,project_changed,usage_changed";
    let open = |project: &str| open_sse(port, &format!("debounce_ms=0&kinds={kinds}&project={project}&ready=1"));
    // The stream's events up to `usage_changed`, without the `ready` event.
    let read = |(mut stream, leftover): (TcpStream, Vec<u8>)| -> Vec<(String, String)> {
        let events = read_sse_until(&mut stream, WATCH_EVENT_DEADLINE, leftover, |events| events.iter().any(|(kind, _)| kind == "usage_changed"));
        assert!(events.iter().any(|(kind, _)| kind == "usage_changed"), "{events:?}");
        events.into_iter().filter(|(kind, _)| kind != "ready" && kind != "usage_changed").collect()
    };
    let count = |events: &[(String, String)], kind: &str| events.iter().filter(|(k, _)| k == kind).count();
    let single = ["task_created", "agent_job_started", "config_updated", "sync_started"];

    // The snapshot of a ready stream names the project as its folder does.
    let (mut stream, leftover) = open("ab");
    let events = read_sse_until(&mut stream, WATCH_EVENT_DEADLINE, leftover, |events| events.iter().any(|(kind, _)| kind == "project_changed"));
    assert!(events.contains(&("project_changed".into(), json!({"name": "AB"}).to_string())), "{events:?}");
    drop(stream);

    let streams = ["AB", "ab", "zz"].map(|project| (project, open(project)));
    emit_all("AB");
    finish();
    for (project, stream) in streams {
        let events = read(stream);
        let expected = usize::from(project != "zz");
        for kind in single {
            assert_eq!(count(&events, kind), expected, "{project} {kind}: {events:?}");
        }
        assert_eq!(count(&events, "project_changed") > 0, project != "zz", "{project}: {events:?}");
        assert!(events.iter().all(|(_, data)| data.contains("AB")), "{project}: {events:?}");
    }

    // A disk that keeps both folders: the one spelled as typed is meant.
    if !tasks_dir.join("ab").exists() {
        std::fs::create_dir(tasks_dir.join("ab")).unwrap();
        let streams = ["AB", "ab"].map(|project| (project, open(project)));
        emit_all("AB");
        emit_all("ab");
        finish();
        for (project, stream) in streams {
            let events = read(stream);
            for kind in single {
                assert_eq!(count(&events, kind), 1, "{project} {kind}: {events:?}");
            }
            assert!(events.iter().all(|(_, data)| data.contains(project)), "{project}: {events:?}");
        }
    }
    server.stop();
}

#[test]
fn sse_debounce_emits_all_events() {
    // Guard tasks dir
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    // Enable explicit ready event to avoid startup sleeps
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");

    let mut server = start_server();
    let port = server.port();

    let (mut sse, leftover) = open_sse(port, "debounce_ms=25&kinds=task_created&project=TEST&ready=1");

    for i in 0..3 {
        let body = format!("{{\"title\":\"T{i}\",\"priority\":\"High\"}}");
        let _ = http_post_json(port, "/api/tasks/add?project=TEST", &body);
    }

    let events = read_sse_events(&mut sse, 4, Duration::from_millis(1200), leftover);
    let created: Vec<_> = events.into_iter().filter(|(k, _)| k == "task_created").collect();
    assert_eq!(created.len(), 3, "expected 3 created events, got {created:?}");

    // Restored by guard
    server.stop();
}

/// DEV-765: a job another process runs only appends to its log; the server
/// sends each complete new line as the job's live event, in order, filtered
/// by project like an in-process job's.
#[test]
fn sse_streams_job_log_lines_another_process_appends() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    let logs = tasks_dir.join("@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");

    let mut server = start_server();
    let port = server.port();
    let kinds = "agent_job_started,agent_job_message,agent_job_progress,agent_job_question,agent_job_orphaned,agent_job_stalled,agent_job_failed";
    let (mut sse, leftover) = open_sse(port, &format!("debounce_ms=10&kinds={kinds}&project=FOL&ready=1"));
    // Waits for `ready` (it returns on it): under load it comes after 500ms
    // and would land among the job's events.
    let _ = read_sse_events(&mut sse, 1, Duration::from_secs(5), leftover);

    let append = |name: &str, text: &str| {
        std::fs::OpenOptions::new().create(true).append(true).open(logs.join(name)).unwrap().write_all(text.as_bytes()).unwrap();
    };
    let header = |job: &str, ticket: &str| {
        format!(r#"{{"type":"header","job_id":"{job}","ticket_id":"{ticket}","runner":"claude","created_at":"2026-11-21T10:00:00Z"}}"#)
    };
    let event = |kind: &str, sequence: u64, message: &str| {
        format!(r#"{{"type":"event","kind":"{kind}","at":"2026-11-21T10:00:00Z","message":"{message}","sequence":{sequence}}}"#)
    };
    append("job-other.jsonl", &format!("{}\n{}\n", header("job-other", "OTHER-1"), event("agent_job_started", 1, "")));
    append("job-fol.jsonl", &format!("{}\n{}\n", header("job-fol", "FOL-1"), event("agent_job_started", 1, "")));
    let message = event("agent_job_message", 2, "hello");
    let (first, rest) = message.split_at(30);
    append("job-fol.jsonl", first);
    thread::sleep(Duration::from_millis(400));
    append("job-fol.jsonl", &format!("{rest}\n{}\n{}\n", event("agent_job_progress", 3, "Bash: ls"), event("agent_job_question", 4, "Allow?")));
    append("job-fol.jsonl", &format!("{}\n{}\n", event("agent_job_orphaned", 5, "Owner exited"), event("agent_job_stalled", 6, "Timed out")));
    append(
        "job-fol.jsonl",
        &format!("{}\n{}\n", r#"{"type":"status","status":"failed","at":"2026-11-21T10:01:00Z","exit_code":1}"#, event("agent_job_failed", 7, "")),
    );

    let events = read_sse_events(&mut sse, 7, Duration::from_secs(5), Vec::new());
    let seen: Vec<(String, Value)> = events.into_iter().map(|(kind, data)| (kind, serde_json::from_str(&data).expect("event JSON"))).collect();
    let kinds_seen: Vec<&str> = seen.iter().map(|(kind, _)| kind.as_str()).collect();
    assert_eq!(
        kinds_seen,
        ["agent_job_started", "agent_job_message", "agent_job_progress", "agent_job_question", "agent_job_orphaned", "agent_job_stalled", "agent_job_failed"],
        "FOL's lines in order, OTHER's filtered out: {seen:?}"
    );
    assert!(seen.iter().all(|(_, data)| data["id"] == "job-fol" && data["ticket_id"] == "FOL-1"));
    assert_eq!(seen.iter().map(|(_, data)| data["sequence"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(seen[1].1["message"], "hello", "the partial line went out once complete");
    assert_eq!(seen[3].1["status"], "running");
    assert_eq!(seen[4].1["at"], "2026-11-21T10:00:00Z");
    assert_eq!(seen[5].1["at"], "2026-11-21T10:00:00Z");
    assert_eq!(seen[6].1["status"], "failed");
    assert_eq!(seen[6].1["finished_at"], "2026-11-21T10:01:00Z");

    server.stop();
}

/// DEV-1546: the system can lose a file event (a busy `fseventsd` does). A line whose append nobody reports still
/// goes out: here the log is a link, so the watched folder never hears of what its target gains.
#[cfg(unix)]
#[test]
fn sse_streams_job_log_lines_no_file_event_reports() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    let logs = tasks_dir.join("@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let target = elsewhere.path().join("target.jsonl");
    std::fs::write(
        &target,
        concat!(
            r#"{"type":"header","job_id":"job-unreported","ticket_id":"FOL-1","runner":"claude","created_at":"2026-11-21T10:00:00Z"}"#,
            "\n",
            r#"{"type":"event","kind":"agent_job_started","at":"2026-11-21T10:00:00Z","sequence":1}"#,
            "\n"
        ),
    )
    .unwrap();
    std::os::unix::fs::symlink(&target, logs.join("job-unreported.jsonl")).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");
    // The timer check of all files the tests turn on would hide the loss.
    let _guard_poll = EnvVarGuard::set("LOTAR_ENABLE_POLL_WATCH", "0");

    let mut server = start_server();
    let (mut sse, leftover) = open_sse(server.port(), "debounce_ms=10&kinds=agent_job_started,agent_job_message&project=FOL&ready=1");
    let _ = read_sse_events(&mut sse, 1, Duration::from_secs(5), leftover);

    let mut log = std::fs::OpenOptions::new().append(true).open(&target).unwrap();
    // Two lines: a late report of the link's own creation can still deliver the first.
    let mut seen = Vec::new();
    for sequence in [2, 3] {
        writeln!(log, r#"{{"type":"event","kind":"agent_job_message","at":"2026-11-21T10:00:01Z","message":"unreported","sequence":{sequence}}}"#).unwrap();
        for (kind, data) in read_sse_events(&mut sse, 1, Duration::from_secs(15), Vec::new()) {
            let data: Value = serde_json::from_str(&data).expect("event JSON");
            seen.push((kind, data["sequence"].as_u64().unwrap()));
        }
    }
    server.stop();
    assert_eq!(seen, [("agent_job_message".to_string(), 2), ("agent_job_message".to_string(), 3)]);
}

#[test]
fn sse_includes_triggered_by_identity() {
    // Guard flags and tasks dir
    // Speed up IO handling in server during tests and enable ready event
    let _guard_fast = EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1");
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");

    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    // Provide default.reporter in config so identity is deterministic (canonical key)
    std::fs::write(tasks_dir.join("config.yml"), b"default.reporter: alice\n").unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut server = start_server();
    let port = server.port();

    let (mut sse, mut leftover) = open_sse(port, "debounce_ms=10&kinds=task_created&project=TEST&ready=1");
    // Drain until the ready event
    let events = read_sse_events(&mut sse, 1, Duration::from_millis(400), leftover);
    if events.is_empty() {
        // read any leftover and continue
        leftover = Vec::new();
    } else {
        leftover = Vec::new();
    }

    // Send two creates to reduce chance of missing the first due to a race
    let (st1, _b1) = http_post_json(port, "/api/tasks/add?project=TEST", r#"{"title":"SSE actor"}"#);
    assert_eq!(st1, 201, "first add should succeed");
    let (st2, _b2) = http_post_json(port, "/api/tasks/add?project=TEST", r#"{"title":"SSE actor 2"}"#);
    assert_eq!(st2, 201, "second add should succeed");

    // We only need the first created event to validate triggered_by; collect up to 2 with a tighter timeout
    let events = read_sse_events(&mut sse, 2, Duration::from_millis(1000), leftover);
    assert!(!events.is_empty(), "expected at least one created event");
    // Find the first event for TEST-* and validate triggered_by
    let mut found = false;
    for (_kind, data) in events {
        let json: serde_json::Value = match serde_json::from_str(&data) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if json.get("id").and_then(|v| v.as_str()).is_some_and(|id| id.starts_with("TEST-")) {
            assert_eq!(json.get("triggered_by").and_then(|v| v.as_str()), Some("alice"));
            found = true;
            break;
        }
    }
    assert!(found, "did not find a TEST-* task_created event");

    // Restored by guards
    server.stop();
}

#[test]
fn api_get_missing_and_unknown_id_errors() {
    // Guard tasks dir
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut api = ApiServer::new();
    routes::initialize(&mut api);

    // Missing id
    let resp = api.handle_request(&mk_req("GET", "/api/tasks/get", &[], json!({})));
    assert_eq!(resp.status, 400);
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["error"]["code"].as_str(), Some("INVALID_ARGUMENT"));

    // Unknown id
    let resp = api.handle_request(&mk_req("GET", "/api/tasks/get", &[("id", "TEST-999")], json!({})));
    assert_eq!(resp.status, 404);
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    let msg = body["error"]["message"].as_str().unwrap_or("").to_lowercase();
    assert!(msg.contains("not found") || msg.contains("invalid"));

    // Restored by guard
}

#[test]
fn api_add_invalid_priority_and_type_rejected() {
    // Guard tasks dir
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut api = ApiServer::new();
    routes::initialize(&mut api);

    // Invalid priority
    let add_body = json!({ "title": "X", "priority": "NOT_A_PRIORITY" });
    let resp = api.handle_request(&mk_req("POST", "/api/tasks/add", &[("project", "TEST")], add_body));
    assert_eq!(resp.status, 400);
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    let msg = body["error"]["message"].as_str().unwrap_or("").to_lowercase();
    assert!(msg.contains("priority"));

    // Invalid type
    let add_body = json!({ "title": "X", "type": "NOT_A_TYPE" });
    let resp = api.handle_request(&mk_req("POST", "/api/tasks/add", &[("project", "TEST")], add_body));
    assert_eq!(resp.status, 400);
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    let msg = body["error"]["message"].as_str().unwrap_or("").to_lowercase();
    assert!(msg.contains("type"));

    // Restored by guard
}

#[test]
fn sse_debounce_zero_and_invalid_kind_handling() {
    // Guard tasks dir
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let mut server = start_server();
    let port = server.port();

    // invalid kind should filter out events; debounce 0 should flush immediately
    let (mut sse, leftover) = open_sse(port, "debounce_ms=0&kinds=invalid_kind");
    let (mut control, control_leftover) = open_sse(port, "debounce_ms=0&kinds=task_created");
    // Create a task -> would generate task_created, but our kind filter excludes it
    let (status, body) = http_post_json(port, "/api/tasks/add?project=TEST", &json!({"title": "Z"}).to_string());
    assert_eq!(status, 201, "task creation must succeed before testing filters");
    let created_task: Value = serde_json::from_slice(&body).expect("created task JSON");
    let expected_id = created_task["data"]["id"].as_str().expect("created task ID");
    let control_events = read_sse_events(&mut control, 1, Duration::from_millis(1000), control_leftover);
    assert_eq!(control_events.len(), 1, "positive control must receive the event");
    assert_eq!(control_events[0].0, "task_created");
    let event: Value = serde_json::from_str(&control_events[0].1).expect("control event JSON");
    assert_eq!(event["id"], expected_id);
    let events = read_sse_events(&mut sse, 1, Duration::from_millis(200), leftover);
    assert!(events.is_empty(), "invalid kind should filter all events");

    // Restored by guard
    server.stop();
}

#[test]
fn sse_project_changed_emitted_on_fs_change() {
    // Serialize CWD changes to avoid races with other tests
    let _guard = lock_var("LOTAR_CWD");
    // Enable fast paths and ready event
    let _guard_fast = EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1");
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");

    // Create an isolated workspace with .tasks/DEMO
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let tasks_dir = root.join(".tasks").join("DEMO");
    std::fs::create_dir_all(&tasks_dir).unwrap();

    // Temporarily change process CWD so the watcher sees our .tasks directory
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();

    let mut server = start_server();
    let port = server.port();

    // A project filter with ready=1 would emit a synthetic project_changed
    // snapshot, so the stream is unfiltered and the payload names DEMO.
    // DEV-989: wait for the ready event, so it can't arrive after the file
    // change and pass for the first project_changed event.
    let (mut sse, leftover) = open_sse(port, "debounce_ms=0&kinds=project_changed&ready=1");
    let ready = read_sse_until(&mut sse, WATCH_EVENT_DEADLINE, leftover, |events| events.iter().any(|(kind, _)| kind == "ready"));
    assert!(ready.iter().any(|(kind, _)| kind == "ready"), "no ready event: {ready:?}");

    // Give the watcher a moment to start listening, then create a YAML file
    std::thread::sleep(Duration::from_millis(60));
    let file_path = tasks_dir.join("1.yml");
    std::fs::write(&file_path, b"title: From watcher\n").unwrap();
    // Nudge: perform a quick modify to reduce chance of missing the initial create
    std::thread::sleep(Duration::from_millis(10));
    std::fs::write(&file_path, b"title: From watcher updated\n").unwrap();

    // Read one project_changed event
    let events = read_sse_until(&mut sse, WATCH_EVENT_DEADLINE, Vec::new(), |events| !events.is_empty());
    assert!(!events.is_empty(), "expected a project_changed event from watcher, got: {events:?}");
    let (kind, data) = &events[0];
    assert_eq!(kind, "project_changed", "unexpected event kind: {kind}");
    // Data should be JSON with { name: "DEMO" }
    let v: serde_json::Value = serde_json::from_str(data).unwrap_or_else(|_| serde_json::json!({}));
    assert_eq!(v.get("name").and_then(|s| s.as_str()), Some("DEMO"));

    // Cleanup and restore CWD
    server.stop();
    std::env::set_current_dir(prev_cwd).unwrap();
    // Restored by guards
}

#[test]
fn sse_delivers_during_a_steady_stream_of_events() {
    // DEV-273: the debounce deadline moved with every event, so a steady
    // stream delivered nothing until it stopped. The deadline rule itself is
    // checked in web_server's unit tests (DEV-741); under load a socket can't
    // show that no gap passed the 20 ms test debounce (LOTAR_TEST_FAST_IO).
    // This checks that the stream reaches the client while it runs.
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");
    let mut server = start_server();
    let port = server.port();
    let (mut sse, leftover) = open_sse(port, "debounce_ms=150&kinds=task_updated&ready=1");
    let ready = read_sse_until(&mut sse, WATCH_EVENT_DEADLINE, leftover, |events| events.iter().any(|(kind, _)| kind == "ready"));
    assert!(ready.iter().any(|(kind, _)| kind == "ready"), "no ready event: {ready:?}");

    // The emitter runs until the client got an event, and longer than the
    // client waits, so a delivery always comes while events keep coming.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let emitter = std::thread::spawn({
        let stop = stop.clone();
        move || {
            let until = Instant::now() + 2 * WATCH_EVENT_DEADLINE;
            let mut n = 0;
            while !stop.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < until {
                lotar::api_events::emit(&lotar::api_events::ApiEvent { kind: "task_updated".into(), data: json!({"id": format!("STR-{n}")}) });
                n += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });
    let first = read_sse_until(&mut sse, WATCH_EVENT_DEADLINE, Vec::new(), |events| events.iter().any(|(kind, _)| kind == "task_updated"));
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    emitter.join().unwrap();
    server.stop();
    assert!(first.iter().any(|(kind, _)| kind == "task_updated"), "nothing delivered while events kept coming: {first:?}");
}

#[test]
fn watcher_reports_config_edits_and_ignores_internal_files() {
    // DEV-273: root files and journals were reported as projects, and
    // config edits from outside never produced config_updated.
    let _guard = lock_var("LOTAR_CWD");
    let _guard_fast = EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1");
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let tasks = root.join(".tasks");
    std::fs::create_dir_all(tasks.join("DEMO")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());

    let mut server = start_server();
    let port = server.port();
    let (mut sse, leftover) = open_sse(port, "debounce_ms=0&ready=1");
    // The ready event waits until the watcher is armed.
    let ready = read_sse_until(&mut sse, WATCH_EVENT_DEADLINE, leftover, |events| events.iter().any(|(kind, _)| kind == "ready"));
    assert!(ready.iter().any(|(kind, _)| kind == "ready"), "no ready event: {ready:?}");

    std::fs::write(tasks.join(".txn-pending.json"), "{}").unwrap();
    std::fs::write(tasks.join("notes.txt"), "x").unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: DEMO\n  priority: High\n").unwrap();
    std::fs::write(
        tasks.join("DEMO").join("1.yml"),
        "title: Watched\nstatus: Todo\npriority: Low\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
    )
    .unwrap();

    let mut events = read_sse_until(&mut sse, WATCH_EVENT_DEADLINE, Vec::new(), |events| {
        events.iter().any(|(kind, _)| kind == "config_updated") && events.iter().any(|(kind, data)| kind == "task_updated" && data.contains("DEMO-1"))
    });
    // A repeated announcement would follow within a batch or two.
    events.extend(read_sse_events(&mut sse, 50, Duration::from_millis(1000), Vec::new()));
    server.stop();
    std::env::set_current_dir(prev_cwd).unwrap();

    let named: Vec<String> = events.iter().filter(|(kind, _)| kind == "project_changed").map(|(_, data)| data.clone()).collect();
    assert!(named.iter().all(|data| data.contains("\"DEMO\"")), "only real projects: {named:?}");
    assert!(events.iter().any(|(kind, _)| kind == "config_updated"), "external config edit must emit config_updated: {events:?}");
    let task_events = events.iter().filter(|(kind, data)| kind == "task_updated" && data.contains("DEMO-1")).count();
    assert_eq!(task_events, 1, "one event per changed task: {events:?}");
}

#[test]
fn sprint_changes_announce_the_sprint_and_its_tasks() {
    // DEV-273: sprint create/update and membership changes emitted nothing
    // for other clients (only task_order_changed).
    let _guard = lock_var("LOTAR_CWD");
    let _guard_fast = EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1");
    let _guard_ready = EnvVarGuard::set("LOTAR_SSE_READY", "1");
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let tasks = root.join(".tasks");
    std::fs::create_dir_all(tasks.join("DEMO")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    std::fs::write(
        tasks.join("DEMO").join("1.yml"),
        "title: Sprint member\nstatus: Todo\npriority: Low\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
    )
    .unwrap();
    let prev_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());

    let mut server = start_server();
    let port = server.port();
    let (mut sse, leftover) = open_sse(port, "debounce_ms=0&kinds=sprint_changed,task_updated&ready=1");
    let ready = read_sse_until(&mut sse, WATCH_EVENT_DEADLINE, leftover, |events| events.iter().any(|(kind, _)| kind == "ready"));
    assert!(ready.iter().any(|(kind, _)| kind == "ready"), "no ready event: {ready:?}");

    let (status, body) = http_post_json(port, "/api/sprints/create", r#"{"label":"S1"}"#);
    assert!(status < 300, "{}", String::from_utf8_lossy(&body));
    let (status, body) = http_post_json(port, "/api/sprints/add", r#"{"sprint":1,"tasks":["DEMO-1"]}"#);
    assert!(status < 300, "{}", String::from_utf8_lossy(&body));

    let events = read_sse_until(&mut sse, WATCH_EVENT_DEADLINE, Vec::new(), |events| {
        events.iter().any(|(kind, data)| kind == "sprint_changed" && data.contains("\"id\":1"))
            && events.iter().any(|(kind, data)| kind == "task_updated" && data.contains("DEMO-1"))
    });
    server.stop();
    std::env::set_current_dir(prev_cwd).unwrap();
    assert!(events.iter().any(|(kind, data)| kind == "sprint_changed" && data.contains("\"id\":1")), "{events:?}");
    assert!(events.iter().any(|(kind, data)| kind == "task_updated" && data.contains("DEMO-1")), "membership change must announce the task: {events:?}");
}

// --- DEV-76: fixture lifecycle and readiness acceptance ---

#[test]
fn server_fixture_fails_deterministically_on_occupied_port() {
    // Hold a listener so the port is definitively occupied.
    let holder = TcpListener::bind("127.0.0.1:0").unwrap();
    let held_port = holder.local_addr().unwrap().port();

    let err = start_server_on(held_port).expect_err("binding a held port must fail");
    assert!(err.contains(&held_port.to_string()), "error should name the occupied port: {err}");

    // The failed start must not poison the process: a healthy server still
    // starts (bind happens before any thread is spawned, so the failure path
    // never created one) and tears down cleanly.
    let mut server = start_server();
    server.stop();
}

#[test]
fn server_fixture_stop_joins_thread_and_releases_port() {
    let mut server = start_server();
    let port = server.port();
    // stop() joins the accept-loop thread; after it returns the listener is
    // dropped and the port must no longer accept connections.
    server.stop();

    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_ok() {
        if start.elapsed() > Duration::from_millis(750) {
            panic!("port {port} still accepts connections after stop");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn server_fixture_readiness_fails_promptly_when_nothing_listens() {
    // Reserve then release an ephemeral port so nothing listens on it.
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let start = Instant::now();
    let err = wait_for_server_ready(port, Duration::from_millis(300)).expect_err("readiness wait must fail when nothing listens");
    let elapsed = start.elapsed();
    assert!(err.contains(&port.to_string()), "error should name the port: {err}");
    // Bounded wait: fails within the bound (plus scheduling slack), not by
    // hanging until the test timeout.
    assert!(elapsed < Duration::from_secs(3), "readiness failure took too long: {elapsed:?}");
}
