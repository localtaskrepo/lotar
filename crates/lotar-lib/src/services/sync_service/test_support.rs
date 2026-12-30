//! Routed mock HTTP API for sync tests. Each request is answered by a route
//! closure and recorded so tests can assert on what the client sent.
use crate::utils::time::Rfc3339;
use jiff::Timestamp;

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub(super) struct RecordedRequest {
    pub(super) method: String,
    /// Path including the query string.
    pub(super) path: String,
    pub(super) body: String,
    pub(super) signed_in: bool,
}

/// A route's answer; a 3xx sends its payload's `location` as the header. `None`
/// closes the connection without replying, like a remote that committed a change
/// but lost the response.
type Reply = Option<(u16, JsonValue)>;
type Route = dyn Fn(&RecordedRequest) -> Reply + Send + Sync;

pub(super) struct MockApi {
    address: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    stopped: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MockApi {
    pub(super) fn start(route: impl Fn(&RecordedRequest) -> (u16, JsonValue) + Send + Sync + 'static) -> Self {
        Self::start_with_drops(move |request| Some(route(request)))
    }

    /// Like [`Self::start`], but the route may drop a request unanswered.
    pub(super) fn start_with_drops(route: impl Fn(&RecordedRequest) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let route: Arc<Route> = Arc::new(route);
        let (log, stop) = (requests.clone(), stopped.clone());
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let request = read_request(&stream);
                log.lock().unwrap().push(request.clone());
                let Some((status, payload)) = route(&request) else {
                    continue;
                };
                let body = payload.to_string();
                let location = payload.get("location").and_then(|v| v.as_str()).filter(|_| (300..400).contains(&status));
                let location = location.map(|address| format!("Location: {address}\r\n")).unwrap_or_default();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\n{location}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self { address, requests, stopped, thread: Some(thread) }
    }

    pub(super) fn client(&self, provider: SyncProvider) -> SyncClient {
        SyncClient::new(AuthContext {
            provider,
            api_base: format!("http://{}", self.address),
            api_base_setting: if provider == SyncProvider::Jira { "base_url" } else { "api_url" },
            auth_header: Some("Bearer test".into()),
            user_agent: "sync-test".into(),
        })
    }

    pub(super) fn address(&self) -> std::net::SocketAddr {
        self.address
    }

    pub(super) fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }

    /// Requests as `"METHOD /path?query"` lines, in arrival order.
    pub(super) fn request_lines(&self) -> Vec<String> {
        self.requests().iter().map(|request| format!("{} {}", request.method, request.path)).collect()
    }

    /// Requests that change remote state (anything but GET).
    pub(super) fn write_count(&self) -> u64 {
        self.count(|request| request.method != "GET")
    }

    pub(super) fn count(&self, predicate: impl Fn(&RecordedRequest) -> bool) -> u64 {
        self.requests().iter().filter(|r| predicate(r)).count() as u64
    }
}

impl Drop for MockApi {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_request(stream: &TcpStream) -> RecordedRequest {
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let mut length = 0;
    let mut signed_in = false;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        if header == "\r\n" || header.is_empty() {
            break;
        }
        signed_in |= header.trim_end().eq_ignore_ascii_case("authorization: bearer test");
        if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse::<usize>().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let mut parts = first.split_whitespace();
    RecordedRequest {
        method: parts.next().unwrap_or_default().to_string(),
        path: parts.next().unwrap_or_default().to_string(),
        body: String::from_utf8_lossy(&body).into_owned(),
        signed_in,
    }
}

/// Temporary workspace with a TEST project and the given remote config.
pub(super) fn workspace(provider: SyncProvider) -> (tempfile::TempDir, TasksDirectoryResolver, SyncRemoteConfig) {
    let temp = tempfile::tempdir().unwrap();
    let resolver = TasksDirectoryResolver { path: temp.path().to_path_buf(), source: crate::workspace::TasksDirectorySource::CommandLineFlag };
    fs::write(crate::utils::paths::global_config_path(temp.path()), "default.project: TEST\nauto.set.reporter: false\nauto.assign: false\n").unwrap();
    let remote = SyncRemoteConfig {
        provider,
        project: (provider == SyncProvider::Jira).then(|| "ENG".into()),
        repo: (provider == SyncProvider::Github).then(|| "org/repo".into()),
        filter: None,
        push_tags: Vec::new(),
        auth_profile: None,
        mapping: std::collections::BTreeMap::new(),
    };
    (temp, resolver, remote)
}

pub(super) fn recorder(direction: SyncDirection, dry_run: bool) -> SyncReportRecorder {
    SyncReportRecorder::new(SyncRunContext {
        run_id: "test".into(),
        started_at: Timestamp::now().to_rfc3339(),
        direction,
        provider: "test".into(),
        remote: "test".into(),
        project: Some("TEST".into()),
        dry_run,
    })
}
