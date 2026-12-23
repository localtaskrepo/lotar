use predicates::prelude::*;
use std::fs;

use crate::common::cli::lotar_in;
// Helper to run lotar with args in a given cwd

#[test]
fn normalize_outputs_canonical_yaml_in_dry_run() {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    fs::create_dir_all(&tasks).unwrap();

    // Write a global config using dotted keys and flat fields
    let cfg_path = tasks.join("config.yml");
    let yaml = r#"
server.port: 9090
default.project: DEMO
default.assignee: alice@example.com
issue.states: [Todo, InProgress, Done]
issue.types: [Feature, Bug]
issue.priorities: [Low, Medium, High]
scan.signal_words: [TODO, FIXME]
auto.identity: true
auto.identity_git: false
"#;
    fs::write(&cfg_path, yaml).unwrap();

    // Dry run normalize should print canonical nested YAML and not modify the file
    lotar_in(tmp.path())
        .args(["config", "normalize"])
        .assert() // no --write
        .success()
        .stdout(
            predicate::str::contains("server:\n")
                .and(predicate::str::contains("default:\n"))
                .and(predicate::str::contains("issue:\n"))
                .and(predicate::str::contains("scan:\n"))
                .and(predicate::str::contains("auto:\n")),
        );

    // Original file should remain unchanged
    let current = fs::read_to_string(&cfg_path).unwrap();
    assert!(current.contains("server.port: 9090"));
}

#[test]
fn normalize_writes_when_write_flag_is_set() {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    fs::create_dir_all(&tasks).unwrap();

    let cfg_path = tasks.join("config.yml");
    fs::write(&cfg_path, "default.project: DEMO\n").unwrap();

    lotar_in(tmp.path())
        .args(["config", "normalize", "--write"])
        .assert() // global
        .success();

    let new_contents = fs::read_to_string(&cfg_path).unwrap();
    assert!(new_contents.contains("default:"));
    assert!(new_contents.contains("project:"));
}

fn write_config(tasks: &std::path::Path, relative: &str, yaml: &str) -> std::path::PathBuf {
    let path = tasks.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, yaml).unwrap();
    path
}

#[test]
fn normalize_keeps_an_explicit_default_server_port() {
    let tmp = crate::common::temp_dir();
    let cfg_path = write_config(&tmp.path().join(".tasks"), "config.yml", "server: { port: 8080 }\n");

    lotar_in(tmp.path()).args(["config", "normalize"]).assert().success().stdout(predicate::str::contains("server:\n  port: 8080\n"));

    lotar_in(tmp.path()).args(["config", "normalize", "--write"]).assert().success();
    assert_eq!(fs::read_to_string(&cfg_path).unwrap(), "server:\n  port: 8080\n");
}

#[test]
fn normalize_does_not_add_a_server_port() {
    let tmp = crate::common::temp_dir();
    let cfg_path = write_config(&tmp.path().join(".tasks"), "config.yml", "default.project: DEMO\n");

    lotar_in(tmp.path()).args(["config", "normalize", "--write"]).assert().success();
    assert_eq!(fs::read_to_string(&cfg_path).unwrap(), "default:\n  project: DEMO\n");
}

#[test]
fn normalize_leaves_canonical_files_alone_and_counts_only_changed_ones() {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    let global = write_config(&tasks, "config.yml", "server.port: 8080\n");
    let project = write_config(&tasks, "DEMO/config.yml", "project_name: Demo\n");

    lotar_in(tmp.path()).args(["config", "normalize", "--write"]).assert().success().stdout(predicate::str::contains("(2 file(s) updated)"));

    // An old modification time shows whether a later run writes the file.
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let age = |path: &std::path::Path| fs::File::options().write(true).open(path).unwrap().set_modified(old).unwrap();
    let modified = |path: &std::path::Path| fs::metadata(path).unwrap().modified().unwrap();
    age(&global);
    age(&project);

    lotar_in(tmp.path()).args(["config", "normalize", "--write"]).assert().success().stdout(
        predicate::str::contains("Unchanged global")
            .and(predicate::str::contains("Unchanged project:DEMO"))
            .and(predicate::str::contains("(0 file(s) updated)"))
            .and(predicate::str::contains("Normalized").not()),
    );
    assert_eq!(modified(&global), old);
    assert_eq!(modified(&project), old);

    // Only the project needs a rewrite now.
    fs::write(&project, "project_name: Renamed\n").unwrap();
    lotar_in(tmp.path()).args(["config", "normalize", "--write"]).assert().success().stdout(
        predicate::str::contains("Unchanged global")
            .and(predicate::str::contains("Normalized project:DEMO"))
            .and(predicate::str::contains("(1 file(s) updated)")),
    );
    assert_eq!(modified(&global), old);
    assert_eq!(fs::read_to_string(&project).unwrap(), "project:\n  name: Renamed\n");
}

#[test]
fn normalize_project_writes_only_that_project() {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    let global = write_config(&tasks, "config.yml", "server.port: 8080\n");
    let demo = write_config(&tasks, "DEMO/config.yml", "project_name: Demo\n");
    let other = write_config(&tasks, "OTHER/config.yml", "project_name: Other\n");

    lotar_in(tmp.path())
        .args(["config", "normalize", "--project=DEMO", "--write"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Normalized project:DEMO").and(predicate::str::contains("(1 file(s) updated)")));

    assert_eq!(fs::read_to_string(&demo).unwrap(), "project:\n  name: Demo\n");
    assert_eq!(fs::read_to_string(&global).unwrap(), "server.port: 8080\n");
    assert_eq!(fs::read_to_string(&other).unwrap(), "project_name: Other\n");
}

#[test]
fn normalize_rejects_a_project_that_does_not_exist() {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    let global = write_config(&tasks, "config.yml", "server.port: 8080\n");

    lotar_in(tmp.path())
        .args(["config", "normalize", "--global", "--project=NOPE", "--write"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Project config not found"));

    assert!(!tasks.join("NOPE").exists());
    assert_eq!(fs::read_to_string(&global).unwrap(), "server.port: 8080\n");
}

#[test]
fn normalize_skips_a_folder_whose_name_is_not_a_project_prefix() {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    let bad = write_config(&tasks, "bad name/config.yml", "project_name: Bad\n");
    let demo = write_config(&tasks, "DEMO/config.yml", "project_name: Demo\n");

    lotar_in(tmp.path())
        .args(["config", "normalize", "--write"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Skipping ").and(predicate::str::contains("Invalid project prefix 'bad name'")))
        .stdout(predicate::str::contains("Normalized project:DEMO").and(predicate::str::contains("(1 file(s) updated)")));

    assert_eq!(fs::read_to_string(&bad).unwrap(), "project_name: Bad\n");
    assert_eq!(fs::read_to_string(&demo).unwrap(), "project:\n  name: Demo\n");
}

#[test]
fn normalize_writes_nothing_when_one_file_is_invalid() {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    let global = write_config(&tasks, "config.yml", "server.port: 8080\n");
    write_config(&tasks, "DEMO/config.yml", "- not a mapping\n");

    lotar_in(tmp.path()).args(["config", "normalize", "--write"]).assert().failure();
    assert_eq!(fs::read_to_string(&global).unwrap(), "server.port: 8080\n");
}

#[test]
fn validation_reports_invalid_and_ambiguous_ticket_patterns_global() {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    fs::create_dir_all(&tasks).unwrap();

    // Global config with invalid regex and overlapping patterns
    let cfg_path = tasks.join("config.yml");
    let yaml = r#"
scan:
  ticket_patterns:
    - "[A-Z+"        # invalid regex
    - "[A-Z]{2,}-\\d+" # typical key pattern
    - ".+"            # overlaps everything
issue_states: [Todo]
issue_types: [Feature]
issue_priorities: [Low, Medium]
"#;
    fs::write(&cfg_path, yaml).unwrap();

    // Run validate --global and expect failure due to invalid regex, with a warning for overlap
    lotar_in(tmp.path())
        .args(["config", "validate", "--global"])
        .assert() // errors cause non-zero in our handler
        .failure()
        .stdout(predicate::str::contains("Invalid regex").and(predicate::str::contains("overlap").or(predicate::str::contains("Multiple patterns match"))));
}

#[test]
fn validation_reports_invalid_ticket_patterns_project() {
    let tmp = crate::common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    fs::create_dir_all(&tasks).unwrap();

    // Create minimal valid global to appease defaults
    fs::write(tasks.join("config.yml"), "issue_states: [Todo]\nissue_types: [Feature]\nissue_priorities: [Low, Medium]\n").unwrap();

    // Project config
    let proj = tasks.join("DEMO");
    fs::create_dir_all(&proj).unwrap();
    let proj_cfg = proj.join("config.yml");
    let yaml = r#"
project:
    name: DEMO
scan:
  ticket_patterns:
    - "(unclosed"  # invalid regex
"#;
    fs::write(&proj_cfg, yaml).unwrap();

    // Validate project and expect failure due to invalid regex
    lotar_in(tmp.path())
        .args(["config", "validate", "--project", "DEMO"])
        .assert() // project scope
        .failure()
        .stdout(predicate::str::contains("Invalid regex"));
}
