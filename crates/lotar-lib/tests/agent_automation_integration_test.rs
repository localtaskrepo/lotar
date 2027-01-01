#![cfg(unix)]
use lotar::utils::time;

use crate::common;
use common::TestFixtures;
use common::git::git;
use lotar::api_types::{AgentJobCreateRequest, TaskCreate, TaskUpdate};
use lotar::services::agent_job_service::{AgentJobService, AgentOrchestratorMode};
use lotar::services::agent_queue_service::AgentQueueService;
use lotar::services::automation_service::{AutomationEvent, AutomationJobContext, AutomationService};
use lotar::services::sprint_service::SprintService;
use lotar::services::task_service::{TaskService, TaskUpdateContext};
use lotar::storage::sprint::{Sprint, SprintActual, SprintTaskEntry};
use serde_yaml_ng::Value as YamlValue;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use std::sync::{LazyLock, Mutex, MutexGuard};
#[cfg(unix)]
use std::thread::sleep;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
fn write_stub_agent_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("write stub agent script");
    let mut perms = fs::metadata(&path).expect("stat stub agent script").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod stub agent script");
    path
}

#[cfg(unix)]
static AGENT_TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[cfg(unix)]
fn lock_agent_tests() -> MutexGuard<'static, ()> {
    AGENT_TEST_LOCK.lock().expect("lock agent tests")
}

fn enable_server_mode() {
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
}

/// A repository with the agent tests' identity and a first commit.
#[cfg(unix)]
fn init_git_repository(root: &Path) {
    fs::write(root.join("README.md"), "test repo\n").expect("write repo file");
    git(root, &["init"]);
    for (key, value) in [("user.name", "Agent Tests"), ("user.email", "agent-tests@example.com"), ("commit.gpgsign", "false")] {
        git(root, &["config", key, value]);
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "Initial commit"]);
}

/// Set up a project the way users do, with `lotar init --workflow`, then
/// point each agent profile at a stub script.
#[cfg(unix)]
fn install_template_workflow(fixtures: &TestFixtures, prefix: &str, template: &str, agent_commands: &[(&str, &Path)]) {
    let output = common::lotar_cmd()
        .expect("lotar cmd")
        .current_dir(fixtures.get_temp_path())
        .env("LOTAR_TEST_SILENT", "1")
        .args(["init", "--yes", &format!("--project={prefix}"), &format!("--prefix={prefix}"), &format!("--workflow={template}")])
        .output()
        .expect("run lotar init");
    assert!(output.status.success(), "init failed: {}", String::from_utf8_lossy(&output.stderr));

    let config_path = fixtures.tasks_root.join(prefix).join("config.yml");
    let mut config: YamlValue = serde_yaml_ng::from_str(&fs::read_to_string(&config_path).expect("read config")).expect("parse config");
    for (agent_name, command_path) in agent_commands {
        let profile =
            config["agents"].get_mut(*agent_name).and_then(YamlValue::as_mapping_mut).unwrap_or_else(|| panic!("template defines agent {agent_name}"));
        profile.insert(YamlValue::String("runner".to_string()), YamlValue::String("command".to_string()));
        profile.insert(YamlValue::String("command".to_string()), YamlValue::String(command_path.to_string_lossy().to_string()));
    }
    fs::write(&config_path, serde_yaml_ng::to_string(&config).expect("serialize config")).expect("write config");
}

#[cfg(unix)]
fn automation_yaml_for(agent: &str) -> String {
    format!(
        "automation:\n  rules:\n    - name: Agent lifecycle\n      when:\n        assignee: \"@{agent}\"\n      on:\n        job_start:\n          set:\n            status: InProgress\n        complete:\n          set:\n            status: NeedsReview\n            assignee: \"@assignee_or_reporter\"\n          add:\n            tags: [agent-success]\n        error:\n          set:\n            assignee: \"@reporter\"\n          add:\n            tags: [agent-error]\n        cancel:\n          set:\n            assignee: \"@reporter\"\n          add:\n            tags: [agent-cancel]\n"
    )
}

#[cfg(unix)]
fn job_for_ticket(ticket_id: &str) -> lotar::api_types::AgentJob {
    AgentJobService::list_jobs().into_iter().find(|job| job.ticket_id == ticket_id).expect("job queued")
}

#[cfg(unix)]
/// The least any wait below allows. Waits end as soon as the state is reached; the floor only keeps a busy machine
/// from failing the multi-phase pipelines (DEV-503: they needed 10 to 16 s at a load average of 12).
const WAIT_FLOOR_MS: u64 = 30_000;

/// For a wait that must see a job end however busy the machine is: it ends when the job does and the limit only
/// catches a hang (DEV-743: a merge job outlasted the floor at a load average of 38).
#[cfg(unix)]
const JOB_END_LIMIT_MS: u64 = 300_000;

fn wait_for_job_status(job_id: &str, status: &str, timeout_ms: u64) -> bool {
    let timeout_ms = timeout_ms.max(WAIT_FLOOR_MS);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(timeout_ms) {
        if let Some(job) = AgentJobService::get_job(job_id)
            && job.status == status
        {
            return true;
        }
        sleep(Duration::from_millis(50));
    }
    false
}

/// Wait until `path` holds content satisfying `is_complete`, bounded by
/// `deadline`. Polling for content - not mere file existence - closes the
/// partial-write window: a shell `echo done > marker` creates the marker
/// empty before writing, which an exists-only poll can mistake for the
/// command having finished. On timeout, reports the observed file state so
/// a wrong or missing terminal value fails diagnosably instead of as an
/// empty read.
#[cfg(unix)]
fn wait_for_file_content(path: &Path, deadline: Instant, awaited: &str, is_complete: impl Fn(&str) -> bool) -> Result<String, String> {
    let start = Instant::now();
    loop {
        if let Ok(content) = fs::read_to_string(path)
            && is_complete(&content)
        {
            return Ok(content);
        }
        if Instant::now() >= deadline {
            let exists = path.exists();
            let current = fs::read_to_string(path).unwrap_or_else(|err| format!("<unreadable: {err}>"));
            return Err(format!(
                "timed out after {:.1}s waiting for {} at {}: file exists: {exists}, content: {:?}",
                start.elapsed().as_secs_f64(),
                awaited,
                path.display(),
                current
            ));
        }
        sleep(Duration::from_millis(50));
    }
}

#[cfg(unix)]
fn wait_for_completed_jobs(ticket_id: &str, expected: usize, timeout_ms: u64) -> Vec<lotar::api_types::AgentJob> {
    let timeout_ms = timeout_ms.max(WAIT_FLOOR_MS);
    let start = Instant::now();
    let mut latest = Vec::new();
    while start.elapsed() < Duration::from_millis(timeout_ms) {
        let jobs: Vec<_> = AgentJobService::list_jobs().into_iter().filter(|job| job.ticket_id == ticket_id).collect();
        if jobs.len() == expected && jobs.iter().all(|job| job.status == "completed") {
            return jobs;
        }
        latest = jobs;
        sleep(Duration::from_millis(50));
    }
    latest
}

#[cfg(unix)]
fn wait_for_ticket_jobs<F>(ticket_id: &str, timeout_ms: u64, predicate: F) -> Vec<lotar::api_types::AgentJob>
where
    F: Fn(&[lotar::api_types::AgentJob]) -> bool,
{
    let timeout_ms = timeout_ms.max(WAIT_FLOOR_MS);
    let start = Instant::now();
    let mut latest = Vec::new();
    while start.elapsed() < Duration::from_millis(timeout_ms) {
        let jobs: Vec<_> = AgentJobService::list_jobs().into_iter().filter(|job| job.ticket_id == ticket_id).collect();
        if predicate(&jobs) {
            return jobs;
        }
        latest = jobs;
        sleep(Duration::from_millis(50));
    }
    latest
}

#[cfg(unix)]
fn wait_for_task_status(storage: &lotar::Storage, ticket_id: &str, status: &str, timeout_ms: u64) -> bool {
    let timeout_ms = timeout_ms.max(WAIT_FLOOR_MS);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(timeout_ms) {
        if let Ok(task) = TaskService::get(storage, ticket_id, None)
            && task.status.as_str() == status
        {
            return true;
        }
        sleep(Duration::from_millis(50));
    }
    false
}

#[cfg(unix)]
fn wait_for_task_state(storage: &lotar::Storage, ticket_id: &str, status: &str, assignee: Option<&str>, timeout_ms: u64) -> Option<lotar::api_types::TaskDTO> {
    wait_for_task(storage, ticket_id, timeout_ms, |task| task.status.as_str() == status && assignee.is_none_or(|value| task.assignee.as_deref() == Some(value)))
}

#[cfg(unix)]
fn wait_for_task<F>(storage: &lotar::Storage, ticket_id: &str, timeout_ms: u64, predicate: F) -> Option<lotar::api_types::TaskDTO>
where
    F: Fn(&lotar::api_types::TaskDTO) -> bool,
{
    let timeout_ms = timeout_ms.max(WAIT_FLOOR_MS);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(timeout_ms) {
        if let Ok(task) = TaskService::get(storage, ticket_id, None)
            && predicate(&task)
        {
            return Some(task);
        }
        sleep(Duration::from_millis(50));
    }
    None
}

#[cfg(unix)]
#[test]
fn auto_queue_assignment_starts_job_and_updates_status() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let agent_name = "stub-success";
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-agent-success.sh",
        "#!/bin/sh\n\
echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"stub-1\"}'\n\
echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"text\":\"stubbed success\"}]},\"session_id\":\"stub-1\"}'\n\
exit 0\n",
    );
    fixtures
        .create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  {agent_name}:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()));
    // Automation rules define lifecycle actions - agent job is queued implicitly on assignment
    let automation_yaml = automation_yaml_for(agent_name);
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Auto agent run".to_string(),
            project: Some("AUTO".to_string()),
            status: None,
            reporter: Some("sam".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    let _updated = TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{}", agent_name)), ..Default::default() })
        .expect("update assignee");

    let job = job_for_ticket(&created.id);
    assert!(wait_for_job_status(&job.id, "completed", 2000), "job did not complete in time");

    let completed = AgentJobService::get_job(&job.id).expect("job still exists");
    assert!(completed.summary.as_deref().is_some_and(|v| v.contains("stubbed success")), "expected summary from stub agent");

    // Task post-processing lags job completion: poll for the final task state
    // instead of asserting immediately after the job wait (raced under load).
    assert!(wait_for_task_status(&storage, &created.id, "NeedsReview", 10_000), "task did not reach NeedsReview after job completion");

    let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
    assert_eq!(refreshed.status.as_str(), "NeedsReview");
    assert_eq!(refreshed.assignee.as_deref(), Some("sam"));
    assert!(refreshed.tags.iter().any(|tag| tag.eq_ignore_ascii_case("agent-success")));
}

#[cfg(unix)]
#[test]
fn auto_queue_assignment_handles_failure_action() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let agent_name = "stub-failure";
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-agent-fail.sh",
        "#!/bin/sh\n\
echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"text\":\"stubbed failure\"}]}}'\n\
exit 1\n",
    );
    fixtures
        .create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  {agent_name}:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()));
    let automation_yaml = automation_yaml_for(agent_name);
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Auto agent fail".to_string(),
            project: Some("FAIL".to_string()),
            status: None,
            reporter: Some("sam".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{}", agent_name)), ..Default::default() }).expect("update assignee");

    let job = job_for_ticket(&created.id);
    assert!(wait_for_job_status(&job.id, "failed", 2000), "job did not fail in time");

    // Failure automation updates the task after the job status becomes visible.
    let refreshed =
        wait_for_task_state(&storage, &created.id, "InProgress", Some("sam"), 10_000).expect("failure automation did not return the task to its reporter");
    assert_eq!(refreshed.assignee.as_deref(), Some("sam"));
    assert!(refreshed.tags.iter().any(|tag| tag.eq_ignore_ascii_case("agent-error")));
}

#[cfg(unix)]
#[test]
fn auto_queue_assignment_handles_cancel_action() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let agent_name = "stub-cancel";
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-agent-cancel.sh",
        "#!/bin/sh\n\
echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"stub-cancel\"}'\n\
sleep 5\n",
    );
    fixtures
        .create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  {agent_name}:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()));
    let automation_yaml = automation_yaml_for(agent_name);
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Auto agent cancel".to_string(),
            project: Some("CANCEL".to_string()),
            status: None,
            reporter: Some("sam".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{}", agent_name)), ..Default::default() }).expect("update assignee");

    let job = job_for_ticket(&created.id);
    let cancelled = AgentJobService::cancel_job(&job.id).expect("cancel job").expect("job exists");
    assert_eq!(cancelled.status, "cancelled");
    let job_after = AgentJobService::get_job(&job.id).expect("job still exists");
    assert_eq!(job_after.status, "cancelled");

    // Dispatched cancellation hands off only after process/context teardown.
    let deadline = Instant::now() + Duration::from_secs(5);
    while AgentJobService::queue_stats().running != 0 {
        assert!(Instant::now() < deadline, "cancelled job did not finalize");
        sleep(Duration::from_millis(25));
    }

    let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
    assert_eq!(refreshed.assignee.as_deref(), Some("sam"));
    assert!(refreshed.tags.iter().any(|tag| tag.eq_ignore_ascii_case("agent-cancel")));
}

#[cfg(unix)]
#[test]
fn auto_queue_assignment_chains_agents_and_runs_commands() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let implement_agent = "implement";
    let test_agent = "test";

    let implement_script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-agent-implement.sh",
        "#!/bin/sh\n\
echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"impl-1\"}'\n\
echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"text\":\"implement done\"}]},\"session_id\":\"impl-1\"}'\n\
exit 0\n",
    );
    let test_script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-agent-test.sh",
        "#!/bin/sh\n\
echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"test-1\"}'\n\
echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"text\":\"test done\"}]},\"session_id\":\"test-1\"}'\n\
exit 0\n",
    );

    let run_log = fixtures.get_temp_path().join("automation-run.log");
    let run_script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "automation-run.sh",
        &format!(
            "#!/bin/sh\n\
printf '%s|%s' \"$LOTAR_TICKET_ID\" \"$LOTAR_AGENT_PROFILE\" > \"{}\"\n",
            run_log.to_string_lossy()
        ),
    );

    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states:\n    - Todo\n    - InProgress\n    - Testing\n    - Done\nagents:\n  {implement_agent}:\n    runner: command\n    command: \"{}\"\n  {test_agent}:\n    runner: command\n    command: \"{}\"\n",
            implement_script.to_string_lossy(),
            test_script.to_string_lossy()
        ),
    );

    let automation_yaml = format!(
        "automation:\n  rules:\n    - name: Implement phase\n      when:\n        assignee: \"@{implement_agent}\"\n      on:\n        job_start:\n          set:\n            status: InProgress\n        complete:\n          set:\n            status: Testing\n            assignee: \"@{test_agent}\"\n          run:\n            command: \"{}\"\n    - name: Test phase\n      when:\n        assignee: \"@{test_agent}\"\n      on:\n        job_start:\n          set:\n            status: Testing\n        complete:\n          set:\n            status: Done\n            assignee: \"@reporter\"\n",
        run_script.to_string_lossy()
    );
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Auto agent pipeline".to_string(),
            project: Some("PIPE".to_string()),
            status: None,
            reporter: Some("sam".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{}", implement_agent)), ..Default::default() })
        .expect("update assignee");

    // Both process launches and the intervening automation run need headroom under suite load.
    let deadline = Instant::now() + Duration::from_secs(10);
    let jobs = wait_for_completed_jobs(&created.id, 2, 10_000);
    assert!(jobs.len() == 2 && jobs.iter().all(|job| job.status == "completed"), "expected two completed jobs before timeout; last observed jobs: {jobs:?}");

    let implement_job = jobs.iter().find(|job| job.agent.as_deref() == Some(implement_agent)).expect("implement job recorded");
    assert_eq!(implement_job.status, "completed");

    let test_job = jobs.iter().find(|job| job.agent.as_deref() == Some(test_agent)).expect("test job recorded");
    assert_eq!(test_job.status, "completed");

    // The async command can finish after both jobs; keep the original wait budget.
    let expected_output = format!("{}|{implement_agent}", created.id);
    let run_output = wait_for_file_content(&run_log, deadline, "automation run output", |content| content == expected_output).expect("read completed run log");
    assert!(run_output.contains(&created.id));
    assert!(run_output.contains(implement_agent));

    // Job completion is published before the final task automation finishes.
    let refreshed = wait_for_task_state(&storage, &created.id, "Done", Some("sam"), 10_000)
        .expect("task did not reach Done and return to reporter after both jobs completed");
    assert_eq!(refreshed.status.as_str(), "Done");
    assert_eq!(refreshed.assignee.as_deref(), Some("sam"));
}

/// An action that hands the ticket to an agent can set that run's model,
/// effort and prompt; the profile's own model applies otherwise (DEV-200).
#[cfg(unix)]
#[test]
fn automation_agent_settings_reach_the_job_they_start() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();

    let script = |name: &str| {
        let args = root.join(format!("{name}.args"));
        let stdin = root.join(format!("{name}.stdin"));
        write_stub_agent_script(
            root,
            &format!("stub-{name}.sh"),
            &format!(
                "#!/bin/sh\n\
printf -- '--model\\n%s\\n--effort\\n%s\\n' \"$LOTAR_AGENT_MODEL\" \"$LOTAR_AGENT_EFFORT\" > \"{}\"\n\
printf '%s' \"$LOTAR_AGENT_PROMPT\" > \"{}\"\n\
echo '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"{name}\"}}'\n\
echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\",\"session_id\":\"{name}\"}}'\n",
                args.display(),
                stdin.display()
            ),
        )
    };
    let implement_script = script("implement");
    let test_script = script("test");

    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states: [Todo, InProgress, Testing, Done]\nagents:\n  implement:\n    runner: command\n    model: sonnet\n    command: \"{}\"\n  test:\n    runner: command\n    model: opus\n    command: \"{}\"\n",
            implement_script.display(),
            test_script.display()
        ),
    );
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Hand over to testing\n      when:\n        assignee: \"@implement\"\n      on:\n        job_completed:\n          set:\n            status: Testing\n            assignee: \"@test\"\n          agent:\n            model: haiku\n            effort: low\n            prompt: \"Run the tests for ${{ticket.id}}\"\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Per-phase settings".to_string(), project: Some("PIPE".to_string()), reporter: Some("sam".to_string()), ..Default::default() },
    )
    .expect("create task");
    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
        .expect("assign implement agent");

    // A job's end still writes into the fixture after it completes: wait
    // until both workers are done (DEV-580).
    let jobs = wait_for_ticket_jobs(&created.id, 10_000, |jobs| {
        jobs.len() == 2 && jobs.iter().all(|job| job.status == "completed" && AgentJobService::job_settled(&job.id))
    });
    assert_eq!(jobs.len(), 2, "both phases ran: {jobs:?}");
    let job = |agent: &str| jobs.iter().find(|job| job.agent.as_deref() == Some(agent)).unwrap_or_else(|| panic!("{agent} job: {jobs:?}"));
    assert_eq!(job("implement").model.as_deref(), Some("sonnet"));
    assert_eq!(job("implement").effort, None);
    assert_eq!(job("test").model.as_deref(), Some("haiku"));
    assert_eq!(job("test").effort.as_deref(), Some("low"));

    let args = fs::read_to_string(root.join("test.args")).unwrap();
    assert!(args.contains("--model\nhaiku\n--effort\nlow\n"), "{args}");
    assert!(!args.contains("opus"), "{args}");
    let implement_args = fs::read_to_string(root.join("implement.args")).unwrap();
    assert!(implement_args.contains("--model\nsonnet\n"), "{implement_args}");
    let prompt = fs::read_to_string(root.join("test.stdin")).unwrap();
    assert!(prompt.contains(&format!("Run the tests for {}", created.id)), "{prompt}");
}

/// DEV-576: assigning a review or merge profile by hand starts its job with
/// the prompt and settings of the rule that hands tickets to that profile,
/// not the generic prompt that has the agent change the repo; a profile no
/// rule assigns keeps the generic prompt.
#[cfg(unix)]
#[test]
fn assignment_by_hand_runs_the_rule_prompt_of_that_profile() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();

    let script = |name: &str| {
        let stdin = root.join(format!("{name}.stdin"));
        write_stub_agent_script(
            root,
            &format!("stub-{name}.sh"),
            &format!(
                "#!/bin/sh\n\
printf '%s' \"$LOTAR_AGENT_PROMPT\" > \"{}\"\n\
echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}'\n",
                stdin.display()
            ),
        )
    };
    let profiles: Vec<(&str, PathBuf)> = ["review", "land", "work"].into_iter().map(|name| (name, script(name))).collect();
    let agents: String =
        profiles.iter().map(|(name, path)| format!("  {name}:\n    runner: command\n    model: sonnet\n    command: \"{}\"\n", path.display())).collect();
    fixtures.create_config_in_dir(&fixtures.tasks_root, &format!("issue:\n  states: [Todo, InProgress, Reviewing, Done]\nagents:\n{agents}"));
    // No ticket has the tags the rules wait for, so a job started by hand
    // ends without handing the ticket on to another agent.
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: \"Done: review\"\n      when:\n        tags: { any: [built] }\n      on:\n        job_completed:\n          set:\n            assignee: \"@review\"\n    - name: \"Done: review with a prompt\"\n      when:\n        tags: { any: [built] }\n      on:\n        job_completed:\n          set:\n            assignee: \"@review\"\n          agent:\n            model: haiku\n            prompt: \"Review ${{ticket.id}}; change no files\"\n    - name: \"Review passed: merge\"\n      when:\n        all:\n          - assignee: \"@review\"\n          - tags: { any: [passed] }\n      on:\n        job_completed:\n          set:\n            assignee: \"@land\"\n          agent:\n            prompt: \"Merge ${{ticket.id}}\"\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let run_by_hand = |storage: &mut lotar::Storage, agent: &str| {
        let created = TaskService::create(
            storage,
            TaskCreate { title: format!("Hand {agent}"), project: Some("HAND".to_string()), reporter: Some("sam".to_string()), ..Default::default() },
        )
        .expect("create task");
        TaskService::update(storage, &created.id, TaskUpdate { assignee: Some(format!("@{agent}")), ..Default::default() }).expect("assign by hand");
        // The job's end runs after it finishes and writes to the fixture:
        // wait until its worker is done.
        let jobs = wait_for_ticket_jobs(&created.id, 10_000, |jobs| {
            !jobs.is_empty() && jobs.iter().all(|job| job.finished_at.is_some() && AgentJobService::job_settled(&job.id))
        });
        assert_eq!(jobs.len(), 1, "{agent}: {jobs:?}");
        assert_eq!(jobs[0].status, "completed", "{agent}: {jobs:?}");
        (created.id, jobs[0].clone(), fs::read_to_string(root.join(format!("{agent}.stdin"))).unwrap())
    };

    let (id, job, prompt) = run_by_hand(&mut storage, "review");
    assert!(prompt.contains(&format!("Review {id}; change no files")), "{prompt}");
    assert!(!prompt.contains("Make concrete changes"), "{prompt}");
    assert_eq!(job.model.as_deref(), Some("haiku"));

    let (id, _, prompt) = run_by_hand(&mut storage, "land");
    assert!(prompt.contains(&format!("Merge {id}")), "{prompt}");
    assert!(!prompt.contains("Make concrete changes"), "{prompt}");

    let (_, _, prompt) = run_by_hand(&mut storage, "work");
    assert!(prompt.contains("Make concrete changes"), "{prompt}");
}

/// DEV-843: a job's prompt shows the ticket as it is when the job starts.
/// A rule's prompt keeps its `${{ticket.*}}` placeholders while the job
/// waits in the queue; the ticket renamed meanwhile gets its new title.
#[cfg(unix)]
#[test]
fn a_jobs_prompt_shows_the_tickets_title_when_the_job_starts() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let stdin = root.join("fix.stdin");
    let script = write_stub_agent_script(
        root,
        "stub-fix.sh",
        &format!(
            "#!/bin/sh\n\
printf '%s' \"$LOTAR_AGENT_PROMPT\" > \"{}\"\n\
echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}'\n",
            stdin.display()
        ),
    );
    fixtures.create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  fix:\n    runner: command\n    command: \"{}\"\n", script.display()));

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Example ticket".to_string(), project: Some("TITL".to_string()), reporter: Some("sam".to_string()), ..Default::default() },
    )
    .expect("create task");
    // The prompt as a rule queues it: its ticket values not filled in yet.
    let req = AgentJobCreateRequest {
        ticket_id: created.id.clone(),
        prompt: "Work ticket ${{ticket.id}} (\"${{ticket.title}}\"), keep ${{comment.text}}".to_string(),
        agent: Some("fix".to_string()),
        ..Default::default()
    };
    TaskService::update(&mut storage, &created.id, TaskUpdate { title: Some("The finding".to_string()), ..Default::default() }).expect("rename");
    AgentJobService::start_job_with_tasks_dir(req, &fixtures.tasks_root).expect("start job");
    wait_for_ticket_jobs(&created.id, 10_000, |jobs| {
        !jobs.is_empty() && jobs.iter().all(|job| job.finished_at.is_some() && AgentJobService::job_settled(&job.id))
    });

    let prompt = fs::read_to_string(&stdin).unwrap();
    assert!(prompt.contains(&format!("Work ticket {} (\"The finding\"), keep ${{{{comment.text}}}}", created.id)), "{prompt}");
    assert!(!prompt.contains("Example ticket"), "{prompt}");
}

/// DEV-316: a rule can take the model and effort from the ticket; a ticket
/// without those fields gets the profile's own (never an empty `--model`).
#[cfg(unix)]
#[test]
fn automation_agent_settings_expand_ticket_fields_and_fall_back_to_the_profile() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let args_file = root.join("fix.args");
    let script = write_stub_agent_script(
        root,
        "stub-fix.sh",
        &format!(
            "#!/bin/sh\n\
printf -- '--model\\n%s\\n--effort\\n%s\\n' \"$LOTAR_AGENT_MODEL\" \"$LOTAR_AGENT_EFFORT\" >> \"{}\"\n\
echo '--' >> \"{}\"\n\
head -n 1 > /dev/null\n\
echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}'\n",
            args_file.display(),
            args_file.display()
        ),
    );
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states: [Todo, InProgress, Done]\nagents:\n  fix:\n    runner: command\n    model: sonnet\n    effort: medium\n    command: \"{}\"\n",
            script.display()
        ),
    );
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Fix new tickets\n      on:\n        created:\n          set:\n            assignee: \"@fix\"\n          agent:\n            model: \"${{ticket.field:model}}\"\n            effort: \"${{ticket.field:reasoning}}\"\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let mut fields = lotar::types::CustomFields::new();
    fields.insert("model".to_string(), lotar::types::custom_value_string("opus"));
    fields.insert("reasoning".to_string(), lotar::types::custom_value_string("high"));
    let picked = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Ticket picks its model".to_string(),
            project: Some("FIX".to_string()),
            reporter: Some("sam".to_string()),
            custom_fields: Some(fields),
            ..Default::default()
        },
    )
    .expect("create task with fields");
    let picked_jobs = wait_for_completed_jobs(&picked.id, 1, 10_000);
    assert_eq!(picked_jobs.len(), 1, "{picked_jobs:?}");
    assert_eq!(picked_jobs[0].model.as_deref(), Some("opus"));
    assert_eq!(picked_jobs[0].effort.as_deref(), Some("high"));

    let plain = TaskService::create(
        &mut storage,
        TaskCreate { title: "Ticket without fields".to_string(), project: Some("FIX".to_string()), reporter: Some("sam".to_string()), ..Default::default() },
    )
    .expect("create task without fields");
    let plain_jobs = wait_for_completed_jobs(&plain.id, 1, 10_000);
    assert_eq!(plain_jobs.len(), 1, "{plain_jobs:?}");
    assert_eq!(plain_jobs[0].model.as_deref(), Some("sonnet"));
    assert_eq!(plain_jobs[0].effort.as_deref(), Some("medium"));

    let args = fs::read_to_string(&args_file).unwrap();
    let runs: Vec<&str> = args.split("--\n").filter(|run| !run.is_empty()).collect();
    assert_eq!(runs.len(), 2, "{args}");
    assert!(runs[0].contains("--model\nopus\n--effort\nhigh\n"), "{args}");
    assert!(runs[1].contains("--model\nsonnet\n--effort\nmedium\n"), "{args}");
}

// ---------- New feature tests ----------

/// Command runner: `runner: command` runs arbitrary scripts with full job lifecycle.
#[cfg(unix)]
#[test]
fn command_runner_captures_output_and_completes() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let agent_name = "lint-cmd";
    let script = write_stub_agent_script(fixtures.get_temp_path(), "cmd-runner.sh", "#!/bin/sh\necho 'lint passed'\nexit 0\n");

    fixtures
        .create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  {agent_name}:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()));
    let automation_yaml = format!(
        "automation:\n  rules:\n    - name: Command runner lifecycle\n      when:\n        assignee: \"@{agent_name}\"\n      on:\n        job_completed:\n          set:\n            status: Done\n            assignee: \"@reporter\"\n"
    );
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Command runner test".to_string(),
            project: Some("CMD".to_string()),
            status: None,
            reporter: Some("alice".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{agent_name}")), ..Default::default() }).expect("update assignee");

    let job = job_for_ticket(&created.id);
    assert_eq!(job.runner, "command");
    assert!(wait_for_job_status(&job.id, "completed", 3000), "command runner job did not complete in time");

    let completed = AgentJobService::get_job(&job.id).expect("job exists");
    assert_eq!(completed.exit_code, Some(0));

    assert!(wait_for_task_status(&storage, &created.id, "Done", 10_000), "task did not reach Done after command job completed");

    let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
    assert_eq!(refreshed.status.as_str(), "Done");
    assert_eq!(refreshed.assignee.as_deref(), Some("alice"));
}

/// Command runner: failure (non-zero exit) fires `job_failed` hook.
#[cfg(unix)]
#[test]
fn command_runner_failure_fires_job_failed() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let agent_name = "fail-cmd";
    let script = write_stub_agent_script(fixtures.get_temp_path(), "cmd-fail.sh", "#!/bin/sh\necho 'build failed'\nexit 1\n");

    fixtures
        .create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  {agent_name}:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()));
    let automation_yaml = format!(
        "automation:\n  rules:\n    - name: Fail lifecycle\n      when:\n        assignee: \"@{agent_name}\"\n      on:\n        job_failed:\n          set:\n            assignee: \"@reporter\"\n          add:\n            tags: [cmd-error]\n"
    );
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Cmd fail test".to_string(),
            project: Some("CMDF".to_string()),
            status: None,
            reporter: Some("bob".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{agent_name}")), ..Default::default() }).expect("update assignee");

    let job = job_for_ticket(&created.id);
    assert!(wait_for_job_status(&job.id, "failed", 3000), "command runner job did not fail in time");

    // Wait for the automation job_failed hook to reset assignee + add tag.
    let start = Instant::now();
    let refreshed = loop {
        let task = TaskService::get(&storage, &created.id, None).expect("get task");
        if task.assignee.as_deref() == Some("bob") && task.tags.iter().any(|t| t == "cmd-error") {
            break task;
        }
        if start.elapsed() > Duration::from_millis(3000) {
            panic!("automation job_failed hook did not update task in time: assignee={:?} tags={:?}", task.assignee, task.tags);
        }
        sleep(Duration::from_millis(50));
    };
    assert_eq!(refreshed.assignee.as_deref(), Some("bob"));
    assert!(refreshed.tags.iter().any(|t| t == "cmd-error"));
}

/// DEV-2047: a job rule clears the fields it sets to null.
#[cfg(unix)]
#[test]
fn a_job_rule_clears_a_null_field() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let script = write_stub_agent_script(fixtures.get_temp_path(), "clear.sh", "#!/bin/sh\nexit 1\n");
    fixtures.create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  clear:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()));
    let rules = "automation:\n  rules:\n    - name: Let go\n      on:\n        job_failed:\n          set: { assignee: null, tags: ~, priority: null }\n";
    AutomationService::set(&fixtures.tasks_root, None, rules).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Let go".to_string(), project: Some("CLR".to_string()), tags: vec!["seed".to_string()], ..Default::default() },
    )
    .expect("create task");
    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@clear".to_string()), ..Default::default() }).expect("update assignee");
    let job = job_for_ticket(&created.id);
    assert!(wait_for_job_status(&job.id, "failed", 3000), "job did not fail in time");

    // The comment on the skipped priority is the rule's last step.
    let start = Instant::now();
    let task = loop {
        let task = TaskService::get(&storage, &created.id, None).expect("get task");
        if task.comments.iter().any(|comment| comment.text.contains("'Let go' didn't set priority ''")) {
            break task;
        }
        assert!(start.elapsed() < Duration::from_millis(WAIT_FLOOR_MS), "rule did not run: {task:?}");
        sleep(Duration::from_millis(50));
    };
    assert_eq!((task.assignee, task.tags, task.priority), (None, vec![], created.priority));
}

/// DEV-617: a `job: { error: ... }` condition sees why a job failed, so
/// rules can treat one kind of failure apart from the others. (A usage limit
/// no longer fails the job: it pauses, DEV-584.)
#[cfg(unix)]
#[test]
fn job_error_condition_tells_one_failure_from_another() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let setup = write_stub_agent_script(fixtures.get_temp_path(), "setup.sh", "#!/bin/sh\necho 'Worktree setup failed: branch already exists'\nexit 1\n");
    let broken = write_stub_agent_script(fixtures.get_temp_path(), "broken.sh", "#!/bin/sh\necho 'build failed'\nexit 1\n");
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "agents:\n  setup:\n    runner: command\n    command: \"{}\"\n  broken:\n    runner: command\n    command: \"{}\"\n",
            setup.to_string_lossy(),
            broken.to_string_lossy()
        ),
    );
    let automation_yaml = "automation:\n  rules:\n    - name: Retry\n      when:\n        not: { job: { error: { matches: '(?i)worktree setup' } } }\n      on:\n        job_failed:\n          set: { assignee: \"@reporter\" }\n          add: { tags: [retried] }\n    - name: Setup\n      when:\n        job: { error: { matches: '(?i)worktree setup' } }\n      on:\n        job_failed:\n          set: { assignee: \"@reporter\" }\n          add: { tags: [setup] }\n";
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    for (agent, tag) in [("setup", "setup"), ("broken", "retried")] {
        let created = TaskService::create(
            &mut storage,
            TaskCreate { title: format!("{agent} job"), project: Some("LIM".to_string()), reporter: Some("bob".to_string()), ..Default::default() },
        )
        .expect("create task");
        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{agent}")), ..Default::default() }).expect("update assignee");
        let job = job_for_ticket(&created.id);
        assert!(wait_for_job_status(&job.id, "failed", 3000), "{agent} job did not fail in time");

        let start = Instant::now();
        let task = loop {
            let task = TaskService::get(&storage, &created.id, None).expect("get task");
            if task.assignee.as_deref() == Some("bob") {
                break task;
            }
            assert!(start.elapsed() < Duration::from_millis(3000), "job_failed rules did not run for {agent}: assignee={:?}", task.assignee);
            sleep(Duration::from_millis(50));
        };
        assert_eq!(task.tags, vec![tag.to_string()], "{agent}");
    }
}

/// Template expansion in automation `run` commands — `${{ticket.id}}` and `${{ticket.title}}`.
///
/// Completion barrier: the run command's artifact, never job status. The
/// job record flips to `completed` inside `update_job` during
/// `finalize_job` (agent_job_service.rs), so the status is observable
/// BEFORE the post-finalization chain runs: the status-log write (fs io),
/// the registry re-lock, then `apply_job_event` — which resolves config,
/// reads storage and the task, and only then blocks in the run command's
/// `/bin/sh` child (`wait` defaults to true in src/automation/types.rs).
/// A status poll can therefore return while the artifact does not exist,
/// which is exactly why status is not used as a barrier here.
///
/// One absolute deadline, captured BEFORE the triggering assignee update,
/// bounds the whole pipeline: job queueing, the agent child, the
/// post-status dispatch chain, and the run command. It is the 10s
/// combined budget the old split waits already spent (5s status + 5s
/// artifact); nothing is increased, and no phase can silently reset it.
/// The artifact predicate requires BOTH expansions — ticket id and the
/// fully expanded title — so completing the wait proves the subject action
/// itself finished. The job's `completed` status is asserted afterwards,
/// from actual state, as an independent post-barrier check.
///
/// The run script publishes atomically (temp file + rename), so the poll
/// can never observe a partial write. The stub agent writes a start
/// sentinel that is purely diagnostic — it distinguishes "agent child
/// never started" from "child ran, run action did not finish" in the
/// timeout message; nothing gates on it and nothing sleeps for it.
#[cfg(unix)]
#[test]
fn template_expansion_in_run_action() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let title = "Template expansion test";
    let started_sentinel = fixtures.get_temp_path().join("tmpl-agent-started.txt");
    let agent_name = "tmpl-agent";
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-tmpl.sh",
        &format!(
            "#!/bin/sh\necho started > \"{sentinel}\"\n\
             echo '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"t-1\"}}'\n\
             echo '{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"text\":\"done\"}}]}},\"session_id\":\"t-1\"}}'\n\
             exit 0\n",
            sentinel = started_sentinel.to_string_lossy()
        ),
    );

    let run_log = fixtures.get_temp_path().join("tmpl-run.log");
    let run_script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "tmpl-run.sh",
        &format!("#!/bin/sh\nprintf '%s\\n' \"$1|$2\" > \"{log}.part\" && mv \"{log}.part\" \"{log}\"\n", log = run_log.to_string_lossy()),
    );

    fixtures
        .create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  {agent_name}:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()));
    let automation_yaml = format!(
        "automation:\n  rules:\n    - name: Template test\n      when:\n        assignee: \"@{agent_name}\"\n      on:\n        job_completed:\n          run:\n            command: \"{}\"\n            args:\n              - \"${{{{ticket.id}}}}\"\n              - \"${{{{ticket.title}}}}\"\n",
        run_script.to_string_lossy()
    );
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created =
        TaskService::create(&mut storage, TaskCreate { title: title.to_string(), project: Some("TMPL".to_string()), status: None, ..Default::default() })
            .expect("create task");

    // The shared deadline precedes the trigger: the assignee update below
    // starts the pipeline, and every wait in this test — job queueing and
    // the artifact — is bounded by this one instant, 10s out.
    let deadline = Instant::now() + Duration::from_secs(10);

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{agent_name}")), ..Default::default() }).expect("update assignee");

    // Pre-dispatch phase: the job must appear while the same deadline
    // still holds. No separate budget, no retries.
    let job = loop {
        if let Some(job) = AgentJobService::list_jobs().into_iter().find(|job| job.ticket_id == created.id) {
            break job;
        }
        if Instant::now() >= deadline {
            panic!("agent job for ticket {} was never queued within the shared budget", created.id);
        }
        sleep(Duration::from_millis(50));
    };

    // The barrier: the artifact holding BOTH expansions. The run command
    // runs after the job status already reads `completed` (see mechanism
    // above), so only this wait proves the subject action finished.
    let run_output = match wait_for_file_content(&run_log, deadline, &format!("run log with ticket id {} and expanded title", created.id), |content| {
        content.contains(&created.id) && content.contains(title)
    }) {
        Ok(content) => content,
        Err(wait_failure) => {
            let job_state = AgentJobService::get_job(&job.id).map(|job| job.status).unwrap_or_else(|| "<job record missing>".to_string());
            let sentinel_state = match fs::read_to_string(&started_sentinel) {
                Ok(content) => format!("started ({content:?})"),
                Err(_) => "absent — the agent child never started".to_string(),
            };
            panic!(
                "template run command did not finish inside the shared budget: {wait_failure}; \
                 job status at failure: {job_state}; agent child sentinel: {sentinel_state}"
            );
        }
    };

    assert!(run_output.contains(&created.id), "expected ticket id in run output, got: {}", run_output);
    assert!(run_output.contains(title), "expected ticket title in run output, got: {}", run_output);

    // Independent actual state, asserted after the barrier rather than
    // polled as one: the status published before the run command ran, so
    // it must read `completed` by now.
    let finalized = AgentJobService::get_job(&job.id).unwrap_or_else(|| panic!("job record {} disappeared after the artifact", job.id));
    assert_eq!(finalized.status, "completed", "job must be completed once the run artifact exists");
}

/// Event hooks: `on.assigned` fires when assignee changes, `on.start` (legacy) also fires.
#[cfg(unix)]
#[test]
fn event_hooks_assigned_and_legacy_start_both_fire() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let assigned_log = fixtures.get_temp_path().join("assigned.log");
    let start_log = fixtures.get_temp_path().join("start.log");

    let assigned_script =
        write_stub_agent_script(fixtures.get_temp_path(), "hook-assigned.sh", &format!("#!/bin/sh\necho assigned > \"{}\"\n", assigned_log.to_string_lossy()));
    let start_script =
        write_stub_agent_script(fixtures.get_temp_path(), "hook-start.sh", &format!("#!/bin/sh\necho start > \"{}\"\n", start_log.to_string_lossy()));

    fixtures.create_config_in_dir(&fixtures.tasks_root, "");
    let automation_yaml = format!(
        "automation:\n  rules:\n    - name: Dual hook test\n      when:\n        assignee: alice\n      on:\n        assigned:\n          run: \"{}\"\n        start:\n          run: \"{}\"\n",
        assigned_script.to_string_lossy(),
        start_script.to_string_lossy()
    );
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created =
        TaskService::create(&mut storage, TaskCreate { title: "Hook test".to_string(), project: Some("HOOK".to_string()), status: None, ..Default::default() })
            .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("alice".to_string()), ..Default::default() }).expect("update assignee");

    // Both hooks should have fired
    assert!(assigned_log.exists(), "assigned hook did not fire — log file not created");
    assert!(start_log.exists(), "legacy start hook did not fire — log file not created");
}

/// Event hooks: `on.created` fires only on task creation, not on update.
#[cfg(unix)]
#[test]
fn event_hook_created_fires_only_on_create() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let created_log = fixtures.get_temp_path().join("created-hook.log");
    let created_script =
        write_stub_agent_script(fixtures.get_temp_path(), "hook-created.sh", &format!("#!/bin/sh\necho created >> \"{}\"\n", created_log.to_string_lossy()));

    fixtures.create_config_in_dir(&fixtures.tasks_root, "");
    let automation_yaml =
        format!("automation:\n  rules:\n    - name: Created hook\n      on:\n        created:\n          run: \"{}\"\n", created_script.to_string_lossy());
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();

    // TaskService::create already calls apply_task_update(None, task) internally,
    // which fires the Created event and automation hooks.
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Created hook test".to_string(), project: Some("CRHK".to_string()), status: None, ..Default::default() },
    )
    .expect("create task");

    assert!(created_log.exists(), "created hook did not fire on task creation");
    let content = fs::read_to_string(&created_log).expect("read created log");
    let fire_count = content.lines().filter(|l| l.trim() == "created").count();
    assert_eq!(fire_count, 1, "created hook should fire exactly once");

    // Now update the task — `TaskService::update` also calls apply_task_update
    // internally with previous=Some(...), producing an Updated event.
    // The created hook should NOT fire again.
    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("bob".to_string()), ..Default::default() }).expect("update task");

    // Re-read the file — should still have only 1 "created" line
    let content_after = fs::read_to_string(&created_log).expect("read created log again");
    let fire_count_after = content_after.lines().filter(|l| l.trim() == "created").count();
    assert_eq!(fire_count_after, 1, "created hook should NOT fire on update");
}

/// Template expansion: `${{previous.assignee}}` is available on `updated` event.
#[cfg(unix)]
#[test]
fn previous_template_vars_in_updated_hook() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let prev_log = fixtures.get_temp_path().join("prev.log");
    let prev_script =
        write_stub_agent_script(fixtures.get_temp_path(), "prev-hook.sh", &format!("#!/bin/sh\necho \"$1\" > \"{}\"\n", prev_log.to_string_lossy()));

    fixtures.create_config_in_dir(&fixtures.tasks_root, "");
    let automation_yaml = format!(
        "automation:\n  rules:\n    - name: Previous vars test\n      on:\n        updated:\n          run:\n            command: \"{}\"\n            args:\n              - \"${{{{previous.assignee}}}}\"\n",
        prev_script.to_string_lossy()
    );
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Previous vars test".to_string(),
            project: Some("PREV".to_string()),
            status: None,
            assignee: Some("alice".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    // Update assignee from alice to bob — TaskService::update calls
    // apply_task_update(Some(prev), new) internally, which fires the Updated
    // event with ${{previous.assignee}} = alice.
    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("bob".to_string()), ..Default::default() }).expect("update assignee");

    assert!(prev_log.exists(), "updated hook did not fire");
    let content = fs::read_to_string(&prev_log).expect("read prev log");
    assert_eq!(content.trim(), "alice", "expected previous.assignee=alice, got: {}", content.trim());
}

/// LOTAR_* env vars: command runner receives ticket context via env vars.
#[cfg(unix)]
#[test]
fn command_runner_receives_lotar_env_vars() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let agent_name = "env-cmd";
    let env_log = fixtures.get_temp_path().join("env.log");
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "cmd-env.sh",
        &format!(
            "#!/bin/sh\necho \"id=$LOTAR_TICKET_ID|title=$LOTAR_TICKET_TITLE|status=$LOTAR_TICKET_STATUS|runner=$LOTAR_AGENT_RUNNER\" > \"{}\"\n",
            env_log.to_string_lossy()
        ),
    );

    fixtures
        .create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  {agent_name}:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()));
    // No automation rules needed — we're testing that the runner process itself gets LOTAR_* vars
    AutomationService::set(&fixtures.tasks_root, None, "automation:\n  rules: []\n").expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Env vars test".to_string(), project: Some("ENV".to_string()), status: None, ..Default::default() },
    )
    .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{agent_name}")), ..Default::default() }).expect("update assignee");

    let job = job_for_ticket(&created.id);
    assert!(wait_for_job_status(&job.id, "completed", 3000), "job did not complete in time");

    assert!(env_log.exists(), "env log file not created");
    let content = fs::read_to_string(&env_log).expect("read env log");
    assert!(content.contains(&format!("id={}", created.id)), "LOTAR_TICKET_ID missing in env output: {}", content);
    assert!(content.contains("title=Env vars test"), "LOTAR_TICKET_TITLE missing in env output: {}", content);
    assert!(content.contains("runner=command"), "LOTAR_AGENT_RUNNER missing in env output: {}", content);
}

/// Comment action appends a template-expanded comment to the task.
#[test]
fn comment_action_appends_template_expanded_comment() {
    let fixtures = TestFixtures::new();
    let automation_yaml = "\
automation:
  rules:
    - name: Comment on assign
      when:
        assignee: { exists: true }
      on:
        assigned:
          comment: \"Assigned to ${{ticket.assignee}}, was ${{previous.assignee}}\"
";
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Comment test".to_string(), project: Some("CMT".to_string()), status: None, ..Default::default() },
    )
    .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("alice".to_string()), ..Default::default() }).expect("update assignee");

    let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
    assert!(!refreshed.comments.is_empty(), "expected at least one comment, got none");
    let comment = &refreshed.comments[0];
    assert!(comment.text.contains("alice"), "expected 'alice' in comment, got: {}", comment.text);
    // previous.assignee should be empty since there was no prior assignee
    assert!(comment.text.contains("Assigned to alice"), "expected 'Assigned to alice' in comment, got: {}", comment.text);
}

/// Max-iterations safety net: after reaching the limit, no more jobs are queued
/// and the ticket is tagged `automation-limit-reached`.
#[cfg(unix)]
#[test]
fn max_iterations_stops_after_limit() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let agent_name = "iter-agent";
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "iter-stub.sh",
        "#!/bin/sh\n\
echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"i-1\"}'\n\
echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"text\":\"done\"}]},\"session_id\":\"i-1\"}'\n\
exit 0\n",
    );

    fixtures
        .create_config_in_dir(&fixtures.tasks_root, &format!("agents:\n  {agent_name}:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()));
    // max_iterations: 1 — after first completed job, further assignments should be blocked
    let automation_yaml = format!(
        "automation:\n  max_iterations: 1\n  rules:\n    - name: Iter lifecycle\n      when:\n        assignee: \"@{agent_name}\"\n      on:\n        job_completed:\n          set:\n            status: NeedsReview\n"
    );
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Max iterations test".to_string(), project: Some("ITER".to_string()), status: None, ..Default::default() },
    )
    .expect("create task");

    // First assignment → first job
    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{agent_name}")), ..Default::default() }).expect("update assignee");

    let job = job_for_ticket(&created.id);
    assert!(wait_for_job_status(&job.id, "completed", 3000), "first job did not complete in time");
    sleep(Duration::from_millis(200));

    // Unassign, then reassign to trigger a second job attempt
    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("nobody".to_string()), ..Default::default() }).expect("unassign");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{agent_name}")), ..Default::default() }).expect("reassign to agent");

    sleep(Duration::from_millis(300));

    let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
    assert!(refreshed.tags.iter().any(|t| t == "automation-limit-reached"), "expected automation-limit-reached tag, got: {:?}", refreshed.tags);

    // Verify only 1 job was created (second was blocked by max_iterations)
    let jobs: Vec<_> = AgentJobService::list_jobs().into_iter().filter(|j| j.ticket_id == created.id).collect();
    assert_eq!(jobs.len(), 1, "expected exactly 1 job, got {}", jobs.len());
}

/// Verify that a rule with `cooldown` only fires once within the cooldown window.
#[test]
fn cooldown_skips_rule_within_window() {
    let fixtures = TestFixtures::new();

    // Reset cooldown state from any prior test
    lotar::services::automation_service::cooldown_reset();

    let yaml = r#"
automation:
  rules:
    - name: Tag on update
      cooldown: "60s"
      on:
        updated:
          add:
            tags: [auto-tagged]
"#;
    AutomationService::set(&fixtures.tasks_root, None, yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created =
        TaskService::create(&mut storage, TaskCreate { title: "Cooldown test".into(), project: Some("COOL".into()), status: None, ..Default::default() })
            .expect("create task");

    // First update — rule should fire
    TaskService::update(&mut storage, &created.id, TaskUpdate { priority: Some("High".into()), ..Default::default() }).expect("update 1");
    let after1 = TaskService::get(&storage, &created.id, None).expect("get after update 1");
    assert!(after1.tags.iter().any(|t| t == "auto-tagged"), "first update should add tag, got: {:?}", after1.tags);

    // Remove the tag so we can detect if the rule fires again
    TaskService::update(&mut storage, &created.id, TaskUpdate { tags: Some(vec![]), ..Default::default() }).expect("update 2 - remove tag");
    let after2 = TaskService::get(&storage, &created.id, None).expect("get after update 2");
    assert!(!after2.tags.iter().any(|t| t == "auto-tagged"), "tag should be removed");

    // Second update within cooldown — rule should NOT fire
    TaskService::update(&mut storage, &created.id, TaskUpdate { priority: Some("High".into()), ..Default::default() }).expect("update 3");
    let after3 = TaskService::get(&storage, &created.id, None).expect("get after update 3");
    assert!(!after3.tags.iter().any(|t| t == "auto-tagged"), "second update within cooldown should NOT add tag, got: {:?}", after3.tags);
}

/// Verify that cooldown expires and the rule fires again after the window.
#[test]
fn cooldown_allows_after_expiry() {
    let fixtures = TestFixtures::new();

    // Reset cooldown state from any prior test
    lotar::services::automation_service::cooldown_reset();

    let yaml = r#"
automation:
  rules:
    - name: Tag on update short cooldown
      cooldown: "1s"
      on:
        updated:
          add:
            tags: [short-cd]
"#;
    AutomationService::set(&fixtures.tasks_root, None, yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Short cooldown test".into(), project: Some("COOL2".into()), status: None, ..Default::default() },
    )
    .expect("create task");

    // First update — rule should fire
    TaskService::update(&mut storage, &created.id, TaskUpdate { priority: Some("High".into()), ..Default::default() }).expect("update 1");
    let after1 = TaskService::get(&storage, &created.id, None).expect("get after update 1");
    assert!(after1.tags.iter().any(|t| t == "short-cd"), "first update should add tag");

    // Remove tag
    TaskService::update(&mut storage, &created.id, TaskUpdate { tags: Some(vec![]), ..Default::default() }).expect("remove tag");

    // Wait for cooldown to expire
    sleep(Duration::from_millis(1100));

    // A genuine third update after expiry should fire again; repeating High
    // would be a no-op and must not dispatch automation.
    TaskService::update(&mut storage, &created.id, TaskUpdate { priority: Some("Low".into()), ..Default::default() }).expect("update 3 after cooldown");
    let after3 = TaskService::get(&storage, &created.id, None).expect("get after update 3");
    assert!(after3.tags.iter().any(|t| t == "short-cd"), "update after cooldown expiry should add tag again, got: {:?}", after3.tags);
}

/// DEV-1430: a `commented` rule with a cooldown fires once within the window.
#[test]
fn cooldown_skips_commented_rule_within_window() {
    let fixtures = TestFixtures::new();
    lotar::services::automation_service::cooldown_reset();
    let yaml = r#"
automation:
  rules:
    - name: Tag on comment
      cooldown: "60s"
      on:
        commented:
          add:
            tags: [commented-tag]
"#;
    AutomationService::set(&fixtures.tasks_root, None, yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(&mut storage, TaskCreate { title: "Comment cooldown".into(), project: Some("COOLC".into()), ..Default::default() })
        .expect("create task");

    TaskService::add_comment(&mut storage, &created.id, "first").expect("comment 1");
    let after1 = TaskService::get(&storage, &created.id, None).expect("get after comment 1");
    assert!(after1.tags.iter().any(|t| t == "commented-tag"), "first comment should add tag, got: {:?}", after1.tags);

    TaskService::update(&mut storage, &created.id, TaskUpdate { tags: Some(vec![]), ..Default::default() }).expect("remove tag");
    TaskService::add_comment(&mut storage, &created.id, "second").expect("comment 2");
    let after2 = TaskService::get(&storage, &created.id, None).expect("get after comment 2");
    assert!(!after2.tags.iter().any(|t| t == "commented-tag"), "second comment within cooldown should NOT add tag, got: {:?}", after2.tags);
}

/// DEV-1430: an `unblocked` rule with a cooldown fires once within the window.
#[test]
fn cooldown_skips_unblocked_rule_within_window() {
    let fixtures = TestFixtures::new();
    lotar::services::automation_service::cooldown_reset();
    let yaml = r#"
automation:
  rules:
    - name: Tag on unblock
      cooldown: "60s"
      on:
        unblocked:
          add:
            tags: [unblocked-tag]
"#;
    AutomationService::set(&fixtures.tasks_root, None, yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(&mut storage, TaskCreate { title: "Unblocked cooldown".into(), project: Some("COOLU".into()), ..Default::default() })
        .expect("create task");

    AutomationService::apply_unblocked_event(&mut storage, &created.id, &[]).expect("unblocked 1");
    let after1 = TaskService::get(&storage, &created.id, None).expect("get after unblocked 1");
    assert!(after1.tags.iter().any(|t| t == "unblocked-tag"), "first unblocked should add tag, got: {:?}", after1.tags);

    TaskService::update(&mut storage, &created.id, TaskUpdate { tags: Some(vec![]), ..Default::default() }).expect("remove tag");
    AutomationService::apply_unblocked_event(&mut storage, &created.id, &[]).expect("unblocked 2");
    let after2 = TaskService::get(&storage, &created.id, None).expect("get after unblocked 2");
    assert!(!after2.tags.iter().any(|t| t == "unblocked-tag"), "second unblocked within cooldown should NOT add tag, got: {:?}", after2.tags);
}

/// Simulation returns matching rule and actions without modifying the task.
#[test]
fn simulate_returns_actions_without_side_effects() {
    use lotar::services::automation_service::AutomationEvent;

    let fixtures = TestFixtures::new();
    let yaml = r#"
automation:
  rules:
    - name: Auto-tag bugs
      when:
        type: Bug
      on:
        updated:
          set:
            priority: High
          add:
            tags: [triaged]
"#;
    AutomationService::set(&fixtures.tasks_root, None, yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Simulate test".into(), project: Some("SIM".into()), status: None, task_type: Some("Bug".into()), ..Default::default() },
    )
    .expect("create task");

    let result = AutomationService::simulate(&fixtures.tasks_root, &created.id, AutomationEvent::Updated).expect("simulate");

    assert!(result.matched, "rule should match");
    assert_eq!(result.rules.iter().map(|rule| rule.name.as_str()).collect::<Vec<_>>(), vec!["Auto-tag bugs"]);
    assert!(result.actions.iter().any(|a| a.action == "set_priority"), "expected set_priority action");
    assert!(result.actions.iter().any(|a| a.action == "add_tags"), "expected add_tags action");

    // Task should be unchanged
    let unchanged = TaskService::get(&storage, &created.id, None).expect("get task");
    assert!(unchanged.tags.is_empty(), "simulate should not modify tags");
}

/// Agent profile names like `@implement` must NOT leak into the project member list
/// when auto_populate_members is enabled.
#[cfg(unix)]
#[test]
fn agent_assignee_does_not_leak_into_members() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(&fixtures.tasks_root, "auto:\n  populate_members: true\nagents:\n  implement:\n    runner: command\n    command: echo\n");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Member leak test".to_string(),
            project: Some("LEAK".to_string()),
            status: None,
            reporter: Some("alice".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    // Assign to an @-prefixed agent profile name
    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() }).expect("update assignee");

    // Read the config back and verify the agent profile name is NOT in the members list
    let cfg_mgr = lotar::config::manager::ConfigManager::new_manager_with_tasks_dir_readonly(&fixtures.tasks_root).expect("load config");
    let config = cfg_mgr.get_project_config("LEAK").unwrap_or_else(|_| cfg_mgr.get_resolved_config().clone());
    let lower_members: Vec<String> = config.members.iter().map(|m| m.to_ascii_lowercase()).collect();
    assert!(!lower_members.contains(&"implement".to_string()), "agent profile name '@implement' should not appear in members: {:?}", config.members);
    assert!(!lower_members.iter().any(|m| m.starts_with('@')), "no @-prefixed names should appear in members: {:?}", config.members);
    // alice (the reporter) SHOULD be in members since she's a real person
    assert!(lower_members.contains(&"alice".to_string()), "real reporter 'alice' should be auto-populated: {:?}", config.members);
}

/// Async `run` with `wait: false` should spawn in the background and let the update
/// return immediately. The child is gated on a release file instead of sleeping a
/// fixed 100ms, and it records how it exited: `done` only when the test opened the
/// gate, `bail` when its own ~30s bound expired. A correctly async update returns
/// while the marker is still absent no matter how slow the update itself was, so
/// the not-blocked assertion cannot false-fail on load. Only the child finishing
/// first fails: `done` is definitive blocking, and `bail` means the update
/// outlasted a ~30s gated child - a blocking regression in practice, reported
/// honestly as inconclusive if the environment could ever stall an async update
/// that long. A Drop guard releases the gate on every exit path, so no spawned
/// child leaks past the test and a blocking regression fails well inside the
/// nextest slow-timeout.
#[cfg(unix)]
#[test]
fn async_run_action_does_not_block() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let marker = fixtures.get_temp_path().join("async_marker.txt");
    let release = fixtures.get_temp_path().join("async_release.txt");
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "async-write.sh",
        &format!(
            "#!/bin/sh\nR=\"{}\"\nM=\"{}\"\ni=0\nwhile [ ! -f \"$R\" ] && [ $i -lt 1500 ]; do\n  sleep 0.02\n  i=$((i + 1))\ndone\nif [ -f \"$R\" ]; then\n  echo done > \"$M\"\nelse\n  echo bail > \"$M\"\nfi\n",
            release.to_string_lossy(),
            marker.to_string_lossy()
        ),
    );

    // Release the gated child on every exit path (assertion failures
    // included) so it always finishes instead of lingering until its bound.
    struct ReleaseGate(std::path::PathBuf);
    impl Drop for ReleaseGate {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.0, "release\n");
        }
    }
    let _release_gate = ReleaseGate(release.clone());

    fixtures.create_config_in_dir(&fixtures.tasks_root, "");
    let automation_yaml = format!(
        "automation:\n  rules:\n    - name: Async run\n      on:\n        updated:\n          run:\n            command: \"{}\"\n            wait: false\n",
        script.to_string_lossy()
    );
    AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Async run test".to_string(), project: Some("ASYN".to_string()), status: None, ..Default::default() },
    )
    .expect("create task");

    // Update returns immediately while the child is still gated.
    let update_start = std::time::Instant::now();
    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("bob".to_string()), ..Default::default() }).expect("update should not block");
    let update_elapsed = update_start.elapsed();

    // Only this test writes the release file, and it has not been written
    // yet, so a child that already finished means the update outlasted it.
    // `done` proves the child completed via a gate this test never opened:
    // definitive blocking. `bail` means the child's own ~30s bound expired
    // during the update: a blocking regression in practice, named honestly
    // as inconclusive in case the environment ever stalls an async update
    // that long. An absent marker proves the update returned first.
    let observed = std::fs::read_to_string(&marker).unwrap_or_default();
    assert!(
        !observed.contains("done"),
        "async run blocked on the child: it completed via the gate before the test released it (update took {:.1}s)",
        update_elapsed.as_secs_f64()
    );
    assert!(
        observed.is_empty(),
        "update outlasted the ~30s gated child (update took {:.1}s, child bailed):          either run blocked on the child or the environment stalled the update past the bound;          rerun to distinguish",
        update_elapsed.as_secs_f64()
    );

    // Open the gate and wait until the child records a terminal value
    // (max 10s). Waiting for terminal content rather than mere file
    // existence closes the partial-write window: `echo done > M` creates
    // M empty before writing, which an exists-only poll can mistake for
    // the child having finished and then read as empty.
    std::fs::write(&release, "release\n").unwrap();
    let final_state = wait_for_file_content(&marker, Instant::now() + Duration::from_secs(10), "the gated child's terminal marker (done or bail)", |content| {
        matches!(content.trim(), "done" | "bail")
    })
    .expect("gated child should record a terminal marker after release");
    assert!(
        final_state.trim() != "bail",
        "gated child bailed: its ~30s bound expired before it saw the release gate (update took {:.1}s)",
        update_elapsed.as_secs_f64()
    );
    assert!(final_state.trim() == "done", "async run command should complete via the gate after release, got {final_state:?}");
}

/// Deterministic regression for the marker partial-write window: a shell
/// `echo done > M` creates M empty before writing, so an exists-only wait
/// can observe an empty (or partial) file and treat the command as complete
/// with no content (the empty-read async-gate failure this suite once
/// showed). The window is forced directly - the marker starts empty and its
/// content is staged behind channel handshakes - so no sleep-based race is
/// involved. The wait's own predicate reports every content it evaluates,
/// which proves the ordering by observation rather than by a timeout:
///
/// 1. an exists-only wait, the pre-fix control, accepts the empty file,
///    which is exactly how the old polling failed;
/// 2. the content wait evaluates the empty marker, then a partial "do"
///    fragment, and keeps running - content is never accepted before the
///    full write, and the predicate never sees "bail" or any other
///    stand-in value that could satisfy it vacuously;
/// 3. only after the full "done" write does the wait complete;
/// 4. a 25ms-bound wait that never completes fails with diagnostics naming
///    the observed file state, so real-site failures self-diagnose.
///
/// Hermetic filesystem/thread test: touches no agent state, so it takes no
/// agent lock.
#[cfg(unix)]
#[test]
fn wait_for_file_content_rejects_empty_partial_write_window() {
    let fixtures = TestFixtures::new();
    let marker = fixtures.get_temp_path().join("partial_write_marker.txt");
    fs::write(&marker, "").expect("create empty marker (forced partial-write window)");

    // 1. Pre-fix control: the exists-only polling this fix replaces accepts
    //    the empty file, so the read that follows it observes no content.
    let legacy_deadline = Instant::now() + Duration::from_secs(2);
    while !marker.exists() && Instant::now() < legacy_deadline {
        sleep(Duration::from_millis(50));
    }
    let legacy_read = fs::read_to_string(&marker).expect("legacy wait should read the marker");
    assert!(legacy_read.is_empty(), "control: the exists-only wait must observe the forced empty window, got {legacy_read:?}");

    // Stage the content behind handshakes: nothing can write the marker
    // until this test signals, so every refusal below holds by
    // construction, not timing luck. The predicate reports each content it
    // evaluates, proving the wait kept refusing up to the real write.
    let (stage_tx, stage_rx) = std::sync::mpsc::channel::<&'static str>();
    let (staged_tx, staged_rx) = std::sync::mpsc::channel::<()>();
    let (observed_tx, observed_rx) = std::sync::mpsc::channel::<String>();
    let (result_tx, result_rx) = std::sync::mpsc::channel::<Result<String, String>>();
    let writer_marker = marker.clone();
    let writer = std::thread::spawn(move || {
        for stage in stage_rx {
            fs::write(&writer_marker, stage).expect("write staged marker content");
            staged_tx.send(()).expect("report staged write");
        }
    });
    let waiter_marker = marker.clone();
    let waiter = std::thread::spawn(move || {
        let result = wait_for_file_content(&waiter_marker, Instant::now() + Duration::from_secs(10), "marker content staged behind handshakes", |content| {
            let _ = observed_tx.send(content.to_string());
            content.contains("done")
        });
        let _ = result_tx.send(result);
    });

    // 2. The wait must evaluate the empty marker and refuse it: the first
    //    observation is the empty window itself, and the wait is still
    //    running when that observation arrives.
    let first = observed_rx.recv_timeout(Duration::from_secs(2)).expect("content wait should evaluate the empty marker");
    assert_eq!(first, "", "first evaluated content must be the forced empty window");
    if let Ok(premature) = result_rx.try_recv() {
        panic!("content wait completed on empty content, got {premature:?}");
    }

    // A partial fragment is refused the same way: the wait evaluates "do"
    // and keeps running until the full content exists.
    stage_tx.send("do\n").expect("stage partial fragment");
    staged_rx.recv().expect("partial fragment staged");
    loop {
        let observed = observed_rx.recv_timeout(Duration::from_secs(2)).expect("content wait should evaluate the staged content");
        assert!(observed.is_empty() || observed == "do\n", "unexpected intermediate content: {observed:?}");
        if observed == "do\n" {
            break;
        }
    }
    if let Ok(premature) = result_rx.try_recv() {
        panic!("content wait completed on partial content, got {premature:?}");
    }

    // 3. Only the full write completes the wait; the staged-write handshake
    //    orders the write before this point.
    stage_tx.send("done\n").expect("stage full content");
    staged_rx.recv().expect("full content staged");
    let completed = result_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("content wait should finish after the full write")
        .expect("content wait should succeed after the full write");
    assert_eq!(completed.trim(), "done");

    drop(stage_tx);
    writer.join().expect("writer thread should finish");
    waiter.join().expect("waiter thread should finish");

    // 4. Never-completing waits fail with diagnostics naming the observed
    //    file state, so real-site failures are self-explanatory.
    let absent = fixtures.get_temp_path().join("never_written_marker.txt");
    let refusal =
        wait_for_file_content(&absent, Instant::now() + Duration::from_millis(25), "a marker that is never written", |content| content.contains("done"))
            .expect_err("never-written marker must time out");
    assert!(refusal.contains("file exists: false"), "diagnostics should state that the file is absent, got: {refusal}");
    let stale_refusal =
        wait_for_file_content(&marker, Instant::now() + Duration::from_millis(25), "a marker that never gains the awaited content", |content| {
            content.contains("finished")
        })
        .expect_err("marker without the awaited content must time out");
    assert!(
        stale_refusal.contains("file exists: true") && stale_refusal.contains("done"),
        "diagnostics should state the existing file and its content, got: {stale_refusal}"
    );
}

/// Deterministic regression for the split-budget completion flaw the old
/// template test had. Source-proven ordering (not timing): the job status
/// publishes inside `update_job` in `finalize_job` BEFORE the status-log
/// write (fs io), the registry re-lock, and `apply_job_event`'s config +
/// storage + task reads, and only then does the blocking run command
/// (`wait` defaults to true) spawn `/bin/sh` and publish its artifact. A
/// barrier that polls job status returns inside that window, so a fresh
/// per-phase budget for the artifact wait re-spends the first phase's
/// budget and can fail while most of the combined budget is still unspent.
///
/// This test owns the whole timeline through an injected clock — the same
/// probe-then-deadline decision order as the real waits, with ticks
/// standing in for the real 50ms sleeps — so no wall time passes and no
/// race is involved. Synthetic scale is 1/10 of the real budget: the
/// status flips at 60ms, the artifact lands at 660ms (a delayed
/// post-status dispatch standing in for fs contention under a concurrent
/// build), still inside the combined 1000ms budget. The old pattern fails
/// that timeline by construction; the shared absolute deadline from the
/// trigger covers it. The synthetic delay models a plausible window; the
/// exact cause of the historical one-off 5.133s failure is unproven (its
/// log is gone) and is not claimed here. Hermetic: touches no agent
/// state, so it takes no agent lock.
#[cfg(unix)]
#[test]
fn shared_artifact_deadline_covers_delayed_post_status_dispatch() {
    const TICK: Duration = Duration::from_millis(50);
    const OLD_PHASE_BUDGET: Duration = Duration::from_millis(500);
    const SHARED_BUDGET: Duration = Duration::from_millis(1000);
    const STATUS_FLIP: Duration = Duration::from_millis(60);
    const ARTIFACT_READY: Duration = Duration::from_millis(660);

    // The synthetic clock only advances in `tick`, mirroring the real
    // waits' 50ms poll interval; probes are pure functions of it.
    let clock = std::cell::Cell::new(Instant::now());
    let start = clock.get();
    let mut now = || clock.get();
    let mut tick = || clock.set(clock.get() + TICK);
    let mut status_probe = || (clock.get().duration_since(start) >= STATUS_FLIP).then_some("completed");
    let mut artifact_probe = || (clock.get().duration_since(start) >= ARTIFACT_READY).then_some("TMPL-1|Template expansion test");

    // The real waits' decision order: probe first, then deadline, then
    // wait one interval. The injected clock makes it deterministic.
    fn synthetic_poll<T>(
        deadline: Instant,
        probe: &mut dyn FnMut() -> Option<T>,
        now: &mut dyn FnMut() -> Instant,
        tick: &mut dyn FnMut(),
    ) -> Option<(T, Instant)> {
        loop {
            if let Some(value) = probe() {
                let at = now();
                return Some((value, at));
            }
            if now() >= deadline {
                return None;
            }
            tick();
        }
    }

    // Old phase 1 (control): the status barrier succeeds the moment the
    // status publishes — while the artifact is still absent. That instant
    // IS the split window: status observable, subject action unfinished.
    let (status, _seen_at) =
        synthetic_poll(clock.get() + OLD_PHASE_BUDGET, &mut status_probe, &mut now, &mut tick).expect("status barrier observes the synthetic status flip");
    assert_eq!(status, "completed");
    assert!(artifact_probe().is_none(), "split window: artifact must be absent when the status barrier returns");

    // Old phase 2 (control): the artifact wait gets a fresh phase budget
    // starting at the status flip, so it expires before the artifact even
    // though the combined budget is far from spent.
    let old_artifact = synthetic_poll(clock.get() + OLD_PHASE_BUDGET, &mut artifact_probe, &mut now, &mut tick);
    assert!(old_artifact.is_none(), "old split budgets must miss the delayed post-status artifact");
    let old_failed_after = clock.get().duration_since(start);
    assert!(old_failed_after < SHARED_BUDGET, "old pattern must fail with combined budget remaining, failed after {old_failed_after:?}");

    // New pattern: reset to the trigger instant and run the whole
    // pipeline under ONE shared absolute deadline — no status barrier; the
    // artifact (both expansions) is the completion predicate.
    clock.set(start);
    let (artifact, artifact_at) =
        synthetic_poll(clock.get() + SHARED_BUDGET, &mut artifact_probe, &mut now, &mut tick).expect("shared deadline covers the delayed post-status dispatch");
    assert_eq!(artifact, "TMPL-1|Template expansion test");
    assert!(artifact_at.duration_since(start) <= SHARED_BUDGET, "artifact completes within the shared budget");

    // Post-barrier independent state: the status published earlier and
    // stays published — read as actual state, never polled as a barrier.
    assert_eq!(status_probe().expect("status stays published after the artifact"), "completed");
}

/// Date condition operators: `before`, `within`, `older_than` on due_date field.
#[cfg(unix)]
#[test]
fn date_condition_before_today_matches_overdue_task() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(&fixtures.tasks_root, "");
    // Rule: tag overdue tasks (due_date before today)
    let automation_yaml = r#"
automation:
  rules:
    - name: Tag overdue
      when:
        due_date: { before: "today", exists: true }
      on:
        updated:
          add:
            tags: [overdue]
"#;
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    // Create task with a past due date
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Overdue task".to_string(),
            project: Some("DATE".to_string()),
            status: None,
            due_date: Some("2020-01-01".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    // Update to trigger automation
    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("bob".to_string()), ..Default::default() }).expect("update");

    let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
    assert!(refreshed.tags.iter().any(|t| t == "overdue"), "overdue task should be tagged: {:?}", refreshed.tags);

    // Create task with a future due date — should NOT match
    let future_task = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Future task".to_string(),
            project: Some("DATE".to_string()),
            status: None,
            due_date: Some("2099-12-31".to_string()),
            ..Default::default()
        },
    )
    .expect("create future task");

    TaskService::update(&mut storage, &future_task.id, TaskUpdate { assignee: Some("alice".to_string()), ..Default::default() }).expect("update future");

    let future_refreshed = TaskService::get(&storage, &future_task.id, None).expect("get task");
    assert!(!future_refreshed.tags.iter().any(|t| t == "overdue"), "future task should NOT be tagged overdue: {:?}", future_refreshed.tags);
}

/// Date condition: `older_than` matches tasks created more than N days ago.
#[cfg(unix)]
#[test]
fn date_condition_older_than_matches_stale_created() {
    use lotar::services::automation_service::AutomationEvent;

    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, "");
    let automation_yaml = r#"
automation:
  rules:
    - name: Stale created
      when:
        created: { older_than: "30d" }
      on:
        updated:
          add:
            tags: [stale]
"#;
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    // Create a task (it will have created=now, which is NOT older than 30d)
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Recent task".to_string(), project: Some("STALE".to_string()), status: None, ..Default::default() },
    )
    .expect("create task");

    // Simulate: rule should NOT match (task created just now)
    let result = AutomationService::simulate(&fixtures.tasks_root, &created.id, AutomationEvent::Updated).expect("simulate");
    assert!(!result.matched, "recent task should not match older_than:30d");

    for (number, days, expected) in [(2, 29, false), (3, 31, true)] {
        let at = jiff::Timestamp::now() - time::days(days);
        fs::write(
            fixtures.tasks_root.join(format!("STALE/{number}.yml")),
            format!("title: Created {days} days ago\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: {at}\nmodified: {at}\n"),
        )
        .expect("write older task");
        let result = AutomationService::simulate(&fixtures.tasks_root, &format!("STALE-{number}"), AutomationEvent::Updated).expect("simulate");
        assert_eq!(result.matched, expected, "task created {days} days ago against older_than:30d");
    }
}

/// Assignment strategies: `@round_robin` rotates through project members.
#[cfg(unix)]
#[test]
fn assignment_strategy_round_robin() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(&fixtures.tasks_root, "default:\n  members:\n    - alice\n    - bob\n    - carol\n");
    let automation_yaml = r#"
automation:
  rules:
    - name: Round robin assign
      when:
        assignee:
          exists: false
      on:
        created:
          set:
            assignee: "@round_robin"
"#;
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let mut assignees = Vec::new();
    for i in 0..6 {
        let created = TaskService::create(
            &mut storage,
            TaskCreate { title: format!("Round robin {i}"), project: Some("RR".to_string()), status: None, ..Default::default() },
        )
        .expect("create task");
        // Re-read: automation changes happen inside create but aren't reflected in the return value
        let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
        if let Some(a) = refreshed.assignee.as_deref() {
            assignees.push(a.to_string());
        }
    }

    // All three members should appear at least once in 6 assignments
    assert!(assignees.iter().any(|a| a == "alice"), "alice should appear: {:?}", assignees);
    assert!(assignees.iter().any(|a| a == "bob"), "bob should appear: {:?}", assignees);
    assert!(assignees.iter().any(|a| a == "carol"), "carol should appear: {:?}", assignees);
}

/// Assignment strategy: `@random` picks a project member, never an agent profile listed among the members.
#[cfg(unix)]
#[test]
fn assignment_strategy_random_picks_only_members() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        "default:\n  members: [alice, bob, helper, '@helper', Reviewer]\nagents:\n  helper:\n    runner: command\n    command: 'true'\n  reviewer:\n    runner: command\n    command: 'true'\n",
    );
    let automation_yaml = r#"
automation:
  rules:
    - name: Random assign
      when:
        assignee: { exists: false }
      on:
        created:
          set:
            assignee: "@random"
"#;
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    // Enough picks that a profile left in the draw (3 of 5 entries) shows up. The reporter is named because
    // a new ticket's reporter joins the members.
    for i in 0..20 {
        let created = TaskService::create(
            &mut storage,
            TaskCreate { title: format!("Random {i}"), project: Some("RND".to_string()), reporter: Some("alice".to_string()), ..Default::default() },
        )
        .expect("create task");
        let assignee = TaskService::get(&storage, &created.id, None).expect("get task").assignee;
        assert!(matches!(assignee.as_deref(), Some("alice" | "bob")), "@random should pick alice or bob, got {assignee:?}");
    }
}

/// Assignment strategy: `@least_busy` picks member with fewest active tasks.
#[cfg(unix)]
#[test]
fn assignment_strategy_least_busy() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(&fixtures.tasks_root, "default:\n  members:\n    - alice\n    - bob\n");
    let automation_yaml = r#"
automation:
  rules:
    - name: Least busy assign
      when:
        assignee: { exists: false }
      on:
        created:
          set:
            assignee: "@least_busy"
"#;
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();

    // Pre-assign 3 tasks to alice (makes her busier)
    for i in 0..3 {
        let t = TaskService::create(
            &mut storage,
            TaskCreate {
                title: format!("Alice task {i}"),
                project: Some("LB".to_string()),
                status: None,
                assignee: Some("alice".to_string()),
                ..Default::default()
            },
        )
        .expect("create alice task");
        // Ensure they're active — set status to InProgress
        TaskService::update(&mut storage, &t.id, TaskUpdate { status: Some("InProgress".into()), ..Default::default() }).expect("set in-progress");
    }

    // Create a task without assignee — automation should pick bob (least busy)
    let new_task = TaskService::create(
        &mut storage,
        TaskCreate { title: "Least busy test".to_string(), project: Some("LB".to_string()), status: None, ..Default::default() },
    )
    .expect("create unassigned task");

    let refreshed = TaskService::get(&storage, &new_task.id, None).expect("get task");
    assert_eq!(refreshed.assignee.as_deref(), Some("bob"), "should assign to least busy member (bob has 0 active tasks, alice has 3)");
}

/// A workspace for `@least_busy` across projects: `Shipped` is open in AAA and done in BBB. The members are in
/// reverse alphabetical order, so a pick by name differs from a pick by list position.
#[cfg(unix)]
fn least_busy_two_project_fixtures() -> TestFixtures {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, "default:\n  members: [zoe, adam]\nissue:\n  states: [Todo, Shipped, Done]\n  done_states: [Done]\n");
    for (project, done_states) in [("AAA", "[Done]"), ("BBB", "[Shipped, Done]")] {
        let dir = fixtures.tasks_root.join(project);
        fs::create_dir_all(&dir).expect("create project dir");
        fixtures.create_config_in_dir(&dir, &format!("issue:\n  done_states: {done_states}\n"));
    }
    let automation_yaml = r#"
automation:
  rules:
    - name: Least busy assign
      when:
        assignee: { exists: false }
      on:
        created:
          set:
            assignee: "@least_busy"
"#;
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");
    fixtures
}

/// Creates a ticket and returns its saved assignee. The reporter is named because a new ticket's reporter joins
/// the members.
#[cfg(unix)]
fn create_and_read_assignee(storage: &mut lotar::storage::manager::Storage, project: &str, status: &str, assignee: Option<&str>) -> Option<String> {
    let created = TaskService::create(
        storage,
        TaskCreate {
            title: format!("{project} {status}"),
            project: Some(project.to_string()),
            status: Some(status.into()),
            reporter: Some("zoe".to_string()),
            assignee: assignee.map(str::to_string),
            ..Default::default()
        },
    )
    .expect("create task");
    let saved = TaskService::get(storage, &created.id, None).expect("get task");
    assert_eq!(saved.status.as_str(), status);
    saved.assignee
}

/// DEV-2279: `@least_busy` counts open tickets of every project, each by its own project's `issue.done_states`.
#[cfg(unix)]
#[test]
fn assignment_strategy_least_busy_uses_each_projects_done_states() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = least_busy_two_project_fixtures();
    let mut storage = fixtures.create_storage();

    for _ in 0..2 {
        create_and_read_assignee(&mut storage, "BBB", "Todo", Some("zoe"));
    }
    for _ in 0..3 {
        create_and_read_assignee(&mut storage, "BBB", "Shipped", Some("adam"));
    }
    let picked = create_and_read_assignee(&mut storage, "AAA", "Todo", None);
    assert_eq!(picked.as_deref(), Some("adam"), "zoe has 2 open in BBB; adam's 3 Shipped there are done");

    // The same status is open in AAA: adam now has 3 open tickets against zoe's 2.
    for _ in 0..2 {
        create_and_read_assignee(&mut storage, "AAA", "Shipped", Some("adam"));
    }
    let picked = create_and_read_assignee(&mut storage, "AAA", "Todo", None);
    assert_eq!(picked.as_deref(), Some("zoe"), "adam's 2 Shipped in AAA are open, so adam has 3 open and zoe 2");
}

/// DEV-2279: with equal open counts `@least_busy` picks the first configured member, not the first name.
#[cfg(unix)]
#[test]
fn assignment_strategy_least_busy_gives_ties_to_the_first_member() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = least_busy_two_project_fixtures();
    let mut storage = fixtures.create_storage();

    create_and_read_assignee(&mut storage, "AAA", "Todo", Some("adam"));
    create_and_read_assignee(&mut storage, "BBB", "Todo", Some("zoe"));
    let picked = create_and_read_assignee(&mut storage, "AAA", "Todo", None);
    assert_eq!(picked.as_deref(), Some("zoe"), "one open ticket each: the first member in the list wins");
}

/// Sprint condition: `sprint: { exists: false }` matches tasks not in any sprint.
/// Sprint action: `add: { sprint: "@active" }` adds the task to the active sprint.
#[cfg(unix)]
#[test]
fn sprint_condition_and_add_to_active() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(&fixtures.tasks_root, "default:\n  members:\n    - alice\n");
    let automation_yaml = r#"
automation:
  rules:
    - name: Auto-assign to sprint
      when:
        sprint:
          exists: false
      on:
        created:
          add:
            sprint: "@active"
"#;
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();

    // Create an active sprint
    let sprint = Sprint { actual: Some(SprintActual { started_at: Some(time::now_rfc3339()), closed_at: None }), ..Default::default() };
    let outcome = SprintService::create(&mut storage, sprint, None).expect("create sprint");
    let sprint_id = outcome.record.id;

    // Create a task — automation should add it to the active sprint
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Sprint auto-add".to_string(), project: Some("SP".to_string()), status: None, ..Default::default() },
    )
    .expect("create task");

    // Re-read task to see automation effects
    let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
    assert!(refreshed.sprints.contains(&sprint_id), "task should be in sprint #{}: sprints={:?}", sprint_id, refreshed.sprints);

    // Create a second task that's already in a sprint — rule should NOT match
    let second = TaskService::create(
        &mut storage,
        TaskCreate { title: "Already in sprint".to_string(), project: Some("SP".to_string()), status: None, sprints: vec![sprint_id], ..Default::default() },
    )
    .expect("create second task");

    let refreshed2 = TaskService::get(&storage, &second.id, None).expect("get second task");
    // Should still be in the sprint (was already there)
    assert!(refreshed2.sprints.contains(&sprint_id), "second task should keep sprint membership");
}

/// Sprint condition `@active`, as a plain value, `equals` and `in`: matches a task in a running sprint only.
#[cfg(unix)]
#[test]
fn sprint_condition_active_matches_only_the_running_sprint() {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, "");
    let mut storage = fixtures.create_storage();

    let mut add_task = |title: &str| {
        TaskService::create(&mut storage, TaskCreate { title: title.to_string(), project: Some("SA".to_string()), ..Default::default() })
            .expect("create task")
            .id
    };
    let without_sprint = add_task("In no sprint");
    let in_closed = add_task("In the closed sprint");
    let in_active = add_task("In the active sprint");

    let days_ago = |days| Some((jiff::Timestamp::now() - time::days(days)).to_string());
    for (task, closed_at) in [(&in_closed, days_ago(5)), (&in_active, None)] {
        let sprint = Sprint {
            actual: Some(SprintActual { started_at: days_ago(10), closed_at }),
            tasks: vec![SprintTaskEntry { id: task.clone(), ..Default::default() }],
            ..Default::default()
        };
        let id = SprintService::create(&mut storage, sprint, None).expect("create sprint").record.id;
        assert_eq!(TaskService::get(&storage, task, None).expect("get task").sprints, [id], "{task} is in its sprint");
    }

    for condition in ["'@active'", "{ equals: '@active' }", "{ in: ['@active'] }"] {
        let automation_yaml = format!(
            "automation:\n  rules:\n    - name: Active sprint\n      when:\n        sprint: {condition}\n      on:\n        updated:\n          add:\n            tags: [current]\n"
        );
        AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");
        for (task, expected) in [(&in_active, true), (&in_closed, false), (&without_sprint, false)] {
            let result = AutomationService::simulate(&fixtures.tasks_root, task, AutomationEvent::Updated).expect("simulate");
            assert_eq!(result.matched, expected, "sprint: {condition} on {task}");
        }
    }
}

#[test]
fn relationship_action_add_and_remove() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(&fixtures.tasks_root, "default:\n  members:\n    - alice\n");

    // Automation: on created, add depends_on and related relationships
    let yaml = r#"
automation:
  rules:
    - name: add-rels
      on:
        created:
          add:
            depends_on: "RL-1"
            related: ["RL-1"]
"#;
    AutomationService::set(&fixtures.tasks_root, Some("RL"), yaml).expect("set automation");
    let mut storage = fixtures.create_storage();

    // Create first task (RL-1) — this one will be the target of relationships
    let _t1 =
        TaskService::create(&mut storage, TaskCreate { title: "First task".to_string(), project: Some("RL".to_string()), status: None, ..Default::default() })
            .expect("create first task");

    // Create second task (RL-2) — automation should add relationships
    let t2 =
        TaskService::create(&mut storage, TaskCreate { title: "Second task".to_string(), project: Some("RL".to_string()), status: None, ..Default::default() })
            .expect("create second task");

    let refreshed = TaskService::get(&storage, &t2.id, None).expect("get second task");
    assert!(refreshed.relationships.depends_on.contains(&"RL-1".to_string()), "should have depends_on: RL-1, got {:?}", refreshed.relationships.depends_on);
    assert!(refreshed.relationships.related.contains(&"RL-1".to_string()), "should have related: RL-1, got {:?}", refreshed.relationships.related);

    // Now update automation to remove the depends_on on update
    let yaml2 = r#"
automation:
  rules:
    - name: remove-rels
      when:
        status: InProgress
      on:
        updated:
          remove:
            depends_on: "RL-1"
"#;
    AutomationService::set(&fixtures.tasks_root, Some("RL"), yaml2).expect("set automation 2");

    // Update the second task status to InProgress
    let _updated = TaskService::update(&mut storage, &t2.id, TaskUpdate { status: Some("InProgress".to_string()), ..Default::default() }).expect("update task");

    let refreshed2 = TaskService::get(&storage, &t2.id, None).expect("get second task after");
    assert!(!refreshed2.relationships.depends_on.contains(&"RL-1".to_string()), "depends_on should be removed, got {:?}", refreshed2.relationships.depends_on);
    // related was not removed so should still be there
    assert!(refreshed2.relationships.related.contains(&"RL-1".to_string()), "related should still be there, got {:?}", refreshed2.relationships.related);
}

#[cfg(unix)]
#[test]
fn review_transitions_require_reporter_identity() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        "default:\n  reporter: reviewer\nissue:\n  states: [Todo, InProgress, Review, Done]\n  priorities: [Low, Medium]\n  types: [Feature]\n",
    );
    lotar::utils::identity::invalidate_identity_cache(Some(fixtures.tasks_root.as_path()));

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Human review gate".to_string(),
            project: Some("REV".to_string()),
            status: None,
            reporter: Some("sam".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update_with_context(
        &mut storage,
        &created.id,
        TaskUpdate { status: Some("Review".to_string()), assignee: Some("sam".to_string()), ..Default::default() },
        TaskUpdateContext::automation_disabled(),
    )
    .expect("set task to review");

    let err = TaskService::update(
        &mut storage,
        &created.id,
        TaskUpdate { status: Some("InProgress".to_string()), assignee: Some("implement".to_string()), ..Default::default() },
    )
    .expect_err("non-reporter should be blocked");

    assert!(err.to_string().contains("Only reporter 'sam'"), "unexpected error: {err}");
}

#[cfg(unix)]
#[test]
fn reporter_can_advance_review_ticket() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        "default:\n  reporter: sam\nissue:\n  states: [Todo, InProgress, Review, Done]\n  priorities: [Low, Medium]\n  types: [Feature]\n",
    );
    lotar::utils::identity::invalidate_identity_cache(Some(fixtures.tasks_root.as_path()));

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Reporter review approval".to_string(),
            project: Some("REV".to_string()),
            status: None,
            reporter: Some("sam".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update_with_context(
        &mut storage,
        &created.id,
        TaskUpdate { status: Some("Review".to_string()), assignee: Some("sam".to_string()), ..Default::default() },
        TaskUpdateContext::automation_disabled(),
    )
    .expect("set task to review");

    let updated = TaskService::update(
        &mut storage,
        &created.id,
        TaskUpdate { status: Some("InProgress".to_string()), assignee: Some("implement".to_string()), ..Default::default() },
    )
    .expect("reporter should be allowed to advance review");

    assert_eq!(updated.status.as_str(), "InProgress");
    assert_eq!(updated.assignee.as_deref(), Some("implement"));
}

#[cfg(unix)]
#[test]
fn clarification_handoff_to_reporter_survives_job_failure() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        "default:\n  reporter: reviewer\nissue:\n  states: [Todo, InProgress, HelpNeeded, Done]\n  priorities: [Low, Medium]\n  types: [Feature]\nagents:\n  implement:\n    runner: command\n    command: /usr/bin/true\n",
    );

    let automation_yaml = "automation:\n  rules:\n    - name: Implement failure fallback\n      when:\n        assignee: \"@implement\"\n      on:\n        error:\n          set:\n            status: HelpNeeded\n            assignee: \"@me\"\n          add:\n            tags: [agent-error]\n";
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Clarification handoff".to_string(),
            project: Some("ASK".to_string()),
            status: None,
            reporter: Some("sam".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
        .expect("assign implement agent");

    TaskService::update_with_context(
        &mut storage,
        &created.id,
        TaskUpdate { status: Some("HelpNeeded".to_string()), assignee: Some("sam".to_string()), ..Default::default() },
        TaskUpdateContext::automation_disabled(),
    )
    .expect("agent hands ticket back to reporter");

    AutomationService::apply_job_event(
        fixtures.tasks_root.as_path(),
        &created.id,
        AutomationEvent::JobFailed,
        Some(AutomationJobContext {
            job_id: "job-clarify".to_string(),
            runner: "command".to_string(),
            agent: Some("implement".to_string()),
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        }),
    )
    .expect("apply job failure");

    let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
    assert_eq!(refreshed.status.as_str(), "HelpNeeded");
    assert_eq!(refreshed.assignee.as_deref(), Some("sam"));
    assert!(!refreshed.tags.iter().any(|tag| tag == "agent-error"), "clarification handoff should prevent fallback error automation: {:?}", refreshed.tags);
}

#[cfg(unix)]
#[test]
fn running_agent_can_hand_ticket_back_for_clarification() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();

    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "clarify-agent.sh",
        &format!(
            "#!/bin/sh\n\
set -eu\n\
\"{}\" --tasks-dir \"$LOTAR_TASKS_DIR\" comment \"$LOTAR_TICKET_ID\" \"Need clarification: should this keep the old behavior or switch now?\"\n\
\"{}\" --tasks-dir \"$LOTAR_TASKS_DIR\" status \"$LOTAR_TICKET_ID\" HelpNeeded\n\
\"{}\" --tasks-dir \"$LOTAR_TASKS_DIR\" assignee \"$LOTAR_TICKET_ID\" sam@example.com\n\
exit 1\n",
            crate::common::lotar_bin().display(),
            crate::common::lotar_bin().display(),
            crate::common::lotar_bin().display(),
        ),
    );

    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "default:\n  reporter: reviewer\nissue:\n  states: [Todo, InProgress, HelpNeeded, Done]\n  priorities: [Low, Medium]\n  types: [Feature]\nagents:\n  implement:\n    runner: command\n    command: /bin/sh\n    args:\n      - \"{}\"\n",
            script.to_string_lossy()
        ),
    );

    let automation_yaml = "automation:\n  rules:\n    - name: Implement failure fallback\n      when:\n        assignee: \"@implement\"\n      on:\n        job_start:\n          set:\n            status: InProgress\n        error:\n          set:\n            status: HelpNeeded\n            assignee: \"@me\"\n          add:\n            tags: [agent-error]\n";
    AutomationService::set(&fixtures.tasks_root, None, automation_yaml).expect("set automation");

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Clarification via running agent".to_string(),
            project: Some("ASK".to_string()),
            status: None,
            reporter: Some("sam@example.com".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
        .expect("assign implement agent");

    let job = job_for_ticket(&created.id);
    assert!(wait_for_job_status(&job.id, "failed", 3000), "clarification job did not fail in time");

    assert!(wait_for_task_status(&storage, &created.id, "HelpNeeded", 10_000), "task did not reach HelpNeeded after failure handling");

    let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
    assert_eq!(refreshed.status.as_str(), "HelpNeeded");
    assert_eq!(refreshed.assignee.as_deref(), Some("sam@example.com"));
    assert!(
        refreshed.comments.iter().any(|comment| comment.text.contains("Need clarification:")),
        "expected clarification comment, got {:?}",
        refreshed.comments
    );
    // The handoff is the job's outcome (DEV-531): it replaces the error
    // rule's `set`, and the rest of that rule still runs.
    assert!(refreshed.tags.iter().any(|tag| tag == "agent-error"), "the failed job's rule still adds its tags: {:?}", refreshed.tags);
}

#[cfg(unix)]
#[test]
fn merge_jobs_require_worktrees() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let merge_script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-agent-merge.sh",
        "#!/bin/sh\n\
echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"merge-1\"}'\n\
echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"text\":\"merge done\"}]},\"session_id\":\"merge-1\"}'\n\
exit 0\n",
    );

    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "default:\n  project: MRG\nissue:\n  states: [Todo, Merging, Done]\n  priorities: [Low]\n  types: [Feature]\nagent:\n  worktree:\n    enabled: false\nagents:\n  merge:\n    runner: command\n    command: \"{}\"\n",
            merge_script.to_string_lossy()
        ),
    );

    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Worktree gated merge".to_string(),
            project: Some("MRG".to_string()),
            status: None,
            reporter: Some("sam".to_string()),
            ..Default::default()
        },
    )
    .expect("create task");

    TaskService::update_with_context(
        &mut storage,
        &created.id,
        TaskUpdate { status: Some("Merging".to_string()), assignee: Some("merge".to_string()), ..Default::default() },
        TaskUpdateContext::automation_disabled(),
    )
    .expect("set task to merging");

    let err = AgentJobService::start_job_with_tasks_dir(
        AgentJobCreateRequest {
            ticket_id: created.id.clone(),
            prompt: "merge this ticket".to_string(),
            runner: None,
            agent: Some("merge".to_string()),
            ..Default::default()
        },
        fixtures.tasks_root.as_path(),
    )
    .expect_err("merge job should require worktrees");

    assert!(err.to_string().contains("agent.worktree.enabled=true"), "unexpected error: {err}");
}

/// DEV-566: a merge job doesn't start while a blocking review waits for its
/// rework, also when nothing queued it.
#[test]
fn merge_job_does_not_start_while_review_blocked() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        "default:\n  project: MRG\nissue:\n  states: [Todo, Merging, Done]\n  priorities: [Low]\n  types: [Feature]\nagents:\n  merge:\n    runner: command\n    command: \"true\"\n",
    );
    let mut storage = fixtures.create_storage();
    let created = TaskService::create(
        &mut storage,
        TaskCreate { title: "Blocked merge".to_string(), project: Some("MRG".to_string()), tags: vec!["review-blocked".to_string()], ..Default::default() },
    )
    .expect("create task");

    let err = AgentJobService::start_job_with_tasks_dir(
        AgentJobCreateRequest {
            ticket_id: created.id.clone(),
            prompt: "merge this ticket".to_string(),
            agent: Some("merge".to_string()),
            ..Default::default()
        },
        fixtures.tasks_root.as_path(),
    )
    .expect_err("a blocked review stops the merge");

    assert_eq!(
        err.to_string(),
        format!("Validation error: The @merge job didn't start: {} carries tag review-blocked, and no rework has removed it.", created.id)
    );
}

/// Tests that need a real Git repository (see `common::require_git`).
/// The `git_required` module path is what the gitless nextest profile
/// excludes when the runtime Git capability probe fails (DEV-79).
mod git_required {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn shipped_agent_pipeline_template_runs_end_to_end() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());

        let run_log = fixtures.get_temp_path().join("template-pipeline-run.log");
        let agent_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "template-pipeline-agent.sh",
            &format!(
                r#"#!/bin/sh
profile="${{LOTAR_AGENT_PROFILE:-unknown}}"
printf '%s|%s\n' "$LOTAR_TICKET_ID" "$profile" >> "{}"
sid="${{profile}}-$$"
printf '{{"type":"system","subtype":"init","session_id":"%s"}}\n' "$sid"
case "$profile" in
  implement) echo feature > feature.txt ;;
esac
printf '{{"type":"assistant","message":{{"content":[{{"text":"%s complete"}}]}},"session_id":"%s"}}\n' "$profile" "$sid"
exit 0
"#,
                run_log.to_string_lossy()
            ),
        );

        install_template_workflow(
            &fixtures,
            "PIP",
            "agent-pipeline",
            &[("implement", agent_script.as_path()), ("test", agent_script.as_path()), ("merge", agent_script.as_path())],
        );

        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Shipped pipeline template".to_string(),
                project: Some("PIP".to_string()),
                status: None,
                reporter: Some("Agent Tests".to_string()),
                ..Default::default()
            },
        )
        .expect("create task");

        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
            .expect("assign implementation agent");

        let jobs = wait_for_completed_jobs(&created.id, 3, JOB_END_LIMIT_MS);
        assert_eq!(jobs.len(), 3, "expected implement, test, and merge jobs");

        assert!(wait_for_task_status(&storage, &created.id, "Done", JOB_END_LIMIT_MS), "task did not reach Done after pipeline completed");

        let refreshed = TaskService::get(&storage, &created.id, None).expect("get final task");
        assert_eq!(refreshed.status.as_str(), "Done");
        assert_eq!(refreshed.assignee.as_deref(), Some("Agent Tests"));

        let run_output = fs::read_to_string(&run_log).expect("read pipeline run log");
        let phases: Vec<_> = run_output.lines().collect();
        assert_eq!(phases, vec!["PIP-1|implement", "PIP-1|test", "PIP-1|merge"]);
        // The stubs neither commit nor merge (as a sandboxed agent can't);
        // LoTaR committed the change and fast-forwarded main after the merge job.
        assert!(fixtures.get_temp_path().join("feature.txt").exists(), "the implement change should reach the main checkout through the merge");
        let log = Command::new("git").args(["log", "--format=%s", "-n", "1"]).current_dir(fixtures.get_temp_path()).output().expect("git log");
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "PIP-1 Shipped pipeline template");
    }

    /// When LoTaR can't commit what the agent left behind, the job fails and
    /// the ticket goes back to the reporter instead of moving on without it.
    #[cfg(unix)]
    #[test]
    fn uncommittable_leftover_work_fails_the_job() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());
        let hook = fixtures.get_temp_path().join(".git/hooks/pre-commit");
        fs::write(&hook, "#!/bin/sh\necho 'hook says no' >&2\nexit 1\n").expect("write hook");
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod hook");

        let agent_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "leftover-agent.sh",
            r#"#!/bin/sh
printf '{"type":"system","subtype":"init","session_id":"s"}\n'
echo feature > feature.txt
printf '{"type":"assistant","message":{"content":[{"text":"done"}]},"session_id":"s"}\n'
exit 0
"#,
        );
        install_template_workflow(
            &fixtures,
            "LEF",
            "agent-pipeline",
            &[("implement", agent_script.as_path()), ("test", agent_script.as_path()), ("merge", agent_script.as_path())],
        );

        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Leftover work".to_string(),
                project: Some("LEF".to_string()),
                reporter: Some("Agent Tests".to_string()),
                ..Default::default()
            },
        )
        .expect("create task");
        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
            .expect("assign implementation agent");

        let task =
            wait_for_task_state(&storage, &created.id, "HelpNeeded", Some("Agent Tests"), JOB_END_LIMIT_MS).expect("failed commit should hand the ticket back");
        assert!(task.tags.contains(&"agent-failed".to_string()));
        let job = job_for_ticket(&created.id);
        assert_eq!(job.status, "failed");
        assert!(job.last_message.as_deref().is_some_and(|m| m.contains("could not commit") && m.contains("hook says no")), "{job:?}");
    }

    /// A worktree that lost its tracked files (a removal cut off half way)
    /// doesn't end its job with a commit deleting them: the job fails and the
    /// ticket goes back to the reporter (DEV-1037).
    #[cfg(unix)]
    #[test]
    fn mass_deletion_left_uncommitted_fails_the_job() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        let files = fixtures.get_temp_path().join("files");
        fs::create_dir_all(&files).expect("create files dir");
        for index in 0..150 {
            fs::write(files.join(format!("{index}.txt")), "kept\n").expect("write tracked file");
        }
        init_git_repository(fixtures.get_temp_path());

        let agent_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "deleting-agent.sh",
            r#"#!/bin/sh
printf '{"type":"system","subtype":"init","session_id":"s"}\n'
rm -rf files
printf '{"type":"assistant","message":{"content":[{"text":"done"}]},"session_id":"s"}\n'
exit 0
"#,
        );
        install_template_workflow(
            &fixtures,
            "MDL",
            "agent-pipeline",
            &[("implement", agent_script.as_path()), ("test", agent_script.as_path()), ("merge", agent_script.as_path())],
        );

        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Half-deleted worktree".to_string(),
                project: Some("MDL".to_string()),
                reporter: Some("Agent Tests".to_string()),
                ..Default::default()
            },
        )
        .expect("create task");
        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
            .expect("assign implementation agent");

        let task = wait_for_task_state(&storage, &created.id, "HelpNeeded", Some("Agent Tests"), JOB_END_LIMIT_MS)
            .expect("a mass deletion should hand the ticket back");
        assert!(task.tags.contains(&"agent-failed".to_string()));
        let job = job_for_ticket(&created.id);
        assert_eq!(job.status, "failed");
        assert!(job.last_message.as_deref().is_some_and(|m| m.contains("150 tracked files deleted")), "{job:?}");
        let branch = format!("agent/{}", created.id);
        let log = Command::new("git").args(["log", "--format=%s", &format!("HEAD..{branch}")]).current_dir(fixtures.get_temp_path()).output().expect("git log");
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "", "nothing committed on the ticket branch");
    }

    /// A merge job whose branch can't reach main (main moved on and nobody
    /// rebased) fails, so the ticket goes back to the reporter instead of Done.
    #[cfg(unix)]
    #[test]
    fn merge_job_that_cannot_fast_forward_fails() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());

        let agent_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "unmerged-agent.sh",
            r#"#!/bin/sh
profile="${LOTAR_AGENT_PROFILE:-unknown}"
sid="${profile}-$$"
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$sid"
if [ "$profile" = implement ]; then
  echo feature > feature.txt && git add feature.txt && git commit -qm implement || exit 4
  git -C "$LOTAR_WORKSPACE_ROOT" commit -q --allow-empty -m "main moves on" || exit 4
fi
printf '{"type":"assistant","message":{"content":[{"text":"%s complete"}]},"session_id":"%s"}\n' "$profile" "$sid"
exit 0
"#,
        );
        install_template_workflow(
            &fixtures,
            "UNM",
            "agent-pipeline",
            &[("implement", agent_script.as_path()), ("test", agent_script.as_path()), ("merge", agent_script.as_path())],
        );

        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Unmerged merge".to_string(),
                project: Some("UNM".to_string()),
                reporter: Some("Agent Tests".to_string()),
                ..Default::default()
            },
        )
        .expect("create task");
        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
            .expect("assign implementation agent");

        let task = wait_for_task_state(&storage, &created.id, "HelpNeeded", Some("Agent Tests"), JOB_END_LIMIT_MS)
            .expect("unmerged merge should hand the ticket back");
        assert!(task.tags.contains(&"agent-failed".to_string()));
        let merge_job =
            AgentJobService::list_jobs().into_iter().find(|job| job.ticket_id == created.id && job.agent.as_deref() == Some("merge")).expect("merge job");
        assert_eq!(merge_job.status, "failed");
        assert!(
            merge_job.last_message.as_deref().is_some_and(|m| m.contains("agent/UNM-1 is not merged") && m.contains("can't be fast-forwarded")),
            "{merge_job:?}"
        );
        assert!(!fixtures.get_temp_path().join("feature.txt").exists());
    }

    /// Runs the agent-pipeline template with a merge agent that, like a
    /// sandboxed Codex job, finds its check blocked by the compiler cache
    /// (sccache, `Operation not permitted`) unless `RUSTC_WRAPPER=` turns the
    /// cache off; the stub sets the wrapper itself, so the environment the
    /// tests run in doesn't matter. It retries as the built-in instructions say, and hands the
    /// ticket back when the check then fails on the work (DEV-516). Returns
    /// the ticket at `status` and the merge agent's log.
    #[cfg(unix)]
    fn run_merge_with_sandboxed_check(prefix: &str, feature: &str, status: &str) -> (TestFixtures, lotar::api_types::TaskDTO, String) {
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());
        let check_log = fixtures.get_temp_path().join("check.log");
        let agent_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "sandboxed-check-agent.sh",
            &format!(
                r#"#!/bin/sh
profile="${{LOTAR_AGENT_PROFILE:-unknown}}"
sid="${{profile}}-$$"
log="{log}"
export RUSTC_WRAPPER=sccache
printf '{{"type":"system","subtype":"init","session_id":"%s"}}\n' "$sid"
check() {{
  if [ -n "$RUSTC_WRAPPER" ]; then
    echo "sccache: error: Operation not permitted (os error 1)" >&2
    return 1
  fi
  ! grep -q broken feature.txt
}}
case "$profile" in
  implement) echo "{feature}" > feature.txt ;;
  merge)
    if ! check 2> check.err; then
      if grep -q "Operation not permitted" check.err && printf '%s' "$LOTAR_AGENT_PROMPT" | grep -q "use the fallback the repository's guidance documents"; then
        echo "sandbox blocked; retry with RUSTC_WRAPPER=" >> "$log"
        if ! RUSTC_WRAPPER= check; then
          echo "check failed on the work" >> "$log"
          "{lotar}" comment "$LOTAR_TICKET_ID" "The check fails on the work; not merging." >/dev/null || exit 3
          "{lotar}" status "$LOTAR_TICKET_ID" HelpNeeded >/dev/null || exit 3
          "{lotar}" assignee "$LOTAR_TICKET_ID" "$LOTAR_TICKET_REPORTER" >/dev/null || exit 3
        fi
      else
        echo "handed back at the sandbox block" >> "$log"
        "{lotar}" status "$LOTAR_TICKET_ID" HelpNeeded >/dev/null || exit 3
      fi
    fi
    rm -f check.err ;;
esac
printf '{{"type":"assistant","message":{{"content":[{{"text":"%s complete"}}]}},"session_id":"%s"}}\n' "$profile" "$sid"
exit 0
"#,
                log = check_log.to_string_lossy(),
                lotar = crate::common::lotar_bin().display(),
            ),
        );
        install_template_workflow(
            &fixtures,
            prefix,
            "agent-pipeline",
            &[("implement", agent_script.as_path()), ("test", agent_script.as_path()), ("merge", agent_script.as_path())],
        );
        lotar::utils::identity::invalidate_identity_cache(Some(fixtures.tasks_root.as_path()));

        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Sandboxed check".to_string(),
                project: Some(prefix.to_string()),
                reporter: Some("Agent Tests".to_string()),
                ..Default::default()
            },
        )
        .expect("create task");
        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
            .expect("assign implementation agent");

        // Three agent jobs run before the ticket settles; under full-suite load
        // they outlast the wait floor, so wait for the state and let the limit
        // only catch a hang (DEV-749).
        let task = wait_for_task_state(&storage, &created.id, status, None, JOB_END_LIMIT_MS)
            .unwrap_or_else(|| panic!("{} did not reach {status}: {:?}", created.id, TaskService::get(&storage, &created.id, None)));
        let log = fs::read_to_string(&check_log).unwrap_or_default();
        (fixtures, task, log)
    }

    /// A check the sandbox blocks is retried with the fallback, passes, and the
    /// merge lands (DEV-516).
    #[cfg(unix)]
    #[test]
    fn merge_job_retries_a_sandbox_blocked_check_and_lands() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let (fixtures, task, log) = run_merge_with_sandboxed_check("SBX", "feature", "Done");
        assert_eq!(log, "sandbox blocked; retry with RUSTC_WRAPPER=\n");
        assert_eq!(task.status.as_str(), "Done");
        assert!(fixtures.get_temp_path().join("feature.txt").exists(), "the branch should reach the main checkout");
    }

    /// A check that fails on the work, also after the sandbox retry, stops the
    /// merge: the agent hands the ticket back and LoTaR doesn't fast-forward
    /// the main checkout for it (DEV-516).
    #[cfg(unix)]
    #[test]
    fn merge_job_whose_check_fails_on_the_work_does_not_land() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let (fixtures, task, log) = run_merge_with_sandboxed_check("SBF", "broken", "HelpNeeded");
        assert_eq!(log, "sandbox blocked; retry with RUSTC_WRAPPER=\ncheck failed on the work\n");
        let jobs =
            wait_for_ticket_jobs(&task.id, JOB_END_LIMIT_MS, |jobs| jobs.iter().any(|job| job.agent.as_deref() == Some("merge") && job.finished_at.is_some()));
        let merge_job = jobs.iter().find(|job| job.agent.as_deref() == Some("merge")).expect("merge job");
        assert_eq!(merge_job.status, "completed", "handing back is the agent's result, not a failure to retry: {merge_job:?}");
        let task = TaskService::get(&fixtures.create_storage(), &task.id, None).expect("get task");
        assert_eq!((task.status.as_str(), task.assignee.as_deref()), ("HelpNeeded", Some("Agent Tests")), "the handback sticks");
        assert!(!fixtures.get_temp_path().join("feature.txt").exists(), "a branch whose check fails must not reach the main checkout");
    }

    /// Removes a fixture's agent worktrees, which live next to the fixture
    /// repo and outside its temp dir, on every exit path (DEV-553).
    #[cfg(unix)]
    struct RemoveWorktrees(PathBuf);

    #[cfg(unix)]
    impl RemoveWorktrees {
        fn of(fixtures: &TestFixtures) -> Self {
            let temp_path = fixtures.get_temp_path();
            let root = temp_path.parent().unwrap_or(temp_path).join(".lotar-worktrees");
            Self(root.join(temp_path.file_name().unwrap_or_default()))
        }
    }

    #[cfg(unix)]
    impl Drop for RemoveWorktrees {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
            if let Some(root) = self.0.parent() {
                let _ = fs::remove_dir(root); // only once no other fixture uses it
            }
        }
    }

    /// Runs a merge job without rules for the job's end: the stub agent commits
    /// on its branch, runs `ticket_commands` (lotar subcommands for the ticket)
    /// and leaves the fast-forward to LoTaR, as a sandboxed agent must. Returns
    /// the ended job and the ticket (DEV-516); dropping the returned guard
    /// removes the job's worktree.
    #[cfg(unix)]
    fn run_merge_without_end_rules(
        prefix: &str,
        ticket_commands: &[&str],
    ) -> (TestFixtures, lotar::api_types::AgentJob, lotar::api_types::TaskDTO, RemoveWorktrees) {
        let fixtures = TestFixtures::new();
        let worktrees = RemoveWorktrees::of(&fixtures);
        init_git_repository(fixtures.get_temp_path());
        let lotar = crate::common::lotar_bin();
        let commands: String = ticket_commands.iter().map(|command| format!("\"{}\" {command} >/dev/null || exit 3\n", lotar.display())).collect();
        let script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "no-rules-merge-agent.sh",
            &format!(
                "#!/bin/sh\necho feature > feature.txt && git add feature.txt && git commit -qm \"$LOTAR_TICKET_ID feature\" || exit 4\n{commands}exit 0\n"
            ),
        );
        fixtures.create_config_in_dir(
            &fixtures.tasks_root,
            &format!(
                "default:\n  project: {prefix}\n  reporter: reviewer\nissue:\n  states: [Todo, InProgress, Review, HelpNeeded, Done]\n  priorities: [Low, Medium]\n  types: [Feature]\nagent:\n  worktree:\n    enabled: true\nagents:\n  merge:\n    runner: command\n    command: \"{}\"\n",
                script.to_string_lossy()
            ),
        );
        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate { title: "Merge without end rules".to_string(), project: Some(prefix.to_string()), ..Default::default() },
        )
        .expect("create task");
        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@merge".to_string()), ..Default::default() }).expect("assign merge agent");

        // The job's end (the agent's deferred handback, worktree cleanup) runs
        // after it finishes: wait until its worker is done (DEV-553). Under
        // full-suite load the job outlasts the wait floor, so wait for its end;
        // the limit only catches a hang (DEV-743).
        let jobs = wait_for_ticket_jobs(&created.id, JOB_END_LIMIT_MS, |jobs| {
            jobs.iter().any(|job| job.finished_at.is_some() && AgentJobService::job_settled(&job.id))
        });
        let job = jobs.first().cloned().expect("merge job");
        let task = TaskService::get(&storage, &created.id, None).expect("get task");
        (fixtures, job, task, worktrees)
    }

    /// Without rules for the job's end, a merge agent sets a status when it
    /// finishes, as its instructions say: that is no handback, so LoTaR still
    /// fast-forwards the branch it couldn't (DEV-516).
    #[cfg(unix)]
    #[test]
    fn merge_agent_that_sets_a_status_without_end_rules_still_lands() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let (fixtures, job, task, _worktrees) = run_merge_without_end_rules("NOR", &["status \"$LOTAR_TICKET_ID\" Review"]);
        assert_eq!(job.status, "completed", "{job:?}");
        assert!(fixtures.get_temp_path().join("feature.txt").exists(), "LoTaR fast-forwards the main checkout: {job:?}");
        assert_eq!(task.status.as_str(), "Review");
    }

    /// Without rules for the job's end, a merge agent that hands the ticket
    /// back (a check failed on the work) reassigns it: LoTaR leaves the branch
    /// unmerged (DEV-516).
    #[cfg(unix)]
    #[test]
    fn merge_agent_that_hands_back_without_end_rules_does_not_land() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let (fixtures, job, task, _worktrees) =
            run_merge_without_end_rules("NRH", &["status \"$LOTAR_TICKET_ID\" HelpNeeded", "assignee \"$LOTAR_TICKET_ID\" reviewer"]);
        assert_eq!(job.status, "completed", "{job:?}");
        assert!(
            job.worktree_path.as_deref().is_some_and(|path| Path::new(path).join("feature.txt").exists()),
            "the handed-back work stays in its worktree: {job:?}"
        );
        assert!(!fixtures.get_temp_path().join("feature.txt").exists(), "a handed-back branch must not reach the main checkout: {job:?}");
        assert_eq!((task.status.as_str(), task.assignee.as_deref()), ("HelpNeeded", Some("reviewer")));
    }

    /// A merge job whose branch was rebased onto main elsewhere (T3 Code
    /// rebases a renamed copy of the branch) passes: main has every commit's
    /// change, though not the branch's own commits (DEV-342).
    #[cfg(unix)]
    #[test]
    fn merge_job_whose_branch_was_rebased_elsewhere_passes() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());

        let agent_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "rebased-agent.sh",
            r#"#!/bin/sh
profile="${LOTAR_AGENT_PROFILE:-unknown}"
sid="${profile}-$$"
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$sid"
if [ "$profile" = implement ]; then
  echo feature > feature.txt && git add feature.txt && git commit -qm implement || exit 4
fi
if [ "$profile" = merge ]; then
  git -C "$LOTAR_WORKSPACE_ROOT" commit -q --allow-empty -m "main moves on" || exit 4
  git -C "$LOTAR_WORKSPACE_ROOT" cherry-pick "agent/$LOTAR_TICKET_ID" >/dev/null || exit 4
fi
printf '{"type":"assistant","message":{"content":[{"text":"%s complete"}]},"session_id":"%s"}\n' "$profile" "$sid"
exit 0
"#,
        );
        install_template_workflow(
            &fixtures,
            "RBS",
            "agent-pipeline",
            &[("implement", agent_script.as_path()), ("test", agent_script.as_path()), ("merge", agent_script.as_path())],
        );

        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Rebased elsewhere".to_string(),
                project: Some("RBS".to_string()),
                reporter: Some("Agent Tests".to_string()),
                ..Default::default()
            },
        )
        .expect("create task");
        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
            .expect("assign implementation agent");

        wait_for_task_state(&storage, &created.id, "Done", Some("Agent Tests"), JOB_END_LIMIT_MS).expect("the rebased branch counts as merged");
        let merge_job =
            AgentJobService::list_jobs().into_iter().find(|job| job.ticket_id == created.id && job.agent.as_deref() == Some("merge")).expect("merge job");
        assert_eq!(merge_job.status, "completed", "{merge_job:?}");
        let branch = format!("agent/{}", created.id);
        let ancestor = Command::new("git").args(["merge-base", "--is-ancestor", &branch, "HEAD"]).current_dir(fixtures.get_temp_path()).status().expect("git");
        assert!(!ancestor.success(), "the branch's own commit is not on main");
        assert!(fixtures.get_temp_path().join("feature.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn shipped_agent_reviewed_template_handles_hand_back_failure_review_and_merge() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());

        let run_log = fixtures.get_temp_path().join("template-reviewed-run.log");
        let test_runs = fixtures.get_temp_path().join("test-runs.count");
        let ok_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "template-reviewed-ok.sh",
            &format!(
                r#"#!/bin/sh
profile="${{LOTAR_AGENT_PROFILE:-unknown}}"
printf '%s|%s\n' "$LOTAR_TICKET_ID" "$profile" >> "{}"
sid="${{profile}}-$$"
printf '{{"type":"system","subtype":"init","session_id":"%s"}}\n' "$sid"
if [ "$profile" = implement ]; then
  git commit -q --allow-empty -m "$LOTAR_TICKET_ID work" || exit 4
fi
printf '{{"type":"assistant","message":{{"content":[{{"text":"%s complete"}}]}},"session_id":"%s"}}\n' "$profile" "$sid"
exit 0
"#,
                run_log.to_string_lossy()
            ),
        );
        // First run: the agent needs a decision and hands the ticket back
        // through the lotar CLI, as the built-in instructions describe.
        // Second run: the runner itself fails. Third run: tests pass.
        let test_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "template-reviewed-test.sh",
            &format!(
                r#"#!/bin/sh
profile="${{LOTAR_AGENT_PROFILE:-unknown}}"
printf '%s|%s\n' "$LOTAR_TICKET_ID" "$profile" >> "{log}"
sid="${{profile}}-$$"
printf '{{"type":"system","subtype":"init","session_id":"%s"}}\n' "$sid"
n=$(cat "{count}" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "{count}"
if [ "$n" = 1 ]; then
  "{lotar}" comment "$LOTAR_TICKET_ID" "Need a decision: keep the old API?" >/dev/null || exit 3
  "{lotar}" status "$LOTAR_TICKET_ID" HelpNeeded >/dev/null || exit 3
  "{lotar}" assignee "$LOTAR_TICKET_ID" "$LOTAR_TICKET_REPORTER" >/dev/null || exit 3
  printf '{{"type":"assistant","message":{{"content":[{{"text":"handed back"}}]}},"session_id":"%s"}}\n' "$sid"
  exit 0
fi
if [ "$n" = 2 ]; then
  exit 1
fi
printf '{{"type":"assistant","message":{{"content":[{{"text":"%s complete"}}]}},"session_id":"%s"}}\n' "$profile" "$sid"
exit 0
"#,
                log = run_log.to_string_lossy(),
                count = test_runs.to_string_lossy(),
                lotar = crate::common::lotar_bin().display(),
            ),
        );

        install_template_workflow(
            &fixtures,
            "REV",
            "agent-reviewed",
            &[("implement", ok_script.as_path()), ("test", test_script.as_path()), ("merge", ok_script.as_path())],
        );
        lotar::utils::identity::invalidate_identity_cache(Some(fixtures.tasks_root.as_path()));

        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Shipped reviewed template".to_string(),
                project: Some("REV".to_string()),
                status: None,
                reporter: Some("Agent Tests".to_string()),
                ..Default::default()
            },
        )
        .expect("create task");
        let assign = |storage: &mut lotar::Storage, assignee: &str| {
            TaskService::update(storage, &created.id, TaskUpdate { assignee: Some(assignee.to_string()), ..Default::default() })
                .unwrap_or_else(|err| panic!("assign {assignee}: {err}"))
        };

        // The test agent hands the ticket back; automation leaves it there.
        assign(&mut storage, "@implement");
        let jobs = wait_for_ticket_jobs(&created.id, 6000, |jobs| {
            jobs.iter().any(|job| job.agent.as_deref() == Some("test") && matches!(job.status.as_str(), "completed" | "failed"))
        });
        assert!(jobs.iter().any(|job| job.agent.as_deref() == Some("test") && job.status == "completed"), "hand-back run should complete normally: {jobs:?}");
        let handed_back = wait_for_task_state(&storage, &created.id, "HelpNeeded", Some("Agent Tests"), 6000).expect("agent hand-back should stick");
        assert!(handed_back.comments.iter().any(|c| c.text.contains("Need a decision")));
        assert!(!handed_back.tags.contains(&"agent-failed".to_string()));
        // The agent's own hand-back applies while its job is still ending; an
        // assignment before the job settles would be recorded as its outcome.
        let hand_back_job = jobs.iter().find(|job| job.agent.as_deref() == Some("test")).expect("hand-back job").id.clone();
        let start = Instant::now();
        while !AgentJobService::job_settled(&hand_back_job) && start.elapsed() < Duration::from_secs(6) {
            sleep(Duration::from_millis(20));
        }

        // A runner failure goes back to the reporter instead of looping. The
        // ticket is still HelpNeeded from the hand-back, so wait for the tag.
        assign(&mut storage, "@test");
        let failed = wait_for_task(&storage, &created.id, 6000, |task| {
            task.status.as_str() == "HelpNeeded" && task.assignee.as_deref() == Some("Agent Tests") && task.tags.contains(&"agent-failed".to_string())
        });
        assert!(failed.is_some(), "runner failure should tag agent-failed");

        // Passing tests hand over for review, and review hands over to merge.
        assign(&mut storage, "@test");
        let review_task =
            wait_for_task_state(&storage, &created.id, "Review", Some("Agent Tests"), 6000).expect("task should hand back to reporter for review");
        assert!(review_task.tags.iter().any(|tag| tag == "ready-for-review"));

        assign(&mut storage, "@merge");
        let final_task = wait_for_task_state(&storage, &created.id, "Done", Some("Agent Tests"), 6000).expect("task should complete after merge");
        assert!(!final_task.tags.iter().any(|tag| tag == "ready-for-review"));

        let run_output = fs::read_to_string(&run_log).expect("read reviewed run log");
        let phases: Vec<_> = run_output.lines().collect();
        assert_eq!(phases, vec!["REV-1|implement", "REV-1|test", "REV-1|test", "REV-1|test", "REV-1|merge",]);
    }

    /// DEV-796: agent-team runs implement, a blocking review, the rework, a
    /// passing review and the merge without a person, and a ticket assigned
    /// to @implement by hand gets the work prompt, the rework only the rework.
    /// A person's comment during the review starts no further job.
    #[cfg(unix)]
    #[test]
    fn shipped_agent_team_template_reworks_a_blocked_review_and_merges() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());
        // A job queued for later (what tell_agent does for a command job) stays in the queue file.
        let _queue = crate::common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", fixtures.get_temp_path().join("queue").to_str().unwrap());
        let _no_worker = crate::common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");

        let run_log = fixtures.get_temp_path().join("template-team-run.log");
        let reviews = fixtures.get_temp_path().join("team-reviews.count");
        let go = fixtures.get_temp_path().join("team-review.go");
        let agent_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "template-team-agent.sh",
            &format!(
                r#"#!/bin/sh
profile="${{LOTAR_AGENT_PROFILE:-unknown}}"
# The request is the line after "User request:"; earlier prompts are quoted above it.
case "$(sed -n '/^User request:/{{n;p;q;}}' "$LOTAR_AGENT_PROMPT_FILE")" in
  "Work ticket"*) prompt=work ;;
  "The review of ticket"*) prompt=rework ;;
  "Review the work"*) prompt=review ;;
  "Merge the work"*) prompt=merge ;;
  *) prompt=other ;;
esac
printf '%s|%s|%s\n' "$LOTAR_TICKET_ID" "$profile" "$prompt" >> "{log}"
sid="${{profile}}-$$"
printf '{{"type":"system","subtype":"init","session_id":"%s"}}\n' "$sid"
case "$profile" in
  implement)
    echo "$prompt" >> feature.txt && git add feature.txt && git commit -qm "$LOTAR_TICKET_ID $prompt" || exit 4 ;;
  review)
    n=$(cat "{count}" 2>/dev/null || echo 0)
    n=$((n + 1))
    echo "$n" > "{count}"
    if [ "$n" = 1 ]; then
      # The test comments as a person while this review runs.
      while [ ! -f "{go}" ] && {alive}; do sleep 0.1; done
      "{lotar}" comment "$LOTAR_TICKET_ID" "Review: blocking, feature.txt lacks a test" >/dev/null || exit 3
      "{lotar}" task edit "$LOTAR_TICKET_ID" --tag review-blocked >/dev/null || exit 3
    fi ;;
esac
printf '{{"type":"assistant","message":{{"content":[{{"text":"%s complete"}}]}},"session_id":"%s"}}\n' "$profile" "$sid"
exit 0
"#,
                log = run_log.to_string_lossy(),
                count = reviews.to_string_lossy(),
                go = go.to_string_lossy(),
                lotar = crate::common::lotar_bin().display(),
                alive = crate::common::while_this_test_runs(),
            ),
        );

        install_template_workflow(
            &fixtures,
            "TEAM",
            "agent-team",
            &[
                ("implement", agent_script.as_path()),
                ("implement-retry", agent_script.as_path()),
                ("review", agent_script.as_path()),
                ("merge", agent_script.as_path()),
            ],
        );

        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Shipped team template".to_string(),
                project: Some("TEAM".to_string()),
                status: None,
                reporter: Some("Agent Tests".to_string()),
                ..Default::default()
            },
        )
        .expect("create task");

        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some("@implement".to_string()), ..Default::default() })
            .expect("assign implementation agent");

        // A person's comment during the review job stays on the ticket: it
        // gives neither the review nor the merge the implementer's turn.
        let reviewing = || {
            AgentJobService::list_jobs().into_iter().any(|job| job.ticket_id == created.id && job.agent.as_deref() == Some("review") && job.status == "running")
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(JOB_END_LIMIT_MS);
        while !reviewing() {
            assert!(std::time::Instant::now() < deadline, "the review job should run");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        {
            let _author = crate::common::env_mutex::EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "alex");
            TaskService::add_comment(&mut fixtures.create_storage(), &created.id, "Please also update the docs").expect("comment");
        }
        let queued = AgentQueueService::list_pending(&fixtures.tasks_root).expect("read the queue");
        assert!(queued.is_empty(), "the comment queued no job: {:?}", queued.iter().map(|e| (&e.agent, &e.prompt)).collect::<Vec<_>>());
        fs::write(&go, "").expect("let the review go on");

        let jobs = wait_for_completed_jobs(&created.id, 5, JOB_END_LIMIT_MS);
        assert_eq!(jobs.len(), 5, "expected implement, review, implement, review and merge jobs: {jobs:?}");
        let done = wait_for_task_state(&storage, &created.id, "Done", None, JOB_END_LIMIT_MS).expect("task should be Done after the merge");
        for tag in ["review-blocked", "review-returned", "review-returned-twice", "retried", "merge-retried"] {
            assert!(!done.tags.iter().any(|t| t == tag), "tag {tag} should be cleared on Done: {:?}", done.tags);
        }
        assert!(done.comments.iter().any(|c| c.text.contains("Review: blocking")));
        assert!(done.comments.iter().any(|c| c.author.as_deref() == Some("alex")), "{:?}", done.comments);
        let all_jobs: Vec<_> = AgentJobService::list_jobs().into_iter().filter(|job| job.ticket_id == created.id).map(|job| (job.agent, job.status)).collect();
        assert_eq!(all_jobs.len(), 5, "alex's comments started no job: {all_jobs:?}\n{:?}", done.comments.iter().map(|c| &c.text).collect::<Vec<_>>());

        let run_output = fs::read_to_string(&run_log).expect("read team run log");
        let phases: Vec<_> = run_output.lines().collect();
        assert_eq!(phases, vec!["TEAM-1|implement|work", "TEAM-1|review|review", "TEAM-1|implement|rework", "TEAM-1|review|review", "TEAM-1|merge|merge"]);
        // LoTaR fast-forwarded main to the branch after the merge job.
        let feature = fs::read_to_string(fixtures.get_temp_path().join("feature.txt")).expect("the work reaches main");
        assert_eq!(feature, "work\nrework\n");
    }

    /// DEV-796: in agent-team, a comment on a ticket a person works on leaves
    /// it with them; on a ticket handed back to a person it reaches @implement.
    #[cfg(unix)]
    #[test]
    fn shipped_agent_team_template_tells_implement_only_what_it_should_act_on() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());
        let prompt_file = fixtures.get_temp_path().join("team-told.prompt");
        let script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "team-told.sh",
            &format!(
                "#!/bin/sh\nprintf '%s|%s' \"$LOTAR_AGENT_PROFILE\" \"$LOTAR_AGENT_PROMPT\" > \"{}\"\necho '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}'\n",
                prompt_file.display()
            ),
        );
        install_template_workflow(
            &fixtures,
            "TOLD",
            "agent-team",
            &[("implement", script.as_path()), ("implement-retry", script.as_path()), ("review", script.as_path()), ("merge", script.as_path())],
        );
        let _author = crate::common::env_mutex::EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "alex");
        let mut storage = fixtures.create_storage();
        let mut create = |status: &str| {
            let task =
                TaskService::create(&mut storage, TaskCreate { title: format!("{status} with alex"), project: Some("TOLD".to_string()), ..Default::default() })
                    .expect("create task");
            let update = TaskUpdate { status: Some(status.to_string()), assignee: Some("alex".to_string()), ..Default::default() };
            TaskService::update(&mut storage, &task.id, update).expect("hand to alex");
            task.id
        };
        let working = create("InProgress");
        let asked = create("HelpNeeded");
        let mut storage = fixtures.create_storage();

        TaskService::add_comment(&mut storage, &working, "I'm on it").expect("comment");
        let task = TaskService::get(&storage, &working, None).expect("get task");
        assert_eq!(task.assignee.as_deref(), Some("alex"), "a ticket alex works on stays with alex");
        assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != working), "no agent starts on it");

        TaskService::add_comment(&mut storage, &asked, "Use the second option").expect("comment");
        let job = job_for_ticket(&asked);
        assert!(wait_for_job_status(&job.id, "completed", JOB_END_LIMIT_MS), "the told job runs");
        let told = fs::read_to_string(&prompt_file).expect("told prompt");
        assert!(told.starts_with("implement|") && told.contains("alex commented on ticket"), "{told}");
        assert!(told.contains("Use the second option"), "{told}");
    }

    /// DEV-902: agent-team's "Prerequisites done" rule moves the ticket out of
    /// Blocked, so a second `lotar automation run` doesn't tell the agent again
    /// while the first job still waits for a slot.
    #[cfg(unix)]
    #[test]
    fn shipped_agent_team_template_continues_a_waiting_ticket_once() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());
        // The job tell_agent queues waits in the queue file: no worker takes it.
        let _queue = crate::common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", fixtures.get_temp_path().join("queue").to_str().unwrap());
        let _no_worker = crate::common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        let script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "team-wait.sh",
            "#!/bin/sh\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}'\n",
        );
        install_template_workflow(
            &fixtures,
            "WAIT",
            "agent-team",
            &[("implement", script.as_path()), ("implement-retry", script.as_path()), ("review", script.as_path()), ("merge", script.as_path())],
        );
        let validate = common::lotar_cmd()
            .expect("lotar cmd")
            .current_dir(fixtures.get_temp_path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["config", "validate", "--project=WAIT"])
            .output()
            .expect("run config validate");
        assert!(validate.status.success(), "config validate: {}{}", String::from_utf8_lossy(&validate.stdout), String::from_utf8_lossy(&validate.stderr));

        let mut storage = fixtures.create_storage();
        let docs = TaskService::create(
            &mut storage,
            TaskCreate { title: "Docs".to_string(), project: Some("WAIT".to_string()), status: Some("Done".into()), ..Default::default() },
        )
        .expect("create prerequisite");
        let waiting = TaskService::create(
            &mut storage,
            TaskCreate { title: "Waiting".to_string(), project: Some("WAIT".to_string()), status: Some("Blocked".into()), ..Default::default() },
        )
        .expect("create task");
        TaskService::update_with_context(
            &mut storage,
            &waiting.id,
            TaskUpdate {
                tags: Some(vec!["waits".to_string()]),
                relationships: Some(lotar::types::TaskRelationships { depends_on: vec![docs.id.clone()], ..Default::default() }),
                ..Default::default()
            },
            TaskUpdateContext::automation_disabled(),
        )
        .expect("wait for docs");

        let run = || {
            let output = common::lotar_cmd()
                .expect("lotar cmd")
                .current_dir(fixtures.get_temp_path())
                .args(["automation", "run", "Prerequisites done: continue the waiting ticket"])
                .output()
                .expect("run lotar automation run");
            assert!(output.status.success(), "automation run failed: {}", String::from_utf8_lossy(&output.stderr));
            format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
        };
        let first = run();
        assert!(!first.contains("none match"), "{first}");
        let task = TaskService::get(&storage, &waiting.id, None).expect("get task");
        assert_eq!(task.status.to_string(), "InProgress", "out of Blocked while the job waits: {first}");
        assert!(!task.tags.iter().any(|tag| tag == "waits"), "{:?}", task.tags);
        let comments = task.comments.len();

        let second = run();
        assert!(second.contains("none match"), "{second}");

        let queued: Vec<_> =
            AgentQueueService::list_pending(&fixtures.tasks_root).expect("read the queue").into_iter().filter(|e| e.ticket_id == waiting.id).collect();
        assert_eq!(queued.len(), 1, "one job for the ticket: {:?}", queued.iter().map(|e| (&e.agent, &e.prompt)).collect::<Vec<_>>());
        assert_eq!(queued[0].agent, "implement");
        let task = TaskService::get(&storage, &waiting.id, None).expect("get task");
        assert_eq!(task.status.to_string(), "InProgress");
        assert_eq!(task.comments.len(), comments, "the second run told nothing: {:?}", task.comments.iter().map(|c| &c.text).collect::<Vec<_>>());
    }

    /// Backward compatibility: old YAML keys (job_start, complete, error, cancel) still work.
    #[cfg(unix)]
    #[test]
    fn backward_compat_old_yaml_keys_still_work() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();

        let agent_name = "compat-agent";
        let script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "compat-agent.sh",
            "#!/bin/sh\n\
echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"c-1\"}'\n\
echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"text\":\"compat ok\"}]},\"session_id\":\"c-1\"}'\n\
exit 0\n",
        );

        fixtures.create_config_in_dir(
            &fixtures.tasks_root,
            &format!("agents:\n  {agent_name}:\n    runner: command\n    command: \"{}\"\n", script.to_string_lossy()),
        );
        // Use OLD YAML key names: job_start, complete (not job_started, job_completed)
        let automation_yaml = format!(
            "automation:\n  rules:\n    - name: Backward compat\n      when:\n        assignee: \"@{agent_name}\"\n      on:\n        job_start:\n          set:\n            status: InProgress\n        complete:\n          set:\n            status: Done\n            assignee: \"@reporter\"\n          add:\n            tags: [compat-success]\n"
        );
        AutomationService::set(&fixtures.tasks_root, None, &automation_yaml).expect("set automation");

        let mut storage = fixtures.create_storage();
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Backward compat test".to_string(),
                project: Some("COMPAT".to_string()),
                status: None,
                reporter: Some("reporter-user".to_string()),
                ..Default::default()
            },
        )
        .expect("create task");

        TaskService::update(&mut storage, &created.id, TaskUpdate { assignee: Some(format!("@{agent_name}")), ..Default::default() }).expect("update assignee");

        let job = job_for_ticket(&created.id);
        assert!(wait_for_job_status(&job.id, "completed", 3000), "job did not complete in time (backward compat)");

        assert!(wait_for_task_status(&storage, &created.id, "Done", 10_000), "task did not reach Done (backward compat)");

        let refreshed = TaskService::get(&storage, &created.id, None).expect("get task");
        assert_eq!(refreshed.status.as_str(), "Done");
        assert_eq!(refreshed.assignee.as_deref(), Some("reporter-user"));
        assert!(refreshed.tags.iter().any(|t| t == "compat-success"), "expected compat-success tag, got tags: {:?}", refreshed.tags);
    }

    #[cfg(unix)]
    #[test]
    fn merge_jobs_are_serialized_even_with_parallel_slots() {
        crate::common::require_git();
        let _guard = lock_agent_tests();
        enable_server_mode();
        let fixtures = TestFixtures::new();
        init_git_repository(fixtures.get_temp_path());

        // The merge stub holds until the test opens the gate, so the
        // serialization check does not race the first job's startup time
        // (worktree creation is slow under concurrent load). The loop is
        // bounded (~30s) so a failed test leaves no runaway child.
        let release = fixtures.get_temp_path().join("merge_serial_release.txt");
        let merge_script = write_stub_agent_script(
            fixtures.get_temp_path(),
            "stub-agent-merge-serial.sh",
            &format!(
                "#!/bin/sh\n\
echo '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"merge-serial\"}}'\n\
i=0\n\
while [ ! -f \"{}\" ] && [ $i -lt 1500 ]; do sleep 0.02; i=$((i + 1)); done\n\
echo '{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"text\":\"serialized merge done\"}}]}},\"session_id\":\"merge-serial\"}}'\n\
exit 0\n",
                release.display()
            ),
        );

        fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "default:\n  project: MRG\nissue:\n  states: [Todo, Merging, Done]\n  priorities: [Low]\n  types: [Feature]\nagent:\n  worktree:\n    enabled: true\n    max_parallel_jobs: 4\n    cleanup_on_done: true\nagents:\n  merge:\n    runner: command\n    command: \"{}\"\n",
            merge_script.to_string_lossy()
        ),
    );

        let mut storage = fixtures.create_storage();
        let first = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Serialized merge one".to_string(),
                project: Some("MRG".to_string()),
                status: None,
                reporter: Some("sam".to_string()),
                ..Default::default()
            },
        )
        .expect("create first task");
        let second = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Serialized merge two".to_string(),
                project: Some("MRG".to_string()),
                status: None,
                reporter: Some("sam".to_string()),
                ..Default::default()
            },
        )
        .expect("create second task");

        for ticket_id in [&first.id, &second.id] {
            TaskService::update_with_context(
                &mut storage,
                ticket_id,
                TaskUpdate { status: Some("Merging".to_string()), assignee: Some("merge".to_string()), ..Default::default() },
                TaskUpdateContext::automation_disabled(),
            )
            .expect("set task to merging");
            // Each ticket's work is on main already, so its merge has nothing to do (DEV-680).
            let landed = Command::new("git")
                .args(["-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", &format!("{ticket_id} work")])
                .current_dir(fixtures.get_temp_path())
                .status()
                .expect("git");
            assert!(landed.success(), "commit the ticket's work");
        }

        let first_job = AgentJobService::start_job_with_tasks_dir(
            AgentJobCreateRequest {
                ticket_id: first.id.clone(),
                prompt: "merge first".to_string(),
                runner: None,
                agent: Some("merge".to_string()),
                ..Default::default()
            },
            fixtures.tasks_root.as_path(),
        )
        .expect("start first merge job");
        let second_job = AgentJobService::start_job_with_tasks_dir(
            AgentJobCreateRequest {
                ticket_id: second.id.clone(),
                prompt: "merge second".to_string(),
                runner: None,
                agent: Some("merge".to_string()),
                ..Default::default()
            },
            fixtures.tasks_root.as_path(),
        )
        .expect("start second merge job");

        // Open the gate on every exit path so a failed assertion leaves no gated child.
        struct ReleaseGate(std::path::PathBuf);
        impl Drop for ReleaseGate {
            fn drop(&mut self) {
                let _ = std::fs::write(&self.0, "release\n");
            }
        }
        let _release_gate = ReleaseGate(release.clone());
        assert!(wait_for_job_status(&first_job.id, "running", 10_000), "first merge job should start");
        // With four free slots, only merge serialization keeps the second job waiting.
        sleep(Duration::from_millis(300));
        let second_status = AgentJobService::get_job(&second_job.id).map(|job| job.status);
        assert_eq!(second_status.as_deref(), Some("queued"), "second merge job must wait while the first runs");

        fs::write(&release, "release\n").expect("open merge gate");
        assert!(wait_for_job_status(&first_job.id, "completed", 10_000), "first merge job should complete");
        assert!(wait_for_job_status(&second_job.id, "completed", 10_000), "second merge job should complete");
    }
}

/// DEV-202: cancelling a job also stops commands the agent started in their
/// own session or process group (Codex and Copilot run shell commands that
/// way), not only the runner itself.
#[cfg(unix)]
#[test]
fn cancel_stops_commands_the_agent_started_in_their_own_session() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let pid_file = fixtures.get_temp_path().join("detached.pid");
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "detaching-agent.sh",
        &format!(
            r#"#!/bin/sh
cat > /dev/null &
echo '{{"type":"system","subtype":"init","session_id":"d1"}}'
python3 -c 'import os, time; os.setsid(); open("{pid}", "w").write(str(os.getpid())); time.sleep(300)' &
sleep 300
"#,
            pid = pid_file.display()
        ),
    );
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!("default:\n  project: CAN\nagents:\n  worker:\n    runner: command\n    command: \"{}\"\n", script.display()),
    );
    let mut storage = fixtures.create_storage();
    let created =
        TaskService::create(&mut storage, TaskCreate { title: "Cancel tree".to_string(), project: Some("CAN".to_string()), ..Default::default() }).unwrap();
    let job = AgentJobService::start_job_with_tasks_dir(
        AgentJobCreateRequest { ticket_id: created.id.clone(), prompt: "go".to_string(), agent: Some("worker".to_string()), ..Default::default() },
        fixtures.tasks_root.as_path(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let pid = loop {
        if let Ok(text) = fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse::<i32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "detached child never started");
        sleep(Duration::from_millis(50));
    };
    AgentJobService::cancel_job(&job.id).expect("cancel");
    let deadline = Instant::now() + Duration::from_secs(5);
    // SAFETY: signal 0 only checks whether the process exists.
    while unsafe { libc::kill(pid, 0) } == 0 {
        if Instant::now() > deadline {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            panic!("the detached child survived the cancel");
        }
        sleep(Duration::from_millis(50));
    }
}

/// DEV-542: Linux refuses to start a program with an environment string over
/// 128 KiB, so a longer prompt is only in `LOTAR_AGENT_PROMPT_FILE`.
#[cfg(unix)]
#[test]
fn a_command_runner_reads_a_long_prompt_from_its_file() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let copy = root.join("long.prompt");
    let script = write_stub_agent_script(
        root,
        "long-prompt.sh",
        &format!(
            "#!/bin/sh
[ -z \"$LOTAR_AGENT_PROMPT\" ] || exit 3
cp \"$LOTAR_AGENT_PROMPT_FILE\" \"{}\"
\
echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}'\n",
            copy.display()
        ),
    );
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!("default:\n  project: PIPE\nagents:\n  long:\n    runner: command\n    command: \"{}\"\n", script.display()),
    );
    let mut storage = fixtures.create_storage();
    let created =
        TaskService::create(&mut storage, TaskCreate { title: "Long prompt".to_string(), project: Some("PIPE".to_string()), ..Default::default() }).unwrap();
    let prompt = "x".repeat(200 * 1024);
    AgentJobService::start_job_with_tasks_dir(
        AgentJobCreateRequest { ticket_id: created.id.clone(), prompt: prompt.clone(), agent: Some("long".to_string()), ..Default::default() },
        fixtures.tasks_root.as_path(),
    )
    .unwrap();
    let jobs = wait_for_completed_jobs(&created.id, 1, 10_000);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].status, "completed", "job ended as {} ({:?})", jobs[0].status, jobs[0].last_message);
    assert!(fs::read_to_string(&copy).expect("prompt copy").contains(&prompt));
}
/// DEV-385: `unblocked` fires on a ticket when its last open prerequisite
/// is done, whether a person or a rule (`lotar automation run`) closes it.
#[cfg(unix)]
#[test]
fn unblocked_starts_the_waiting_ticket_agent_when_its_last_prerequisite_is_done() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let stdin = root.join("fix.stdin");
    let script = write_stub_agent_script(
        root,
        "stub-fix.sh",
        &format!(
            "#!/bin/sh\nprintf '%s' \"$LOTAR_AGENT_PROMPT\" > \"{}\"\n\
echo '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"fix\"}}'\n\
echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\",\"session_id\":\"fix\"}}'\n",
            stdin.display()
        ),
    );
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states: [Todo, Blocked, InProgress, Done]\n  blocked_states: [Blocked]\nagents:\n  fix:\n    runner: command\n    command: \"{}\"\n",
            script.display()
        ),
    );
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Prerequisites done\n      when:\n        status: Blocked\n      on:\n        unblocked:\n          set:\n            status: InProgress\n            assignee: \"@fix\"\n          agent:\n            prompt: \"${{ticket.id}} waited for ${{unblocked.by}}\"\n    - name: Ship it\n      when:\n        status: Todo\n      on:\n        manual:\n          set:\n            status: Done\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let create = |storage: &mut lotar::Storage, title: &str, status: Option<&str>| {
        TaskService::create(
            storage,
            TaskCreate { title: title.to_string(), project: Some("UB".to_string()), status: status.map(Into::into), ..Default::default() },
        )
        .expect("create task")
    };
    let docs = create(&mut storage, "Docs", None);
    let release = create(&mut storage, "Release", None);
    let waiting = create(&mut storage, "Waiting", Some("Blocked"));
    TaskService::update(
        &mut storage,
        &waiting.id,
        TaskUpdate {
            relationships: Some(lotar::types::TaskRelationships { depends_on: vec![docs.id.clone(), release.id.clone()], ..Default::default() }),
            ..Default::default()
        },
    )
    .expect("add prerequisites");

    let simulated = AutomationService::simulate(&fixtures.tasks_root, &waiting.id, AutomationEvent::Unblocked).expect("simulate");
    assert_eq!(simulated.rules.iter().map(|rule| rule.name.as_str()).collect::<Vec<_>>(), vec!["Prerequisites done"]);

    // One prerequisite left open: the ticket keeps waiting.
    TaskService::update(&mut storage, &docs.id, TaskUpdate { status: Some("Done".into()), ..Default::default() }).expect("close docs");
    sleep(Duration::from_millis(300));
    assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != waiting.id), "no job while the release is open");
    assert_eq!(TaskService::get(&storage, &waiting.id, None).unwrap().status.to_string(), "Blocked");

    // The last one, closed by a rule from `lotar automation run`.
    let report = AutomationService::run_manual(&mut storage, &["Ship it".to_string()], None, false, |_| Ok(())).expect("run manual");
    assert_eq!(report.entries.len(), 1, "{report:?}");

    let jobs = wait_for_completed_jobs(&waiting.id, 1, 10_000);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    let prompt = fs::read_to_string(&stdin).expect("prompt");
    assert!(prompt.contains(&format!("{} waited for {} (Docs), {} (Release)", waiting.id, docs.id, release.id)), "{prompt}");
}

/// DEV-525: a comment whose `tell_agent` job has to wait for a free slot
/// says so on the ticket. The waiting job has no log yet, so the comment
/// looked ignored.
#[cfg(unix)]
#[test]
fn tell_agent_says_on_the_ticket_when_its_job_waits_for_a_slot() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", fixtures.get_temp_path().join("queue").to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-slow.sh",
        "#!/bin/sh\n\
sleep 1\n\
echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\",\"session_id\":\"slow\"}'\n",
    );
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!("agent:\n  worktree:\n    max_parallel_jobs: 1\nagents:\n  fix:\n    runner: command\n    command: \"{}\"\n", script.display()),
    );
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Comment reaches the agent\n      on:\n        commented:\n          tell_agent:\n            agent: fix\n            message: \"${{comment.text}}\"\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let create = |storage: &mut lotar::Storage, title: &str| {
        TaskService::create(storage, TaskCreate { title: title.to_string(), project: Some("TELL".to_string()), ..Default::default() }).expect("create task")
    };
    let busy = create(&mut storage, "Busy");
    let waiting = create(&mut storage, "Waiting");
    TaskService::update(&mut storage, &busy.id, TaskUpdate { assignee: Some("@fix".to_string()), ..Default::default() }).expect("assign busy");
    assert!(wait_for_job_status(&job_for_ticket(&busy.id).id, "running", 5_000), "the first job runs");

    TaskService::add_comment(&mut storage, &waiting.id, "retry and fix any issues").expect("comment");
    let task = TaskService::get(&storage, &waiting.id, None).expect("get task");
    assert_eq!(task.assignee.as_deref(), Some("@fix"));
    // The status note goes to the ticket's event log, not into its file (DEV-1027).
    assert!(!task.comments.iter().any(|comment| comment.text.contains("told no agent")), "{:?}", task.comments);
    let events = lotar::services::ticket_event_log::load(&fixtures.tasks_root, &waiting.id);
    let said = events.iter().map(|event| event.text.as_str()).collect::<Vec<_>>();
    assert!(
        said.iter().any(|text| text.contains("told no agent")
            && text.contains("The agent job is queued")
            && text.contains("waiting for a free slot (1 of the global agent.worktree.max_parallel_jobs 1 running)")),
        "{said:?}"
    );

    lotar::services::agent_queue_service::AgentQueueService::run_worker(&fixtures.tasks_root).expect("run the queue");
    assert!(wait_for_job_status(&job_for_ticket(&waiting.id).id, "completed", 10_000), "the queued job runs once the slot is free");
}

/// DEV-524: an agent job that waits for an open prerequisite parks its
/// ticket as Blocked under the same agent. DEV-530: the job starts as it
/// was once the prerequisite is done, and the ticket gets its status back
/// before the rule on Blocked tickets could run.
#[cfg(unix)]
#[test]
fn agent_assignment_with_an_open_prerequisite_blocks_the_ticket_until_it_is_done() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", fixtures.get_temp_path().join("queue").to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let prompt_file = fixtures.get_temp_path().join("fix.prompt");
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-fix.sh",
        &format!(
            "#!/bin/sh\nprintf '%s' \"$LOTAR_AGENT_PROMPT\" > \"{}\"\necho '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}'\n",
            prompt_file.display()
        ),
    );
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states: [Todo, Blocked, InProgress, HelpNeeded, Done]\n  blocked_states: [Blocked]\nagents:\n  fix:\n    runner: command\n    command: \"{}\"\n",
            script.display()
        ),
    );
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Prerequisites done\n      when:\n        status: Blocked\n      on:\n        unblocked:\n          tell_agent:\n            message: \"${{ticket.id}} waited for ${{unblocked.by}}\"\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let create = |storage: &mut lotar::Storage, title: &str| {
        TaskService::create(
            storage,
            TaskCreate { title: title.to_string(), project: Some("BL".to_string()), reporter: Some("claude".to_string()), ..Default::default() },
        )
        .expect("create task")
    };
    let prerequisite = create(&mut storage, "Prerequisite");
    let waiting = create(&mut storage, "Waiting");
    TaskService::update(
        &mut storage,
        &waiting.id,
        TaskUpdate {
            relationships: Some(lotar::types::TaskRelationships { depends_on: vec![prerequisite.id.clone()], ..Default::default() }),
            ..Default::default()
        },
    )
    .expect("add prerequisite");

    TaskService::update(&mut storage, &waiting.id, TaskUpdate { assignee: Some("@fix".into()), ..Default::default() }).expect("assign @fix");
    let parked = TaskService::get(&storage, &waiting.id, None).unwrap();
    assert_eq!(parked.status.as_str(), "Blocked");
    assert_eq!(parked.assignee.as_deref(), Some("@fix"));
    assert!(!parked.tags.iter().any(|tag| tag.starts_with("blocked")), "{:?}", parked.tags);
    // The wait is a status note: the ticket's event log and timeline say it, the ticket file doesn't (DEV-1027).
    assert!(parked.comments.iter().all(|comment| !comment.text.contains(&prerequisite.id)), "{:?}", parked.comments);
    let note = lotar::services::ticket_event_log::load(&fixtures.tasks_root, &waiting.id).pop().expect("the wait's event");
    assert_eq!(note.actor.as_deref(), Some("automation"));
    assert!(note.text.contains("waits for its open prerequisites") && note.text.contains(&prerequisite.id), "{}", note.text);
    let timeline = lotar::services::task_timeline::TaskTimelineService::build(&fixtures.tasks_root, &waiting.id, None, false).expect("timeline");
    assert!(
        timeline.entries.iter().any(|entry| matches!(entry, lotar::api_types::TaskTimelineEntry::Event { text, .. } if text.contains(&prerequisite.id))),
        "the timeline shows the wait: {timeline:?}"
    );
    assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != waiting.id), "no job while the prerequisite is open");

    TaskService::update(&mut storage, &prerequisite.id, TaskUpdate { status: Some("Done".into()), ..Default::default() }).expect("close prerequisite");
    // The held-back job goes to the queue, which checks the prerequisites again.
    AgentQueueService::run_worker(&fixtures.tasks_root).expect("run worker");
    let jobs = wait_for_completed_jobs(&waiting.id, 1, 10_000);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    let prompt = fs::read_to_string(&prompt_file).expect("prompt");
    assert!(prompt.contains("User request:\nWork on this ticket"), "{prompt}");
    assert!(!prompt.contains("waited for"), "{prompt}");
    assert_eq!(TaskService::get(&storage, &waiting.id, None).unwrap().status.as_str(), "Todo");
}

/// DEV-746: only the `lotar agent worker` process takes the login shell's
/// PATH (DEV-731). A worker run in process starts no login shell and leaves
/// PATH alone while other threads run.
#[cfg(unix)]
#[test]
fn an_in_process_worker_starts_no_login_shell() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let marker = root.join("login-shell-ran");
    let shell = write_stub_agent_script(root, "login-shell", &format!("#!/bin/sh\ntouch '{}'\nprintf '__LOTAR_LOGIN_PATH__/login-only'\n", marker.display()));
    let _shell = common::env_mutex::EnvVarGuard::set("SHELL", shell.to_str().unwrap());
    let path = std::env::var("PATH").unwrap_or_default();
    AgentQueueService::run_worker(&fixtures.tasks_root).expect("run worker");
    assert!(!marker.exists(), "the in-process worker ran the login shell");
    assert_eq!(std::env::var("PATH").unwrap_or_default(), path);
}

/// DEV-524: a dependency check that fails (here an unreadable task file
/// makes the graph incomplete) never parks the ticket: the job waits in the
/// queue, which checks again before it starts it, and says so on the ticket
/// when it gives up.
#[cfg(unix)]
#[test]
fn a_failed_dependency_check_queues_the_job_and_the_queue_checks_again() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let script =
        write_stub_agent_script(root, "stub-fix.sh", "#!/bin/sh\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}'\n");
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states: [Todo, Blocked, InProgress, HelpNeeded, Done]\n  blocked_states: [Blocked]\nagents:\n  fix:\n    runner: command\n    command: \"{}\"\n",
            script.display()
        ),
    );
    let mut storage = fixtures.create_storage();
    let create = |storage: &mut lotar::Storage, title: &str| {
        TaskService::create(
            storage,
            TaskCreate { title: title.to_string(), project: Some("BL".to_string()), reporter: Some("claude".to_string()), ..Default::default() },
        )
        .expect("create task")
    };
    let gives_up = create(&mut storage, "Graph stays unreadable");
    let repaired = create(&mut storage, "Graph repaired");
    let unreadable = fixtures.tasks_root.join("BL/99.yml");
    fs::write(&unreadable, "title: [unclosed\n").unwrap();
    let assign = |storage: &mut lotar::Storage, id: &str| {
        TaskService::update(storage, id, TaskUpdate { assignee: Some("@fix".into()), ..Default::default() }).expect("assign @fix");
        let task = TaskService::get(storage, id, None).unwrap();
        assert_eq!((task.status.as_str(), task.assignee.as_deref()), ("Todo", Some("@fix")));
        assert!(!task.tags.iter().any(|tag| tag.starts_with("blocked")), "{:?}", task.tags);
        let note = lotar::services::ticket_event_log::load(&fixtures.tasks_root, id).pop().expect("the wait's event");
        assert!(note.text.contains("waits in the queue"), "{}", note.text);
    };

    assign(&mut storage, &gives_up.id);
    AgentQueueService::run_worker(&fixtures.tasks_root).ok();
    let task = TaskService::get(&storage, &gives_up.id, None).unwrap();
    assert!(task.comments.last().is_some_and(|comment| comment.text.contains("the queue could not check")), "{:?}", task.comments.last());
    assert_eq!(task.status.as_str(), "Todo");
    assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != gives_up.id), "no job without a dependency check");

    assign(&mut storage, &repaired.id);
    fs::remove_file(&unreadable).unwrap();
    AgentQueueService::run_worker(&fixtures.tasks_root).expect("run worker");
    assert_eq!(wait_for_completed_jobs(&repaired.id, 1, 10_000).len(), 1, "the job starts once the graph reads");
}

/// DEV-701: a manual rule that assigns the agent the ticket already has
/// starts that agent's job; it printed "Queue agent job" and queued none.
#[cfg(unix)]
#[test]
fn manual_rule_queues_a_job_for_the_agent_the_ticket_already_has() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-triage.sh",
        "#!/bin/sh\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}'\n",
    );
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!("issue:\n  states: [Todo, InProgress, Done]\nagents:\n  triage:\n    runner: command\n    command: \"{}\"\n", script.display()),
    );
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Triage again\n      on:\n        manual:\n          set:\n            assignee: \"@triage\"\n          agent:\n            prompt: \"Triage ${{ticket.id}}\"\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let task = TaskService::create(&mut storage, TaskCreate { title: "Inbox item".to_string(), project: Some("INB".to_string()), ..Default::default() })
        .expect("create task");
    TaskService::update_with_context(
        &mut storage,
        &task.id,
        TaskUpdate { assignee: Some("@triage".to_string()), ..Default::default() },
        TaskUpdateContext::automation_disabled(),
    )
    .expect("assign without a job");
    assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != task.id), "no job before the run");

    let report = AutomationService::run_manual(&mut storage, &["Triage again".to_string()], None, false, |_| Ok(())).expect("run manual");
    assert_eq!(report.entries.len(), 1, "{report:?}");
    assert!(report.entries[0].actions.iter().any(|action| action.action == "queue_agent"), "{report:?}");

    let jobs = wait_for_completed_jobs(&task.id, 1, WAIT_FLOOR_MS);
    assert_eq!(jobs.len(), 1, "the run queued a job: {jobs:?}");
    assert_eq!(jobs[0].agent.as_deref(), Some("triage"));
}

/// DEV-701: an `unblocked` rule replayed by `lotar automation run` on a
/// ticket already assigned to the rule's agent starts no job, and the run
/// says so instead of "Queue agent job".
#[cfg(unix)]
#[test]
fn unblocked_replay_says_no_job_for_the_agent_the_ticket_already_has() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let script = write_stub_agent_script(
        fixtures.get_temp_path(),
        "stub-fix.sh",
        "#!/bin/sh\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}'\n",
    );
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states: [Todo, Blocked, InProgress, Done]\n  blocked_states: [Blocked]\nagents:\n  fix:\n    runner: command\n    command: \"{}\"\n",
            script.display()
        ),
    );
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Prerequisites done\n      when:\n        status: Blocked\n      on:\n        unblocked:\n          set:\n            assignee: \"@fix\"\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let docs = TaskService::create(
        &mut storage,
        TaskCreate { title: "Docs".to_string(), project: Some("UB".to_string()), status: Some("Done".into()), ..Default::default() },
    )
    .expect("create prerequisite");
    let waiting = TaskService::create(
        &mut storage,
        TaskCreate { title: "Waiting".to_string(), project: Some("UB".to_string()), status: Some("Blocked".into()), ..Default::default() },
    )
    .expect("create task");
    TaskService::update_with_context(
        &mut storage,
        &waiting.id,
        TaskUpdate {
            assignee: Some("@fix".to_string()),
            relationships: Some(lotar::types::TaskRelationships { depends_on: vec![docs.id.clone()], ..Default::default() }),
            ..Default::default()
        },
        TaskUpdateContext::automation_disabled(),
    )
    .expect("assign without a job");

    let report = AutomationService::run_manual(&mut storage, &["Prerequisites done".to_string()], None, false, |_| Ok(())).expect("run manual");
    assert_eq!(report.entries.len(), 1, "{report:?}");
    let actions = &report.entries[0].actions;
    assert!(actions.iter().all(|action| action.action != "queue_agent"), "{actions:?}");
    assert!(actions.iter().any(|action| action.action == "no_agent_job"), "{actions:?}");
    sleep(Duration::from_millis(300));
    assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != waiting.id), "no job started");
}

/// DEV-530: a review job the dependency check held back runs as it was
/// (its agent and prompt) once the prerequisite is done, the ticket gets
/// its status back, and the `unblocked` rule for Blocked tickets stays out.
#[cfg(unix)]
#[test]
fn a_held_back_review_job_resumes_with_its_own_prompt_and_status() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let prompt_file = root.join("review.prompt");
    let fix_marker = root.join("fix.ran");
    let review = write_stub_agent_script(
        root,
        "stub-review.sh",
        &format!(
            "#!/bin/sh\nprintf '%s' \"$LOTAR_AGENT_PROMPT\" > \"{}\"\necho '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}'\n",
            prompt_file.display()
        ),
    );
    let fix = write_stub_agent_script(
        root,
        "stub-fix.sh",
        &format!(
            "#!/bin/sh\ntouch \"{}\"\necho '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}}'\n",
            fix_marker.display()
        ),
    );
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states: [Todo, Blocked, InProgress, Reviewing, Done]\n  blocked_states: [Blocked]\nagents:\n  review:\n    runner: command\n    command: \"{}\"\n  fix:\n    runner: command\n    command: \"{}\"\n",
            review.display(),
            fix.display()
        ),
    );
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Send to review\n      when:\n        status: Reviewing\n      on:\n        updated:\n          set:\n            assignee: \"@review\"\n          agent:\n            session: fresh\n            prompt: \"Review ${{ticket.id}}\"\n    - name: Prerequisites done\n      when:\n        status: Blocked\n      on:\n        unblocked:\n          tell_agent:\n            agent: fix\n            message: \"fix continues\"\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let create = |storage: &mut lotar::Storage, title: &str| {
        TaskService::create(storage, TaskCreate { title: title.to_string(), project: Some("RV".to_string()), ..Default::default() }).expect("create task")
    };
    let prerequisite = create(&mut storage, "Prerequisite");
    let waiting = create(&mut storage, "Waiting");
    TaskService::update(
        &mut storage,
        &waiting.id,
        TaskUpdate {
            relationships: Some(lotar::types::TaskRelationships { depends_on: vec![prerequisite.id.clone()], ..Default::default() }),
            ..Default::default()
        },
    )
    .expect("add prerequisite");

    TaskService::update(&mut storage, &waiting.id, TaskUpdate { status: Some("Reviewing".into()), ..Default::default() }).expect("send to review");
    let parked = TaskService::get(&storage, &waiting.id, None).unwrap();
    assert_eq!((parked.status.as_str(), parked.assignee.as_deref()), ("Blocked", Some("@review")));
    assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != waiting.id), "no job while the prerequisite is open");

    TaskService::update(&mut storage, &prerequisite.id, TaskUpdate { status: Some("Done".into()), ..Default::default() }).expect("close prerequisite");
    // The held-back job goes to the queue, which checks the prerequisites again.
    AgentQueueService::run_worker(&fixtures.tasks_root).expect("run worker");
    let jobs = wait_for_completed_jobs(&waiting.id, 1, 10_000);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].agent.as_deref(), Some("review"));
    let prompt = fs::read_to_string(&prompt_file).expect("review prompt");
    assert!(prompt.contains(&format!("User request:\nReview {}\n", waiting.id)), "{prompt}");
    assert!(!fix_marker.exists(), "the fix agent stays out");
    assert_eq!(TaskService::get(&storage, &waiting.id, None).unwrap().status.as_str(), "Reviewing");
}

/// DEV-530: a ticket that was Blocked before its review job was held back
/// stays Blocked when the job resumes, and the `unblocked` rule that continues
/// waiting tickets leaves it to that job. A ticket blocked by hand, one
/// assigned to a person, and one blocked under its agent with no job kept (as
/// lotar did before) still get the fix agent.
#[cfg(unix)]
#[test]
fn a_held_back_job_on_a_blocked_ticket_resumes_alone() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let ok = "#!/bin/sh\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}'\n";
    let review = write_stub_agent_script(root, "stub-review.sh", ok);
    let fix = write_stub_agent_script(root, "stub-fix.sh", ok);
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states: [Todo, Blocked, InProgress, Reviewing, Done]\n  blocked_states: [Blocked]\nagents:\n  review:\n    runner: command\n    command: \"{}\"\n  fix:\n    runner: command\n    command: \"{}\"\n",
            review.display(),
            fix.display()
        ),
    );
    AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Prerequisites done\n      when:\n        status: Blocked\n      on:\n        unblocked:\n          set:\n            status: InProgress\n          tell_agent:\n            agent: fix\n            message: \"fix continues\"\n",
    )
    .expect("set automation");

    let mut storage = fixtures.create_storage();
    let prerequisite =
        TaskService::create(&mut storage, TaskCreate { title: "Prerequisite".to_string(), project: Some("RV".to_string()), ..Default::default() })
            .expect("create task");
    let blocked = |storage: &mut lotar::Storage, title: &str| {
        TaskService::create(
            storage,
            TaskCreate {
                title: title.to_string(),
                project: Some("RV".to_string()),
                status: Some("Blocked".into()),
                relationships: Some(lotar::types::TaskRelationships { depends_on: vec![prerequisite.id.clone()], ..Default::default() }),
                ..Default::default()
            },
        )
        .expect("create task")
    };
    let held = blocked(&mut storage, "Held review");
    let by_hand = blocked(&mut storage, "Blocked by hand");
    let handed_back = blocked(&mut storage, "Handed to a person");
    TaskService::update(&mut storage, &handed_back.id, TaskUpdate { assignee: Some("mallox".into()), ..Default::default() }).expect("assign mallox");
    let no_job = blocked(&mut storage, "Blocked under its agent, no job kept");
    TaskService::update(&mut storage, &no_job.id, TaskUpdate { assignee: Some("@fix".into()), ..Default::default() }).expect("assign @fix");
    AgentQueueService::take_parked(&fixtures.tasks_root, &no_job.id).expect("drop the held-back job").expect("held-back job");

    TaskService::update(&mut storage, &held.id, TaskUpdate { assignee: Some("@review".into()), ..Default::default() }).expect("assign @review");
    assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != held.id), "no job while the prerequisite is open");

    TaskService::update(&mut storage, &prerequisite.id, TaskUpdate { status: Some("Done".into()), ..Default::default() }).expect("close prerequisite");
    // The held-back job goes to the queue, which checks the prerequisites again.
    AgentQueueService::run_worker(&fixtures.tasks_root).expect("run worker");
    let held_jobs = wait_for_completed_jobs(&held.id, 1, 10_000);
    let by_hand_jobs = wait_for_completed_jobs(&by_hand.id, 1, 10_000);
    let handed_back_jobs = wait_for_completed_jobs(&handed_back.id, 1, 10_000);
    let no_job_jobs = wait_for_completed_jobs(&no_job.id, 1, 10_000);
    assert_eq!(held_jobs.iter().map(|job| job.agent.as_deref()).collect::<Vec<_>>(), [Some("review")], "{held_jobs:?}");
    assert_eq!(by_hand_jobs.iter().map(|job| job.agent.as_deref()).collect::<Vec<_>>(), [Some("fix")], "{by_hand_jobs:?}");
    assert_eq!(handed_back_jobs.iter().map(|job| job.agent.as_deref()).collect::<Vec<_>>(), [Some("fix")], "{handed_back_jobs:?}");
    assert_eq!(no_job_jobs.iter().map(|job| job.agent.as_deref()).collect::<Vec<_>>(), [Some("fix")], "{no_job_jobs:?}");
    let held = TaskService::get(&storage, &held.id, None).unwrap();
    assert_eq!((held.status.as_str(), held.assignee.as_deref()), ("Blocked", Some("@review")));
}

/// DEV-637: a ticket whose job waits for its prerequisites drops the job
/// when it is closed by hand, so the queue no longer lists it and it can be
/// moved. A change between two open states, or between two done states,
/// leaves the job alone. A queue that can't be read keeps the job and
/// reports it; the status change stands.
#[cfg(unix)]
#[test]
fn a_held_back_job_is_dropped_when_its_ticket_is_closed() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let queue_dir = root.join("queue");
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", queue_dir.to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let review = write_stub_agent_script(root, "stub-review.sh", "#!/bin/sh\necho ok\n");
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "issue:\n  states: [Todo, Blocked, InProgress, Done, WontDo]\n  blocked_states: [Blocked]\n  done_states: [Done, WontDo]\nagents:\n  review:\n    runner: command\n    command: \"{}\"\n",
            review.display()
        ),
    );

    let mut storage = fixtures.create_storage();
    let create = |storage: &mut lotar::Storage, title: &str, project: &str, depends_on: Vec<String>| {
        TaskService::create(
            storage,
            TaskCreate {
                title: title.to_string(),
                project: Some(project.to_string()),
                relationships: Some(lotar::types::TaskRelationships { depends_on, ..Default::default() }),
                ..Default::default()
            },
        )
        .expect("create task")
    };
    let set_status = |storage: &mut lotar::Storage, id: &str, status: &str| {
        TaskService::update(storage, id, TaskUpdate { status: Some(status.into()), ..Default::default() }).expect("set status")
    };
    let parked = |id: &str| AgentQueueService::list_parked(&fixtures.tasks_root).expect("list parked").iter().any(|item| item.entry.ticket_id == id);
    std::fs::create_dir_all(fixtures.tasks_root.join("PM")).unwrap();
    let prerequisite = create(&mut storage, "Prerequisite", "PK", Vec::new());
    create(&mut storage, "Elsewhere", "PM", Vec::new());
    let held = create(&mut storage, "Held review", "PK", vec![prerequisite.id.clone()]);
    TaskService::update(&mut storage, &held.id, TaskUpdate { assignee: Some("@review".into()), ..Default::default() }).expect("assign @review");
    assert!(parked(&held.id), "the job waits for the prerequisite");

    set_status(&mut storage, &held.id, "InProgress");
    assert!(parked(&held.id), "open to open keeps the job");

    set_status(&mut storage, &held.id, "Done");
    assert!(!parked(&held.id), "closing the ticket drops the job");
    assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != held.id), "no job started");
    let moved = TaskService::move_task(&mut storage, &lotar::api_types::TaskMoveRequest { id: held.id.clone(), project: "PM".into(), ..Default::default() });
    assert!(moved.is_ok(), "{moved:?}");

    let done = create(&mut storage, "Closed before", "PK", Vec::new());
    set_status(&mut storage, &done.id, "Done");
    let req = AgentJobCreateRequest { ticket_id: done.id.clone(), prompt: "Review".into(), agent: Some("review".into()), ..Default::default() };
    AgentQueueService::park(&fixtures.tasks_root, &lotar::services::agent_queue_service::AgentQueueEntry::retry_of(&req, None, None), None).expect("park");
    set_status(&mut storage, &done.id, "WontDo");
    assert!(parked(&done.id), "done to done keeps the job");

    let unreadable = create(&mut storage, "Queue unreadable", "PK", vec![prerequisite.id.clone()]);
    TaskService::update(&mut storage, &unreadable.id, TaskUpdate { assignee: Some("@review".into()), ..Default::default() }).expect("assign @review");
    assert!(parked(&unreadable.id));
    let queue_file = fs::read_dir(queue_dir.join("agent-queue"))
        .expect("queue dir")
        .map(|entry| entry.expect("entry").path())
        .find(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy())
                .is_some_and(|name| name.starts_with("queue-") && name.ends_with(".json") && !name.ends_with(".holds.json"))
        })
        .expect("queue file");
    // The queue and the copy a load falls back to (DEV-1186).
    let backup = queue_file.with_extension("json.bak");
    let saved = fs::read(&queue_file).expect("read queue");
    let saved_backup = fs::read(&backup).expect("read queue copy");
    fs::write(&queue_file, "not json").expect("break queue");
    fs::write(&backup, "not json").expect("break queue copy");
    let events = lotar::api_events::subscribe();
    let updated = TaskService::update(&mut storage, &unreadable.id, TaskUpdate { status: Some("Done".into()), ..Default::default() });
    fs::write(&queue_file, saved).expect("restore queue");
    fs::write(&backup, saved_backup).expect("restore queue copy");
    assert_eq!(updated.expect("the status change stands").status.as_str(), "Done");
    let failure =
        events.try_iter().find(|event| event.kind == "automation_failed" && event.data["id"] == unreadable.id.as_str()).expect("automation_failed event");
    assert!(failure.data["message"].as_str().is_some_and(|message| message.contains("lotar agent queue remove")), "{failure:?}");
    assert!(parked(&unreadable.id), "the job stays for `lotar agent queue remove`");
}

/// DEV-1145: one worker runs the queues of every folder a `lotar serve`
/// instance serves: the worker of the instance's folder starts a job
/// queued in another served folder.
#[cfg(unix)]
#[test]
fn the_instance_worker_runs_the_queue_of_another_served_folder() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let second = root.join("second/.tasks");
    fs::create_dir_all(&second).expect("second folder");
    let script = write_stub_agent_script(root, "cmd-runner.sh", "#!/bin/sh\necho 'ran in the second folder'\nexit 0\n");
    fs::write(
        second.join("config.yml"),
        format!("default:\n  project: TWO\nagents:\n  lint-cmd:\n    runner: command\n    command: \"{}\"\n", script.display()),
    )
    .expect("second config");
    let mut storage = lotar::Storage::new(&second);
    let ticket = TaskService::create(
        &mut storage,
        TaskCreate { title: "Queued in the second folder".to_string(), project: Some("TWO".to_string()), ..Default::default() },
    )
    .expect("create task");
    lotar::services::instance::record_instance(&[fixtures.tasks_root.clone(), second.clone()], None).expect("record the instance");
    let req = AgentJobCreateRequest { ticket_id: ticket.id.clone(), prompt: "lint".to_string(), agent: Some("lint-cmd".to_string()), ..Default::default() };
    AgentQueueService::enqueue(&second, req).expect("enqueue");

    AgentQueueService::run_worker(&fixtures.tasks_root).expect("run worker");
    let jobs = wait_for_completed_jobs(&ticket.id, 1, 10_000);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert!(AgentQueueService::list_pending(&second).expect("pending").is_empty());
}

/// DEV-1303: the worker of a folder no hub serves, as its `lotar serve`
/// runs it, starts a fix job with a profile defined only in the
/// `config.yml` of the instance the folder names with `instance`.
#[cfg(unix)]
#[test]
fn a_folder_that_names_an_instance_runs_a_job_with_the_instances_profile() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let _no_instance = common::env_mutex::EnvVarGuard::clear("LOTAR_INSTANCE_DIR");
    let hub = root.join("hub/.tasks");
    let app = root.join("app/.tasks");
    fs::create_dir_all(&hub).expect("hub folder");
    fs::create_dir_all(&app).expect("app folder");
    let script = write_stub_agent_script(root, "fix-runner.sh", "#!/bin/sh\necho 'fixed with the instance profile'\nexit 0\n");
    fs::write(hub.join("config.yml"), format!("agents:\n  fix-cmd:\n    runner: command\n    command: \"{}\"\n", script.display())).expect("hub config");
    fs::write(app.join("config.yml"), "instance: ../hub\ndefault:\n  project: APP\n").expect("app config");
    assert!(lotar::config::instance::serving(&app).is_none(), "the hub doesn't serve the folder");
    let mut storage = lotar::Storage::new(&app);
    let ticket = TaskService::create(
        &mut storage,
        TaskCreate { title: "Fix in a folder outside the hub".to_string(), project: Some("APP".to_string()), ..Default::default() },
    )
    .expect("create task");
    let req = AgentJobCreateRequest { ticket_id: ticket.id.clone(), prompt: "fix".to_string(), agent: Some("fix-cmd".to_string()), ..Default::default() };
    AgentQueueService::enqueue(&app, req).expect("enqueue with the instance's profile");

    AgentQueueService::run_worker(&app).expect("run worker");
    let jobs = wait_for_completed_jobs(&ticket.id, 1, 10_000);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].agent.as_deref(), Some("fix-cmd"), "{jobs:?}");
}

/// DEV-1163: a worker of the instance's folder that started before the
/// instance recorded its folders runs an entry queued afterwards in another
/// served folder, also when its own queue is empty by then.
#[cfg(unix)]
#[test]
fn a_worker_started_before_the_instance_runs_a_served_folder_queued_later() {
    let _guard = lock_agent_tests();
    enable_server_mode();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let gate = root.join("gate");
    let waits = write_stub_agent_script(root, "waits.sh", &format!("#!/bin/sh\nwhile [ ! -f \"{}\" ]; do sleep 0.05; done\nexit 0\n", gate.display()));
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!("default:\n  project: ONE\nagents:\n  waits:\n    runner: command\n    command: \"{}\"\n", waits.display()),
    );
    let second = root.join("second/.tasks");
    fs::create_dir_all(&second).expect("second folder");
    let script = write_stub_agent_script(root, "cmd-runner.sh", "#!/bin/sh\necho 'ran in the second folder'\nexit 0\n");
    fs::write(
        second.join("config.yml"),
        format!("default:\n  project: TWO\nagents:\n  lint-cmd:\n    runner: command\n    command: \"{}\"\n", script.display()),
    )
    .expect("second config");
    let own = TaskService::create(
        &mut lotar::Storage::new(&fixtures.tasks_root),
        TaskCreate { title: "Keeps the worker busy".to_string(), project: Some("ONE".to_string()), ..Default::default() },
    )
    .expect("create own task");
    let later = TaskService::create(
        &mut lotar::Storage::new(&second),
        TaskCreate { title: "Queued in the second folder".to_string(), project: Some("TWO".to_string()), ..Default::default() },
    )
    .expect("create task");
    let req = AgentJobCreateRequest { ticket_id: own.id.clone(), prompt: "wait".to_string(), agent: Some("waits".to_string()), ..Default::default() };
    AgentQueueService::enqueue(&fixtures.tasks_root, req).expect("enqueue own");

    let tasks_root = fixtures.tasks_root.clone();
    let worker = std::thread::spawn(move || AgentQueueService::run_worker(&tasks_root));
    let running = wait_for_ticket_jobs(&own.id, 10_000, |jobs| jobs.iter().any(|job| job.status == "running"));
    assert!(running.iter().any(|job| job.status == "running"), "{running:?}");
    lotar::services::instance::record_instance(&[fixtures.tasks_root.clone(), second.clone()], None).expect("record the instance");
    let req = AgentJobCreateRequest { ticket_id: later.id.clone(), prompt: "lint".to_string(), agent: Some("lint-cmd".to_string()), ..Default::default() };
    AgentQueueService::enqueue(&second, req).expect("enqueue");
    fs::write(&gate, "open").expect("open the gate");

    worker.join().expect("worker thread").expect("run worker");
    let jobs = wait_for_completed_jobs(&later.id, 1, 10_000);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert!(AgentQueueService::list_pending(&second).expect("pending").is_empty());
}
