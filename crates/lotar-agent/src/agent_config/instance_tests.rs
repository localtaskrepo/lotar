//! The agent keys of an instance's config, moved from lotar-core's instance
//! tests with the agent schema (DEV-1506).

use super::AgentConfigExt;
use lotar_core::config::instance::{INSTANCE_DIR_ENV, instance_settings_in};
use lotar_core::config::resolution::load_and_merge_configs;
use std::path::PathBuf;

const SPARE_HOST: &str = "agent:\n  hosts:\n    spare:\n      ssh: spare\n      t3_environment: spare\n";

/// An instance on `<temp>/hub/.tasks` serving `<temp>/app/.tasks`.
fn setup(hub_config: &str, app_config: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().expect("temp dir");
    let hub = temp.path().join("hub/.tasks");
    let app = temp.path().join("app/.tasks");
    std::fs::create_dir_all(&hub).expect("hub folder");
    std::fs::create_dir_all(&app).expect("app folder");
    std::fs::write(hub.join("config.yml"), format!("server:\n  serve: [app]\nrepos:\n  app: ../app\n{hub_config}")).expect("hub config");
    std::fs::write(app.join("config.yml"), app_config).expect("app config");
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "1");
        std::env::set_var(INSTANCE_DIR_ENV, &hub);
    }
    (temp, hub, app)
}

/// Home config at `<temp>/home/.lotar`, read even under test.
fn use_home(temp: &tempfile::TempDir, content: &str) {
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).expect("home folder");
    std::fs::write(home.join(".lotar"), content).expect("home config");
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "0");
        std::env::remove_var("LOTAR_TEST_MODE");
        std::env::remove_var("RUST_TEST_THREADS");
    }
}

#[test]
fn the_instance_config_sets_no_agent_hosts() {
    let (_temp, _hub, app) = setup(&format!("default:\n  tags: [shared]\n{SPARE_HOST}"), "");
    let resolved = load_and_merge_configs(Some(&app)).expect("resolves");
    assert_eq!(resolved.default_tags, ["shared"], "the instance layer is read");
    assert!(resolved.agent().agent_hosts.is_empty(), "agent hosts stay the user's to set");
}

#[test]
fn in_a_served_folder_agent_hosts_still_come_from_home() {
    let (temp, _hub, app) = setup("default:\n  assignee: hub-person\n", "");
    use_home(&temp, &format!("default:\n  assignee: home-person\n{SPARE_HOST}"));
    let resolved = load_and_merge_configs(Some(&app)).expect("resolves");
    assert_eq!(resolved.default_assignee.as_deref(), Some("hub-person"), "the instance over home");
    assert!(resolved.agent().agent_hosts.contains_key("spare"), "hosts still come from home");
}

/// DEV-1303: a folder that names its instance takes the instance's agent profiles.
#[test]
fn a_folder_that_names_an_instance_takes_its_agent_profiles() {
    let (temp, _hub, _app) = setup("agents:\n  hub-cmd:\n    runner: command\n    command: \"true\"\n", "");
    let other = temp.path().join("other/.tasks");
    std::fs::create_dir_all(&other).expect("other folder");
    std::fs::write(other.join("config.yml"), "instance: ../hub\n").expect("other config");
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::remove_var(INSTANCE_DIR_ENV) };
    let resolved = load_and_merge_configs(Some(&other)).expect("resolves");
    assert!(resolved.agent().agent_profiles.contains_key("hub-cmd"), "the instance's profiles");
}

#[test]
fn agent_instance_settings_are_found_nested_or_dotted() {
    let found = instance_settings_in(
        "server:\n  serve: [app]\nagent.merge:\n  push: true\nagent:\n  worktree:\n    max_parallel_jobs: 2\n    enabled: true\n  hosts: {}\ndefault:\n  reporter: me\n",
    );
    assert_eq!(found, ["server.serve", "agent.merge", "agent.worktree.max_parallel_jobs"]);
}
