//! DEV-1578: the queue's limits (provider gate and health, memory, disk,
//! planner) are set one key at a time by `config set` and
//! `POST /api/config/set`, checked as at load, and count at once in the
//! running process. A running queue worker taking a new limit is in
//! `dev837_disk_gate_test`.

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

const CONFIG: &str = "default:
  project: TEST
agent:
  memory_gate:
    enabled: true
    # Swap grows slowly here.
    max_swap_percent: 85
  provider_gate:
    max_parallel_jobs: 5
";

#[test]
fn config_set_changes_one_limit_and_keeps_its_neighbours() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let config_path = tasks_dir.join("config.yml");
    std::fs::write(&config_path, CONFIG).unwrap();

    silent_in(tmp.path()).succeeds(&["config", "set", "agent.memory_gate.max_swap_percent", "70"]);
    silent_in(tmp.path()).succeeds(&["config", "set", "agent_provider_gate_max_parallel_jobs", "2"]);
    let expected = CONFIG.replace("85", "70").replace("max_parallel_jobs: 5", "max_parallel_jobs: 2");
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), expected);

    // Out of the config file's range, no number, an unknown planner key, a planner entry without a start.
    for (key, value) in [
        ("agent.memory_gate.max_swap_percent", "-1"),
        ("agent.provider_health.failures", "many"),
        ("agent.planner", "{claude: {eligible: 'status:Todo', begin: {tag: spare}}}"),
        ("agent.planner", "{claude: {eligible: 'status:Todo', start: {}}}"),
    ] {
        let (ok, output) = silent_in(tmp.path()).text(&["config", "set", key, value]);
        assert!(!ok, "{key}={value} is refused: {output}");
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), expected, "{key}={value} writes nothing");
    }

    // One key on the command line leaves the file's other keys in effect.
    let shown = silent_in(tmp.path()).stdout_ok(&["--config", "agent.memory_gate.settle_seconds=5", "config", "show", "--full", "--format", "json"]);
    let gate = &serde_json::from_str::<Value>(&shown).unwrap()["config"]["agent_memory_gate"];
    assert_eq!((&gate["settle_seconds"], &gate["max_swap_percent"]), (&json!(5), &json!(70)), "{shown}");
}

fn request(api: &ApiServer, method: &str, path: &str, body: Value) -> (u16, Value) {
    let headers = HashMap::from([("content-type".to_string(), "application/json".to_string())]);
    let body = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
    let resp = api.handle_request(&HttpRequest { method: method.into(), path: path.into(), query: HashMap::new(), headers, body });
    (resp.status, serde_json::from_slice(&resp.body).unwrap())
}

#[test]
fn the_config_api_reads_and_writes_the_limits_and_the_server_uses_them() {
    let fixtures = common::TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), CONFIG).unwrap();
    let tasks_dir = fixtures.tasks_root.canonicalize().unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &fixtures.get_temp_path().join("queue").to_string_lossy());
    let _memory = EnvVarGuard::set("LOTAR_MEMORY_READING", "swap=8/10,free=10");
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    assert!(lotar::services::memory_gate::check(&tasks_dir).is_none(), "80% swap is under 85%");

    let planner = json!({"claude": {"eligible": "status:Todo", "start": {"tag": "spare"}, "reserve": 10}});
    let values = json!({
        "agent_memory_gate_max_swap_percent": "75",
        "agent_disk_gate_idle_hours": "12",
        "agent_provider_gate_max_used_percent": "95",
        "agent_provider_health_hold": "15",
        "agent_planner": planner.to_string(),
    });
    let (status, body) = request(&api, "POST", "/api/config/set", json!({"values": values, "global": true}));
    assert_eq!(status, 200, "{body}");

    let (status, body) = request(&api, "GET", "/api/config/inspect", Value::Null);
    assert_eq!(status, 200, "{body}");
    let config = &body["data"]["global_effective"];
    assert_eq!(config["agent_memory_gate"]["max_swap_percent"], 75, "{config}");
    assert_eq!(config["agent_memory_gate"]["enabled"], true, "{config}");
    assert_eq!(config["agent_disk_gate"]["idle_hours"], 12, "{config}");
    assert_eq!(config["agent_provider_gate"]["max_used_percent"], 95, "{config}");
    assert_eq!(config["agent_provider_gate"]["max_parallel_jobs"], 5, "{config}");
    assert_eq!(config["agent_provider_health"]["hold"], 15, "{config}");
    assert_eq!(config["agent_planner"]["claude"]["reserve"], 10.0, "{config}");
    assert_eq!(config["agent_planner"]["claude"]["start"]["tag"], "spare", "{config}");

    // Blank takes a limit back to its default.
    let (status, body) = request(&api, "POST", "/api/config/set", json!({"values": {"agent_disk_gate_idle_hours": ""}, "global": true}));
    assert_eq!(status, 200, "{body}");
    let (_, body) = request(&api, "GET", "/api/config/inspect", Value::Null);
    assert_eq!(body["data"]["global_effective"]["agent_disk_gate"]["idle_hours"], 6, "{body}");

    let (status, body) = request(&api, "POST", "/api/config/set", json!({"values": {"agent_memory_gate_max_swap_percent": "300"}, "global": true}));
    assert_eq!(status, 400, "{body}");

    // An open reading is reused for 5 s; the next one uses the new limit.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while lotar::services::memory_gate::check(&tasks_dir).is_none() {
        assert!(std::time::Instant::now() < deadline, "80% swap holds over the new limit of 75%");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}
