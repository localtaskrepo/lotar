/// The tags of a comma list as typed on the command line, trimmed, without
/// empty parts.
pub fn split_tag_list(value: &str) -> impl Iterator<Item = &str> {
    value.split(',').map(str::trim).filter(|tag| !tag.is_empty())
}

/// Trim each tag and drop empty and repeated ones. A repeated tag keeps its
/// first position; tags that differ only in case are different tags.
pub fn normalize_tags(tags: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for tag in tags {
        let trimmed = tag.trim();
        if !trimmed.is_empty() && !kept.iter().any(|existing| existing == trimmed) {
            kept.push(trimmed.to_string());
        }
    }
    kept
}
