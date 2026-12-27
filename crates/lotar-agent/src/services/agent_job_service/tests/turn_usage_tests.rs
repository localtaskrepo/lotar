use super::turn_usage;

fn usage(input: u64, read: u64, written: Option<u64>, output: u64) -> harnessmux::Usage {
    harnessmux::Usage {
        input_tokens: Some(input),
        cached_input_tokens: Some(read),
        cache_write_tokens: written,
        output_tokens: Some(output),
        ..Default::default()
    }
}

/// DEV-1006: the counts of harnessmux 0.5.0's recordings (`copilot-one-turn`, `claude-two-turns`, `codex-two-turns`).
#[test]
fn input_holds_the_whole_prompt_for_each_agent() {
    let copilot = turn_usage(&crate::services::provider_registry::ProviderRegistry::builtin(), "copilot", &usage(16_148, 0, Some(16_145), 5));
    assert_eq!((copilot.input_tokens, copilot.cached_input_tokens, copilot.cache_write_tokens), (Some(16_148), Some(0), Some(16_145)));
    let claude = turn_usage(&crate::services::provider_registry::ProviderRegistry::builtin(), "claude", &usage(2, 27_392, Some(11_520), 56));
    assert_eq!(claude.input_tokens, Some(38_914));
    let codex = turn_usage(&crate::services::provider_registry::ProviderRegistry::builtin(), "codex", &usage(12_919, 13_440, Some(0), 5));
    assert_eq!(codex.input_tokens, Some(26_359));
    assert_eq!(turn_usage(&crate::services::provider_registry::ProviderRegistry::builtin(), "claude", &harnessmux::Usage::default()).input_tokens, None);
    // DEV-1465: Antigravity (Gemini) reports cache reads apart from input too; cached input stays within input.
    let antigravity = turn_usage(&crate::services::provider_registry::ProviderRegistry::builtin(), "antigravity", &usage(70_000, 446_000, None, 900));
    assert_eq!((antigravity.input_tokens, antigravity.cached_input_tokens), (Some(516_000), Some(446_000)));
}
