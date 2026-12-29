//! DEV-2328: over REST (the web Configuration page) and MCP, as in the CLI, a
//! project setting is stored as given, also when it equals the value it would
//! inherit. What the shared file holds depends neither on the personal
//! defaults of who saves it nor on the server's environment.

use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use serde_yaml_ng::Value as Yaml;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

/// The section and key in a config file, the field's name in a request, the
/// inherited value, and another value, both as written in YAML.
const FIELDS: [(&str, &str, &str, &str, &str); 5] = [
    ("default", "priority", "default_priority", "High", "Low"),
    ("default", "reporter", "default_reporter", "bot", "ann"),
    ("auto", "set_reporter", "auto_set_reporter", "false", "true"),
    ("issue", "tags", "tags", "[ui, api]", "[docs]"),
    ("branch", "type_aliases", "branch_type_aliases", "{feat: Feature}", "{fix: Bug}"),
];
const SURFACES: [&str; 2] = ["REST", "MCP"];

struct Workspace {
    tmp: TempDir,
    _env: Vec<EnvVarGuard>,
}

impl Workspace {
    fn new(shared: &str, project: &str) -> Self {
        Self::with_reporter(EnvVarGuard::clear("LOTAR_DEFAULT_REPORTER"), shared, project)
    }

    /// `reporter` guards `LOTAR_DEFAULT_REPORTER`.
    fn with_reporter(reporter: EnvVarGuard, shared: &str, project: &str) -> Self {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("repo/.tasks/APP")).unwrap();
        fs::create_dir_all(tmp.path().join("hub/.tasks")).unwrap();
        let env = vec![
            EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().join("repo/.tasks").to_str().unwrap()),
            EnvVarGuard::set("HOME", tmp.path().to_str().unwrap()),
            EnvVarGuard::set("USERPROFILE", tmp.path().to_str().unwrap()),
            EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "0"),
            EnvVarGuard::clear("LOTAR_INSTANCE_DIR"),
            reporter,
        ];
        fs::write(tmp.path().join("repo/.tasks/config.yml"), shared).unwrap();
        let workspace = Self { tmp, _env: env };
        fs::write(workspace.project(), format!("project:\n  name: App\n{project}")).unwrap();
        workspace
    }

    fn home(self, text: &str) -> Self {
        fs::write(self.tmp.path().join(".lotar"), text).unwrap();
        self
    }

    fn project(&self) -> PathBuf {
        self.tmp.path().join("repo/.tasks/APP/config.yml")
    }

    /// The value the project's file holds.
    fn stored(&self, section: &str, key: &str) -> Yaml {
        let file: Yaml = serde_yaml_ng::from_str(&fs::read_to_string(self.project()).unwrap()).unwrap();
        file.get(section).and_then(|fields| fields.get(key)).cloned().unwrap_or(Yaml::Null)
    }
}

fn set(surface: &str, field: &str, value: &str) {
    let arguments = json!({"project": "APP", "values": {field: value}});
    if surface == "REST" {
        let mut api = lotar::api_server::ApiServer::new();
        lotar::routes::initialize(&mut api);
        let response = api.handle_request(&lotar::api_server::HttpRequest {
            method: "POST".into(),
            path: "/api/config/set".into(),
            query: Default::default(),
            headers: Default::default(),
            body: serde_json::to_vec(&arguments).unwrap(),
        });
        assert_eq!(response.status, 200, "{field}: {}", String::from_utf8_lossy(&response.body));
    } else {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "config_set", "arguments": arguments}});
        let response = lotar::mcp::server::handle_json_line(&request.to_string());
        let reply: Value = serde_json::from_str(&response).unwrap();
        assert!(reply["error"].is_null() && reply["result"]["isError"] != true, "{field}: {response}");
    }
}

fn yaml(text: &str) -> Yaml {
    serde_yaml_ng::from_str(text).unwrap()
}

fn section(section: &str, key: &str, value: &str) -> String {
    format!("{section}:\n  {key}: {value}\n")
}

/// Saves each field's inherited value over each surface, with and without a stored override.
fn assert_stored(workspace: impl Fn(&str, &str) -> Workspace) {
    for surface in SURFACES {
        for (group, key, field, inherited, other) in FIELDS {
            for own in [String::new(), section(group, key, other)] {
                let ws = workspace(&section(group, key, inherited), &own);
                set(surface, field, inherited);
                assert_eq!(ws.stored(group, key), yaml(inherited), "{surface} {field}, before: {own:?}");
            }
        }
    }
}

#[test]
fn a_value_equal_to_the_home_configs_is_stored() {
    assert_stored(|inherited, own| Workspace::new("", own).home(inherited));
}

#[test]
fn a_value_equal_to_the_hub_instances_is_stored() {
    assert_stored(|inherited, own| {
        let ws = Workspace::new("instance: ../hub\n", own);
        fs::write(ws.tmp.path().join("hub/.tasks/config.yml"), inherited).unwrap();
        ws
    });
}

#[test]
fn a_value_equal_to_the_shared_one_is_stored() {
    assert_stored(Workspace::new);
}

#[test]
fn a_value_equal_to_the_environments_is_stored() {
    for surface in SURFACES {
        for own in ["", "default:\n  reporter: ann\n"] {
            let ws = Workspace::with_reporter(EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "bot"), "", own);
            set(surface, "default_reporter", "bot");
            assert_eq!(ws.stored("default", "reporter"), yaml("bot"), "{surface}, before: {own:?}");
        }
    }
}

/// Home `High`, shared `Medium`: only a stored `Medium` makes the project `Medium` for the one who saves it.
#[test]
fn a_shared_value_that_the_home_config_overrides_takes_effect() {
    for surface in SURFACES {
        for shared in ["", "default:\n  priority: Medium\n"] {
            let ws = Workspace::new(shared, "").home("default:\n  priority: High\n");
            set(surface, "default_priority", "Medium");
            assert_eq!(ws.stored("default", "priority"), yaml("Medium"), "{surface}, shared: {shared:?}");
            let resolved = lotar::config::resolution::config_for_project(&ws.tmp.path().join("repo/.tasks"), Some("APP")).unwrap();
            assert_eq!(resolved.default_priority.to_string(), "Medium", "{surface}, shared: {shared:?}");
        }
    }
}

#[test]
fn an_empty_value_clears_the_override() {
    for surface in SURFACES {
        for (group, key, field, inherited, other) in FIELDS {
            let ws = Workspace::new("", &section(group, key, other)).home(&section(group, key, inherited));
            set(surface, field, "");
            assert_eq!(ws.stored(group, key), Yaml::Null, "{surface} {field}");
        }
    }
}
