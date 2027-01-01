//! The web UI's static files, embedded or from a folder.

use super::*;

/// Serve a static file from the configured sources.
///
/// Resolution order:
/// 1. If `external_path` is Some, try to serve from that directory first
/// 2. Try embedded pre-compressed assets (`<path>.gz`, bundled at compile time)
/// 3. Try raw embedded assets (non-text binaries are embedded byte-exact)
/// 4. Fallback to `target/web` on the filesystem (for development)
pub(super) fn try_serve_static(rel_path: &str, stream: &TcpStream, external_path: Option<&Path>, accepts_gzip: bool) -> bool {
    if !is_safe_rel_path(rel_path) {
        return false;
    }

    // 1. Try external/custom UI path first (if configured); external trees do
    //    not carry pre-compressed siblings, so they are served raw.
    if let Some(ext_dir) = external_path {
        let fs_path = ext_dir.join(rel_path);
        if let Ok(bytes) = fs::read(&fs_path) {
            return serve_bytes(rel_path, &bytes, stream, false);
        }
    }
    // 2. Embedded assets are stored pre-compressed: gzip clients receive the
    //    bytes as-is; others get a transparent runtime decompression (rare —
    //    every mainstream client negotiates gzip).
    if let Some(gzipped) = embedded_asset(&format!("{rel_path}.gz")) {
        if accepts_gzip {
            return serve_bytes(rel_path, gzipped, stream, true);
        }
        let mut decompressed = Vec::with_capacity(gzipped.len() * 4);
        if std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(gzipped), &mut decompressed).is_ok() {
            return serve_bytes(rel_path, &decompressed, stream, false);
        }
    }
    // 3. Raw embedded assets: non-compressible binaries (ICO/PNG/JPG/WEBP,
    //    fonts, ...) are embedded byte-exact by scripts/compress-web.mjs;
    //    serve the exact bytes with no Content-Encoding.
    if let Some(bytes) = embedded_asset(rel_path) {
        return serve_bytes(rel_path, bytes, stream, false);
    }
    // 4. Fallback to target/web filesystem (development convenience)
    // Skip this if we already tried an external path to avoid confusion
    if external_path.is_none() {
        let fs_path = Path::new("target/web").join(rel_path);
        if let Ok(bytes) = fs::read(&fs_path) {
            return serve_bytes(rel_path, &bytes, stream, false);
        }
    }

    false
}

/// Write HTTP 200 response with the given bytes
fn serve_bytes(rel_path: &str, bytes: &[u8], mut stream: &TcpStream, gzipped: bool) -> bool {
    let content_type = content_type_for(rel_path);
    // Vite emits content-hashed filenames under assets/, so those can be
    // cached immutably; the HTML entry points must always revalidate.
    let cache_control = if rel_path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
    // The extra trailing \r\n below terminates the header block; the encoding
    // lines are formatted with their own line endings. The socket closes
    // after this single response, so the connection is advertised as closed.
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: {}\r\nConnection: close\r\n{}{}\r\n",
        content_type,
        bytes.len(),
        cache_control,
        SECURITY_HEADERS,
        if gzipped { "Content-Encoding: gzip\r\nVary: Accept-Encoding\r\n" } else { "" },
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(bytes);
    let _ = stream.flush();
    true
}

pub(super) fn should_fallback_to_index(path: &str) -> bool {
    let trimmed = path.trim_matches('/');
    trimmed.is_empty() || !trimmed.contains('.')
}

/// A static asset path must stay inside the asset root on every platform:
/// no `.`/`..` segments, and nothing Windows would treat as a drive or UNC
/// prefix (`C:/...`, `C:foo`, `\\\\server`), which `Path::join` would let
/// replace the base directory (DEV-254).
pub(super) fn is_safe_rel_path(rel_path: &str) -> bool {
    if rel_path.contains(':') || rel_path.starts_with(['/', '\\']) {
        return false;
    }
    if rel_path.split(['/', '\\']).any(|segment| segment == "." || segment == "..") {
        return false;
    }
    Path::new(rel_path).components().all(|component| matches!(component, std::path::Component::Normal(_)))
}

pub(super) fn content_type_for(path: &str) -> &'static str {
    match Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html",
        "ico" => "image/x-icon",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "css" => "text/css",
        "js" => "application/javascript",
        "svg" => "image/svg+xml",
        "webmanifest" => "application/manifest+json",
        _ => "application/octet-stream",
    }
}
