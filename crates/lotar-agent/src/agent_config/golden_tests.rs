//! lotar-core's golden config scenarios with the agent section registered,
//! against the fixtures recorded while the agent keys still lived in
//! lotar-core: loading, merging, saving, `config set` and the source labels
//! stay byte-identical after the move (DEV-1506).
//!
//! Regenerate after an intended change:
//! `LOTAR_UPDATE_GOLDEN=1 cargo nextest run -p lotar-agent agent_config::golden`.

use lotar_core::config::golden::{GoldenExtras, canonical_output, check_fixtures, compare, merge_output, set_output};
use serde_json::{Map, Value, json};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

struct AgentExtras;

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

impl GoldenExtras for AgentExtras {
    fn hand_values(&self, n: u8) -> Map<String, Value> {
        let tag = |name: &str| format!("{name}{n}");
        object(json!({
            "agent_logs_dir": tag("logs"),
            "agent_instructions": tag("Be brief "),
            "agents": { tag("fix"): "claude", "shared": { "model": tag("model"), "runner": "codex" } },
            "agent_merge": { "checks": [tag("npm test ")], "push": true },
            "agent_planner": { tag("claude"): { "window": "5h" }, "shared": { "window": format!("{n}h") } },
            "agent_model_prices": {
                tag("opus"): { "input": f64::from(n), "output": 2.0 },
                "shared": { "input": 1.0, "output": f64::from(n) }
            },
            "agent_providers": { tag("open.code"): { "account_env": tag("HOME") }, "shared": { "account_env": tag("SHARED") } },
            "agent_models": { tag("big"): tag("model-id"), "shared": { "claude": tag("opus") } },
            "agent_hosts": { tag("host"): { "ssh": tag("ssh"), "t3_environment": tag("env") } },
        }))
    }

    fn nested_field(&self, flat: &str) -> bool {
        const SECTIONS: [&str; 5] = ["agent_worktree_", "agent_memory_gate_", "agent_disk_gate_", "agent_provider_gate_", "agent_provider_health_"];
        SECTIONS.iter().any(|section| flat.starts_with(section)) || flat == "agent_instructions_file"
    }

    fn blank_project_values(&self) -> Map<String, Value> {
        object(json!({ "agent_context_extension": "", "agent_logs_dir": " " }))
    }

    fn one_project_key(&self) -> Map<String, Value> {
        object(json!({ "agent_worktree": { "dir": "trees" } }))
    }

    fn project_keys(&self) -> usize {
        7
    }

    fn set_values(&self) -> &'static [&'static str] {
        &["{fix: claude}", "{fix: nope}"]
    }
}

#[test]
fn merges_match_the_golden_output() {
    compare(&format!("{FIXTURES}/config_merge_golden.json"), &merge_output(&AgentExtras));
}

#[test]
fn canonical_yaml_and_labels_match_the_golden_output() {
    compare(&format!("{FIXTURES}/config_canonical_golden.txt"), &canonical_output(&AgentExtras));
}

#[test]
fn set_validate_and_clear_match_the_golden_output() {
    compare(&format!("{FIXTURES}/config_set_golden.json"), &set_output(&AgentExtras));
}

#[test]
fn fixtures_set_every_agent_field() {
    check_fixtures(&AgentExtras);
}
