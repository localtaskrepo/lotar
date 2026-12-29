// Library-only lint (shared lint levels live in Cargo.toml [lints]), as in
// crates/lotar-lib/src/lib.rs.
#![warn(clippy::needless_pass_by_value)]
#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests may start processes directly; what lotar starts goes through utils::spawn (DEV-2319)"))]

//! The core of the lotar library (DEV-499): config, storage, tasks, output
//! and the REST types. It never depends on the layers above it
//! (crates/lotar-lib), which re-exports these modules.

pub mod api_events;
pub mod api_types;
pub mod config;
pub mod env;
pub mod errors;
pub mod output;
pub mod own_writes;
pub mod project;
pub mod rule_changes;
pub mod scanner;
pub mod storage;
pub mod types;
pub mod utils;
pub mod workspace;

/// The version this build reports: the release tag without its `v`
/// (`0.17.0-next.3`) when the release workflow sets `LOTAR_BUILD_VERSION`,
/// else the Cargo version. A next build and the stable release of the same
/// Cargo version then tell themselves apart (DEV-1412).
pub const VERSION: &str = match option_env!("LOTAR_BUILD_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// What `lotar --version` prints. A prerelease's version names the release it
/// leads up to, so the line says this build isn't that release (DEV-1469).
pub fn version_line(version: &str) -> String {
    if version.contains("-next.") {
        format!("lotar {version} (prerelease from main, not a release)")
    } else if version.contains('-') {
        format!("lotar {version} (prerelease, not a release)")
    } else {
        format!("lotar {version}")
    }
}

#[cfg(test)]
#[path = "../tests/common/env_mutex.rs"]
pub(crate) mod test_env;

// Shared with lotar-lib's unit tests; never compiled into non-test builds.
#[cfg(test)]
#[path = "../tests/common/unit_test_environment.rs"]
mod test_environment;

#[cfg(test)]
mod version_line_tests {
    use super::version_line;

    // DEV-1469: a next build's version names the coming release, so the line says it isn't one.
    #[test]
    fn a_prerelease_says_it_is_not_a_release() {
        assert_eq!(version_line("0.17.0-next.3"), "lotar 0.17.0-next.3 (prerelease from main, not a release)");
        assert_eq!(version_line("0.17.0-rc.1"), "lotar 0.17.0-rc.1 (prerelease, not a release)");
        assert_eq!(version_line("0.17.0"), "lotar 0.17.0");
    }
}
