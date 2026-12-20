//! The agent events (DEV-1210), on top of the task and config events in
//! `lotar_core::api_events`, which this module re-exports.

pub use lotar_core::api_events::*;

/// A served folder's agent queue changed (DEV-1005); `repo` is its key in `GET /api/jobs` `queues`.
pub fn emit_agent_queue_changed(repo: &str) {
    let payload = crate::api_types::AgentQueueChangedEvent { repo: repo.to_string() };
    emit(&ApiEvent { kind: "agent_queue_changed".into(), data: serde_json::to_value(payload).unwrap_or(serde_json::Value::Null) });
}

/// The machine-wide usage readings changed (DEV-1475): `GET /api/usage` is stale.
pub fn emit_usage_changed() {
    emit(&ApiEvent { kind: "usage_changed".into(), data: serde_json::json!({}) });
}
