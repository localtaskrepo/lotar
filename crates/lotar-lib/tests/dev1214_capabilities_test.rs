//! `GET /api/capabilities` reports the agent features of this build (DEV-1214).

use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

#[test]
fn capabilities_report_the_runners_efforts_and_features_of_this_build() {
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "GET".into(),
        path: "/api/capabilities".into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: Vec::new(),
    });
    assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.body));
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    crate::common::openapi_semantics::SpecValidator::load_published().validate_component("ServerCapabilities", &body["data"]).unwrap();

    let agents = &body["data"]["agents"];
    assert_eq!(agents["enabled"], json!(true));
    assert_eq!(agents["efforts"], json!(["low", "medium", "high", "xhigh", "max"]));
    let t3 = cfg!(feature = "t3");
    let mut runners = vec!["claude", "codex", "copilot", "gemini", "cursor", "amp", "droid", "opencode", "kilo", "antigravity"];
    if t3 {
        runners.push("t3");
    }
    runners.push("command");
    assert_eq!(agents["runners"], json!(runners));
    let labels = agents["runner_labels"].as_object().unwrap();
    assert_eq!(labels.len(), runners.len(), "every runner has a label (DEV-1215)");
    assert_eq!(labels["claude"], json!("Claude Code"));
    assert_eq!(
        agents["kinds"],
        json!([
            {"name": "release", "starts_first": true},
            {"name": "merge", "starts_first": true},
            {"name": "review", "starts_first": true},
            {"name": "fix", "starts_first": false},
            {"name": "triage", "starts_first": false},
        ])
    );
    assert_eq!(agents["holds"][0], json!({"kind": "memory", "label": "Memory gate", "short_label": "Memory"}));
    assert_eq!(agents["holds"].as_array().unwrap().len(), 8);
    // lotar-lib always builds lotar-agent with feature `machine`.
    let mut features = vec!["holds", "hosts"];
    if t3 {
        features.push("t3");
    }
    features.push("transcript");
    assert_eq!(agents["features"], json!(features));
}
