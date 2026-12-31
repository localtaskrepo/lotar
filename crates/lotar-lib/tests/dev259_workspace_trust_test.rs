//! DEV-259: commands from repository files (automation `run`, agent
//! profiles in repo config) only run after the workspace is trusted.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::env_mutex::EnvVarGuard;
use lotar::config::AgentConfigExt;
use predicates::prelude::*;

struct TrustEnv {
    fixtures: TestFixtures,
    trust_file: std::path::PathBuf,
    _trust_all: EnvVarGuard,
    _trust_file: EnvVarGuard,
    _tasks: EnvVarGuard,
}

impl TrustEnv {
    fn new() -> Self {
        let fixtures = TestFixtures::new();
        let trust_file = fixtures.get_temp_path().join("home-trust.yml");
        let _trust_all = EnvVarGuard::clear("LOTAR_TRUST_ALL");
        let _trust_file = EnvVarGuard::set("LOTAR_TRUST_FILE", &trust_file.to_string_lossy());
        let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_string_lossy().as_ref());
        Self { fixtures, trust_file, _trust_all, _trust_file, _tasks }
    }

    fn root(&self) -> &std::path::Path {
        self.fixtures.get_temp_path()
    }

    fn lotar(&self) -> assert_cmd::Command {
        let mut cmd = common::lotar_cmd().unwrap();
        cmd.current_dir(self.root()).env_remove("LOTAR_TRUST_ALL").env("LOTAR_TRUST_FILE", &self.trust_file).env("LOTAR_TEST_SILENT", "1");
        cmd
    }

    fn timeline(&self, id: &str) -> String {
        let out = self.lotar().args(["task", "timeline", id]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn write_rule(&self, marker: &std::path::Path) {
        std::fs::write(
            self.fixtures.tasks_root.join("automation.yml"),
            format!("automation:\n  rules:\n    - name: mark\n      on:\n        created:\n          run: \"touch {}\"\n", marker.display()),
        )
        .unwrap();
    }
}

#[test]
fn repository_run_commands_wait_for_trust() {
    let env = TrustEnv::new();
    let marker = env.root().join("RAN");
    env.write_rule(&marker);

    env.lotar().args(["add", "untrusted", "--project=TRU"]).assert().success().stderr(predicate::str::contains("lotar trust"));
    assert!(!marker.exists(), "an untrusted rule must not run");

    env.lotar().args(["trust", "--status"]).assert().success().stdout(predicate::str::contains("rule 'mark' on created runs touch"));
    env.lotar().arg("trust").assert().success();
    env.lotar().args(["add", "trusted", "--project=TRU"]).assert().success();
    assert!(marker.exists(), "a trusted rule runs");
    std::fs::remove_file(&marker).unwrap();

    // A change from outside LoTaR (a pull, a merge) needs trust again.
    let other = env.root().join("OTHER");
    env.write_rule(&other);
    env.lotar().args(["add", "changed", "--project=TRU"]).assert().success().stderr(predicate::str::contains("changed since you last trusted"));
    assert!(!other.exists(), "a changed rule must not run before re-trust");

    env.lotar().args(["trust", "--revoke"]).assert().success();
    env.lotar().args(["--format", "json", "trust", "--status"]).assert().success().stdout(predicate::str::contains("\"state\":\"untrusted\""));
}

#[test]
fn lotar_writes_keep_a_trusted_workspace_trusted() {
    let env = TrustEnv::new();
    let marker = env.root().join("RAN");
    env.write_rule(&marker);
    let tasks = env.fixtures.tasks_root.clone();
    use lotar::trust::{TrustService, TrustState};

    // An untrusted workspace stays untrusted through LoTaR's own writes.
    let yaml = format!("automation:\n  rules:\n    - name: mark2\n      on:\n        created:\n          run: \"touch {}\"\n", marker.display());
    lotar::services::automation_service::AutomationService::set(&tasks, None, &yaml).unwrap();
    assert_eq!(TrustService::state(&tasks), TrustState::Untrusted);

    TrustService::trust(&tasks).unwrap();
    let yaml = yaml.replace("mark2", "mark3");
    lotar::services::automation_service::AutomationService::set(&tasks, None, &yaml).unwrap();
    assert_eq!(TrustService::state(&tasks), TrustState::Trusted, "edits through LoTaR keep the trust");

    // Config writes reach the trust through lotar-core's write hook (DEV-1210).
    let mut config = lotar::config::persistence::load_global_config(Some(&tasks)).unwrap_or_default();
    config.agent_mut().agent_merge = Some(lotar::config::types::AgentMergeConfig { checks: vec!["true".into()], ..Default::default() });
    lotar::config::operations::save_global_config(&tasks, &config).unwrap();
    assert!(TrustService::sources(&tasks).iter().any(|source| source.kind == "merge"), "the merge checks are a command source");
    assert_eq!(TrustService::state(&tasks), TrustState::Trusted, "config edits through LoTaR keep the trust");
}

#[test]
fn a_trust_record_from_an_older_build_stays_trusted() {
    let env = TrustEnv::new();
    env.write_rule(&env.root().join("RAN"));
    env.lotar().arg("trust").assert().success();
    let record = std::fs::read_to_string(&env.trust_file).unwrap();
    assert!(record.contains("kinds:"), "lotar trust lists the kinds it covers: {record}");

    // The record as builds before DEV-716 wrote it: no `kinds:`.
    let legacy: String =
        record.lines().filter(|line| !line.contains("kinds:") && !line.trim_start().starts_with("- ")).map(|line| format!("{line}\n")).collect();
    assert!(!legacy.contains("kinds"), "{legacy}");
    std::fs::write(&env.trust_file, legacy).unwrap();
    env.lotar().args(["--format", "json", "trust", "--status"]).assert().success().stdout(predicate::str::contains("\"state\":\"trusted\""));

    env.write_rule(&env.root().join("OTHER"));
    env.lotar().args(["--format", "json", "trust", "--status"]).assert().success().stdout(predicate::str::contains("\"state\":\"changed\""));

    // What `lotar trust` records with every kind set is trusted right away.
    env.fixtures.create_config_in_dir(
        &env.fixtures.tasks_root,
        "agents:\n  bot:\n    runner: command\n    command: sh\nagent:\n  merge:\n    checks: [npm test]\n  worktree:\n    waiting_run: [cargo, clean]\n",
    );
    env.lotar().arg("trust").assert().success();
    env.lotar().args(["--format", "json", "trust", "--status"]).assert().success().stdout(predicate::str::contains("\"state\":\"trusted\""));
}

#[test]
fn repository_agent_profiles_wait_for_trust() {
    let env = TrustEnv::new();
    let marker = env.root().join("AGENT_RAN");
    env.fixtures.create_config_in_dir(
        &env.fixtures.tasks_root,
        &format!("default:\n  project: TEST\nagents:\n  stub:\n    runner: command\n    command: sh\n    args: ['-c', 'touch \"{}\"']\n", marker.display()),
    );
    env.lotar().args(["add", "agent task"]).assert().success();

    env.lotar().args(["agent", "run", "TEST-1", "go", "--agent", "stub", "--wait"]).assert().failure().stderr(predicate::str::contains("agent profile 'stub'"));
    assert!(!marker.exists());

    env.lotar().arg("trust").assert().success();
    env.lotar().args(["agent", "run", "TEST-1", "go", "--agent", "stub", "--wait"]).assert().success();
    assert!(marker.exists(), "a trusted profile runs");
}

#[test]
fn a_skipped_run_command_is_reported_on_the_ticket() {
    let env = TrustEnv::new();
    let marker = env.root().join("RAN");
    std::fs::write(
        env.fixtures.tasks_root.join("automation.yml"),
        format!(
            "automation:\n  rules:\n    - name: relay\n      on:\n        created:\n          set:\n            priority: High\n          run: \"touch {}\"\n",
            marker.display()
        ),
    )
    .unwrap();

    env.lotar().args(["add", "untrusted", "--project=TRU"]).assert().success().stderr(predicate::str::contains("Automation rule 'relay' skipped on TRU-1"));
    assert!(!marker.exists(), "an untrusted rule must not run");

    let task = std::fs::read_to_string(env.fixtures.tasks_root.join("TRU").join("1.yml")).unwrap();
    assert!(task.contains("priority: High"), "the rule's set still applies: {task}");
    // A status note: the ticket's event log says it, outside git; the ticket file doesn't change (DEV-1027).
    assert!(!task.contains("skipped on TRU-1"), "no comment in the ticket file: {task}");
    let timeline = env.timeline("TRU-1");
    assert!(timeline.contains("event    automation") && timeline.contains("Automation rule 'relay' skipped on TRU-1"), "{timeline}");
    assert!(timeline.contains("lotar trust"), "the note says how to trust: {timeline}");
}

/// DEV-717: `lotar trust` runs what it skipped while untrusted, as it would
/// have run then, unless the rule's `run` changed since; it lists both.
#[test]
fn lotar_trust_runs_the_runs_it_skipped() {
    let env = TrustEnv::new();
    let kept = env.root().join("KEPT");
    let changed = env.root().join("CHANGED");
    let rules = |changed_run: &str| {
        format!(
            "automation:\n  rules:\n    - name: relay\n      on:\n        created:\n          run: \"echo $LOTAR_TICKET_ID >> {}\"\n    - name: edited\n      on:\n        created:\n          run: \"{changed_run}\"\n",
            kept.display()
        )
    };
    std::fs::write(env.fixtures.tasks_root.join("automation.yml"), rules(&format!("touch {}", changed.display()))).unwrap();

    env.lotar().args(["add", "untrusted", "--project=TRU"]).assert().success().stderr(predicate::str::contains("`lotar trust` runs it then"));
    assert!(!kept.exists() && !changed.exists(), "an untrusted rule must not run");

    // The second rule's run changes before the owner trusts the repository.
    std::fs::write(env.fixtures.tasks_root.join("automation.yml"), rules(&format!("touch {}.new", changed.display()))).unwrap();
    let out = env.lotar().args(["--format", "json", "trust"]).assert().success().get_output().stdout.clone();
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let runs: Vec<(&str, &str, &str)> = json["skipped_runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| (run["ticket"].as_str().unwrap(), run["rule"].as_str().unwrap(), run["result"].as_str().unwrap()))
        .collect();
    assert_eq!(runs, vec![("TRU-1", "relay", "ran"), ("TRU-1", "edited", "rule_changed")], "{json}");
    assert_eq!(std::fs::read_to_string(&kept).unwrap().trim(), "TRU-1", "the skipped run ran with the ticket's values");
    assert!(!changed.exists(), "a changed rule's old run doesn't run");

    let task = std::fs::read_to_string(env.fixtures.tasks_root.join("TRU").join("1.yml")).unwrap();
    assert!(!task.contains("after `lotar trust`"), "status notes stay out of the ticket file: {task}");
    let timeline = env.timeline("TRU-1");
    assert!(timeline.contains("Automation rule 'relay' ran on TRU-1 after `lotar trust`"), "{timeline}");
    assert!(timeline.contains("Automation rule 'edited' didn't run on TRU-1 after `lotar trust`"), "{timeline}");

    // Each skipped run is handled once.
    env.lotar().arg("trust").assert().success().stdout(predicate::str::contains("skipped while untrusted").not());
    assert_eq!(std::fs::read_to_string(&kept).unwrap().trim(), "TRU-1");
}

/// DEV-2458: the comment on a skipped run whose program is missing says which
/// PATH was searched, not its folders: the ticket is shared, they are private.
#[test]
fn a_replayed_run_that_cannot_start_keeps_the_path_folders_private() {
    let env = TrustEnv::new();
    let mut rules = String::from("automation:\n  rules:\n");
    for wait in [true, false] {
        for (name, own_path) in [("inherited", ""), ("own", ", env: { PATH: /sentinel-own }")] {
            rules += &format!("    - {{ name: {name}-{wait}, on: {{ created: {{ run: {{ command: nosuchprog, wait: {wait}{own_path} }} }} }} }}\n");
        }
    }
    std::fs::write(env.fixtures.tasks_root.join("automation.yml"), rules).unwrap();
    env.lotar().args(["add", "untrusted", "--project=TRU"]).assert().success();

    let path = format!("/sentinel-inherited:{}", std::env::var("PATH").unwrap_or_default());
    let trust = env.lotar().env("PATH", path).args(["--format", "json", "trust"]).assert().success().get_output().clone();
    let json: serde_json::Value = serde_json::from_slice(&trust.stdout).unwrap();
    let task = std::fs::read_to_string(env.fixtures.tasks_root.join("TRU").join("1.yml")).unwrap();
    let task: serde_json::Value = serde_yaml_ng::from_str(&task).unwrap();
    let comments: Vec<&str> = task["comments"].as_array().unwrap().iter().map(|comment| comment["text"].as_str().unwrap()).collect();

    let cwd = env.root().canonicalize().unwrap();
    for wait in [true, false] {
        for (name, whose) in [("inherited", "this lotar's"), ("own", "the command's")] {
            let rule = format!("'{name}-{wait}'");
            let comment = comments.iter().find(|text| text.contains(&rule)).unwrap_or_else(|| panic!("no comment for {rule}: {comments:?}"));
            assert!(comment.contains("could not start `nosuchprog` in ") && comment.contains(cwd.file_name().unwrap().to_str().unwrap()), "{comment}");
            assert!(comment.ends_with(&format!(": `nosuchprog` is not on {whose} PATH")), "{comment}");
        }
    }
    // Beside these, `lotar trust` lists the rules it trusts, with the PATH they set themselves.
    let shown = format!("{task}{}{}", json["skipped_runs"], String::from_utf8_lossy(&trust.stderr));
    assert!(!shown.contains("/sentinel-"), "{shown}");
}
