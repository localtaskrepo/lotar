use tempfile::TempDir;

use crate::common;
use crate::common::cli::{Run, silent_in};

#[test]
fn lotar_init_alias_matches_config_init() {
    common::reset_lotar_test_environment();
    let temp_dir = TempDir::new().expect("Failed to create temp directory");

    let shared_args = ["--project=alias-init", "--workflow=agile", "--dry-run"];
    let mut config_args = vec!["config", "init"];
    config_args.extend(shared_args);

    let mut init_args = vec!["init"];
    init_args.extend(shared_args);

    let config = silent_in(temp_dir.path()).succeeds(&config_args);
    let init = silent_in(temp_dir.path()).succeeds(&init_args);

    assert_eq!(String::from_utf8_lossy(&init.stdout), String::from_utf8_lossy(&config.stdout), "stdout mismatch between alias and canonical command");
    assert_eq!(String::from_utf8_lossy(&init.stderr), String::from_utf8_lossy(&config.stderr), "stderr mismatch between alias and canonical command");
}
