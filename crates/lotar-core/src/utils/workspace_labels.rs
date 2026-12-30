use std::path::Path;

/// The name a monorepo-like folder structure gives `dir`: the folder below the
/// first `packages`, else `apps`, `examples`, `services` or `libs`. `None`
/// without one, or when the name is hidden. Every segment of `dir` counts, so
/// pass the path below the repository's root.
pub fn derive_path_label_from(dir: &Path) -> Option<String> {
    let segs: Vec<String> = dir.components().filter_map(|c| c.as_os_str().to_str().map(|s| s.to_string())).collect();
    if segs.is_empty() {
        return None;
    }
    // Normalize to unix-style semantics by lowercasing keys we match on
    let lower: Vec<String> = segs.iter().map(|s| s.to_lowercase()).collect();
    let candidate_keys = ["packages", "apps", "examples", "services", "libs"];
    for key in candidate_keys.iter() {
        if let Some(idx) = lower.iter().position(|s| s == key)
            && idx + 1 < segs.len()
        {
            let name = &segs[idx + 1];
            if !name.trim().is_empty() && !name.starts_with('.') {
                return Some(name.trim_matches('@').to_string());
            }
        }
    }
    None
}
