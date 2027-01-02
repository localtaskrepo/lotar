//! HTTP/1.1 connections: accept loop, request parsing, body limits, compression.

use super::*;
use crate::services::reference_writes::MAX_UPLOAD_BODY_BYTES;

pub(super) fn write_json_error(mut stream: &TcpStream, status: u16, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\n{SECURITY_HEADERS}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        reason_phrase(status),
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn reject_oversized_body(mut stream: &TcpStream, limit: usize) {
    let body = format!("{{\"error\":{{\"code\":\"PAYLOAD_TOO_LARGE\",\"message\":\"Request body exceeds the {} MiB limit\"}}}}", limit / (1024 * 1024));
    let response =
        format!("HTTP/1.1 413 Content Too Large\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// Body size limit for a request. Attachment uploads are base64 inside JSON
/// (4/3 larger), so their limit follows `attachments.max_upload_mb` instead
/// of the general 16 MiB cap (DEV-276: uploads failed above ~12 MiB). A set of
/// files, each within that limit, may fill the largest body.
fn request_body_limit(path: &str) -> usize {
    let set = path == "/api/tasks/attachments/upload-set";
    if !set && path != "/api/tasks/attachments/upload" {
        return MAX_REQUEST_BODY_BYTES;
    }
    let configured =
        resolve_server_tasks_dir().and_then(|dir| crate::config::resolution::load_and_merge_configs(Some(&dir)).ok()).map(|cfg| cfg.attachments_max_upload_mb);
    match configured {
        Some(-1) => MAX_UPLOAD_BODY_BYTES,
        Some(mb) if mb > 0 && set => MAX_UPLOAD_BODY_BYTES,
        Some(mb) if mb > 0 => {
            let file = (mb as usize).saturating_mul(1024 * 1024);
            (file / 3 * 4 + 1024 * 1024).clamp(MAX_REQUEST_BODY_BYTES, MAX_UPLOAD_BODY_BYTES)
        }
        _ => MAX_REQUEST_BODY_BYTES,
    }
}

pub(super) fn accept_loop<'scope, 'env>(
    api_server: &'env api_server::ApiServer,
    listener: TcpListener,
    config: &'env WebServerConfig,
    port: u16,
    active: &Arc<AtomicUsize>,
    peers: &Arc<Mutex<Vec<Weak<TcpStream>>>>,
    scope: &'scope std::thread::Scope<'scope, 'env>,
) {
    // Poll the listener instead of blocking in accept() so the stop flag is
    // observed promptly even when no further connection arrives.
    let _ = listener.set_nonblocking(true);
    let listening = open_requests::Listening::start();
    loop {
        // Check for test-initiated shutdown before handling the next connection
        if STOP_FLAGS.lock().ok().and_then(|m| m.get(&port).copied()).unwrap_or(false) {
            break;
        }

        match listener.accept() {
            Ok((stream, _addr)) => {
                // Accepted sockets are blocking per POSIX, but reset the
                // flag explicitly so the non-blocking listener state can
                // never leak into request handling.
                let _ = stream.set_nonblocking(false);
                if active.load(Ordering::Acquire) >= MAX_CONCURRENT_CONNECTIONS {
                    // Fail closed: refuse the overload instead of queuing
                    // it, but with a retryable status rather than a reset
                    // (DEV-276).
                    let mut stream = stream;
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
                    let body = "{\"error\":{\"code\":\"BUSY\",\"message\":\"Too many open connections; retry shortly\"}}";
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                        .as_bytes(),
                    );
                    let _ = stream.shutdown(Shutdown::Both);
                    continue;
                }
                let stream = Arc::new(stream);
                if let Ok(mut tracked) = peers.lock() {
                    if tracked.len() >= MAX_TRACKED_PEERS {
                        tracked.retain(|weak| weak.strong_count() > 0);
                    }
                    tracked.push(Arc::downgrade(&stream));
                }
                active.fetch_add(1, Ordering::AcqRel);
                let connection = open_requests::Connection::accepted();
                let active = Arc::clone(active);
                let peers = Arc::clone(peers);
                scope.spawn(move || {
                    handle_connection(api_server, &stream, connection, config, port, &peers);
                    active.fetch_sub(1, Ordering::Release);
                });
            }
            // Everything that connected before the stop is accepted: close the
            // socket, so a later connection is refused, and leave the open ones
            // to finish (DEV-2208).
            Err(_) if open_requests::stopping() => {
                drop(listener);
                drop(listening);
                return;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(e) => {
                OutputRenderer::new(OutputFormat::Text, LogLevel::Warn).log_warn(format_args!("Connection error: {}", e));
            }
        }
    }
    // A peer accepted in the last iteration before the stop flag was
    // observed missed the stop handler's own sweep and would otherwise delay
    // the scoped-thread join until its socket timeout.
    shutdown_peer_connections(peers, None);
}

/// Read once, retrying reads a signal interrupted.
fn read_retrying(reader: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// Read the rest of a `Content-Length` body into `body`, stopping early at
/// EOF or past `body_limit`. A read error (a timeout) is returned so the
/// connection closes instead of dispatching a cut body.
pub(super) fn read_body(reader: &mut impl Read, body: &mut Vec<u8>, content_length: usize, body_limit: usize) -> std::io::Result<()> {
    let mut buf = [0u8; 1024];
    while body.len() < content_length {
        let n = read_retrying(reader, &mut buf)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
        if body.len() > body_limit {
            break;
        }
    }
    body.truncate(content_length.min(body_limit));
    Ok(())
}

/// Service exactly one HTTP request on an accepted connection, then return
/// (the socket closes; one-shot responses advertise `Connection: close`).
fn handle_connection(
    api_server: &api_server::ApiServer,
    mut stream: &TcpStream,
    mut connection: open_requests::Connection,
    config: &WebServerConfig,
    port: u16,
    peers: &Arc<Mutex<Vec<Weak<TcpStream>>>>,
) {
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    // Read a single HTTP request (headers + body)
    let (method, path, query, headers, body) = {
        let mut head_buf: Vec<u8> = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            // A read error is not end of request: dispatching what arrived
            // so far handed handlers a cut request (DEV-622).
            let Ok(n) = read_retrying(&mut stream, &mut buf) else {
                return;
            };
            if n == 0 {
                break;
            }
            if !connection.request() {
                return;
            }
            head_buf.extend_from_slice(&buf[..n]);
            if head_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            if head_buf.len() > 32 * 1024 {
                break;
            }
        }
        let header_end = head_buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4).unwrap_or(head_buf.len());
        let (head_part, body_bytes) = head_buf.split_at(header_end);
        let request_head = String::from_utf8_lossy(head_part);
        let request_line = match request_head.lines().next() {
            Some(line) => line,
            None => {
                return;
            }
        };
        let parts: Vec<&str> = request_line.split(' ').collect();
        let method = parts.first().copied().unwrap_or("GET").to_string();
        let path_full = parts.get(1).copied().unwrap_or("/");
        let (path, query) = parse_path_and_query(path_full);
        // Header names are case-insensitive; normalize once here.
        let mut headers = HashMap::new();
        for line in request_head.lines().skip(1) {
            if line.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(":") {
                headers.insert(k.trim().to_lowercase(), v.trim().to_string());
            }
        }
        // Bodies are read by Content-Length only; a chunked body used to be
        // treated as empty and fail with a misleading error (DEV-276).
        if headers.get("transfer-encoding").is_some_and(|value| !value.trim().eq_ignore_ascii_case("identity")) {
            let body = "{\"error\":{\"code\":\"LENGTH_REQUIRED\",\"message\":\"Chunked request bodies are not supported; send Content-Length\"}}";
            let response = format!(
                "HTTP/1.1 411 Length Required\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                SECURITY_HEADERS,
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            return;
        }
        let body_limit = request_body_limit(&path);
        let mut body: Vec<u8> = body_bytes.to_vec();
        let declared_length: Option<usize> = headers.get("content-length").and_then(|v| v.parse::<usize>().ok());
        if declared_length.is_some_and(|cl| cl > body_limit) || body.len() > body_limit {
            reject_oversized_body(stream, body_limit);
            return;
        }
        if let Some(cl) = declared_length
            && read_body(&mut stream, &mut body, cl, body_limit).is_err()
        {
            return;
        }
        if body.len() > body_limit {
            reject_oversized_body(stream, body_limit);
            return;
        }
        (method, path, query, headers, body)
    };

    // DNS rebinding guard (DEV-254): a page on attacker.example that
    // rebinds its name to this machine sends `Host: attacker.example`, so
    // every request (API, SSE and static) must name an expected host.
    if let Some(host) = header_value(&headers, "Host")
        && !host_is_allowed(host, &config.allowed_hosts)
    {
        write_json_error(
            stream,
            403,
            "{\"error\":{\"code\":\"FORBIDDEN\",\"message\":\"Host not allowed. Open the server through localhost or an IP address, or start it with --allow-host <name>.\"}}",
        );
        return;
    }

    // The two reads answered here instead of by a route.
    let takes: Option<&[&str]> = match path.as_str() {
        "/api/events" => Some(&["debounce_ms", "kinds", "topic", "project", "ready"]),
        "/api/openapi.json" => Some(&[]),
        _ => None,
    };
    if let Some(Err(rejection)) = takes.map(|known| crate::routes::known_params(&query, known)) {
        write_json_error(stream, rejection.status, &String::from_utf8_lossy(&rejection.body));
        return;
    }

    // SSE endpoint
    if path == "/api/events" {
        // A stream has no end a stopping server could wait for.
        drop(connection);
        handle_sse_connection(stream, &query, config.hub.clone());
    } else if path == "/__test/stop" && std::env::var("LOTAR_ALLOW_TEST_STOP").as_deref() == Ok("1") {
        if let Ok(mut map) = STOP_FLAGS.lock() {
            map.insert(port, true);
        }
        // The server owns prompt teardown of its open connections: shutdown
        // every OTHER live peer so blocked readers and SSE forwarders exit
        // instead of delaying the accept loop's scoped-thread join.
        shutdown_peer_connections(peers, Some(stream));
        let response = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 8\r\nConnection: close\r\n\r\nstopping";
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    } else if path.starts_with("/api") {
        if path == "/api/openapi.json" {
            // Embedded gzip-compressed by build.rs (DEV-221); sent as is to
            // clients that accept gzip, decompressed for the rest.
            static SPEC_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/openapi.json.gz"));
            let accepts_gzip = accepts_gzip(&headers);
            let (body, encoding) = if accepts_gzip {
                (SPEC_GZ.to_vec(), "Content-Encoding: gzip\r\nVary: Accept-Encoding\r\n")
            } else {
                use std::io::Read;
                let mut text = Vec::new();
                let _ = flate2::read::GzDecoder::new(SPEC_GZ).read_to_end(&mut text);
                (text, "Vary: Accept-Encoding\r\n")
            };
            let response =
                format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n", encoding, body.len());
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
            return;
        }
        if method.eq_ignore_ascii_case("OPTIONS") {
            let preflight = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Methods: GET,POST,OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(preflight.as_bytes());
            let _ = stream.flush();
            return;
        }
        if is_mutating_method(&method)
            && let Err(rejection) = validate_request_origin(&headers)
        {
            write_json_error(stream, 403, &rejection);
            return;
        }

        // HEAD answers like GET without the body (link checkers, download
        // managers and caches probe attachments this way).
        let head = method.eq_ignore_ascii_case("HEAD");
        let gzip_ok = accepts_gzip(&headers);
        let req = HttpRequest { method: if head { "GET".to_string() } else { method }, path: path.clone(), query, headers, body };
        let dispatch = || api_server.handle_request(&req);
        let mut resp = match &config.hub {
            Some(hub) => api_server.check_params(&req).map_or_else(|response| response, |()| hub.dispatch(&req, dispatch)),
            None => dispatch(),
        };
        resp.headers.push(("Access-Control-Allow-Methods".into(), "GET,POST,OPTIONS".into()));
        resp.headers.push(("Access-Control-Allow-Headers".into(), "Content-Type".into()));
        // A 304 has no body, and browsers may copy its headers onto the
        // cached response, so it must not claim a JSON body.
        let not_modified = resp.status == 304;
        if !not_modified && !resp.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Content-Type")) {
            resp.headers.push(("Content-Type".into(), "application/json".into()));
        }
        // The socket serves exactly one request and then closes; say so.
        if !resp.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Connection")) {
            resp.headers.push(("Connection".into(), "close".into()));
        }
        // DEV-692: JSON answers (a full ticket list is megabytes) go out
        // gzip-compressed to clients that accept it.
        if !not_modified {
            compress_response(&mut resp, gzip_ok);
        }
        let headers_str = resp.headers.iter().map(|(k, v)| format!("{}: {}\r\n", k, v)).collect::<String>();
        let content_length = if not_modified { String::new() } else { format!("Content-Length: {}\r\n", resp.body.len()) };
        // Routes may set some of these themselves (attachments send
        // nosniff); never send a header twice.
        let security_headers: String = SECURITY_HEADERS
            .split_inclusive("\r\n")
            .filter(|line| {
                let name = line.split(':').next().unwrap_or_default();
                !resp.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
            })
            .collect();
        let response = format!("HTTP/1.1 {} {}\r\n{}{}{}\r\n", resp.status, reason_phrase(resp.status), headers_str, security_headers, content_length);
        let _ = stream.write_all(response.as_bytes());
        if !head {
            let _ = stream.write_all(&resp.body);
        }
        let _ = stream.flush();
    } else {
        let request_path = if path == "/" { "/index.html" } else { &path };
        let rel_path = request_path.trim_start_matches('/');
        let external_path = config.effective_web_ui_path();
        let accepts_gzip = accepts_gzip(&headers);
        let mut served = try_serve_static(rel_path, stream, external_path, accepts_gzip);
        if !served && should_fallback_to_index(&path) {
            served = try_serve_static("index.html", stream, external_path, accepts_gzip);
        }
        if !served {
            let body = "404 - Page not found.";
            let response = format!(
                "HTTP/1.1 404 NOT FOUND\r\nContent-Type: text/plain\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                SECURITY_HEADERS,
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    }
}

/// Whether the request's `Accept-Encoding` allows gzip: listed (or `*`)
/// without `q=0`.
pub(super) fn accepts_gzip(headers: &HashMap<String, String>) -> bool {
    let Some(value) = headers.get("accept-encoding") else { return false };
    let mut gzip = None;
    let mut any = None;
    for part in value.split(',') {
        let mut pieces = part.split(';');
        let coding = pieces.next().unwrap_or_default().trim();
        let refused = pieces.any(|param| {
            let param = param.trim();
            param.len() > 2 && param[..2].eq_ignore_ascii_case("q=") && param[2..].trim().parse::<f32>().is_ok_and(|q| q <= 0.0)
        });
        if coding.eq_ignore_ascii_case("gzip") {
            gzip = Some(!refused);
        } else if coding == "*" {
            any = Some(!refused);
        }
    }
    gzip.or(any).unwrap_or(false)
}

/// Bodies smaller than this are sent as they are: gzip would barely shrink
/// them.
const MIN_GZIP_BODY: usize = 1024;

/// Gzip a JSON API response in place when the client accepts it (DEV-692). Responses with an encoding
/// of their own, other content types (attachments, images) and small bodies
/// stay as they are; every JSON answer says it varies by `Accept-Encoding`.
pub(super) fn compress_response(resp: &mut api_server::HttpResponse, gzip_ok: bool) {
    let is_json =
        resp.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("Content-Type") && v.trim_start().to_ascii_lowercase().starts_with("application/json"));
    if !is_json || resp.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Content-Encoding")) {
        return;
    }
    resp.headers.push(("Vary".into(), "Accept-Encoding".into()));
    if !gzip_ok || resp.body.len() < MIN_GZIP_BODY {
        return;
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::with_capacity(resp.body.len() / 4), flate2::Compression::fast());
    if encoder.write_all(&resp.body).is_err() {
        return;
    }
    let Ok(compressed) = encoder.finish() else { return };
    resp.body = compressed;
    resp.headers.push(("Content-Encoding".into(), "gzip".into()));
}

/// Reason phrase for an API status line; unknown codes keep their number.
pub(super) fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        304 => "Not Modified",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        409 => "Conflict",
        413 => "Content Too Large",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Shut down every tracked live peer connection, except the excluded socket.
pub(super) fn shutdown_peer_connections(peers: &Arc<Mutex<Vec<Weak<TcpStream>>>>, except: Option<&TcpStream>) {
    if let Ok(tracked) = peers.lock() {
        for weak in tracked.iter() {
            let Some(peer) = weak.upgrade() else {
                continue;
            };
            if let Some(keep) = except
                && std::ptr::eq(Arc::as_ptr(&peer), keep)
            {
                continue;
            }
            let _ = peer.shutdown(Shutdown::Both);
        }
    }
}

pub(super) fn parse_path_and_query(path_full: &str) -> (String, HashMap<String, String>) {
    let mut out = HashMap::new();
    if let Some((p, q)) = path_full.split_once('?') {
        for part in q.split('&') {
            if part.is_empty() {
                continue;
            }
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            out.insert(url_decode(k), url_decode(v));
        }
        (p.to_string(), out)
    } else {
        (path_full.to_string(), out)
    }
}

pub(super) fn url_decode(s: &str) -> String {
    // Minimal percent-decoder for application/x-www-form-urlencoded-like
    // strings. Decoded bytes are collected first and read as UTF-8, so
    // `%C3%A9` is "é", not two Latin-1 characters (DEV-256).
    let hex = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(10 + c - b'a'),
            b'A'..=b'F' => Some(10 + c - b'A'),
            _ => None,
        }
    };
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push(h << 4 | l);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}
