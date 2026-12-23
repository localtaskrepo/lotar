use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn get_test_binary_path() -> std::path::PathBuf {
    crate::common::lotar_bin()
}

#[test]
fn test_config_validate_global_valid() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");

    // Create a valid global config
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(
        tasks_dir.join("config.yml"),
        r#"
server.port: 8080
default.project: "TEST"
issue.states:
    - Todo
    - InProgress  
    - Done
issue.types:
    - Feature
    - Bug
issue.priorities:
    - Low
    - Medium
    - High
default.priority: Medium
default.status: Todo
"#,
    )
    .unwrap();

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate", "--global"])
        .arg("--tasks-dir")
        .arg(&tasks_dir)
        .output()
        .expect("Failed to execute command");

    assert!(output.status.success(), "Command failed with stderr: {}", String::from_utf8_lossy(&output.stderr));

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Validating global configuration"));
    assert!(stdout.contains("✅ No errors in the global configuration\n"));
}

#[test]
fn test_config_validate_global_with_warnings() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");

    // Create a config with privileged port (should trigger warning)
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(
        tasks_dir.join("config.yml"),
        r#"
server.port: 80
default.project: "TEST"
issue.states:
    - Todo
    - Done
issue.types:
    - Feature
issue.priorities:
    - Medium
default.priority: Medium
default.status: Todo
"#,
    )
    .unwrap();

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate", "--global"])
        .arg("--tasks-dir")
        .arg(&tasks_dir)
        .output()
        .expect("Failed to execute command");

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Global Config Validation Results"));
    assert!(stdout.contains("⚠️"));
    assert!(stdout.contains("Port 80 may require elevated privileges"));
    assert!(stdout.contains("Consider using a port >= 1024"));
    assert!(stdout.contains("✅ No errors in the global configuration\n"));
}

#[test]
fn test_config_validate_global_errors_only() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");

    // Create a config with warnings but no errors
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(
        tasks_dir.join("config.yml"),
        r#"
server.port: 80
issue.states:
    - Todo
issue.types:
    - Feature
issue.priorities:
    - Medium
default.priority: Medium
"#,
    )
    .unwrap();

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate", "--global", "--errors-only"])
        .arg("--tasks-dir")
        .arg(&tasks_dir)
        .output()
        .expect("Failed to execute command");

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    // Should not show warnings when --errors-only is used
    assert!(!stdout.contains("⚠️"));
    assert!(!stdout.contains("Port 80 may require elevated privileges"));
    assert!(stdout.contains("✅ No errors in the global configuration\n"));
}

#[test]
fn test_config_validate_project_valid() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");
    let project_dir = tasks_dir.join("TEST");

    // Create a valid project config
    fs::create_dir_all(&project_dir).unwrap();
    fs::write(
        project_dir.join("config.yml"),
        r#"
project.name: "Test Project"
issue.states:
    - Todo
    - InProgress
    - Done
issue.types:
    - Feature
    - Bug
issue.priorities:
    - Low
    - Medium
    - High
default.priority: Medium
default.status: Todo
default.assignee: "user@example.com"
"#,
    )
    .unwrap();

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate", "--project=TEST"])
        .arg("--tasks-dir")
        .arg(&tasks_dir)
        .output()
        .expect("Failed to execute command");

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Validating project configuration for 'Test Project (TEST)'"));
    assert!(stdout.contains("✅ No errors in the configuration of project 'Test Project (TEST)'\n"));
}

#[test]
fn test_config_validate_project_not_found() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate", "--project=NONEXISTENT"])
        .arg("--tasks-dir")
        .arg(&tasks_dir)
        .output()
        .expect("Failed to execute command");

    assert!(!output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("Project config file not found"));
}

#[test]
fn test_config_validate_invalid_yaml() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");

    // Create invalid YAML
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(
        tasks_dir.join("config.yml"),
        r#"
invalid_yaml: [unclosed bracket
server_port: 8080
"#,
    )
    .unwrap();

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate", "--global"])
        .arg("--tasks-dir")
        .arg(&tasks_dir)
        .output()
        .expect("Failed to execute command");

    assert!(!output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("Failed to parse global config"));
}

#[test]
fn test_config_validate_no_config_uses_defaults() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    // No config.yml file - should use defaults

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate", "--global"])
        .arg("--tasks-dir")
        .arg(&tasks_dir)
        .output()
        .expect("Failed to execute command");

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Validating global configuration"));
    assert!(stdout.contains("✅ No errors in the global configuration\n"));
}

#[test]
fn test_config_validate_both_global_and_project() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");
    let project_dir = tasks_dir.join("TEST");

    // Create both global and project configs
    fs::create_dir_all(&project_dir).unwrap();

    fs::write(
        tasks_dir.join("config.yml"),
        r#"
server.port: 8080
issue.states: [Todo, Done]
issue.types: [Feature]
issue.priorities: [Medium]
default.priority: Medium
"#,
    )
    .unwrap();

    fs::write(
        project_dir.join("config.yml"),
        r#"
project.name: "Test Project"
default.assignee: "user@example.com"
"#,
    )
    .unwrap();

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate"]) // No specific flags - should validate global
        .arg("--tasks-dir")
        .arg(&tasks_dir)
        .output()
        .expect("Failed to execute command");

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Validating global configuration"));
    assert!(stdout.contains("✅ No errors in the global configuration\n"));
}

#[test]
fn test_config_validate_prefix_conflicts() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");

    // Create existing project directories to cause conflicts
    fs::create_dir_all(tasks_dir.join("EXISTING")).unwrap();
    fs::create_dir_all(tasks_dir.join("TEST")).unwrap();

    // Create project config that might conflict
    let project_dir = tasks_dir.join("EXISTING");
    fs::write(
        project_dir.join("config.yml"),
        r#"
project.name: "Existing Project"
"#,
    )
    .unwrap();

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate", "--project=EXISTING"])
        .arg("--tasks-dir")
        .arg(&tasks_dir)
        .output()
        .expect("Failed to execute command");

    // Should still succeed since EXISTING validates against itself
    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Validating project configuration"));
}

/// DEV-883: a bad value in one agent profile of the home config skipped the whole home config, every profile with it,
/// while validate passed. Validate now fails naming the profile and key, without a contradicting success line (DEV-893),
/// and every load warns that it is ignored.
#[test]
fn test_config_validate_fails_on_unparsable_home_agent_profile() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");
    let home = temp_dir.path().join("home");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join(".lotar"), "agents:\n  good:\n    runner: claude\n  bad:\n    runner: claude\n    stall_timeout_seconds: notanumber\n").unwrap();
    let run = |args: &[&str]| {
        Command::new(get_test_binary_path())
            .args(args)
            .arg("--tasks-dir")
            .arg(&tasks_dir)
            .env("HOME", &home)
            .env_remove("RUST_TEST_THREADS")
            .env_remove("LOTAR_TEST_MODE")
            .env("LOTAR_IGNORE_HOME_CONFIG", "0")
            .env_remove("LOTAR_TEST_SILENT")
            .output()
            .expect("Failed to execute command")
    };

    let output = run(&["config", "validate"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "stdout: {stdout}\nstderr: {stderr}");
    assert!(format!("{stdout}{stderr}").contains("Invalid type for config field 'agents.bad.stall_timeout_seconds'"), "stdout: {stdout}\nstderr: {stderr}");
    assert!(!stdout.contains("No errors in"), "{stdout}");
    // DEV-893: no success line right after the home config error.
    assert!(!format!("{stdout}{stderr}").contains("Global configuration is valid"), "stdout: {stdout}\nstderr: {stderr}");

    let output = run(&["--format", "json", "config", "show"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("is ignored: Invalid type for config field 'agents.bad.stall_timeout_seconds'"), "{stderr}");
}

/// DEV-1170: an agent sandbox that denies reading ~/.lotar (Antigravity's: `Operation not permitted`) left every load
/// without the home config's agent profiles and said nothing, and its edits rewrote '@triage' to 'triage'. Every load
/// now warns that it is ignored and why, edits fail closed as for a home config that doesn't parse (DEV-265), and
/// validate fails.
#[cfg(unix)]
#[test]
fn test_unreadable_home_config_warns_and_blocks_edits() {
    use std::os::unix::fs::PermissionsExt;
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");
    let home = temp_dir.path().join("home");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::create_dir_all(&home).unwrap();
    let home_config = home.join(".lotar");
    fs::write(&home_config, "agents:\n  triage:\n    runner: claude\n").unwrap();
    let run = |args: &[&str]| {
        Command::new(get_test_binary_path())
            .args(args)
            .arg("--tasks-dir")
            .arg(&tasks_dir)
            .env("HOME", &home)
            .env_remove("RUST_TEST_THREADS")
            .env_remove("LOTAR_TEST_MODE")
            .env("LOTAR_IGNORE_HOME_CONFIG", "0")
            .env_remove("LOTAR_TEST_SILENT")
            .output()
            .expect("Failed to execute command")
    };
    let output = run(&["add", "Unreadable home", "--project=TST"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    fs::set_permissions(&home_config, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_to_string(&home_config).is_ok() {
        return; // root reads it anyway
    }

    let show = run(&["--format", "json", "config", "show"]);
    let status = run(&["status", "TST-1", "InProgress"]);
    let validate = run(&["config", "validate"]);
    fs::set_permissions(&home_config, fs::Permissions::from_mode(0o600)).unwrap();

    let stderr = String::from_utf8_lossy(&show.stderr);
    assert!(stderr.contains(&format!("Home config {} is ignored: Failed to read config", home_config.display())), "{stderr}");
    assert!(stderr.contains("Rerun outside the agent's sandbox"), "{stderr}");

    let out = format!("{}{}", String::from_utf8_lossy(&status.stdout), String::from_utf8_lossy(&status.stderr));
    assert!(!status.status.success(), "{out}");
    assert!(out.contains("Can't read home config (~/.lotar)"), "{out}");
    assert!(!out.contains("Parse Error"), "{out}");
    let task = fs::read_to_string(tasks_dir.join("TST/1.yml")).unwrap();
    assert!(!task.contains("InProgress"), "{task}");

    let out = format!("{}{}", String::from_utf8_lossy(&validate.stdout), String::from_utf8_lossy(&validate.stderr));
    assert!(!validate.status.success(), "{out}");
    assert!(out.contains("Can't read home config (~/.lotar)"), "{out}");
}

/// DEV-974: a misspelled key in an automation rule said only "data did not match any variant of untagged enum
/// AutomationRuleSet". Validate now names the key and where it is, in both file forms (`rules:` map and bare list).
#[test]
fn test_config_validate_names_misspelled_automation_key() {
    for (form, rules) in [
        (
            "map",
            "automation:\n  rules:\n    - name: First\n      on: { commented: { comment: done } }\n    - name: Second\n      when:\n        comment: { autor: '@me' }\n      on: { commented: { comment: done } }\n",
        ),
        (
            "list",
            "automation:\n  - name: First\n    on: { commented: { comment: done } }\n  - name: Second\n    when:\n      comment: { autor: '@me' }\n    on: { commented: { comment: done } }\n",
        ),
    ] {
        let temp_dir = TempDir::new().unwrap();
        let tasks_dir = temp_dir.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        fs::write(tasks_dir.join("automation.yml"), rules).unwrap();

        let output = Command::new(get_test_binary_path())
            .args(["config", "validate", "--global"])
            .arg("--tasks-dir")
            .arg(&tasks_dir)
            .output()
            .expect("Failed to execute command");
        let all = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(!output.status.success(), "{form}: {all}");
        assert!(!all.contains("untagged enum"), "{form}: {all}");
        assert!(all.contains("[1].when.comment: unknown field `autor`"), "{form}: {all}");
        assert!(all.contains(" at line "), "{form}: {all}");
    }
}

/// DEV-993: a key on the rule itself, a stray key beside `rules:` and a typo inside a field condition were accepted
/// without a word. Validate now fails on each with the key, its path and the line.
#[test]
fn test_config_validate_names_misplaced_automation_keys() {
    for (case, rules, expected) in [
        (
            "rule key",
            "automation:\n  rules:\n    - name: First\n      when:\n        status: Done\n      current:\n        status: Done\n      on: { updated: { comment: done } }\n",
            "rules[0]: unknown field `current`",
        ),
        ("rules key", "automation:\n  rules: []\n  max_iteration: 3\n", "unknown field `max_iteration`"),
        (
            "field condition",
            "automation:\n  rules:\n    - name: First\n      when:\n        status: { equls: Done }\n      on: { updated: { comment: done } }\n",
            "unknown field `equls`",
        ),
        ("event", "automation:\n  rules:\n    - name: First\n      on: { creatd: { note: hi } }\n", "rules[0].on: unknown field `creatd`"),
        ("action", "automation:\n  rules:\n    - name: First\n      on: { created: { add_tag: auto } }\n", "rules[0].on.created: unknown field `add_tag`"),
        (
            "inside an action",
            "automation:\n  rules:\n    - name: First\n      on: { created: { run: { command: 'true', arg: [a] } } }\n",
            "rules[0].on.created.run: unknown field `arg`",
        ),
    ] {
        let temp_dir = TempDir::new().unwrap();
        let tasks_dir = temp_dir.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        fs::write(tasks_dir.join("automation.yml"), rules).unwrap();

        let output = Command::new(get_test_binary_path())
            .args(["config", "validate", "--global"])
            .arg("--tasks-dir")
            .arg(&tasks_dir)
            .output()
            .expect("Failed to execute command");
        let all = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(!output.status.success(), "{case}: {all}");
        assert!(!all.contains("untagged enum"), "{case}: {all}");
        assert!(all.contains(expected), "{case}: {all}");
        assert!(all.contains(" at line "), "{case}: {all}");
    }
}

/// DEV-1349: a folder that only names an instance doesn't take the instance's `agent.merge` and `server.*`
/// (DEV-1348), so validate tells it to move those home settings to its own config, the others to the instance's.
#[test]
fn test_config_validate_named_instance_keeps_own_settings_in_the_folder() {
    let temp_dir = TempDir::new().unwrap();
    let hub = temp_dir.path().join("hub/.tasks");
    let app = temp_dir.path().join("app/.tasks");
    let home = temp_dir.path().join("home");
    fs::create_dir_all(&hub).unwrap();
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(hub.join("config.yml"), "default:\n  project: HUB\n").unwrap();
    fs::write(app.join("config.yml"), "instance: ../hub\n").unwrap();
    fs::write(
        home.join(concat!(".lo", "tar")),
        "agent:\n  merge:\n    checks: [npm test]\n  worktree:\n    max_parallel_jobs: 2\nserver:\n  public_url: https://app.example.net\n",
    )
    .unwrap();

    let output = Command::new(get_test_binary_path())
        .args(["config", "validate"])
        .current_dir(temp_dir.path().join("app"))
        .env("HOME", &home)
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_INSTANCE_DIR")
        .env_remove("RUST_TEST_THREADS")
        .env_remove("LOTAR_TEST_MODE")
        .env("LOTAR_IGNORE_HOME_CONFIG", "0")
        .env_remove("LOTAR_TEST_SILENT")
        .output()
        .expect("Failed to execute command");
    let all = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let line = |key: &str| all.lines().find(|line| line.contains(&format!("instance setting '{key}'"))).unwrap_or_else(|| panic!("{key}: {all}")).to_string();

    for key in ["agent.merge", "server.public_url"] {
        let line = line(key);
        assert!(line.contains("move it to this folder's") && line.contains("app/.tasks/config.yml"), "{line}\n{all}");
    }
    let gate = line("agent.worktree.max_parallel_jobs");
    assert!(gate.contains("move it to the instance's") && gate.contains("hub/.tasks/config.yml"), "{gate}\n{all}");
}

/// DEV-1643: validate said "All configurations are valid!" after checking only the global config, next to a project
/// config lotar can't read. The closing line now names what was checked, and a hint names the projects left out.
#[test]
fn test_config_validate_names_what_it_checked() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
    // A folder without a config has nothing to check, so it is never named.
    fs::create_dir_all(tasks_dir.join("EMPTY")).unwrap();
    let project = |prefix: &str, yaml: &str| {
        fs::create_dir_all(tasks_dir.join(prefix)).unwrap();
        fs::write(tasks_dir.join(prefix).join("config.yml"), yaml).unwrap();
    };
    let run = |args: &[&str]| {
        let output = Command::new(get_test_binary_path())
            .args(["config", "validate"])
            .args(args)
            .arg("--tasks-dir")
            .arg(&tasks_dir)
            .output()
            .expect("Failed to execute command");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(!stdout.contains("All configurations"), "{args:?}: {stdout}");
        (output.status.code(), stdout)
    };
    let hint = |projects: &str| {
        format!("Not checked: {projects}. Check one project with `lotar config validate --project=<PREFIX>`, or every project with `lotar verify`")
    };

    // No projects, so nothing is left out.
    let (code, stdout) = run(&[]);
    assert_eq!(code, Some(0), "{stdout}");
    assert!(stdout.ends_with("✅ No errors in the global configuration\n"), "{stdout}");
    assert!(!stdout.contains("Not checked"), "{stdout}");

    project("GOOD", "project:\n  name: Good One\n");
    let (code, stdout) = run(&["--global", "--project=GOOD"]);
    assert_eq!(code, Some(0), "{stdout}");
    assert!(stdout.ends_with("✅ No errors in the global configuration and the configuration of project 'Good One (GOOD)'\n"), "{stdout}");
    assert!(!stdout.contains("Not checked"), "{stdout}");

    project("XYZ", "issue: { states: 5 }\n");
    for (args, checked, left_out) in [
        (&[][..], "the global configuration", "GOOD, XYZ"),
        (&["--global"][..], "the global configuration", "GOOD, XYZ"),
        (&["--project=GOOD"][..], "the configuration of project 'Good One (GOOD)'", "XYZ"),
        (&["--global", "--project=GOOD"][..], "the global configuration and the configuration of project 'Good One (GOOD)'", "XYZ"),
    ] {
        let (code, stdout) = run(args);
        assert_eq!(code, Some(0), "{args:?}: {stdout}");
        assert!(stdout.ends_with(&format!("✅ No errors in {checked}\nℹ️  {}\n", hint(left_out))), "{args:?}: {stdout}");

        let (code, stdout) = run(&[args, &["--format", "json"][..]].concat());
        assert_eq!(code, Some(0), "{args:?}: {stdout}");
        let lines: Vec<serde_json::Value> = stdout.lines().map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"))).collect();
        let [.., closing, note] = &lines[..] else { panic!("{args:?}: {stdout}") };
        assert_eq!(*closing, serde_json::json!({"status": "success", "message": format!("No errors in {checked}")}));
        assert_eq!(*note, serde_json::json!({"status": "info", "message": hint(left_out)}));
    }

    // A failed run names the projects it left out too.
    let (code, stdout) = run(&["--project=XYZ"]);
    assert_eq!(code, Some(1), "{stdout}");
    assert!(!stdout.contains("No errors in"), "{stdout}");
    assert!(stdout.contains(&hint("GOOD")), "{stdout}");
}

/// DEV-1643: with `--format json` the findings were printed as text lines between the JSON ones.
#[test]
fn test_config_validate_json_findings_are_json() {
    let temp_dir = TempDir::new().unwrap();
    let tasks_dir = temp_dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    for (yaml, code, status, message) in [
        ("server.port: 80\n", 0, "warning", "Port 80 may require elevated privileges"),
        ("issue:\n  states: []\n", 1, "error", "issue_states: Issue states list cannot be empty\nSuggestion: Add at least one status"),
    ] {
        fs::write(tasks_dir.join("config.yml"), yaml).unwrap();
        let output = Command::new(get_test_binary_path())
            .args(["config", "validate", "--format", "json"])
            .arg("--tasks-dir")
            .arg(&tasks_dir)
            .output()
            .expect("Failed to execute command");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(code), "{stdout}");
        let lines: Vec<serde_json::Value> = stdout.lines().map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"))).collect();
        assert!(lines.iter().any(|line| line["status"] == status && line["message"].as_str().unwrap().contains(message)), "{stdout}");
    }
}
