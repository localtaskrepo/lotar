use crate::api_server::{self, HttpRequest};
use crate::output::{LogLevel, OutputFormat, OutputRenderer};
use crate::workspace::TasksDirectoryResolver;
use notify::event::EventKind;
use notify::{Config as NotifyConfig, PollWatcher, RecursiveMode, Watcher, recommended_watcher};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::Duration;

mod http;
mod security;
mod sse;
mod static_files;
mod watch;

use http::*;
use security::*;
use sse::*;
use static_files::*;
use watch::*;

/// Looks up an embedded web UI file by its path inside `target/web-embed`.
pub type EmbeddedAssets = fn(&str) -> Option<&'static [u8]>;

/// Set by the `lotar` binary at start (src/main.rs). The library doesn't
/// depend on the embedded assets, so a web build doesn't recompile it or its
/// tests (DEV-497); without the hook, only `target/web` on disk is served.
static EMBEDDED_ASSETS: OnceLock<EmbeddedAssets> = OnceLock::new();

pub fn set_embedded_assets(lookup: EmbeddedAssets) {
    let _ = EMBEDDED_ASSETS.set(lookup);
}

fn embedded_asset(path: &str) -> Option<&'static [u8]> {
    EMBEDDED_ASSETS.get().and_then(|lookup| lookup(path))
}

static STOP_FLAGS: LazyLock<Mutex<HashMap<u16, bool>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;

const SOCKET_TIMEOUT: Duration = Duration::from_secs(30);

/// Upper bound on simultaneously serviced connections.
///
/// Each accepted connection is handled on its own thread so a slow or idle
/// client (for example a browser's speculative preconnect sockets, which
/// connect and then send nothing) cannot starve other requests. The bound
/// keeps that thread-per-connection model finite: beyond it, additional
/// connections are closed immediately rather than queued or served.
const MAX_CONCURRENT_CONNECTIONS: usize = 64;

/// The peer registry is pruned to live sockets once it grows past this many
/// entries, bounding memory independently of the connection bound.
const MAX_TRACKED_PEERS: usize = 4 * MAX_CONCURRENT_CONNECTIONS;

/// How often the accept loop wakes to re-check the test-stop flag while no
/// connection is pending. Only delays accepts of connections that arrive
/// while the loop is sleeping, never an already-accepted request.
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Sent with every response: the UI may only be framed by itself (the
/// attachment viewer embeds PDFs), and browsers must not sniff content types.
const SECURITY_HEADERS: &str = "X-Frame-Options: SAMEORIGIN\r\nContent-Security-Policy: frame-ancestors 'self'\r\nX-Content-Type-Options: nosniff\r\n";

/// Configuration for the web server's static file serving behavior.
#[derive(Debug, Clone, Default)]
pub struct WebServerConfig {
    /// Optional path to a directory containing custom web UI assets.
    /// When set and the directory exists, files are served from here first,
    /// falling back to embedded assets if not found.
    pub web_ui_path: Option<PathBuf>,

    /// When true, only serve embedded assets (ignore web_ui_path).
    /// Useful for CI testing to ensure the bundled UI works correctly.
    pub embedded_only: bool,

    /// Extra host names accepted in the `Host` header, besides loopback
    /// names and IP literals (DEV-254). `*` accepts any host.
    pub allowed_hosts: Vec<String>,
    pub(crate) hub: Option<Arc<crate::routes::hub::Hub>>,
}

impl WebServerConfig {
    /// Resolve the effective web UI path, if any.
    /// Returns None if embedded_only is set or the path doesn't exist.
    pub fn effective_web_ui_path(&self) -> Option<&Path> {
        if self.embedded_only {
            return None;
        }
        self.web_ui_path.as_ref().filter(|p| p.is_dir()).map(|p| p.as_path())
    }
}

pub fn serve_with_host(api_server: &api_server::ApiServer, host: &str, port: u16) {
    serve_with_config(api_server, host, port, &WebServerConfig::default())
}

pub fn serve_with_config(api_server: &api_server::ApiServer, host: &str, port: u16, config: &WebServerConfig) {
    let listeners = match bind_host(host, port) {
        Ok(listeners) => listeners,
        Err(e) => {
            OutputRenderer::new(OutputFormat::Text, LogLevel::Error).log_error(format_args!("Failed to bind to {}:{}: {}", host, port, e));
            return;
        }
    };
    let refs: Vec<&TcpListener> = listeners.iter().collect();
    serve_listeners(api_server, &refs, config);
}

/// Bind `host:port`. `localhost` binds both loopback addresses (127.0.0.1
/// and ::1) on the same port, so IPv4 and IPv6 clients reach this server and
/// a port taken on either one is reported as busy (DEV-272: binding the
/// first resolved address left 127.0.0.1 to whatever else held it). A
/// missing IPv6 stack only skips ::1. Port 0 picks one free port for both.
pub fn bind_host(host: &str, port: u16) -> std::io::Result<Vec<TcpListener>> {
    if !host.trim().eq_ignore_ascii_case("localhost") {
        return Ok(vec![TcpListener::bind((host, port))?]);
    }
    // With port 0 the free IPv4 port may be taken on ::1; pick again.
    let attempts = if port == 0 { 8 } else { 1 };
    let mut last_err = None;
    for _ in 0..attempts {
        let v4 = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))?;
        let actual = v4.local_addr()?.port();
        match TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, actual)) {
            Ok(v6) => return Ok(vec![v4, v6]),
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => last_err = Some(err),
            // No IPv6 loopback on this machine: IPv4 alone is complete.
            Err(_) => return Ok(vec![v4]),
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::from(std::io::ErrorKind::AddrInUse)))
}

/// Serve on an already-bound listener.
///
/// The port used for the test stop registry is taken from the listener's
/// actual local address, so a listener bound to port 0 (OS-assigned) is
/// keyed and torn down correctly. Callers should advertise the actual port
/// from `listener.local_addr()` only after the bind has succeeded.
pub fn serve_listener(api_server: &api_server::ApiServer, listener: &TcpListener, config: &WebServerConfig) {
    serve_listeners(api_server, &[listener], config);
}

/// Serve on several already-bound listeners that share one port (the IPv4
/// and IPv6 loopback sockets of `localhost`), one accept loop each.
pub fn serve_listeners(api_server: &api_server::ApiServer, listeners: &[&TcpListener], config: &WebServerConfig) {
    let Some(first) = listeners.first() else {
        return;
    };
    let port = first.local_addr().map(|addr| addr.port()).unwrap_or_default();

    // Register this server instance in a global stop registry (used only by tests)
    if let Ok(mut map) = STOP_FLAGS.lock() {
        map.insert(port, false);
    }

    // Best-effort: start a filesystem watcher thread to emit SSE events on changes under .tasks
    start_tasks_watchers(config.hub.as_ref());

    // Every accepted connection is serviced on its own thread. A browser
    // routinely opens speculative sockets that stay silent until their read
    // timeout; servicing connections serially on the accept thread let a
    // single idle preconnect starve every later request for up to
    // SOCKET_TIMEOUT, which is what stalled `page.reload` and SSE setup in
    // CI. Scoped threads borrow `api_server`/`config` (both Sync) without
    // changing the public serve API.
    let active = Arc::new(AtomicUsize::new(0));
    let peers: Arc<Mutex<Vec<Weak<TcpStream>>>> = Arc::new(Mutex::new(Vec::new()));

    std::thread::scope(|scope| {
        for listener in listeners {
            let active = Arc::clone(&active);
            let peers = Arc::clone(&peers);
            scope.spawn(move || {
                accept_loop(api_server, listener, config, port, &active, &peers, scope);
            });
        }
    });
    // Final sweep: a peer accepted in the last iteration before the stop
    // flag was observed missed the stop handler's own sweep.
    shutdown_peer_connections(&peers, None);

    let _ = STOP_FLAGS.lock().map(|mut m| m.remove(&port));
}

pub fn serve(api_server: &api_server::ApiServer, port: u16) {
    serve_with_host(api_server, "127.0.0.1", port)
}

#[cfg(test)]
mod tests {
    use super::{content_type_for, host_is_allowed, is_safe_rel_path, parse_path_and_query, queue_changed, reason_phrase, url_decode};

    /// Hands out scripted reads: bytes or an error kind per call, then EOF.
    struct ScriptedReader(std::collections::VecDeque<Result<&'static [u8], std::io::ErrorKind>>);

    impl std::io::Read for ScriptedReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.pop_front() {
                Some(Ok(bytes)) => {
                    buf[..bytes.len()].copy_from_slice(bytes);
                    Ok(bytes.len())
                }
                Some(Err(kind)) => Err(kind.into()),
                None => Ok(0),
            }
        }
    }

    fn json_response(body: Vec<u8>) -> crate::api_server::HttpResponse {
        crate::api_server::HttpResponse { status: 200, headers: vec![("Content-Type".into(), "application/json".into())], body }
    }

    fn header<'a>(resp: &'a crate::api_server::HttpResponse, name: &str) -> Option<&'a str> {
        resp.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    #[test]
    fn later_events_do_not_push_the_sse_flush_back() {
        // DEV-741: a socket test can't tell under load whether events kept
        // coming, so the rule is checked on event times.
        let debounce = std::time::Duration::from_millis(20);
        let start = std::time::Instant::now();
        let mut deadline = None;
        for n in 0..10 {
            deadline = Some(super::flush_deadline(deadline, start + std::time::Duration::from_millis(15 * n), debounce));
        }
        assert_eq!(deadline, Some(start + debounce));
    }

    #[test]
    fn gzip_follows_accept_encoding() {
        // DEV-692
        let accepts = |value: &str| super::accepts_gzip(&[("accept-encoding".to_string(), value.to_string())].into());
        assert!(accepts("gzip, deflate, br"));
        assert!(accepts("br;q=1.0, GZIP;q=0.5"));
        assert!(accepts("*"));
        assert!(!accepts("gzip;q=0"));
        assert!(!accepts("gzip; q=0.0, *"));
        assert!(!accepts("br, deflate"));
        assert!(!accepts("*;q=0"));
        assert!(!super::accepts_gzip(&std::collections::HashMap::new()));
    }

    #[test]
    fn json_responses_are_gzipped_when_large_enough() {
        // DEV-692
        use std::io::Read;
        let body = format!("[{}]", vec!["{\"id\":\"DEV-1\"}"; 200].join(",")).into_bytes();
        let mut resp = json_response(body.clone());
        super::compress_response(&mut resp, true);
        assert_eq!(header(&resp, "Content-Encoding"), Some("gzip"));
        assert_eq!(header(&resp, "Vary"), Some("Accept-Encoding"));
        assert!(resp.body.len() < body.len() / 4, "{} bytes", resp.body.len());
        let mut plain = Vec::new();
        flate2::read::GzDecoder::new(&resp.body[..]).read_to_end(&mut plain).expect("valid gzip");
        assert_eq!(plain, body);

        let mut refused = json_response(body.clone());
        super::compress_response(&mut refused, false);
        assert_eq!(header(&refused, "Content-Encoding"), None);
        assert_eq!(header(&refused, "Vary"), Some("Accept-Encoding"));
        assert_eq!(refused.body, body);

        let mut small = json_response(b"{\"ok\":true}".to_vec());
        super::compress_response(&mut small, true);
        assert_eq!(header(&small, "Content-Encoding"), None);

        let mut own = json_response(body.clone());
        own.headers.push(("Content-Encoding".into(), "identity".into()));
        super::compress_response(&mut own, true);
        assert_eq!(own.body, body);
        assert_eq!(header(&own, "Vary"), None);

        let mut binary = crate::api_server::HttpResponse { status: 200, headers: vec![("Content-Type".into(), "image/png".into())], body: body.clone() };
        super::compress_response(&mut binary, true);
        assert_eq!(binary.body, body);
    }

    #[test]
    fn body_read_retries_interrupted_and_fails_on_other_errors() {
        // DEV-622: a failed read counted as EOF and dispatched a cut body.
        use std::io::ErrorKind;
        let mut reader = ScriptedReader([Ok(&b"{\"a\":"[..]), Err(ErrorKind::Interrupted), Ok(&b"1}"[..])].into());
        let mut body = Vec::new();
        super::read_body(&mut reader, &mut body, 7, 1024).expect("interrupted read is retried");
        assert_eq!(body, b"{\"a\":1}");

        let mut reader = ScriptedReader([Ok(&b"{\"a\":"[..]), Err(ErrorKind::WouldBlock)].into());
        let mut body = Vec::new();
        let err = super::read_body(&mut reader, &mut body, 7, 1024).expect_err("timed-out read is an error");
        assert_eq!(err.kind(), ErrorKind::WouldBlock);
    }

    #[test]
    fn query_values_decode_as_utf8() {
        // DEV-256: multibyte values used to decode as Latin-1 ("CafÃ©").
        assert_eq!(url_decode("Caf%C3%A9"), "Café");
        assert_eq!(url_decode("%C3%BCber+alles"), "über alles");
        assert_eq!(url_decode("%F0%9F%9A%80"), "🚀");
        assert_eq!(url_decode("Jos\u{e9}"), "José", "raw UTF-8 stays intact");
        assert_eq!(url_decode("100%"), "100%");
        assert_eq!(url_decode("%zz"), "%zz");
        assert_eq!(url_decode("%FF"), "\u{FFFD}", "invalid UTF-8 is replaced");
        let (_, query) = parse_path_and_query("/api/tasks/list?assignee=Jos%C3%A9&q=caf%C3%A9");
        assert_eq!(query.get("assignee").map(String::as_str), Some("José"));
        assert_eq!(query.get("q").map(String::as_str), Some("café"));
    }

    #[test]
    fn sse_buffer_merges_repeated_task_and_project_events() {
        use crate::api_events::ApiEvent;
        let event = |kind: &str, data: serde_json::Value| ApiEvent { kind: kind.into(), data };
        let mut buffer = Vec::new();
        super::coalesce_into(&mut buffer, event("task_updated", serde_json::json!({"id": "A-1", "title": "full"})));
        super::coalesce_into(&mut buffer, event("task_updated", serde_json::json!({"id": "A-1"})));
        super::coalesce_into(&mut buffer, event("project_changed", serde_json::json!({"name": "A"})));
        super::coalesce_into(&mut buffer, event("project_changed", serde_json::json!({"name": "A"})));
        super::coalesce_into(&mut buffer, event("task_deleted", serde_json::json!({"id": "A-1"})));
        super::coalesce_into(&mut buffer, event("task_updated", serde_json::json!({"id": "A-2", "title": "x"})));
        let kinds: Vec<&str> = buffer.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["task_updated", "project_changed", "task_deleted", "task_updated"]);
        assert_eq!(buffer[0].data["title"], "full", "id-only echo keeps the DTO");
    }

    #[test]
    fn localhost_binds_both_loopbacks_and_reports_either_one_busy() {
        // DEV-272: binding only the first resolved address (::1 on macOS)
        // left 127.0.0.1 unreachable and missed a port taken there.
        let listeners = super::bind_host("localhost", 0).expect("bind localhost");
        let port = listeners[0].local_addr().unwrap().port();
        assert!(listeners[0].local_addr().unwrap().is_ipv4());
        if let Some(v6) = listeners.get(1) {
            assert!(v6.local_addr().unwrap().is_ipv6());
            assert_eq!(v6.local_addr().unwrap().port(), port);
        }
        drop(listeners);

        let held_v4 = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let busy = held_v4.local_addr().unwrap().port();
        let err = super::bind_host("localhost", busy).expect_err("v4 port is busy");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);

        if let Ok(held_v6) = std::net::TcpListener::bind(("::1", 0)) {
            let busy = held_v6.local_addr().unwrap().port();
            let free_on_v4 = std::net::TcpListener::bind(("127.0.0.1", busy)).is_ok();
            if free_on_v4 {
                let err = super::bind_host("localhost", busy).expect_err("v6 port is busy");
                assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
            }
        }
    }

    #[test]
    fn rebound_host_names_are_rejected() {
        let none: Vec<String> = Vec::new();
        assert!(!host_is_allowed("attacker.example:8080", &none));
        assert!(!host_is_allowed("attacker.example", &none));
        assert!(!host_is_allowed("localhost.attacker.example:8080", &none));
        assert!(!host_is_allowed("", &none));
        assert!(!host_is_allowed("[::1", &none));
        assert!(!host_is_allowed("localhost:abc", &none));
    }

    #[test]
    fn loopback_names_and_ip_literals_are_accepted() {
        let none: Vec<String> = Vec::new();
        for host in ["localhost:8080", "LOCALHOST", "localhost.:8080", "app.localhost:8080", "127.0.0.1:8080", "192.168.1.20:8080", "[::1]:8080", "[fe80::1]"] {
            assert!(host_is_allowed(host, &none), "{host} should be allowed");
        }
    }

    #[test]
    fn configured_host_names_are_accepted() {
        let allowed = vec!["devbox.lan".to_string()];
        assert!(host_is_allowed("devbox.lan:8080", &allowed));
        assert!(host_is_allowed("DevBox.LAN", &allowed));
        assert!(!host_is_allowed("other.lan:8080", &allowed));
        assert!(host_is_allowed("anything.example", &["*".to_string()]));
    }

    #[test]
    fn static_paths_cannot_escape_the_asset_root() {
        assert!(is_safe_rel_path("index.html"));
        assert!(is_safe_rel_path("assets/index-abc.js"));
        for path in ["../secret", "assets/../../secret", "./index.html", "C:/Windows/win.ini", "C:foo", "/etc/passwd", "\\\\server\\share", "assets\\..\\x"] {
            assert!(!is_safe_rel_path(path), "{path} should be rejected");
        }
    }

    #[test]
    fn status_lines_keep_their_code() {
        // DEV-216: codes without a listed phrase used to go out as 500.
        assert_eq!(reason_phrase(304), "Not Modified");
        assert_eq!(reason_phrase(409), "Conflict");
        assert_eq!(reason_phrase(418), "");
    }

    #[test]
    fn text_assets_keep_their_documented_mime_types() {
        assert_eq!(content_type_for("index.html"), "text/html");
        assert_eq!(content_type_for("assets/index-sGbZQYYd.css"), "text/css");
        assert_eq!(content_type_for("assets/index-BtHy0XNw.js"), "application/javascript");
        assert_eq!(content_type_for("assets/favicon-C8vPI8o9.svg"), "image/svg+xml");
    }

    #[test]
    fn embedded_branding_binaries_have_concrete_mime_types() {
        assert_eq!(content_type_for("assets/favicon-B3xkQ9.ico"), "image/x-icon");
        assert_eq!(content_type_for("assets/lotar-logo.webp"), "image/webp");
        assert_eq!(content_type_for("assets/branding/favicon.ico"), "image/x-icon");
    }

    #[test]
    fn raster_images_map_to_image_mime_types() {
        assert_eq!(content_type_for("assets/lotar-logo-2296x608.png"), "image/png");
        assert_eq!(content_type_for("assets/lotar-logo-white-1148x304.jpg"), "image/jpeg");
        assert_eq!(content_type_for("assets/photo.jpeg"), "image/jpeg");
    }

    #[test]
    fn unknown_extensions_fall_back_to_octet_stream() {
        assert_eq!(content_type_for("assets/inter-variable.woff2"), "application/octet-stream");
        assert_eq!(content_type_for("assets/manifest"), "application/octet-stream");
        // Extension matching is case-sensitive, matching Vite's lowercase
        // output; anything else must not claim a type it cannot prove.
        assert_eq!(content_type_for("assets/UPPER.SVG"), "application/octet-stream");
    }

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

    #[test]
    fn watcher_skips_files_written_before_it_started() {
        // DEV-638: FSEvents replays recent history, and an empty fingerprint
        // map announced unchanged pre-start files as task_updated.
        let dir = tempfile::tempdir().expect("tempdir");
        let task = dir.path().join("SEED").join("1.yml");
        std::fs::create_dir_all(task.parent().expect("parent")).expect("project dir");
        std::fs::write(&task, "title: before start\n").expect("write task");

        let mut follower = crate::services::agent_job_service::LogFollower::new(dir.path());
        let mut announced = super::seed_fingerprints(dir.path(), &follower);
        let events = crate::api_events::subscribe();
        let mut batch = |announced: &mut _| {
            let paths = [task.clone(), task.parent().expect("parent").to_path_buf()];
            super::process_watch_batch(dir.path(), &paths, &mut Default::default(), &mut Default::default(), announced, &mut follower, None);
        };
        // Events of this test's project; other tests share the event bus.
        let seen = || -> Vec<String> {
            events
                .try_iter()
                .filter(|e| e.data.get("id").or_else(|| e.data.get("name")).and_then(|v| v.as_str()).is_some_and(|v| v.starts_with("SEED")))
                .map(|e| e.kind)
                .collect()
        };

        batch(&mut announced);
        assert_eq!(seen(), Vec::<String>::new(), "no event for a file written before start");

        std::fs::write(&task, "title: after start\n").expect("rewrite task");
        batch(&mut announced);
        assert!(seen().contains(&"task_updated".to_string()), "a write after start is announced");
    }

    #[test]
    fn watcher_announces_files_inside_a_new_folder() {
        // DEV-799: inotify watches a new folder only after its create event,
        // so a file written into it right away is never reported itself.
        let dir = tempfile::tempdir().expect("tempdir");
        let mut follower = crate::services::agent_job_service::LogFollower::new(dir.path());
        let mut announced = super::seed_fingerprints(dir.path(), &follower);
        let events = crate::api_events::subscribe();

        let releases = dir.path().join("@releases");
        std::fs::create_dir_all(&releases).expect("releases dir");
        std::fs::write(releases.join("7990.yml"), "version: 1.0.0\n").expect("write release");
        let task = dir.path().join("NEWP").join("1.yml");
        std::fs::create_dir_all(task.parent().expect("parent")).expect("project dir");
        std::fs::write(&task, "title: first task\n").expect("write task");

        // Only the folders' create events arrive.
        let paths = [releases.clone(), task.parent().expect("parent").to_path_buf()];
        super::process_watch_batch(dir.path(), &paths, &mut Default::default(), &mut Default::default(), &mut announced, &mut follower, None);

        let seen: Vec<(String, serde_json::Value)> = events.try_iter().map(|e| (e.kind, e.data)).collect();
        assert!(
            seen.iter().any(|(kind, data)| kind == "release_changed" && data["id"] == 7990),
            "the first release in a new @releases folder is announced: {seen:?}"
        );
        assert!(
            seen.iter().any(|(kind, data)| kind == "task_updated" && data["id"] == "NEWP-1"),
            "the first task in a new project folder is announced: {seen:?}"
        );
    }
}
