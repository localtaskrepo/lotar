use std::path::Path;

use tempfile::TempDir;

use crate::common;
use crate::common::cli::{Run, silent_in};

fn yaml(p: &Path) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(&read(p)).unwrap_or_else(|e| panic!("parse {}: {}", p.display(), e))
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| panic!("read {}: {}", p.display(), e))
}

#[test]
fn init_rejects_unsafe_prefixes_even_with_force_and_absent_root() {
    for force in [false, true] {
        for existing in [false, true] {
            for prefix in ["../OUTSIDE", "/OUTSIDE", "A/B", "A\\B", "..", "@sprints"] {
                let tmp = TempDir::new().unwrap();
                if existing {
                    std::fs::create_dir(tmp.path().join(".tasks")).unwrap();
                }
                let outside = tmp.path().join("OUTSIDE");
                std::fs::create_dir(&outside).unwrap();
                std::fs::write(outside.join("config.yml"), "untouched").unwrap();
                let mut args = vec!["init", "--yes", "--project=Example", "--prefix", prefix];
                if force {
                    args.push("--force");
                }
                assert!(!silent_in(tmp.path()).output_of(&args).status.success());
                assert_eq!(read(&outside.join("config.yml")), "untouched");
                assert!(!tmp.path().join(".tasks/config.yml").exists());
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn init_rejects_symlink_destinations_without_changing_outside_files() {
    use std::os::unix::fs::symlink;
    for force in [false, true] {
        for target in [".tasks", ".tasks/EX", ".tasks/EX/config.yml", ".tasks/config.yml"] {
            let tmp = TempDir::new().unwrap();
            let outside = TempDir::new().unwrap();
            let outside_config = outside.path().join("config.yml");
            std::fs::write(&outside_config, "untouched").unwrap();
            let link = tmp.path().join(target);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(if target.ends_with("yml") { &outside_config } else { outside.path() }, &link).unwrap();
            let mut args = vec!["init", "--yes", "--project=Example", "--prefix=EX"];
            if force {
                args.push("--force");
            }
            assert!(!silent_in(tmp.path()).output_of(&args).status.success());
            assert_eq!(read(&outside_config), "untouched");
        }
    }
}

#[test]
fn init_does_not_replace_malformed_global_config() {
    for global in [false, true] {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join(".tasks")).unwrap();
        let path = tmp.path().join(".tasks/config.yml");
        std::fs::write(&path, "default: [broken").unwrap();
        let mut args = vec!["init", "--yes", "--force", "--project=Example"];
        if global {
            args.push("--global");
        }
        assert!(!silent_in(tmp.path()).output_of(&args).status.success());
        assert_eq!(read(&path), "default: [broken");
    }
}

#[test]
fn init_rejects_structurally_invalid_global_before_any_project_write() {
    for yaml in [
        "[]",
        "default: {project: [DEV]}",
        "default_project: [DEV]",
        "default_assignee: []",
        "server: {port: invalid}",
        "scan_enable_mentions: []",
        "agent: {logs_dir: []}",
        "web_ui_path: {}",
    ] {
        for global in [false, true] {
            for force in [false, true] {
                let tmp = TempDir::new().unwrap();
                let root = tmp.path().join(".tasks");
                std::fs::create_dir(&root).unwrap();
                let path = root.join("config.yml");
                std::fs::write(&path, yaml).unwrap();
                let mut args = vec!["init", "--yes", "--project=Example", "--prefix=EX"];
                if global {
                    args.push("--global");
                }
                if force {
                    args.push("--force");
                }
                assert!(!silent_in(tmp.path()).output_of(&args).status.success(), "accepted invalid config: {yaml}");
                assert_eq!(read(&path), yaml);
                assert!(!root.join("EX").exists(), "created project before validating global config");
            }
        }
    }
}

#[test]
fn validate_after_init_succeeds() {
    // Regression: with the "always create global with default_project" behavior,
    // `config validate --project=<PREFIX>` used to fail because the prefix
    // collided with itself. It should now succeed.
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App"]);
    let stdout = silent_in(tmp.path()).stdout_ok(&["config", "validate", "--project=APP"]);
    assert!(stdout.contains("No errors in the configuration of project 'APP'"), "validate output should say valid:\n{}", stdout);
    let stdout = silent_in(tmp.path()).stdout_ok(&["config", "validate", "--global"]);
    assert!(stdout.contains("No errors in the global configuration"), "global validate should pass:\n{}", stdout);
}

#[test]
fn rerun_with_force_overwrites_project() {
    // Regression: `--force` must bypass the prefix-collision check so a project
    // can be reinitialized in place (e.g. to switch workflow presets).
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App"]);
    let before = read(&tmp.path().join(".tasks/APP/config.yml"));
    assert!(!before.contains("Verify"), "default workflow should not contain Verify state");
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App", "--workflow=agile", "--force"]);
    let after = read(&tmp.path().join(".tasks/APP/config.yml"));
    assert!(after.contains("Verify"), "agile workflow should overwrite states:\n{}", after);
}

#[test]
fn bare_init_writes_global_and_minimal_project() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=MyApp"]);

    let global = tmp.path().join(".tasks/config.yml");
    let proj = tmp.path().join(".tasks/MYAP/config.yml");
    assert!(global.exists(), "global config should exist");
    assert!(proj.exists(), "project config should exist");

    let g = read(&global);
    assert!(g.contains("default:"), "global should set default");
    assert!(g.contains("project: MYAP"), "global should carry default.project");

    let p = read(&proj);
    assert!(p.contains("project:"), "project config should have project block");
    assert!(p.contains("name: MyApp"), "project.name should be the human name");
    assert!(!p.contains("{{project_name}}"), "project config must not contain placeholder, got:\n{}", p);
}

#[test]
fn init_never_writes_placeholder_literal() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    // No --project: uses detected folder name.
    silent_in(tmp.path()).stdout_ok(&["init", "--yes"]);
    for entry in walkdir(&tmp.path().join(".tasks")) {
        if entry.extension().and_then(|s| s.to_str()) == Some("yml") {
            let text = read(&entry);
            assert!(!text.contains("{{project_name}}"), "{} contains placeholder:\n{}", entry.display(), text);
        }
    }
}

#[test]
fn workflow_agile_writes_expected_states() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App", "--workflow=agile"]);
    let cfg = read(&tmp.path().join(".tasks/APP/config.yml"));
    for s in ["Todo", "InProgress", "Verify", "Done"] {
        assert!(cfg.contains(s), "agile states should include {}:\n{}", s, cfg);
    }
}

#[test]
fn with_automation_scaffold_writes_file() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App", "--with=automation"]);
    let path = tmp.path().join(".tasks/APP/automation.yml");
    assert!(path.exists(), "automation.yml should be written");
    let text = read(&path);
    assert!(text.contains("automation:"), "automation.yml should have automation key");
}

#[test]
fn with_agents_pipeline_scaffold_merges_profiles_into_config() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App", "--with=agents:pipeline"]);
    assert!(!tmp.path().join(".tasks/APP/agents.yml").exists(), "agent profiles belong in config.yml; nothing reads agents.yml");
    let config = yaml(&tmp.path().join(".tasks/APP/config.yml"));
    for agent in ["implement", "test", "merge"] {
        assert!(config["agents"][agent]["runner"].is_string(), "config should define agent {agent}:\n{config:?}");
    }
}

#[test]
fn with_agents_example_appends_a_commented_profile() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App", "--with=agents"]);
    let text = read(&tmp.path().join(".tasks/APP/config.yml"));
    assert!(text.contains("# agents:"), "{text}");
    let config = yaml(&tmp.path().join(".tasks/APP/config.yml"));
    assert!(config.get("agents").is_none(), "example stays commented");
}

#[test]
fn agent_templates_produce_a_project_their_automation_can_drive() {
    for (template, prefix, extra_state) in [("agent-pipeline", "PIPE", None), ("agent-reviewed", "REVI", Some("Review"))] {
        common::reset_lotar_test_environment();
        let tmp = TempDir::new().unwrap();
        let project = format!("--project={prefix}");
        let template_arg = format!("--workflow={template}");
        silent_in(tmp.path()).stdout_ok(&["init", "--yes", &project, &template_arg]);

        let project_dir = tmp.path().join(".tasks").join(prefix);
        assert!(!project_dir.join("agents.yml").exists());
        let config = yaml(&project_dir.join("config.yml"));
        let states: Vec<String> = config["issue"]["states"]
            .as_sequence()
            .unwrap_or_else(|| panic!("{template}: issue.states missing:\n{config:?}"))
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        for state in ["Testing", "Merging", "HelpNeeded"].into_iter().chain(extra_state) {
            assert!(states.iter().any(|s| s == state), "{template}: {states:?}");
        }
        // HelpNeeded is listed last, so without an explicit list it would be inferred as done.
        let shown: serde_json::Value =
            serde_json::from_str(&silent_in(tmp.path()).stdout_ok(&["--format", "json", "config", "show", &project])).expect("config show json");
        assert_eq!(shown["config"]["issue_done_states"], serde_json::json!(["Done"]), "{template}: only Done may count as done");
        assert_eq!(config["agent"]["worktree"]["enabled"].as_bool(), Some(true), "{template}: worktrees must be on for the merge phase:\n{config:?}");
        let agents: Vec<String> = config["agents"]
            .as_mapping()
            .unwrap_or_else(|| panic!("{template}: agents missing"))
            .keys()
            .filter_map(|k| k.as_str().map(str::to_string))
            .collect();

        // Every status and agent the rules hand the ticket to must exist.
        let automation = yaml(&project_dir.join("automation.yml"));
        let rules = automation["automation"]["rules"].as_sequence().expect("rules");
        let mut targets = Vec::new();
        for rule in rules {
            let when = rule["when"]["assignee"].as_str().unwrap_or_default();
            targets.push(("when", when.to_string()));
            for (event, action) in rule["on"].as_mapping().expect("on") {
                let event = event.as_str().unwrap_or_default();
                assert!(event.starts_with("job_"), "{template}: use canonical job event names, got {event}");
                if let Some(status) = action["set"]["status"].as_str() {
                    assert!(states.iter().any(|s| s == status), "{template}: rule sets unknown status {status}");
                }
                if let Some(assignee) = action["set"]["assignee"].as_str() {
                    targets.push(("set", assignee.to_string()));
                }
            }
        }
        for (_, target) in targets {
            let Some(name) = target.strip_prefix('@') else {
                continue;
            };
            if ["agent", "reporter", "assignee", "assignee_or_reporter", "me"].contains(&name) {
                continue;
            }
            assert!(agents.iter().any(|a| a == name), "{template}: rule refers to unknown agent @{name}; agents: {agents:?}");
        }
    }
}

/// DEV-1495: a global agent-template init keeps the template's status roles.
#[test]
fn global_agent_template_init_keeps_the_status_roles() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--global", "--workflow=agent-pipeline"]);
    let config = yaml(&tmp.path().join(".tasks/config.yml"));
    assert_eq!(config["issue"]["work_states"], serde_yaml_ng::Value::from(vec!["InProgress"]), "{config:?}");
    assert_eq!(config["issue"]["merging_states"], serde_yaml_ng::Value::from(vec!["Merging"]), "{config:?}");
    assert_eq!(config["issue"]["waiting_states"], serde_yaml_ng::Value::from(vec!["HelpNeeded"]), "{config:?}");
}

/// DEV-796: agent-team validates, and every status and agent its rules,
/// questions and messages name exists in the config it writes.
#[test]
fn agent_team_template_validates_and_names_only_its_own_statuses_and_agents() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=TEAM", "--workflow=agent-team"]);
    let validated = silent_in(tmp.path()).stdout_ok(&["config", "validate", "--project=TEAM"]);
    assert!(validated.contains("Automation (TEAM) rules are valid"), "{validated}");

    let project_dir = tmp.path().join(".tasks/TEAM");
    let shown: serde_json::Value =
        serde_json::from_str(&silent_in(tmp.path()).stdout_ok(&["--format", "json", "config", "show", "--project=TEAM"])).expect("config show json");
    assert_eq!(shown["config"]["issue_done_states"], serde_json::json!(["Done", "WontDo"]));
    // DEV-1482: the hand-back and held-back statuses come from these roles, not from their names.
    assert_eq!(shown["config"]["issue_waiting_states"], serde_json::json!(["HelpNeeded"]));
    assert_eq!(shown["config"]["issue_blocked_states"], serde_json::json!(["Blocked"]));
    // DEV-1495: the work, review and merging roles come from the template too.
    assert_eq!(shown["config"]["issue_work_states"], serde_json::json!(["InProgress"]));
    assert_eq!(shown["config"]["issue_review_states"], serde_json::json!(["Reviewing"]));
    assert_eq!(shown["config"]["issue_merging_states"], serde_json::json!(["Merging"]));
    // DEV-1856: and which status closes a ticket without the work.
    assert_eq!(shown["config"]["issue_wont_do_states"], serde_json::json!(["WontDo"]));
    assert!(!validated.contains("issue.wont_do_states is not set"), "{validated}");
    // DEV-1875: and which type is a bug.
    assert_eq!(shown["config"]["issue_bug_types"], serde_json::json!(["Bug"]));
    assert!(!validated.contains("issue.bug_types is not set"), "{validated}");
    let config = yaml(&project_dir.join("config.yml"));
    assert_eq!(config["agent"]["worktree"]["enabled"].as_bool(), Some(true));
    let states: Vec<&str> = config["issue"]["states"].as_sequence().expect("states").iter().filter_map(|v| v.as_str()).collect();
    let agents: Vec<&str> = config["agents"].as_mapping().expect("agents").keys().filter_map(|k| k.as_str()).collect();

    let text = read(&project_dir.join("automation.yml"));
    let automation: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).expect("automation yaml");
    let mut sets = Vec::new();
    let mut told = Vec::new();
    for rule in automation["automation"]["rules"].as_sequence().expect("rules") {
        for (_, action) in rule["on"].as_mapping().expect("on") {
            sets.push(&action["set"]);
            for option in action["comment"]["question"]["options"].as_sequence().into_iter().flatten() {
                sets.push(&option["set"]);
            }
            if let Some(agent) = action["tell_agent"]["agent"].as_str() {
                told.push(agent);
            }
        }
    }
    for set in sets {
        if let Some(status) = set["status"].as_str() {
            assert!(states.contains(&status), "unknown status {status}: {states:?}");
        }
        if let Some(name) = set["assignee"].as_str().and_then(|a| a.strip_prefix('@')).filter(|name| *name != "reporter") {
            assert!(agents.contains(&name), "unknown agent @{name}: {agents:?}");
        }
    }
    for agent in told {
        assert!(agents.contains(&agent), "tell_agent names unknown agent {agent}");
    }
}

#[test]
fn rerun_without_force_errors() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App"]);
    let out = silent_in(tmp.path()).output_of(&["init", "--yes", "--project=App"]);
    assert!(
        !out.status.success(),
        "re-running init without --force should fail.\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn dry_run_writes_no_files() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App", "--dry-run"]);
    assert!(!tmp.path().join(".tasks").exists(), "dry-run must not create a file or folder");
}

#[test]
fn override_default_priority_lands_in_config() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=App", "--default-priority=High", "--default-assignee=@me"]);
    let cfg = read(&tmp.path().join(".tasks/APP/config.yml"));
    assert!(cfg.contains("priority: High") || cfg.contains("priority: HIGH"), "expected default.priority set:\n{}", cfg);
    assert!(cfg.contains("'@me'") || cfg.contains("\"@me\"") || cfg.contains("@me"), "expected default.assignee set:\n{}", cfg);
}

#[test]
fn copy_from_merges_but_replaces_project_name() {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=Source", "--default-priority=High"]);
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=Target", "--copy-from=SOUR"]);
    let cfg = read(&tmp.path().join(".tasks/TARG/config.yml"));
    assert!(cfg.contains("name: Target"), "target keeps its own name:\n{}", cfg);
    assert!(cfg.contains("High") || cfg.contains("HIGH"), "copied default priority should be present:\n{}", cfg);
}

const ROLE_KEYS: [&str; 7] = ["done_states", "waiting_states", "wont_do_states", "blocked_states", "work_states", "review_states", "merging_states"];

/// A workspace whose project OLD has this config.
fn workspace_with_source(config: &str) -> TempDir {
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join(".tasks/OLD");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: OLD\n").unwrap();
    std::fs::write(dir.join("config.yml"), config).unwrap();
    tmp
}

fn copy_from_old<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    [&["config", "init", "--yes", "--project=New", "--prefix=NEW", "--copy-from=OLD"], extra].concat()
}

/// DEV-1747: copied statuses keep what they mean.
#[test]
fn copy_from_takes_the_statuses_with_their_roles() {
    let tmp = workspace_with_source(
        "issue:\n  states: [Open, Doing, Checking, Landing, Parked, Ask, Shipped, Dropped]\n  done_states: [Shipped, Dropped]\n  waiting_states: [Ask]\n  blocked_states: [Parked]\n  work_states: [Doing]\n  review_states: [Checking]\n  merging_states: [Landing]\n  wont_do_states: [Dropped]\n",
    );
    silent_in(tmp.path()).stdout_ok(&copy_from_old(&[]));
    let source = yaml(&tmp.path().join(".tasks/OLD/config.yml"));
    let copied = yaml(&tmp.path().join(".tasks/NEW/config.yml"));
    assert_eq!(copied["issue"]["states"], source["issue"]["states"], "{copied:?}");
    for key in ROLE_KEYS {
        assert_eq!(copied["issue"][key], source["issue"][key], "{key}: {copied:?}");
    }
}

/// DEV-1747: a template's role lists never stay next to copied statuses, and
/// the warning names the statuses its rules miss.
#[test]
fn copy_from_with_an_agent_template_replaces_the_template_roles() {
    for (template, missing) in [
        ("agent-pipeline", "InProgress, Testing, Merging, Done, HelpNeeded"),
        ("agent-reviewed", "InProgress, Testing, Review, Merging, Done, HelpNeeded"),
        ("agent-team", "InProgress, Blocked, HelpNeeded, WontDo, Done, Reviewing, Merging"),
    ] {
        let tmp = workspace_with_source("issue:\n  states: [Open, Shipped, Dropped, Ask]\n  done_states: [Shipped, Dropped]\n  waiting_states: [Ask]\n");
        let workflow = format!("--workflow={template}");
        let text = silent_in(tmp.path()).text_ok(&copy_from_old(&[&workflow]));
        let config = yaml(&tmp.path().join(".tasks/NEW/config.yml"));
        assert_eq!(config["issue"]["states"], serde_yaml_ng::Value::from(vec!["Open", "Shipped", "Dropped", "Ask"]), "{template}: {config:?}");
        assert_eq!(config["issue"]["done_states"], serde_yaml_ng::Value::from(vec!["Shipped", "Dropped"]), "{template}: {config:?}");
        assert_eq!(config["issue"]["waiting_states"], serde_yaml_ng::Value::from(vec!["Ask"]), "{template}: {config:?}");
        for key in &ROLE_KEYS[2..] {
            assert!(config["issue"][*key].is_null(), "{template}: {key} came from the template: {config:?}");
        }
        assert!(config["agents"].is_mapping(), "{template}: agents missing: {config:?}");
        assert!(tmp.path().join(".tasks/NEW/automation.yml").exists(), "{template}");
        let warning = text.lines().find(|line| line.contains("name statuses this project doesn't have")).unwrap_or_else(|| panic!("{template}: {text}"));
        assert!(warning.contains(&format!("doesn't have: {missing}.")), "{template}: {warning}");
    }
}

/// DEV-1747: roles without own statuses are copied when the new project has the statuses.
#[test]
fn copy_from_takes_roles_without_statuses_when_they_fit() {
    let tmp = workspace_with_source("issue:\n  done_states: [Done]\n  waiting_states: [NeedsReview]\n");
    silent_in(tmp.path()).stdout_ok(&copy_from_old(&[]));
    let config = yaml(&tmp.path().join(".tasks/NEW/config.yml"));
    assert!(config["issue"]["states"].is_null(), "{config:?}");
    assert_eq!(config["issue"]["done_states"], serde_yaml_ng::Value::from(vec!["Done"]), "{config:?}");
    assert_eq!(config["issue"]["waiting_states"], serde_yaml_ng::Value::from(vec!["NeedsReview"]), "{config:?}");

    // The template's other roles stay: they name the template's statuses.
    let tmp = workspace_with_source("issue:\n  waiting_states: [Testing]\n");
    let text = silent_in(tmp.path()).text_ok(&copy_from_old(&["--workflow=agent-pipeline"]));
    assert!(!text.contains("name statuses this project doesn't have"), "{text}");
    let config = yaml(&tmp.path().join(".tasks/NEW/config.yml"));
    assert_eq!(config["issue"]["waiting_states"], serde_yaml_ng::Value::from(vec!["Testing"]), "{config:?}");
    assert_eq!(config["issue"]["merging_states"], serde_yaml_ng::Value::from(vec!["Merging"]), "{config:?}");
}

/// DEV-1747: roles the new project has no statuses for stop the command before it writes.
#[test]
fn copy_from_refuses_roles_the_new_project_has_no_statuses_for() {
    let tmp = workspace_with_source("issue:\n  done_states: [Done]\n  waiting_states: [NeedsReview]\n  blocked_states: [Parked]\n");
    let global = read(&tmp.path().join(".tasks/config.yml"));
    // agile has no NeedsReview, and no workflow has Parked.
    let (ok, text) = silent_in(tmp.path()).text(&copy_from_old(&["--workflow=agile"]));
    assert!(!ok, "{text}");
    assert!(text.contains("issue.waiting_states: NeedsReview; issue.blocked_states: Parked"), "{text}");
    assert!(!tmp.path().join(".tasks/NEW").exists());
    assert_eq!(read(&tmp.path().join(".tasks/config.yml")), global);
}

/// DEV-1747: a source without statuses and roles leaves the template's as they are.
#[test]
fn copy_from_without_statuses_keeps_the_template_statuses_and_roles() {
    let tmp = workspace_with_source("default:\n  priority: High\n");
    let text = silent_in(tmp.path()).text_ok(&copy_from_old(&["--workflow=agent-team"]));
    assert!(!text.contains("name statuses this project doesn't have"), "{text}");
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=Plain", "--prefix=PLAIN", "--workflow=agent-team"]);
    let copied = yaml(&tmp.path().join(".tasks/NEW/config.yml"));
    let plain = yaml(&tmp.path().join(".tasks/PLAIN/config.yml"));
    assert_eq!(copied["issue"], plain["issue"]);
}

/// DEV-2551: `review.states` is a status role outside `issue`: a template sets it and a copy keeps it.
#[test]
fn review_states_follow_the_statuses() {
    let review_states = |tmp: &TempDir, prefix: &str| yaml(&tmp.path().join(format!(".tasks/{prefix}/config.yml")))["review"]["states"].clone();
    let list = |names: &[&str]| serde_yaml_ng::Value::from(names.to_vec());

    let tmp = workspace_with_source("issue:\n  states: [Open, Abnahme, Shipped]\nreview:\n  states: [Abnahme]\n");
    silent_in(tmp.path()).stdout_ok(&copy_from_old(&["--workflow=agent-reviewed"]));
    assert_eq!(review_states(&tmp, "NEW"), list(&["Abnahme"]));
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=Plain", "--prefix=PLAIN", "--workflow=agent-reviewed"]);
    assert_eq!(review_states(&tmp, "PLAIN"), list(&["Review"]));
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--project=Given", "--prefix=GIVE", "--workflow=agent-reviewed", "--states=Open,Shipped"]);
    assert!(review_states(&tmp, "GIVE").is_null());

    // The template's list doesn't stay next to copied statuses.
    let tmp = workspace_with_source("issue:\n  states: [Open, Shipped]\n");
    silent_in(tmp.path()).stdout_ok(&copy_from_old(&["--workflow=agent-reviewed"]));
    assert!(review_states(&tmp, "NEW").is_null());

    // A status the new project lacks stops the command before it writes.
    let tmp = workspace_with_source("review:\n  states: [Abnahme]\n");
    let (ok, text) = silent_in(tmp.path()).text(&copy_from_old(&[]));
    assert!(!ok && text.contains("review.states: Abnahme"), "{text}");
    assert!(!tmp.path().join(".tasks/NEW").exists());

    let tmp = TempDir::new().unwrap();
    silent_in(tmp.path()).stdout_ok(&["init", "--yes", "--global", "--workflow=agent-reviewed"]);
    assert_eq!(yaml(&tmp.path().join(".tasks/config.yml"))["review"]["states"], list(&["Review"]));
}

/// DEV-1875: bug types travel with the types they name.
#[test]
fn bug_types_follow_the_types() {
    let bug_types = |tmp: &TempDir, prefix: &str| yaml(&tmp.path().join(format!(".tasks/{prefix}/config.yml")))["issue"]["bug_types"].clone();
    let list = |names: &[&str]| serde_yaml_ng::Value::from(names.to_vec());

    let tmp = workspace_with_source("issue:\n  types: [Feature, Fehler]\n  bug_types: [Fehler]\n");
    silent_in(tmp.path()).stdout_ok(&copy_from_old(&["--workflow=agent-team"]));
    assert_eq!(bug_types(&tmp, "NEW"), list(&["Fehler"]));

    // The template's bug types don't stay next to copied or given types.
    let tmp = workspace_with_source("issue:\n  types: [Feature, Fehler]\n");
    silent_in(tmp.path()).stdout_ok(&copy_from_old(&["--workflow=agile"]));
    assert!(bug_types(&tmp, "NEW").is_null());
    silent_in(tmp.path()).stdout_ok(&["config", "init", "--yes", "--project=Given", "--prefix=GIVE", "--workflow=agile", "--types=Feature,Fehler"]);
    assert!(bug_types(&tmp, "GIVE").is_null());

    // Bug types the new project doesn't have stop the command before it writes.
    let tmp = workspace_with_source("issue:\n  bug_types: [Fehler]\n");
    let (ok, text) = silent_in(tmp.path()).text(&copy_from_old(&[]));
    assert!(!ok && text.contains("issue.bug_types: Fehler"), "{text}");
    assert!(!tmp.path().join(".tasks/NEW").exists());
}

/// DEV-1905: copied tags and custom fields keep their properties, also those a newer version wrote.
#[test]
fn copy_from_takes_tags_and_custom_fields_with_their_properties() {
    let tmp = workspace_with_source(
        "issue:\n  tags: [api, {name: ui, color: green, future_key: 1}]\ncustom:\n  fields: [product, {name: affects, type: version, future_key: 1}]\n",
    );
    silent_in(tmp.path()).stdout_ok(&copy_from_old(&["--workflow=agile", "--tags=given"]));
    let source = yaml(&tmp.path().join(".tasks/OLD/config.yml"));
    let copied = yaml(&tmp.path().join(".tasks/NEW/config.yml"));
    // Tags the source sets replace the given ones.
    assert_eq!(copied["issue"]["tags"], source["issue"]["tags"], "{copied:?}");
    assert_eq!(copied["custom"]["fields"], source["custom"]["fields"], "{copied:?}");

    for project in ["OLD", "NEW"] {
        let flag = format!("--project={project}");
        let (ok, text) = silent_in(tmp.path()).text(&["add", "Bad", &flag, "--field", "affects=zzz"]);
        assert!(!ok && text.contains("affects"), "{project}: {text}");
        silent_in(tmp.path()).stdout_ok(&["add", "Older", &flag, "--field", "affects=0.9"]);
        silent_in(tmp.path()).stdout_ok(&["add", "Newer", &flag, "--field", "affects=0.14"]);
        let listed = silent_in(tmp.path()).stdout_ok(&["list", &flag, "affects<0.14"]);
        assert!(listed.contains("Older") && !listed.contains("Newer"), "{project}: {listed}");
    }
}

/// DEV-1905: a source without its own tag list leaves the given tags, and passes on the properties that fit them.
#[test]
fn copy_from_without_a_tag_list_keeps_the_given_tags() {
    let source = "issue:\n  tag_properties:\n    ui: {color: green}\n    api: {color: teal}\ncustom:\n  field_properties:\n    affects: {type: version}\n";
    let tmp = workspace_with_source(source);
    let text = silent_in(tmp.path()).text_ok(&copy_from_old(&["--tags=ui,docs"]));
    assert!(!text.contains("has properties but is not in"), "{text}");
    let config = yaml(&tmp.path().join(".tasks/NEW/config.yml"));
    let expected: serde_yaml_ng::Value = serde_yaml_ng::from_str("[{name: ui, color: green}, docs]").unwrap();
    assert_eq!(config["issue"]["tags"], expected, "{config:?}");
    assert!(config["issue"]["tag_properties"].is_null(), "{config:?}");
    assert_eq!(config["custom"], yaml(&tmp.path().join(".tasks/OLD/config.yml"))["custom"], "{config:?}");

    // Without given tags both projects inherit the list, so every property is copied.
    let tmp = workspace_with_source(source);
    silent_in(tmp.path()).stdout_ok(&copy_from_old(&[]));
    let config = yaml(&tmp.path().join(".tasks/NEW/config.yml"));
    assert_eq!(config["issue"], yaml(&tmp.path().join(".tasks/OLD/config.yml"))["issue"], "{config:?}");
}

/// DEV-1875: `config validate` tells a project with types of its own that only `Bug` counts, until the key is set.
#[test]
fn validate_names_the_types_that_do_not_count_as_bugs() {
    let hint = "issue.bug_types is not set, so the insights count only the type Bug as a bug, none of Defect.";
    let validate = |tmp: &TempDir| silent_in(tmp.path()).text_ok(&["config", "validate", "--project=OLD"]);
    let tmp = workspace_with_source("issue:\n  types: [Feature, Bug, Defect]\n");
    let text = validate(&tmp);
    assert!(text.contains(hint) && text.contains("lotar config set issue.bug_types '<TYPE>' --project=OLD"), "{text}");
    silent_in(tmp.path()).stdout_ok(&["config", "set", "issue.bug_types", "Bug,Defect", "--project=OLD"]);
    assert!(!validate(&tmp).contains("issue.bug_types is not set"));
    let (ok, text) = silent_in(tmp.path()).text(&["config", "set", "issue.bug_types", "Bug,bug", "--project=OLD"]);
    assert!(!ok && text.contains("Duplicate type"), "{text}");

    let tmp = workspace_with_source("issue:\n  types: [Feature, Bug]\n");
    assert!(!validate(&tmp).contains("issue.bug_types is not set"), "built-in types only");
}

// Tiny walker — avoid adding a dev-dep just for tests.
fn walkdir(root: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if !root.exists() {
        return out;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(p) = stack.pop() {
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                for e in rd.flatten() {
                    stack.push(e.path());
                }
            }
        } else {
            out.push(p);
        }
    }
    out
}

#[test]
fn init_template_flag_is_removed_with_a_hint() {
    // DEV-1181: `--template` was an alias of `--workflow`.
    common::reset_lotar_test_environment();
    let tmp = TempDir::new().unwrap();
    let out = silent_in(tmp.path()).output_of(&["config", "init", "--template", "agile"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("'--template' was removed; write `--workflow`"), "{stderr}");
    assert!(!tmp.path().join(".tasks").exists());
}
