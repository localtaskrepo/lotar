//! The version of a file a client read: it sends it back with its save, which
//! is refused when the file is another one by now (DEV-2266, DEV-2271).

use std::path::Path;

/// The version of a file that doesn't exist.
const NO_FILE_VERSION: &str = "none";

/// The file's bytes, `None` when there is no file.
pub fn read_if_exists(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(content) => Ok(Some(content)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// The version of a file with these bytes, `None` for no file. A leading byte
/// order mark doesn't count: a marked file reads like a plain one (DEV-2034).
pub fn version_of(content: Option<&[u8]>) -> String {
    const BOM: &[u8] = "\u{feff}".as_bytes();
    content.map_or_else(|| NO_FILE_VERSION.to_string(), |content| blake3::hash(content.strip_prefix(BOM).unwrap_or(content)).to_hex().to_string())
}
