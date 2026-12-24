use crate::common;
use common::TestFixtures;
use common::env_mutex::EnvVarGuard;

const HOME_FILE: &str = concat!(".lo", "tar");

#[test]
fn config_show_explain_includes_sources() {
    let test_fixtures = TestFixtures::new();
    let temp_dir = test_fixtures.temp_dir.path();

    // Set an env default to observe in explain output
    let _guard = EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "env.reporter@example.com");

    let mut cmd = crate::common::lotar_cmd().unwrap();
    let output = cmd.current_dir(temp_dir).arg("config").arg("show").arg("--explain").assert().success().get_output().stdout.clone();

    let stdout = String::from_utf8_lossy(&output);
    assert!(stdout.contains("Global configuration – canonical YAML:"), "explain output should include global heading\n{stdout}");
    assert!(stdout.contains("default:"), "canonical YAML should include default section when explaining overrides\n{stdout}");
    assert!(stdout.contains("reporter: env.reporter@example.com # (env)"), "explain output should annotate env reporter\n{stdout}");

    // restored by guard on drop
}

#[test]
fn config_show_project_explain_labels_env_over_project() {
    let test_fixtures = TestFixtures::new();
    let temp_dir = test_fixtures.temp_dir.path();
    let tasks = temp_dir.join(".tasks");
    std::fs::create_dir_all(tasks.join("ENV")).unwrap();
    std::fs::write(tasks.join("ENV/config.yml"), "default:\n  reporter: owner1\n").unwrap();
    let _guard = EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "env.reporter@example.com");

    let mut cmd = crate::common::lotar_cmd().unwrap();
    let output = cmd.current_dir(temp_dir).args(["config", "show", "--project", "ENV", "--explain", "--full"]).assert().success().get_output().stdout.clone();

    let stdout = String::from_utf8_lossy(&output);
    assert!(stdout.contains("reporter: env.reporter@example.com # (env)"), "env outranks project config (DEV-404)\n{stdout}");
}

/// DEV-907: the YAML shows agent.worktree, and a key the home config
/// doesn't set isn't credited to it.
#[test]
fn config_show_full_with_home_config_shows_worktree_and_labels_unset_keys_default() {
    let fixtures = TestFixtures::new();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".lotar"), "default:\n  priority: High\nagent:\n  worktree:\n    max_parallel_jobs: 3\n").unwrap();

    let output = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(fixtures.get_temp_path())
        .env("HOME", home.path())
        .env("LOTAR_IGNORE_HOME_CONFIG", "0")
        .args(["config", "show", "--explain", "--full"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8_lossy(&output);
    assert!(stdout.contains("priority: High # (home)"), "a key the home config sets is credited to it\n{stdout}");
    assert!(stdout.contains("strict-members: false # (default)"), "a key the home config doesn't set is not (home)\n{stdout}");
    assert!(stdout.contains("\n  worktree:\n    enabled: "), "agent.worktree is in the YAML\n{stdout}");
    assert!(stdout.contains("\n    max_parallel_jobs: 3"), "{stdout}");
}

/// DEV-1031: a folder an instance serves resolves the instance's config
/// below its own and above home, labelled `instance`.
#[test]
fn config_show_in_a_served_folder_labels_instance_values() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let hub = root.join("hub/.tasks");
    let app = root.join("app/.tasks");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(hub.join("config.yml"), "server:\n  serve: [app]\nrepos:\n  app: ../app\ndefault:\n  assignee: hub-person\n").unwrap();
    std::fs::write(app.join("config.yml"), "default:\n  reporter: app-person\n").unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".lotar"), "default:\n  assignee: home-person\n  priority: Low\n").unwrap();

    let output = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(root.join("app"))
        .env("HOME", home.path())
        .env("LOTAR_IGNORE_HOME_CONFIG", "0")
        .env("LOTAR_INSTANCE_DIR", &hub)
        .args(["config", "show", "--explain"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8_lossy(&output);
    assert!(stdout.contains("Instance config:"), "names the instance's config file\n{stdout}");
    assert!(stdout.contains("assignee: hub-person # (instance)"), "the instance's value wins over home, labelled\n{stdout}");
    assert!(stdout.contains("priority: Low # (home)"), "home fills what neither sets\n{stdout}");
    assert!(stdout.contains("reporter: app-person # (global)"), "the folder's own value wins\n{stdout}");
}

/// DEV-1303: a folder no hub serves names its instance with `instance`, and
/// a shell resolves it without `LOTAR_INSTANCE_DIR`.
#[test]
fn config_show_in_a_folder_that_names_an_instance_labels_instance_values() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let hub = root.join("hub/.tasks");
    let app = root.join("app/.tasks");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(hub.join("config.yml"), "default:\n  assignee: hub-person\nagents:\n  hub-fix:\n    runner: command\n    command: \"true\"\nagent:\n  disk_gate:\n    min_free_gb: 7\n  provider_gate:\n    max_parallel_jobs: 3\n  job_history:\n    keep_days: 14\n").unwrap();
    std::fs::write(app.join("config.yml"), "instance: ../hub\ndefault:\n  reporter: app-person\n").unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(HOME_FILE), "default:\n  assignee: home-person\n  priority: Low\n").unwrap();

    let output = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(root.join("app"))
        .env("HOME", home.path())
        .env("LOTAR_IGNORE_HOME_CONFIG", "0")
        .env_remove("LOTAR_INSTANCE_DIR")
        .args(["config", "show", "--explain"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8_lossy(&output);
    assert!(stdout.contains("Instance config:"), "names the instance's config file\n{stdout}");
    assert!(stdout.contains("assignee: hub-person # (instance)"), "the instance's value wins over home, labelled\n{stdout}");
    assert!(stdout.contains("agents:\n  hub-fix: { runner: command } # (instance)"), "the instance's profile, labelled\n{stdout}");
    assert!(stdout.contains("priority: Low # (home)"), "home fills what neither sets\n{stdout}");
    assert!(stdout.contains("reporter: app-person # (global)"), "the folder's own value wins\n{stdout}");
    for (gate, value) in [("disk_gate", "min_free_gb: 7"), ("provider_gate", "max_parallel_jobs: 3"), ("job_history", "keep_days: 14")] {
        let block = stdout.split(&format!("  {gate}: # (instance)\n")).nth(1).unwrap_or_else(|| panic!("{gate} labelled instance\n{stdout}"));
        assert!(block.lines().take_while(|line| line.starts_with("    ")).any(|line| line.trim() == value), "{gate} shows {value}\n{stdout}");
    }

    let output = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(root.join("app"))
        .env("HOME", home.path())
        .env("LOTAR_IGNORE_HOME_CONFIG", "0")
        .env_remove("LOTAR_INSTANCE_DIR")
        .args(["--format", "json", "config", "show"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let payload: serde_json::Value = serde_json::from_slice(&output).unwrap();
    for key in ["agent.disk_gate", "agent.provider_gate", "agent.job_history"] {
        assert_eq!(payload["sources"][key], "instance", "{key} credited to the instance: {payload}");
    }
}

/// DEV-1310: a profile name that needs quoting renders as a valid YAML key,
/// still labelled with its source.
#[test]
fn config_show_quotes_agent_profile_names_that_need_it() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let hub = root.join("hub/.tasks");
    let app = root.join("app/.tasks");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(hub.join("config.yml"), "agents:\n  \"team: fix\":\n    runner: command\n    command: \"true\"\n").unwrap();
    std::fs::write(app.join("config.yml"), "instance: ../hub\n").unwrap();
    let home = tempfile::tempdir().unwrap();

    let output = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(root.join("app"))
        .env("HOME", home.path())
        .env_remove("LOTAR_INSTANCE_DIR")
        .args(["config", "show", "--explain"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8_lossy(&output);
    let yaml = stdout.split_once("---\n").map(|(_, rest)| rest).unwrap_or_else(|| panic!("YAML document\n{stdout}"));
    let line = yaml.lines().find(|line| line.contains("team: fix")).unwrap_or_else(|| panic!("the profile's line\n{stdout}"));
    assert!(line.ends_with("# (instance)"), "labelled with its source\n{stdout}");
    let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap_or_else(|err| panic!("valid YAML: {err}\n{stdout}"));
    assert_eq!(parsed["agents"]["team: fix"]["runner"], "command", "the original key\n{stdout}");
}

/// DEV-1348: a folder that only names an instance takes its agent profiles,
/// not the merge checks, port and address of the instance's own repository.
#[test]
fn a_folder_that_names_an_instance_does_not_take_its_merge_or_server() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let hub = root.join("hub/.tasks");
    let app = root.join("app/.tasks");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(
        hub.join("config.yml"),
        "server:\n  port: 4567\n  public_url: https://hub.example.net\nagents:\n  hub-fix:\n    runner: command\n    command: \"true\"\nagent:\n  merge:\n    push: true\n    checks: [npm run -s check]\n",
    )
    .unwrap();
    std::fs::write(app.join("config.yml"), "instance: ../hub\n").unwrap();
    let home = tempfile::tempdir().unwrap();

    let output = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(root.join("app"))
        .env("HOME", home.path())
        .env("LOTAR_IGNORE_HOME_CONFIG", "0")
        .env_remove("LOTAR_INSTANCE_DIR")
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_PORT")
        .args(["--format", "json", "config", "show"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let payload: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let config = &payload["config"];
    assert!(config["agent_profiles"]["hub-fix"].is_object(), "the instance's profile still applies: {payload}");
    assert!(config["agent_merge"].is_null(), "no merge from the instance: {payload}");
    assert!(config["server_public_url"].is_null(), "no public_url from the instance: {payload}");
    assert_ne!(config["server_port"], 4567, "no port from the instance: {payload}");
    for key in ["agent.merge", "server.public_url", "server.port"] {
        assert_ne!(payload["sources"][key], "instance", "{key} not credited to the instance: {payload}");
    }
}

/// DEV-1369: config show gives a profile with `extends` or `abstract` as
/// written and as resolved, without `env`; a cycle fails `config validate`.
/// DEV-1376: the written view keeps keys written at their default.
#[test]
fn config_show_gives_extends_written_and_resolved() {
    let fixtures = TestFixtures::new();
    let tasks = fixtures.get_temp_path().join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(
        tasks.join("config.yml"),
        "agents:\n  headless:\n    abstract: true\n    runner: claude\n    effort: medium\n    env: { SECRET: hidden }\n  review:\n    extends: headless\n    model: opus\n    light: false\n    args: []\n    env: {}\n  fix: codex\n",
    )
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(fixtures.get_temp_path())
            .env("HOME", home.path())
            .env_remove("LOTAR_INSTANCE_DIR")
            .env_remove("LOTAR_TASKS_DIR")
            .args(args)
            .output()
            .unwrap()
    };

    let output = run(&["config", "show"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(!stdout.contains("hidden"), "env stays out\n{stdout}");
    let yaml = stdout.split_once("---\n").map(|(_, rest)| rest).unwrap_or_else(|| panic!("YAML document\n{stdout}"));
    let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap_or_else(|err| panic!("valid YAML: {err}\n{stdout}"));
    let review = &parsed["agents"]["review"];
    assert_eq!(review["written"]["extends"], "headless", "{stdout}");
    assert!(review["written"].get("runner").is_none(), "as written\n{stdout}");
    assert_eq!(review["written"]["light"], false, "a key written at its default\n{stdout}");
    assert_eq!(review["written"]["args"], serde_yaml_ng::Value::Sequence(Vec::new()), "{stdout}");
    assert!(review["written"].get("env").is_none(), "env stays out\n{stdout}");
    assert!(review["resolved"].get("light").is_none(), "resolved as before\n{stdout}");
    assert_eq!(review["resolved"]["runner"], "claude", "{stdout}");
    assert_eq!(review["resolved"]["model"], "opus", "{stdout}");
    assert_eq!(review["resolved"]["effort"], "medium", "{stdout}");
    assert_eq!(parsed["agents"]["headless"]["written"]["abstract"], true, "{stdout}");
    assert_eq!(parsed["agents"]["fix"]["runner"], "codex", "a profile without extends as before\n{stdout}");

    let output = run(&["config", "show", "--format", "json"]);
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(payload["config"]["agent_profiles"].get("headless").is_none(), "{payload}");
    assert_eq!(payload["config"]["agent_profiles"]["review"]["runner"], "claude", "{payload}");
    assert_eq!(payload["config"]["agent_profiles_written"]["review"]["extends"], "headless", "{payload}");
    assert_eq!(payload["config"]["agent_profiles_written"]["review"]["light"], false, "{payload}");
    assert_eq!(payload["config"]["agent_profiles_written"]["review"]["args"], serde_json::json!([]), "{payload}");
    assert!(payload["config"]["agent_profiles"]["review"].get("light").is_none(), "{payload}");

    std::fs::write(tasks.join("config.yml"), "agents:\n  a:\n    extends: b\n  b:\n    extends: a\n").unwrap();
    let output = run(&["config", "validate"]);
    let all = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success(), "{all}");
    assert!(all.contains("agents.a.extends: a cycle: a -> b -> a"), "{all}");
}

/// DEV-1369: an abstract profile can't be assigned.
#[test]
fn an_abstract_profile_is_not_assignable() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .env("HOME", home.path())
            .env_remove("LOTAR_INSTANCE_DIR")
            .env_remove("LOTAR_TASKS_DIR")
            .args(args)
            .output()
            .unwrap()
    };
    let added = run(&["add", "First", "--project", "TEST"]);
    assert!(added.status.success(), "{}", String::from_utf8_lossy(&added.stderr));
    let tasks = root.join(".tasks");
    let config = std::fs::read_to_string(tasks.join("config.yml")).unwrap_or_default();
    std::fs::write(tasks.join("config.yml"), format!("{config}\nagents:\n  base:\n    abstract: true\n    runner: claude\n  fix:\n    extends: base\n"))
        .unwrap();

    let refused = run(&["assignee", "TEST-1", "@base"]);
    let all = format!("{}{}", String::from_utf8_lossy(&refused.stdout), String::from_utf8_lossy(&refused.stderr));
    assert!(!refused.status.success(), "{all}");
    assert!(all.contains("abstract agent profile"), "{all}");
    let assigned = run(&["assignee", "TEST-1", "@fix", "--dry-run"]);
    assert!(assigned.status.success(), "{}", String::from_utf8_lossy(&assigned.stderr));
}

/// DEV-1369: a project profile may extend a global one; `config show
/// --project` lists both, and a global write that removes the parent or
/// leaves a profile without a runner is refused, naming the profile.
#[test]
fn a_project_profile_extends_a_global_one() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let output = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(root)
            .env("HOME", home.path())
            .env_remove("LOTAR_INSTANCE_DIR")
            .env_remove("LOTAR_TASKS_DIR")
            .args(args)
            .output()
            .unwrap();
        let all = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        (output.status.success(), all)
    };
    let (added, all) = run(&["add", "First", "--project", "TEST"]);
    assert!(added, "{all}");
    let tasks = root.join(".tasks");
    let append = |path: std::path::PathBuf, text: &str| {
        let config = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(path, format!("{config}\n{text}")).unwrap();
    };
    append(tasks.join("config.yml"), "agents:\n  base:\n    abstract: true\n    runner: claude\n");
    append(tasks.join("TEST/config.yml"), "agents:\n  child:\n    extends: base\n    model: opus\n");

    // The normal view lists what the project sets, --full the global profiles too.
    for (view, full) in [(&["config", "show", "--project", "TEST"][..], false), (&["config", "show", "--project", "TEST", "--full"][..], true)] {
        let (ok, all) = run(view);
        assert!(ok, "{all}");
        let yaml = all.split_once("---\n").map(|(_, rest)| rest).unwrap_or_else(|| panic!("YAML document\n{all}"));
        let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap_or_else(|err| panic!("valid YAML: {err}\n{all}"));
        assert_eq!(parsed["agents"]["child"]["resolved"]["runner"], "claude", "{view:?}\n{all}");
        assert_eq!(parsed["agents"]["base"]["written"]["abstract"].as_bool(), full.then_some(true), "{view:?}\n{all}");
    }

    let (ok, all) = run(&["config", "set", "agents", "{fix: claude}", "--global"]);
    assert!(!ok, "removing the parent breaks TEST\n{all}");
    assert!(all.contains("agents.child.extends"), "{all}");
    let (ok, all) = run(&["config", "set", "agents", "{base: {abstract: true, runner: claude}, no-runner: {model: test}}", "--global"]);
    assert!(!ok, "{all}");
    assert!(all.contains("agents.no-runner: no runner"), "{all}");
    assert!(std::fs::read_to_string(tasks.join("config.yml")).unwrap().contains("base:"), "nothing written");
}

/// DEV-1368: `config show` lists `agent.models`, and a name its
/// `LOTAR_MODEL_<NAME>` variable overrides shows that model and variable.
#[test]
fn config_show_lists_model_names_and_their_env_override() {
    let fixtures = TestFixtures::new();
    let tasks = fixtures.get_temp_path().join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), "agent:\n  models:\n    sol: gpt-6.2-sol\n    opus: {default: claude-opus-5-5, t3: \"claude-opus-5-5[1m]\"}\n")
        .unwrap();

    std::fs::create_dir_all(tasks.join("TEST")).unwrap();
    std::fs::write(tasks.join("TEST/config.yml"), "project:\n  name: Test\n").unwrap();
    let show = |args: &[&str]| {
        let output = crate::common::lotar_cmd()
            .unwrap()
            .current_dir(fixtures.get_temp_path())
            .env("LOTAR_MODEL_SOL", "gpt-7-sol")
            .args(["config", "show"])
            .args(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        String::from_utf8_lossy(&output).into_owned()
    };
    // Global and project scope, with and without --explain, agree.
    for args in [&["--explain"][..], &["--project", "TEST", "--full", "--explain"]] {
        let stdout = show(args);
        assert!(stdout.contains("  models:\n"), "{args:?}: {stdout}");
        assert!(stdout.contains(r#"    opus: {"default":"claude-opus-5-5","t3":"claude-opus-5-5[1m]"} # (global)"#), "{args:?}: {stdout}");
        assert!(stdout.contains("    sol: gpt-7-sol # (env LOTAR_MODEL_SOL)"), "{args:?}: {stdout}");
    }
    let plain = show(&[]);
    assert!(plain.contains("    sol: gpt-7-sol # (LOTAR_MODEL_SOL)"), "plain output names the variable: {plain}");
    for args in [&["--format", "json"][..], &["--project", "TEST", "--full", "--format", "json"]] {
        let payload: serde_json::Value = serde_json::from_str(&show(args)).unwrap();
        assert_eq!(payload["config"]["agent_models"]["sol"], "gpt-7-sol", "{args:?}: {payload}");
        assert_eq!(payload["sources"]["agent.models.sol"], "env LOTAR_MODEL_SOL", "{args:?}: {payload}");
    }
}

/// DEV-1702: `config show` prints every value `--config` sets, over env and
/// the files and also when it equals the default, and credits it to `cli`.
#[test]
fn config_show_prints_the_values_config_overrides_set() {
    let fixtures = TestFixtures::new();
    let tasks = fixtures.get_temp_path().join(".tasks");
    std::fs::create_dir_all(tasks.join("ENG")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  assignee: file-person\n  reporter: file-person\n").unwrap();
    std::fs::write(tasks.join("ENG/config.yml"), "default:\n  priority: Low\nagents:\n  fix:\n    runner: codex\n").unwrap();
    let show = |overrides: &[&str], args: &[&str]| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(fixtures.get_temp_path()).env("LOTAR_DEFAULT_REPORTER", "env-person");
        for setting in overrides {
            cmd.args(["--config", setting]);
        }
        let output = cmd.args(["config", "show"]).args(args).assert().success().get_output().stdout.clone();
        String::from_utf8(output).unwrap()
    };

    for (setting, line) in [
        ("default.project=ENG", "project: ENG # (cli)"),
        ("default.priority=High", "priority: High # (cli)"),
        ("default.priority=Medium", "priority: Medium # (cli)"),
        ("default.reporter=cli-person", "reporter: cli-person # (cli)"),
        ("default.reporter=env-person", "reporter: env-person # (cli)"),
        ("default.assignee=file-person", "assignee: file-person # (cli)"),
        ("issue.tags=a,b", "tags: # (cli)"),
        ("server.public_url=https://tasks.example.com", "public_url: https://tasks.example.com # (cli)"),
        ("agent.memory_gate.settle_seconds=5", "memory_gate: # (cli)"),
        ("agent_worktree_enabled=true", "enabled: true # (cli)"),
        ("agents={fix: {runner: command, command: 'true'}}", "fix: { runner: command } # (cli)"),
        ("sprints_defaults_length=2w", "length: 2w # (cli)"),
        ("sprints_notifications_enabled=false", "enabled: false # (cli)"),
        ("sprints_notifications_enabled=true", "enabled: true # (cli)"),
    ] {
        let explained = show(&[setting], &["--explain"]);
        assert!(explained.contains(line), "{setting}: {explained}");
        let plain = show(&[setting], &[]);
        assert!(plain.contains(line.trim_end_matches(" # (cli)")), "{setting}: {plain}");
    }

    // Together, and in the project's view over the project's own value.
    let shown = show(&["default.project=ENG", "default.priority=High"], &[]);
    assert!(shown.contains("project: ENG") && shown.contains("priority: High"), "{shown}");
    let shown = show(&["default.priority=High"], &["--project", "ENG", "--explain"]);
    assert!(shown.contains("priority: High # (cli)"), "{shown}");
    let shown = show(&["agents={fix: {runner: command, command: 'true'}}"], &["--project", "ENG", "--explain"]);
    assert!(shown.contains("fix: { runner: command } # (cli)"), "{shown}");
    // A blank list leaves the file's in effect, credited to the file.
    std::fs::write(tasks.join("config.yml"), "default:\n  assignee: file-person\n  tags: [kept]\n").unwrap();
    let shown = show(&["default.tags="], &["--explain"]);
    assert!(shown.contains("tags: # (global)\n    - kept"), "{shown}");
    // What `--config` doesn't set keeps its source.
    let shown = show(&["default.priority=High"], &["--explain"]);
    assert!(shown.contains("assignee: file-person # (global)") && shown.contains("reporter: env-person # (env)"), "{shown}");
}
