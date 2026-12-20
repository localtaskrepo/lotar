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

#[test]
#[cfg(feature = "t3")]
fn a_t3_job_reporter_is_its_providers_agent() {
    let reporter = |provider: Option<&str>, env: &[(&str, &str)]| {
        job_reporter(&crate::services::provider_registry::ProviderRegistry::builtin(), &profile_of("t3", provider, env), AgentRunnerKind::T3)
    };
    assert_eq!(reporter(Some("claudeAgent"), &[]).as_deref(), Some("claude"));
    assert_eq!(reporter(Some("codex"), &[]).as_deref(), Some("codex"));
    assert_eq!(reporter(Some("Cursor"), &[]).as_deref(), Some("cursor"));
    assert_eq!(reporter(None, &[]), None);
    assert_eq!(reporter(Some("codex"), &[(REPORTER_VAR, "Jane Doe")]).as_deref(), Some("Jane Doe"));
}

#[test]
#[cfg(feature = "t3")]
fn t3_thread_notes_tell_the_agent_its_reporter() {
    let dir = tempdir().unwrap();
    let config = ResolvedConfig::from_global(GlobalConfig::default());
    let notes = |reporter| crate::services::agent_job_service::t3::t3_thread_notes(dir.path(), &config, "NONE-1", true, reporter);
    assert!(notes(Some("claude")).contains("Put `LOTAR_DEFAULT_REPORTER=claude` in front of every lotar command"), "{}", notes(Some("claude")));
    assert!(notes(Some("Jane O'Doe")).contains("`LOTAR_DEFAULT_REPORTER='Jane O'\\''Doe'`"), "{}", notes(Some("Jane O'Doe")));
    assert!(notes(None).contains("`LOTAR_DEFAULT_REPORTER=<your agent name>` (`claude`, `codex`)"), "{}", notes(None));
    assert!(!notes(Some("")).contains(REPORTER_VAR), "{}", notes(Some("")));
}
