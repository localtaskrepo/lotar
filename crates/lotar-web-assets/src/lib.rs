//! The web UI, embedded from `target/web-embed` (DEV-497), and the help
//! pages from `docs/help` (DEV-1225). Only the `lotar` binary depends on
//! this crate, so a web build or a help edit rebuilds this crate and the
//! binary but not the library and its tests.

use include_dir::{Dir, include_dir};

// target/web-embed in the workspace, the crate's own web-embed/ when packaged
// (build.rs sets the variable).
static FILES: Dir<'_> = include_dir!("$LOTAR_WEB_EMBED_DIR");

/// The bytes of an embedded file, by its path inside `target/web-embed`
/// (text assets carry a `.gz` suffix).
pub fn get(path: &str) -> Option<&'static [u8]> {
    FILES.get_file(path).map(|file| file.contents())
}

// docs/help, gzip-compressed by build.rs (DEV-221).
include!(concat!(env!("OUT_DIR"), "/help_docs.rs"));

/// The help pages: (path relative to `docs/help`, gzip bytes).
pub fn help_docs() -> &'static [(&'static str, &'static [u8])] {
    HELP_DOCS
}
