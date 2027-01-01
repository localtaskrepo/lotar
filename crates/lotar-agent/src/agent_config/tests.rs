//! Agent config parsing, validation and write-back, moved from lotar-core's
//! normalization tests with the agent schema (DEV-1506).

use super::AgentConfigExt;
use crate::agent_config::types::{AgentProfileDetail, resolve_host_repos};
use lotar_core::config::normalization::{parse_global_from_yaml_str, to_canonical_global_yaml};
use lotar_core::config::types::{GlobalConfig, ResolvedConfig};

mod invalid_field_tests {
    use super::*;

    /// DEV-883: the parse error names the profile and key of a bad agent value, not its value.
    #[test]
    fn names_the_agent_profile_and_key() {
        let err = parse_global_from_yaml_str("agents:\n  good: claude\n  bad:\n    runner: claude\n    stall_timeout_seconds: notanumber\n").unwrap_err();
        assert_eq!(err.to_string(), "Parse Error: Invalid type for config field 'agents.bad.stall_timeout_seconds'");
        assert!(!err.to_string().contains("notanumber"));
    }

    /// DEV-1085: `usage_fallback` is one entry or an ordered list; an entry
    /// names a headless profile's runner as `runner` too.
    #[test]
    fn usage_fallback_is_one_entry_or_a_list() {
        let yaml = "agents:\n  one:\n    runner: t3\n    usage_fallback:\n      provider: codex\n      model: gpt\n  list:\n    runner: claude\n    usage_fallback:\n      - runner: antigravity\n        model: gemini-4-neon\n      - provider: codex\n        model: gpt\n";
        let config = parse_global_from_yaml_str(yaml).expect("parses");
        let entries = |name: &str| {
            config.agent().agents[name].to_detail().usage_fallback.expect("a fallback").entries().iter().map(|entry| entry.provider.clone()).collect::<Vec<_>>()
        };
        assert_eq!(entries("one"), ["codex"]);
        assert_eq!(entries("list"), ["antigravity", "codex"]);
        let written = serde_yaml_ng::to_string(&config.agent().agents["one"]).unwrap();
        assert!(written.contains("usage_fallback:\n  provider: codex"), "the one-entry form is written back as it was: {written}");
    }
}

mod agent_hosts_tests {
    use super::*;
    use crate::agent_config::types::{HostHours, validate_agent_hosts};

    const HOSTS: &str = "agent:\n  hosts:\n    dyson:\n      ssh: dyson\n      t3_environment: dyson\n      max_jobs: 2\n      hours: \"09:00-21:00\"\n      timezone: America/Los_Angeles\n      wake: wake-dyson\n      note: no secrets here\n";

    fn check(yaml: &str) -> Result<(), String> {
        let config = parse_global_from_yaml_str(yaml).map_err(|err| err.to_string())?;
        validate_agent_hosts(&config.agent().agent_hosts, &profiles(&config))
    }

    fn profiles(config: &GlobalConfig) -> indexmap::IndexMap<String, AgentProfileDetail> {
        config.agent().agents.iter().map(|(name, profile)| (name.clone(), profile.to_detail())).collect()
    }

    /// DEV-901: `agent.hosts` and a t3 profile's `host` load.
    #[test]
    fn a_host_and_a_t3_profile_on_it_load() {
        let config = parse_global_from_yaml_str(&format!("{HOSTS}agents:\n  fix:\n    runner: t3\n    host: dyson\n")).expect("parses");
        let dyson = &config.agent().agent_hosts["dyson"];
        assert_eq!(
            (dyson.ssh.as_str(), dyson.max_jobs, dyson.wake.as_deref(), dyson.note.as_deref()),
            ("dyson", 2, Some("wake-dyson"), Some("no secrets here"))
        );
        assert_eq!(dyson.host_hours(), Ok(Some(HostHours { start: 540, end: 1260 })));
        assert_eq!(profiles(&config)["fix"].host.as_deref(), Some("dyson"));
        assert_eq!(validate_agent_hosts(&config.agent().agent_hosts, &profiles(&config)), Ok(()));
        let one = parse_global_from_yaml_str("agent:\n  hosts:\n    dyson:\n      ssh: dyson\n      t3_environment: dyson\n").expect("parses");
        assert_eq!(one.agent().agent_hosts["dyson"].max_jobs, 1);
    }

    #[test]
    fn an_unknown_host_or_one_on_a_command_or_merge_profile_is_refused() {
        for runner in ["claude", "codex"] {
            assert_eq!(check(&format!("{HOSTS}agents:\n  review:\n    runner: {runner}\n    host: dyson\n")), Ok(()), "DEV-911: {runner} runs there");
        }
        assert_eq!(check(&format!("{HOSTS}agents:\n  fix:\n    runner: t3\n    host: nyx\n")), Err("agents.fix.host: 'nyx' is not in agent.hosts".to_string()));
        assert_eq!(
            check(&format!("{HOSTS}agents:\n  build:\n    runner: command\n    command: make\n    host: dyson\n")),
            Err("agents.build.host: only t3, claude and codex profiles run on a host, this one runs command".to_string())
        );
        assert_eq!(
            check(&format!("{HOSTS}agents:\n  ask:\n    runner: copilot\n    host: dyson\n")),
            Err("agents.ask.host: only t3, claude and codex profiles run on a host, this one runs copilot".to_string())
        );
        assert_eq!(
            check(&format!("{HOSTS}agents:\n  merge:\n    runner: t3\n    host: dyson\n")),
            Err("agents.merge.host: a merge job runs on this machine".to_string())
        );
    }

    /// DEV-977: a host's `repos` names resolve to the home config's paths;
    /// a name it doesn't list is refused, a path loads.
    #[test]
    fn host_repos_resolve_by_name_and_unknown_names_are_refused() {
        let yaml = format!("{HOSTS}      repos: [lotar, ~/Development/gairola]\nrepos:\n  lotar: ~/Development/@localtaskrepo/lotar\n");
        let mut config = parse_global_from_yaml_str(&yaml).expect("parses");
        let repos = config.repos.clone();
        resolve_host_repos(&mut config.agent_mut().agent_hosts, &repos);
        assert_eq!(config.agent().agent_hosts["dyson"].repos, vec!["~/Development/@localtaskrepo/lotar", "~/Development/gairola"]);
        assert_eq!(validate_agent_hosts(&config.agent().agent_hosts, &profiles(&config)), Ok(()));
        let mut unknown = parse_global_from_yaml_str(&yaml.replace("[lotar,", "[local,")).expect("parses");
        let repos = unknown.repos.clone();
        resolve_host_repos(&mut unknown.agent_mut().agent_hosts, &repos);
        assert_eq!(
            validate_agent_hosts(&unknown.agent().agent_hosts, &profiles(&unknown)),
            Err("agent.hosts.dyson: repos: 'local' is not in repos".to_string())
        );
    }

    #[test]
    fn bad_hours_or_timezone_are_refused() {
        assert_eq!(check(&HOSTS.replace("09:00-21:00", "9-21")), Err("agent.hosts.dyson: hours '9-21' is not HH:MM-HH:MM".to_string()));
        assert_eq!(
            check(&HOSTS.replace("America/Los_Angeles", "Mars/Olympus")),
            Err("agent.hosts.dyson: timezone 'Mars/Olympus' is not a known time zone".to_string())
        );
    }
}

mod profile_inheritance_tests {
    use super::*;
    use crate::agent_config::types::validate_agent_profile_inheritance;

    fn resolved(yaml: &str) -> ResolvedConfig {
        ResolvedConfig::from_global(parse_global_from_yaml_str(yaml).expect("parses"))
    }

    /// DEV-1369: a chain resolves; each key a child writes wins whole, the rest
    /// comes from the parent; abstract profiles aren't assignable.
    #[test]
    fn extends_resolves_a_chain_and_leaves_abstract_profiles_out() {
        let config = resolved(concat!(
            "agents:\n",
            "  headless:\n    abstract: true\n    runner: claude\n    effort: medium\n    stall_timeout_seconds: 3900\n    env: { A: '1', B: '2' }\n",
            "  review:\n    extends: headless\n    model: opus\n",
            "  review-light:\n    extends: review\n    model: sonnet\n    env: { C: '3' }\n",
        ));
        assert!(!config.agent().agent_profiles.contains_key("headless"), "abstract: not assignable");
        assert!(config.agent().agent_profiles_written["headless"].is_abstract);
        let light = &config.agent().agent_profiles["review-light"];
        assert_eq!(light.runner, "claude", "from the grandparent");
        assert_eq!(light.model.as_deref(), Some("sonnet"), "the child's own key wins");
        assert_eq!(light.effort.as_deref(), Some("medium"));
        assert_eq!(light.stall_timeout_seconds, Some(3900));
        assert_eq!(light.env.keys().collect::<Vec<_>>(), ["C"], "a written map replaces the parent's whole");
        assert_eq!(light.extends, None);
        assert!(!light.is_abstract, "abstract is not inherited");
        assert_eq!(config.agent().agent_profiles["review"].model.as_deref(), Some("opus"));
        assert_eq!(validate_agent_profile_inheritance(&config.agent().agent_profiles_written), Ok(()));
    }

    #[test]
    fn a_config_without_extends_resolves_as_written() {
        let config = resolved("agents:\n  fix: claude\n  review:\n    runner: codex\n    model: gpt\n");
        assert_eq!(config.agent().agent_profiles, config.agent().agent_profiles_written);
    }

    #[test]
    fn a_cycle_an_unknown_parent_or_no_runner_fails() {
        let check = |yaml: &str| validate_agent_profile_inheritance(&resolved(yaml).agent().agent_profiles_written);
        assert_eq!(check("agents:\n  a:\n    extends: b\n  b:\n    extends: a\n"), Err("agents.a.extends: a cycle: a -> b -> a".to_string()));
        assert_eq!(check("agents:\n  a:\n    runner: claude\n    extends: a\n"), Err("agents.a.extends: a cycle: a -> a".to_string()));
        assert_eq!(check("agents:\n  a:\n    extends: nope\n"), Err("agents.a.extends: 'nope' is not an agent profile".to_string()));
        assert_eq!(
            check("agents:\n  base:\n    abstract: true\n    effort: low\n  a:\n    extends: base\n"),
            Err("agents.a: no runner, written or from extends".to_string())
        );
    }

    /// A key the child writes at its default (`false`, `[]`, `{}`) still
    /// replaces the parent's, and is written back.
    #[test]
    fn a_child_value_at_its_default_still_wins_and_is_written_back() {
        let yaml = concat!(
            "agents:\n",
            "  base:\n    abstract: true\n    runner: claude\n    light: true\n    args: [--x]\n    env: { A: '1' }\n    options: { fast: true }\n",
            "  fix:\n    extends: base\n    abstract: false\n    light: false\n    args: []\n    env: {}\n    options: {}\n",
        );
        let config = resolved(yaml);
        let fix = &config.agent().agent_profiles["fix"];
        assert!(!fix.light);
        assert!(fix.args.is_empty() && fix.env.is_empty() && fix.options.is_empty(), "{fix:?}");
        let written = serde_yaml_ng::to_string(&parse_global_from_yaml_str(yaml).unwrap().agent().agents["fix"]).unwrap();
        assert_eq!(written, "extends: base\nabstract: false\nlight: false\nargs: []\nenv: {}\noptions: {}\n");
    }

    /// DEV-2517: one setting on a shared parent covers its profiles, and a
    /// child can take it back.
    #[test]
    fn check_sandbox_is_inherited_written_back_and_can_be_emptied() {
        let yaml = concat!(
            "agents:\n",
            "  base:\n    abstract: true\n    runner: claude\n    check_sandbox:\n      command: box --strict\n      outside:\n      - pre-push\n",
            "  fix:\n    extends: base\n",
            "  free:\n    extends: base\n    check_sandbox:\n      command: ''\n",
        );
        let config = resolved(yaml);
        let fix = config.agent().agent_profiles["fix"].check_sandbox.clone().unwrap();
        assert_eq!((fix.command.as_str(), fix.outside), ("box --strict", vec!["pre-push".to_string()]));
        assert_eq!(config.agent().agent_profiles["free"].check_sandbox.clone().unwrap().command, "");
        let written = serde_yaml_ng::to_string(&parse_global_from_yaml_str(yaml).unwrap().agent().agents).unwrap();
        assert!(yaml.ends_with(&written.replace('\n', "\n  ").trim_end_matches(' ').to_string()), "{written}");
    }

    /// `config set` writes the profile back as written, not resolved.
    #[test]
    fn extends_is_written_back_as_written() {
        let config =
            parse_global_from_yaml_str("agents:\n  base:\n    abstract: true\n    runner: claude\n  fix:\n    extends: base\n    model: opus\n").unwrap();
        let written = serde_yaml_ng::to_string(&config.agent().agents).unwrap();
        assert_eq!(written, "base:\n  abstract: true\n  runner: claude\nfix:\n  extends: base\n  model: opus\n");
    }
}

mod stall_config_tests {
    use super::*;

    /// DEV-1479: `agent.stall` reads and writes back; defaults stay unwritten.
    #[test]
    fn agent_stall_round_trips_and_defaults_stay_unwritten() {
        let config = parse_global_from_yaml_str("agent:\n  stall:\n    running: 0\n    minutes: 45\n").unwrap();
        assert_eq!((config.agent().agent_stall.running, config.agent().agent_stall.minutes), (0, 45));
        let written = to_canonical_global_yaml(&config);
        assert!(written.contains("stall:\n    running: 0\n    minutes: 45"), "{written}");
        let defaults = parse_global_from_yaml_str("agent:\n  stall:\n    minutes: 30\n").unwrap();
        assert_eq!(defaults.agent().agent_stall.running, 2);
        assert!(!to_canonical_global_yaml(&defaults).contains("stall:"));
    }
}

mod provider_config_tests {
    use super::*;

    /// DEV-1208: `agent.providers` reads its user-named entries as they are and writes them back.
    #[test]
    fn agent_providers_round_trip() {
        let yaml = "agent:\n  providers:\n    open.code:\n      aliases: ['*opencode*']\n      account_env: OPENCODE_HOME\n      usage_groups:\n        open.code-3p: ['gpt*']\n";
        let config = parse_global_from_yaml_str(yaml).unwrap();
        let entry = &config.agent().agent_providers["open.code"];
        assert_eq!(entry.aliases.as_deref(), Some(&["*opencode*".to_string()][..]));
        assert_eq!(entry.account_env.as_deref(), Some("OPENCODE_HOME"));
        assert!(entry.usage_groups.as_ref().unwrap().contains_key("open.code-3p"));
        let again = parse_global_from_yaml_str(&to_canonical_global_yaml(&config)).unwrap();
        assert_eq!(again.agent().agent_providers, config.agent().agent_providers);
    }
}
