//! Member value normalization utilities.
//!
//! The `@` prefix is reserved for **directives** — special assignments that
//! trigger operational behavior:
//! - `@me`              → resolves to current user identity
//! - `@<agent-profile>` → queues an agent job
//! - Future: `@least`, `@random`, etc.
//!
//! Normal usernames (`alice`, `john.doe`) and emails (`user@example.com`)
//! are stored without a leading `@`.  For backward compatibility, an input
//! like `@alice` (where `alice` is *not* a directive) is silently normalized
//! to `alice`.

/// The built-in directive for the current user, as it is written back.
const ME: &str = "@me";

/// Whether `value` is the built-in directive `@me`, in any letter case and
/// with spaces around it (DEV-2046).
pub fn is_builtin_directive(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case(ME)
}

/// Normalize a member value (assignee / reporter) for **storage**.
///
/// * The built-in directive, such as `@ME` → `@me` (resolved elsewhere).
/// * Agent profile names (`@copilot`) → returned as-is (directive).
/// * Any other `@name` → the `@` is stripped (backward-compat normalization).
/// * Bare usernames, emails → returned as-is.
pub fn normalize_member_value(value: &str, is_agent_profile: impl Fn(&str) -> bool) -> String {
    let trimmed = value.trim();

    // Not @-prefixed → nothing to normalize.
    if !trimmed.starts_with('@') {
        return trimmed.to_string();
    }

    // The built-in directive is always kept.
    if is_builtin_directive(trimmed) {
        return ME.to_string();
    }

    let name = &trimmed[1..];

    // Agent profile names keep their `@` prefix (they are directives).
    if !name.is_empty() && is_agent_profile(name) {
        return trimmed.to_string();
    }

    // Everything else: strip the `@`.
    if name.is_empty() { trimmed.to_string() } else { name.to_string() }
}

/// Strip the `@` prefix (if any) and lowercase for **comparison** purposes.
///
/// This allows matching stored `@alice` (old data) against `alice` (new data)
/// and vice-versa, as well as case-insensitive member list checks, also of
/// non-English letters (`özil` is `Özil`), as `types::eq_letters` compares.
pub fn member_for_comparison(value: &str) -> String {
    value.trim().trim_start_matches('@').to_lowercase()
}

/// Whether `value` is a word for "no one" rather than a name: `none`,
/// `unassigned` or `__none__`, the list filter's value (DEV-1954).
pub fn names_nobody(value: &str) -> bool {
    matches!(member_for_comparison(value).as_str(), "none" | "unassigned" | "__none__")
}

/// Whether an assignee, stored or asked for in a filter, means "unassigned":
/// blank or a word for no one. `@none` is the agent profile of that name.
pub fn is_unassigned(value: &str) -> bool {
    let value = value.trim();
    value.is_empty() || (!value.starts_with('@') && names_nobody(value))
}

/// Compare assignment identities without conflating operational directives
/// with same-named humans. Unknown human aliases still normalize as before.
pub fn member_for_assignment_comparison(value: &str, is_agent_profile: impl Fn(&str) -> bool) -> String {
    normalize_member_value(value, is_agent_profile).to_lowercase()
}

/// Returns `true` when `c` is valid in a bare username
/// (letters, digits, underscore, dash, period).
pub fn is_username_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || c == '.'
}

/// Returns `true` when `s` looks like a valid bare username.
pub fn is_valid_username(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(is_username_char)
        && s.chars().next().is_some_and(|c| c.is_alphanumeric())
        && s.chars().last().is_some_and(|c| c.is_alphanumeric())
}

/// Returns `true` when `s` looks like an email address (single `@` with a dot,
/// no spaces).
pub fn is_email_like(s: &str) -> bool {
    s.contains('@') && s.matches('@').count() == 1 && s.contains('.') && !s.starts_with('@') && !s.ends_with('@') && !s.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignment_comparison_preserves_registered_agent_directives() {
        let agent = |name: &str| name == "copilot";
        assert_ne!(member_for_assignment_comparison("@copilot", agent), member_for_assignment_comparison("copilot", agent));
        assert_eq!(member_for_assignment_comparison(" @Alice ", agent), member_for_assignment_comparison("alice", agent));
        assert_eq!(member_for_assignment_comparison("Özil", agent), member_for_assignment_comparison("özil", agent));
        assert_ne!(member_for_assignment_comparison("@me", agent), member_for_assignment_comparison("me", agent));
    }

    #[test]
    fn builtin_directives() {
        for me in ["@me", "@ME", "@Me", " @mE "] {
            assert!(is_builtin_directive(me), "{me}");
            assert_eq!(normalize_member_value(me, |name| name.eq_ignore_ascii_case("me")), "@me");
        }
        assert!(!is_builtin_directive("@alice"));
        assert!(!is_builtin_directive("me"));
        assert!(!is_builtin_directive("ME"));
    }

    #[test]
    fn normalize_strips_at_for_normal_names() {
        let no_agent = |_: &str| false;
        assert_eq!(normalize_member_value("@alice", no_agent), "alice");
        assert_eq!(normalize_member_value("@John-Doe", no_agent), "John-Doe");
        assert_eq!(normalize_member_value("@john.doe", no_agent), "john.doe");
    }

    #[test]
    fn normalize_keeps_bare_names() {
        let no_agent = |_: &str| false;
        assert_eq!(normalize_member_value("alice", no_agent), "alice");
        assert_eq!(normalize_member_value("john.doe", no_agent), "john.doe");
        assert_eq!(normalize_member_value("user@example.com", no_agent), "user@example.com");
    }

    #[test]
    fn normalize_preserves_directives() {
        let is_agent = |name: &str| name == "copilot";
        assert_eq!(normalize_member_value("@me", is_agent), "@me");
        assert_eq!(normalize_member_value("@copilot", is_agent), "@copilot");
    }

    #[test]
    fn normalize_strips_at_for_non_agent() {
        let is_agent = |name: &str| name == "copilot";
        assert_eq!(normalize_member_value("@alice", is_agent), "alice");
    }

    #[test]
    fn comparison_normalizes() {
        assert_eq!(member_for_comparison("@Alice"), "alice");
        assert_eq!(member_for_comparison("alice"), "alice");
        assert_eq!(member_for_comparison("  @BOB  "), "bob");
        assert_eq!(member_for_comparison("user@example.com"), "user@example.com");
        assert_eq!(member_for_comparison("@ÖZIL"), member_for_comparison("özil"));
        assert_ne!(member_for_comparison("Özil"), member_for_comparison("Ozil"));
    }

    #[test]
    fn username_validation() {
        assert!(is_valid_username("alice"));
        assert!(is_valid_username("john.doe"));
        assert!(is_valid_username("a-b_c"));
        assert!(is_valid_username("A1"));
        assert!(!is_valid_username(""));
        assert!(!is_valid_username(".alice"));
        assert!(!is_valid_username("alice."));
        assert!(!is_valid_username("-bad"));
        assert!(!is_valid_username("has space"));
    }

    #[test]
    fn email_detection() {
        assert!(is_email_like("user@example.com"));
        assert!(!is_email_like("@alice"));
        assert!(!is_email_like("alice"));
        assert!(!is_email_like("john@"));
        assert!(!is_email_like("@"));
        assert!(!is_email_like("Bob <bob@example.com>"));
    }
}
