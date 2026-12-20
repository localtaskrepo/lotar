//! DEV-1368: named models in `agent.models`, and a review profile that
//! skips the provider that wrote the ticket's last fix (`avoid_author`).

use super::*;
use crate::config::AgentConfigExt;
use crate::config::types::{AgentModelName, AgentSession, AgentUsageFallback, AgentUsageFallbacks, GlobalConfig};

fn entry(provider: &str, model: &str) -> AgentUsageFallback {
    AgentUsageFallback { provider: provider.to_string(), model: model.to_string() }
}

/// The owner's review profile: antigravity first, then codex, then claude.
fn review_profile() -> AgentProfileDetail {
    AgentProfileDetail {
        runner: "antigravity".to_string(),
        model: Some("gemini-3.5-pro".to_string()),
        avoid_author: vec!["antigravity".to_string(), "codex".to_string(), "claude".to_string()],
        usage_fallback: Some(AgentUsageFallbacks::List(vec![entry("codex", "gpt-6.2-sol"), entry("claude", "claude-opus-5-5")])),
        ..Default::default()
    }
}

fn fallback_providers(profile: &AgentProfileDetail) -> Vec<String> {
    profile.usage_fallback.as_ref().map(|fallbacks| fallbacks.entries().iter().map(|entry| entry.provider.clone()).collect()).unwrap_or_default()
}

#[test]
fn a_fix_on_the_review_profiles_own_provider_moves_the_review_to_its_first_other_entry() {
    let mut profile = review_profile();
    let note =
        avoid_author(&crate::services::provider_registry::ProviderRegistry::builtin(), &mut profile, Some("review"), Some("antigravity"), false).unwrap();
    assert_eq!(profile.runner, "codex");
    assert_eq!(profile.model.as_deref(), Some("gpt-6.2-sol"));
    assert_eq!(profile.session, Some(AgentSession::Fresh));
    assert_eq!(fallback_providers(&profile), ["claude"]);
    assert!(note.unwrap().contains("not on antigravity"));
}

#[test]
fn a_fix_on_a_fallback_provider_drops_only_that_entry() {
    for (author, left) in [("codex", "claude"), ("claudeAgent", "codex")] {
        let mut profile = review_profile();
        let note = avoid_author(&crate::services::provider_registry::ProviderRegistry::builtin(), &mut profile, Some("review"), Some(author), false).unwrap();
        assert_eq!(profile.runner, "antigravity", "{author}");
        assert_eq!(profile.model.as_deref(), Some("gemini-3.5-pro"));
        assert_eq!(fallback_providers(&profile), [left], "{author}");
        assert!(note.unwrap().contains("skips"));
    }
}

#[test]
fn an_agy_or_third_party_antigravity_fix_counts_as_antigravity() {
    for author in ["agy", "antigravity-3p"] {
        let mut profile = review_profile();
        avoid_author(&crate::services::provider_registry::ProviderRegistry::builtin(), &mut profile, Some("review"), Some(author), false).unwrap();
        assert_eq!(profile.runner, "codex", "{author}");
    }
}

#[test]
fn nothing_changes_without_a_fix_provider_a_listed_author_or_with_a_runs_own_provider() {
    let unchanged = |author: Option<&str>, run_provider: bool, avoid: Vec<String>| {
        let mut profile = AgentProfileDetail { avoid_author: avoid, ..review_profile() };
        let before = profile.clone();
        assert_eq!(
            avoid_author(&crate::services::provider_registry::ProviderRegistry::builtin(), &mut profile, Some("review"), author, run_provider).unwrap(),
            None
        );
        assert_eq!(profile, before);
    };
    unchanged(None, false, review_profile().avoid_author);
    unchanged(Some("antigravity"), true, review_profile().avoid_author);
    unchanged(Some("antigravity"), false, vec!["codex".to_string()]);
    unchanged(Some("copilot"), false, review_profile().avoid_author);
}

#[test]
fn a_profile_left_with_no_other_provider_refuses_the_job() {
    let mut profile = AgentProfileDetail { usage_fallback: Some(AgentUsageFallbacks::One(entry("agy", "gemini-3.5-flash"))), ..review_profile() };
    let err = avoid_author(&crate::services::provider_registry::ProviderRegistry::builtin(), &mut profile, Some("review"), Some("antigravity"), false)
        .unwrap_err()
        .to_string();
    assert!(err.contains("@review doesn't review a fix written on antigravity"), "{err}");
}

#[test]
fn profile_and_fallback_model_names_resolve_for_the_runner_each_runs_on() {
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    config.agent_mut().agent_models.insert("dev1368-sol".to_string(), AgentModelName::Id("gpt-6.2-sol".to_string()));
    config.agent_mut().agent_models.insert(
        "dev1368-opus".to_string(),
        AgentModelName::PerRunner([("claude", "claude-opus-5-5"), ("t3", "claude-opus-5-5[1m]")].map(|(k, v)| (k.to_string(), v.to_string())).into()),
    );
    let mut headless = AgentProfileDetail {
        runner: "codex".to_string(),
        model: Some("dev1368-sol".to_string()),
        usage_fallback: Some(AgentUsageFallbacks::One(entry("claude", "dev1368-opus"))),
        ..Default::default()
    };
    resolve_model_names(&config, &mut headless);
    assert_eq!(headless.model.as_deref(), Some("gpt-6.2-sol"));
    assert_eq!(headless.usage_fallback.unwrap().entries()[0].model, "claude-opus-5-5");

    let mut t3 = AgentProfileDetail { runner: "t3".to_string(), model: Some("dev1368-opus".to_string()), ..Default::default() };
    resolve_model_names(&config, &mut t3);
    assert_eq!(t3.model.as_deref(), Some("claude-opus-5-5[1m]"));

    let mut literal = AgentProfileDetail { runner: "codex".to_string(), model: Some("gpt-6.2".to_string()), ..Default::default() };
    resolve_model_names(&config, &mut literal);
    assert_eq!(literal.model.as_deref(), Some("gpt-6.2"));
}

#[test]
fn a_fix_jobs_provider_is_written_to_its_ticket_and_cleared_when_unknown() {
    let (_tmp, tasks_dir) = dev56_workspace();
    let storage = || Storage::new(&tasks_dir);
    assert_eq!(fix_provider(&storage(), "AJB-1"), None);
    record_fix_provider(&tasks_dir, "AJB-1", "claudeAgent").unwrap();
    assert_eq!(fix_provider(&storage(), "AJB-1").as_deref(), Some("claude"));
    let yaml = std::fs::read_to_string(tasks_dir.join("AJB").join("1.yml")).unwrap();
    assert!(yaml.contains("fix_provider: claude"), "{yaml}");
    record_fix_provider(&tasks_dir, "AJB-1", "t3").unwrap();
    assert_eq!(fix_provider(&storage(), "AJB-1"), None);
}

#[test]
fn a_job_whose_every_provider_wrote_the_fix_is_refused_before_it_queues_unless_the_run_names_one() {
    let (_tmp, tasks_dir) = dev56_workspace();
    let config = crate::utils::paths::global_config_path(&tasks_dir);
    let mut yaml = std::fs::read_to_string(&config).unwrap();
    yaml.push_str("agents:\n  review:\n    runner: codex\n    avoid_author: [codex]\n    usage_fallback: {provider: codex, model: gpt-6.2}\n");
    std::fs::write(&config, yaml).unwrap();
    // SAFETY: test-local override (nextest runs each test in its own process).
    unsafe { std::env::set_var(crate::trust::TRUST_ALL_ENV, "1") };
    record_fix_provider(&tasks_dir, "AJB-1", "codex").unwrap();
    let req = AgentJobCreateRequest { agent: Some("review".to_string()), runner: None, ..dev56_job_request("AJB-1") };
    let err = AgentJobService::preflight(&req, &tasks_dir).unwrap_err().to_string();
    assert!(err.contains("@review doesn't review a fix written on codex"), "{err}");
    let own = AgentJobCreateRequest { provider: Some("codex".to_string()), ..req };
    AgentJobService::preflight(&own, &tasks_dir).unwrap();
}

#[test]
fn a_profiles_shown_model_is_the_one_for_the_runner_its_provider_switches_to() {
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    config.agent_mut().agent_models.insert(
        "dev1368-top".to_string(),
        AgentModelName::PerRunner([("claude", "claude-opus-5-5"), ("codex", "gpt-6.2-sol")].map(|(k, v)| (k.to_string(), v.to_string())).into()),
    );
    let profile =
        AgentProfileDetail { runner: "claude".to_string(), provider: Some("codex".to_string()), model: Some("dev1368-top".to_string()), ..Default::default() };
    let model = profile_model(&config, &profile).unwrap();
    assert_eq!((model.id.as_str(), model.name()), ("gpt-6.2-sol", Some("dev1368-top")));
    assert_eq!(profile_model(&config, &AgentProfileDetail { provider: None, ..profile }).unwrap().id, "claude-opus-5-5");
}

/// A fix that fails before its agent runs (a worktree it couldn't make)
/// still names its provider as the author; a cancelled one doesn't.
#[test]
fn a_fix_that_fails_or_is_cancelled_early_records_its_provider_only_when_it_ends() {
    let (_tmp, tasks_dir) = dev56_workspace();
    record_fix_provider(&tasks_dir, "AJB-1", "antigravity").unwrap();
    let job = |id: &str, status: AgentJobStatus| {
        let mut state = unit_job_state(id);
        state.record.ticket_id = "AJB-1".to_string();
        state.record.agent_profile = Some("fix".to_string());
        state.record.status = status;
        state.scope.provider = "codex".to_string();
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
    };
    job("dev1368-cancelled", AgentJobStatus::Cancelled);
    update_job_failure("dev1368-cancelled", "AJB-1", "worktree setup failed".to_string(), &tasks_dir);
    assert_eq!(fix_provider(&Storage::new(&tasks_dir), "AJB-1").as_deref(), Some("antigravity"));
    job("dev1368-failed", AgentJobStatus::Running);
    update_job_failure("dev1368-failed", "AJB-1", "worktree setup failed".to_string(), &tasks_dir);
    assert_eq!(fix_provider(&Storage::new(&tasks_dir), "AJB-1").as_deref(), Some("codex"));
}

/// The queue worker starts a usage fallback with the model ID resolved
/// when the queue picked it: an ID that is also a name isn't looked up
/// again.
#[test]
fn a_queued_fallbacks_model_id_is_not_resolved_again_when_its_job_starts() {
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    for (name, id) in [("gem", "gemini-exact"), ("gemini-exact", "gemini-different")] {
        config.agent_mut().agent_models.insert(name.to_string(), AgentModelName::Id(id.to_string()));
    }
    let review = AgentProfileDetail {
        runner: "codex".to_string(),
        model: Some("gpt-6.2-sol".to_string()),
        usage_fallback: Some(AgentUsageFallbacks::List(vec![entry("agy", "gem")])),
        ..Default::default()
    };
    config.agent_mut().agent_profiles.insert("review".to_string(), review);
    let req = AgentJobCreateRequest { agent: Some("review".to_string()), runner: None, ..dev56_job_request("AJB-1") };
    let routed = resolve_profile(&config, &req).unwrap();
    let fallback = routed.usage_fallback.as_ref().unwrap().entries()[0].clone();
    assert_eq!(fallback.model, "gemini-exact");
    let mut queued = AgentQueueEntry::retry_of(&req, None, None);
    queued.fallback = Some(fallback.clone());
    let mut started = req.clone();
    AgentJobService::apply_fallback_request(&mut started, &fallback);
    let profile = resolve_queued_profile(&config, &started, Some(&queued)).unwrap();
    assert_eq!((profile.runner.as_str(), profile.model.as_deref()), ("antigravity", Some("gemini-exact")));
    // A run's own `--model` is a name to resolve, as before.
    let own = AgentJobCreateRequest { model: Some("gemini-exact".to_string()), ..req };
    assert_eq!(resolve_queued_profile(&config, &own, None).unwrap().model.as_deref(), Some("gemini-different"));
}

fn t3_default(provider: &str, model: &str) -> ModelSelection {
    serde_json::from_value(serde_json::json!({"instanceId": provider, "model": model})).unwrap()
}

/// A t3 review that names no provider compares T3 Code's default with the
/// fix's provider, so a Codex default moves it to its first other entry;
/// the default fills only the model the job doesn't name.
#[test]
fn a_t3_review_on_its_authors_default_provider_moves_to_its_first_other_entry() {
    let (_tmp, tasks_dir) = dev56_workspace();
    record_fix_provider(&tasks_dir, "AJB-1", "codex").unwrap();
    let review = AgentProfileDetail {
        runner: "t3".to_string(),
        avoid_author: vec!["codex".to_string()],
        usage_fallback: Some(AgentUsageFallbacks::List(vec![entry("claudeAgent", "claude-opus-5-5")])),
        ..Default::default()
    };
    assert!(avoids_ticket_author(&tasks_dir, "AJB-1", &review), "the default provider is needed to compare");
    let mut profile = review.clone();
    let note = route_profile(&tasks_dir, "AJB-1", &mut profile, Some(&t3_default("codex", "project-default")), Some("review"), false).unwrap();
    assert_eq!((profile.provider.as_deref(), profile.model.as_deref()), (Some("claudeAgent"), Some("claude-opus-5-5")));
    assert!(note.unwrap().contains("not on codex"));

    let mut named = AgentProfileDetail { avoid_author: Vec::new(), model: Some("requested-t3-model".to_string()), ..review.clone() };
    route_profile(&tasks_dir, "AJB-1", &mut named, Some(&t3_default("codex", "project-default")), None, false).unwrap();
    assert_eq!((named.provider.as_deref(), named.model.as_deref()), (Some("codex"), Some("requested-t3-model")));
    let mut unnamed = AgentProfileDetail { avoid_author: Vec::new(), ..review };
    route_profile(&tasks_dir, "AJB-1", &mut unnamed, Some(&t3_default("codex", "project-default")), None, false).unwrap();
    assert_eq!(unnamed.model.as_deref(), Some("project-default"));
}

/// DEV-1462: a research job is an author too. Its provider replaces the
/// ticket's `fix_provider`, so a review with `avoid_author` skips it, and
/// a research job elsewhere clears a stale antigravity author.
#[test]
fn a_research_jobs_provider_is_the_author_a_review_avoids() {
    let (_tmp, tasks_dir) = dev56_workspace();
    let end = |id: &str, profile: &str, provider: &str| {
        let mut state = unit_job_state(id);
        state.record.ticket_id = "AJB-1".to_string();
        state.record.agent_profile = Some(profile.to_string());
        state.record.status = AgentJobStatus::Running;
        state.scope.provider = provider.to_string();
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
        update_job_failure(id, "AJB-1", "ended".to_string(), &tasks_dir);
    };
    let review = |tasks_dir: &std::path::Path| {
        let mut profile = review_profile();
        route_profile(tasks_dir, "AJB-1", &mut profile, None, Some("review"), false).unwrap();
        profile.runner
    };

    end("dev1462-research", "research", "antigravity");
    assert_eq!(fix_provider(&Storage::new(&tasks_dir), "AJB-1").as_deref(), Some("antigravity"));
    assert_eq!(review(&tasks_dir), "codex", "the source check runs on its usage fallback, not on Gemini");

    end("dev1462-research-light", "research-light", "claudeAgent");
    assert_eq!(fix_provider(&Storage::new(&tasks_dir), "AJB-1").as_deref(), Some("claude"));
    assert_eq!(review(&tasks_dir), "antigravity", "a stale antigravity author no longer keeps Gemini off");

    for (id, profile) in [("dev1462-review", "review"), ("dev1462-merge", "merge"), ("dev1462-triage", "triage"), ("dev1462-researcher", "researcher")] {
        end(id, profile, "codex");
        assert_eq!(fix_provider(&Storage::new(&tasks_dir), "AJB-1").as_deref(), Some("claude"), "{profile} records nothing");
    }
}
