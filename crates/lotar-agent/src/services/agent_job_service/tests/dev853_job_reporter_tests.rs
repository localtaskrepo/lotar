use super::*;
use crate::config::types::GlobalConfig;
use tempfile::tempdir;

fn profile_of(runner: &str, provider: Option<&str>, env: &[(&str, &str)]) -> AgentProfileDetail {
    AgentProfileDetail {
        runner: runner.to_string(),
        provider: provider.map(str::to_string),
        env: env.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect(),
        ..Default::default()
    }
}

#[test]
fn a_job_env_names_the_agent_as_reporter_unless_its_profile_does() {
    let dir = tempdir().unwrap();
    let config = ResolvedConfig::from_global(GlobalConfig::default());
    let reporter = |runner: &str, kind: AgentRunnerKind, env: &[(&str, &str)]| {
        job_env("job-1", dir.path(), "NONE-1", &config, &profile_of(runner, None, env), kind).remove(REPORTER_VAR)
    };
    assert_eq!(reporter("claude", AgentRunnerKind::Claude, &[]).as_deref(), Some("claude"));
    assert_eq!(reporter("codex", AgentRunnerKind::Codex, &[]).as_deref(), Some("codex"));
    assert_eq!(reporter("codex", AgentRunnerKind::Codex, &[(REPORTER_VAR, "reviewer-bot")]).as_deref(), Some("reviewer-bot"));
    assert_eq!(reporter("command", AgentRunnerKind::Command, &[]), None);
    assert_eq!(reporter("command", AgentRunnerKind::Command, &[(REPORTER_VAR, "script")]).as_deref(), Some("script"));
}
