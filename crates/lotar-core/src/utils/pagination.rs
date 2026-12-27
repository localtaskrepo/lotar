use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    pub limit: usize,
    pub offset: usize,
}

/// Strict variant used by the task query endpoints (DEV-57): a present
/// `limit` outside `1..=max_limit` is an error instead of being clamped, so
/// clients learn their page size was not honored.
pub fn parse_page_strict(query: &HashMap<String, String>, default_limit: usize, max_limit: usize) -> Result<Page, String> {
    let requested = query.get("limit").or_else(|| query.get("page_size")).or_else(|| query.get("per_page"));
    if let Some(raw) = requested
        && let Ok(value) = raw.trim().parse::<usize>()
        && !(1..=max_limit).contains(&value)
    {
        return Err(format!("Invalid limit: {raw} (must be between 1 and {max_limit})"));
    }
    parse_page(query, default_limit, max_limit)
}

/// Lenient at the top only: a `limit` above `max_limit` counts as `max_limit`,
/// but `0` is an error (DEV-2022).
pub fn parse_page(query: &HashMap<String, String>, default_limit: usize, max_limit: usize) -> Result<Page, String> {
    let limit_raw = query.get("limit").or_else(|| query.get("page_size")).or_else(|| query.get("per_page"));
    let offset_raw = query.get("offset");

    let limit = match limit_raw {
        Some(v) if !v.trim().is_empty() => v.trim().parse::<usize>().map_err(|_| format!("Invalid limit: {v}"))?,
        _ => default_limit,
    };

    let offset = match offset_raw {
        Some(v) if !v.trim().is_empty() => v.trim().parse::<usize>().map_err(|_| format!("Invalid offset: {v}"))?,
        _ => 0,
    };

    if limit == 0 {
        return Err("Invalid limit: 0 (must be 1 or more)".into());
    }
    if max_limit == 0 {
        return Err("Invalid max_limit".into());
    }

    Ok(Page { limit: limit.min(max_limit), offset })
}

pub fn slice_bounds(total: usize, offset: usize, limit: usize) -> (usize, usize) {
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    (start, end)
}
