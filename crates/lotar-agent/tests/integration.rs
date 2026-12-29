//! The automation tests that need only the services (DEV-634), in one binary
//! as in crates/lotar-lib (DEV-302). Tests that run the `lotar` binary or the
//! REST server stay in crates/lotar-lib/tests.
//! A new file in `tests/` needs no registration: `lotar_agent_tests!` lists
//! the files at build time (crates/lotar-test-modules, DEV-1661), without
//! those windows_regressions.rs declares.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] fns")]
#![allow(clippy::disallowed_methods, reason = "tests may start processes directly; what lotar starts goes through utils::spawn (DEV-2319)")]

// For core's test environment, which names `crate::config` and `crate::utils`.
use lotar_agent::{config, utils};

#[path = "../../lotar-core/tests/common/unit_test_environment.rs"]
mod test_environment;

mod common;

lotar_test_modules::lotar_agent_tests!();

#[test]
fn integration_tests_run_with_the_agent_hooks_installed() {
    assert!(lotar_agent::hooks::installed(), "common's ctor must call lotar_agent::install_hooks()");
}

// Saving automation rules trusts the fixture again; the real trust file in
// the home folder would collect every fixture (DEV-1282).
#[test]
fn integration_tests_keep_trust_records_in_the_process_scratch() {
    let trust_file = std::env::var("LOTAR_TRUST_FILE").expect("the test environment sets LOTAR_TRUST_FILE");
    assert!(std::path::Path::new(&trust_file).starts_with(std::env::temp_dir()), "{trust_file} is outside the test's temp folder");
}
