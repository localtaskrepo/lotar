//! DEV-1567: every config override variable has a row in the environment
//! variable reference.

use lotar_core::config::env_overrides::env_override_definitions;

#[test]
fn environment_help_lists_every_override_variable() {
    let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/help/environment.md");
    let docs = std::fs::read_to_string(page).unwrap();
    // The "Env var(s)" cell of the `| Config key | Env var(s) | …` tables.
    let documented: Vec<&str> = docs
        .lines()
        .filter(|line| line.starts_with("| "))
        .filter_map(|row| row.split('|').nth(2))
        .flat_map(|cell| cell.split('`').skip(1).step_by(2))
        .collect();

    let variables: Vec<&str> = env_override_definitions().flat_map(|definition| definition.env_vars).copied().collect();
    assert!(variables.contains(&"LOTAR_AGENT_LOGS_DIR"), "the agent section's variables are missing: is the section registered?");
    let missing: Vec<&str> = variables.into_iter().filter(|variable| !documented.contains(variable)).collect();
    assert!(missing.is_empty(), "docs/help/environment.md has no override table row for: {}", missing.join(", "));
}
