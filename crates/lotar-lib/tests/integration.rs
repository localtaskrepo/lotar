//! Every integration test in one binary (DEV-302).
//!
//! Each file in `tests/` is a module here instead of its own test binary:
//! one link instead of ~180, and on macOS one first-launch security scan
//! instead of one per binary. nextest still runs every test in its own
//! process, so environment and working-directory changes stay isolated.
//! Test names start with the file name (`dev300_cli_sync_followups_test::...`);
//! select a file with `-E 'test(/^dev300_/)'` or a plain substring.
//!
//! `nextest_guard_test`, `performance_test` and `windows_regressions` stay
//! separate binaries.
//! A new file in `tests/` needs no registration: `lotar_lib_tests!` lists the
//! files at build time (crates/lotar-test-modules, DEV-1661), without those a
//! separate binary declares.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] fns")]
#![allow(clippy::disallowed_methods, reason = "tests may start processes directly; what lotar starts goes through utils::spawn (DEV-2319)")]

mod common;

lotar_test_modules::lotar_lib_tests!();

// The ctor in common installs the agent hooks (DEV-634); without them the
// task services would skip automation silently.
#[test]
fn integration_tests_run_with_the_agent_hooks_installed() {
    assert!(lotar::hooks::installed(), "common's ctor must call lotar::install_hooks()");
}

// Tests write trust records for their fixtures; the real trust file in the
// home folder would collect them (DEV-1282).
#[test]
fn integration_tests_keep_trust_records_in_the_process_scratch() {
    let trust_file = std::env::var("LOTAR_TRUST_FILE").expect("common's ctor sets LOTAR_TRUST_FILE");
    assert!(std::path::Path::new(&trust_file).starts_with(std::env::temp_dir()), "{trust_file} is outside the test's temp folder");
}
