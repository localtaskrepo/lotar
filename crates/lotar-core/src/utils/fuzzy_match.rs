fn norm(s: &str) -> String {
    // Strip a leading `@` so member-style queries ("@alice") match values
    // stored without the prefix (and vice versa).
    s.strip_prefix('@').unwrap_or(s).to_lowercase().replace(['_', '-'], "")
}

/// Normalized comparison key for member-style values (assignee/reporter):
/// case-insensitive, `@`-prefix-insensitive, `_`/`-`-separator-insensitive.
/// This is the documented matching semantics for task filters.
pub fn member_key(s: &str) -> String {
    norm(s)
}

/// Utility for fuzzy property matching: ignores case, underscores, and dashes.
/// Use for property comparisons (e.g., assignee, tags, status, etc.)
pub fn fuzzy_match(a: &str, b: &str) -> bool {
    norm(a) == norm(b)
}

/// Partial fuzzy containment: returns true if `needle` appears within `haystack`
/// after case-folding and stripping separators.
pub fn fuzzy_contains(haystack: &str, needle: &str) -> bool {
    let h = norm(haystack);
    let n = norm(needle);
    !n.is_empty() && h.contains(&n)
}

/// Whether a tag meets a tag filter value: `=ui` is the whole tag, ignoring
/// letter case only, and `ui` any tag that contains it.
pub fn tag_matches(tag: &str, wanted: &str) -> bool {
    match wanted.strip_prefix('=') {
        Some(whole) => tag.to_lowercase() == whole.trim().to_lowercase(),
        None => fuzzy_contains(tag, wanted),
    }
}

/// Utility for fuzzy set matching: returns true if any value in `values` matches any in `allowed`.
pub fn fuzzy_set_match(values: &[String], allowed: &[String]) -> bool {
    for v in values {
        for a in allowed {
            if fuzzy_match(v, a) {
                return true;
            }
        }
    }
    false
}
