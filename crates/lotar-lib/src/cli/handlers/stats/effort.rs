use crate::cli::args::stats::StatsEffortUnit;
use crate::errors::LoTaRResult;
use crate::types::{TaskStatus, enum_token_eq};
use crate::utils::effort::EffortKind;
use crate::utils::time::Rfc3339;
use std::collections::BTreeMap;

/// The totals of one group: time and points apart, to support every unit.
#[derive(Default)]
struct Group {
    hours: f64,
    points: f64,
    tasks: usize,
    /// The totals that were too large and are capped: `hours`, `points`.
    capped: Vec<&'static str>,
}

impl Group {
    fn add(&mut self, unit: &'static str, amount: f64) {
        let total = if unit == "points" { &mut self.points } else { &mut self.hours };
        if !(*total + amount).is_finite() && !self.capped.contains(&unit) {
            self.capped.push(unit);
        }
        crate::utils::effort::add_capped(total, amount);
    }
}

/// The key to group by: a built-in one, else a custom field as
/// `field:<name>`. Any other name is an error (DEV-1654).
fn group_key(by: &str, scope_project: Option<&str>, resolver: &crate::workspace::TasksDirectoryResolver) -> LoTaRResult<String> {
    if let Some(key @ ("assignee" | "reporter" | "type" | "status" | "priority" | "project" | "tags")) = crate::utils::fields::is_reserved_field(by.trim()) {
        return Ok(key.to_string());
    }
    let configs = super::common::scope_configs(scope_project, resolver)?;
    crate::cli::handlers::custom_field_key("--by", by, &configs.iter().collect::<Vec<_>>())
}

/// The `--transitions` status, checked against the configurations of the
/// covered projects; the workspace's own counts only when it has no project.
/// One that none of them has is an error, also when the git history knows it:
/// an empty result would look like "no work finished" (DEV-1784).
fn transition_status(raw: &str, scope_project: Option<&str>, resolver: &crate::workspace::TasksDirectoryResolver) -> LoTaRResult<TaskStatus> {
    let configs = super::common::scope_configs(scope_project, resolver)?;
    let covered = super::common::covered_configs(&configs);
    let mut refused = String::new();
    for config in covered {
        match TaskStatus::parse_with_config(raw, config) {
            Ok(status) => return Ok(status),
            Err(message) => refused = message,
        }
    }
    if scope_project.is_none() && !raw.trim().is_empty() {
        let valid = crate::services::task_list::distinct(covered.iter().flat_map(|config| &config.issue_states.values).map(TaskStatus::as_str).collect());
        refused = format!("Status '{}' is not enabled for any covered project. Valid statuses: {}", raw.trim(), valid.join(", "));
    }
    Err(format!("Status validation failed: {refused}").into())
}

#[expect(
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    reason = "one parameter per CLI flag; this handler forwards them unchanged; parsed arguments are moved in"
)]
pub(crate) fn run(
    by: &str,
    filter: &str,
    unit: StatsEffortUnit,
    limit: usize,
    global: bool,
    since: Option<&str>,
    until: Option<&str>,
    transitions: Option<&str>,
    project: Option<&str>,
    resolver: &crate::workspace::TasksDirectoryResolver,
    renderer: &crate::output::OutputRenderer,
) -> LoTaRResult<()> {
    if transitions.is_none() && (since.is_some() || until.is_some()) {
        return Err("--since and --until need --transitions <STATUS>: effort is a snapshot without a date of its own".into());
    }
    let scope_project = super::common::scope_project(global, project, resolver)?;
    let group_key = group_key(by, scope_project.as_deref(), resolver)?;
    let transitions = transitions.map(|raw| transition_status(raw, scope_project.as_deref(), resolver)).transpose()?;

    // The tasks to aggregate: the scope plus `--filter` (DEV-232/238).
    let mut tasks = super::common::list_tasks(scope_project.as_deref(), resolver, filter)?;
    // Performance guardrail: cap tasks processed for aggregation
    let cap: usize = std::env::var("LOTAR_STATS_EFFORT_CAP").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(20000);
    if tasks.len() > cap {
        tasks.truncate(cap);
    }
    // If transitions is set, filter tasks to those that transitioned into the given status within the window
    if let Some(trans_status) = transitions {
        use crate::storage::task::parse_status_from_yaml;

        let (since_dt, until_dt) = crate::utils::time::parse_since_until(since, until)?;
        let Some((repo_root, tasks_rel)) = crate::utils::git::tasks_repository(&resolver.path) else {
            return Err("Not in a git repository; --transitions requires git history".into());
        };
        renderer.log_debug(format_args!("[START] tasks_pre={} repo_root={} tasks_rel={}", tasks.len(), repo_root.display(), tasks_rel.display()));
        tasks.retain(|(id, _t)| {
            // Find the corresponding file via the canonical ID parse
            let Ok(parsed) = crate::storage::TaskId::parse(id) else {
                return false;
            };
            let Some(file_abs) = crate::storage::operations::StorageOperations::get_file_path_for_id(&resolver.path.join(&parsed.project), id) else {
                return false;
            };
            let file_rel = tasks_rel.join(file_abs.strip_prefix(&resolver.path).unwrap_or(&file_abs));
            let mut commits = match crate::services::git_history::GitHistory::list_commits_for_task(&repo_root, &resolver.path, &file_rel) {
                Ok(c) => c,
                Err(_) => return false,
            };
            renderer.log_debug(format_args!("[FILE] id={}, rel={}, commits={}", id, file_rel.to_string_lossy(), commits.len()));
            if commits.is_empty() {
                return false;
            }
            // Process in chronological order and seed baseline from before window
            commits.sort_by_key(|a| a.date);
            let mut prev_status: Option<String> = None;
            for c in commits {
                if c.date > until_dt {
                    break;
                }
                if let Ok(content) = crate::services::git_history::GitHistory::show_file_at(&repo_root, &c.commit, &c.path)
                    && let Some(ts) = parse_status_from_yaml(&content)
                {
                    let curr_status = ts.to_string();
                    renderer.log_debug(format_args!("  - commit @{} status={} (prev={:?})", c.date.to_rfc3339(), curr_status, prev_status));
                    if c.date >= since_dt && c.date <= until_dt {
                        // Detect transition into target within the window
                        let reached = |status: &str| enum_token_eq(status, trans_status.as_str());
                        if reached(&curr_status) && !prev_status.as_deref().is_some_and(reached) {
                            renderer.log_debug(format_args!("  -> MATCH: id={} transitioned into {}", id, curr_status));
                            return true;
                        }
                    }
                    prev_status = Some(curr_status);
                }
            }
            false
        });
        renderer.log_debug(format_args!("[END] tasks_post={}", tasks.len()));
    }

    let cfg = crate::config::resolution::load_and_merge_configs(Some(resolver.path.as_path())).map_err(|e| format!("Failed to load config: {}", e))?;

    let mut spellings = crate::services::spellings::Spellings::configured(&group_key, scope_project.as_deref(), resolver)?;

    // Aggregate: keep both time hours and points totals to support unit modes
    let mut agg: BTreeMap<String, Group> = BTreeMap::new();
    for (id, t) in tasks {
        // Parse effort into hours or points
        let (hours, points, effort_kind) = if let Some(e) = t.effort.as_deref() {
            match crate::utils::effort::parse_effort(e) {
                Ok(parsed) => match parsed.kind {
                    EffortKind::TimeHours(h) => (h, 0.0, "hours".to_string()),
                    EffortKind::Points(p) => (0.0, p, "points".to_string()),
                },
                Err(_) => (0.0, 0.0, "invalid".to_string()),
            }
        } else {
            (0.0, 0.0, "none".to_string())
        };

        // A ticket without a value counts under an empty key.
        let mut keys = crate::utils::custom_fields::resolve_task_filter_values(&id, &t, &group_key, &cfg).unwrap_or_default();
        if group_key == "tags" {
            keys = crate::utils::tags::normalize_tags(keys);
        }
        if let Some(spellings) = &mut spellings {
            keys = keys.into_iter().map(|key| spellings.of(key)).collect();
        }
        if keys.is_empty() {
            keys.push(String::new());
        }
        for key in &keys {
            renderer.log_debug(format_args!("group: id={}, assignee={:?}, effort={:?}, kind={}, group_key={:?}", id, t.assignee, t.effort, effort_kind, key));
        }
        for key in keys.into_iter() {
            let group = agg.entry(key).or_default();
            group.add("hours", hours);
            group.add("points", points);
            group.tasks += 1;
        }
    }

    // Convert to selected unit and prepare rows
    // Prepare rows based on unit selection
    let (unit_key, mode_points, auto_mode) = match unit {
        crate::cli::args::stats::StatsEffortUnit::Hours => ("hours", false, false),
        crate::cli::args::stats::StatsEffortUnit::Days => ("days", false, false),
        crate::cli::args::stats::StatsEffortUnit::Weeks => ("weeks", false, false),
        crate::cli::args::stats::StatsEffortUnit::Points => ("points", true, false),
        crate::cli::args::stats::StatsEffortUnit::Auto => ("auto", false, true),
    };
    let mut rows: Vec<_> = Vec::new();
    for (k, Group { hours, points, tasks, capped }) in agg.into_iter() {
        let mut obj = serde_json::json!({
            "key": k,
            "hours": hours,
            "days": hours/8.0,
            "weeks": hours/40.0,
            "points": points,
            "tasks": tasks
        });
        if !capped.is_empty() {
            obj["capped"] = serde_json::json!(capped);
        }
        if mode_points {
            obj["points_value"] = serde_json::json!(points);
        } else if auto_mode {
            // auto: choose hours-based if total hours>0 for any row; else points
            obj["auto_value"] = serde_json::json!(if hours > 0.0 { hours } else { points });
            obj["auto_unit"] = serde_json::json!(if hours > 0.0 { "hours" } else { "points" });
        } else {
            let v = match unit_key {
                "hours" => hours,
                "days" => hours / 8.0,
                "weeks" => hours / 40.0,
                _ => hours,
            };
            obj[unit_key] = serde_json::json!(v);
        }
        rows.push(obj);
    }
    // Largest first in the chosen unit, before the limit cuts; the stable sort
    // keeps equal groups by key. Hours and points don't compare, so auto lists
    // the rows in hours before those in points (DEV-1858).
    let size = |row: &serde_json::Value| match unit {
        StatsEffortUnit::Points => (false, row["points"].as_f64()),
        StatsEffortUnit::Auto => (row["auto_unit"] == "hours", row["auto_value"].as_f64()),
        StatsEffortUnit::Hours | StatsEffortUnit::Days | StatsEffortUnit::Weeks => (true, row["hours"].as_f64()),
    };
    rows.sort_by(|a, b| size(b).partial_cmp(&size(a)).unwrap_or(std::cmp::Ordering::Equal));
    let rows: Vec<_> = rows.into_iter().take(limit).collect();

    match renderer.format {
        crate::output::OutputFormat::Json => {
            let obj = serde_json::json!({
                "status": "ok",
                "action": "stats.effort",
                "by": by,
                "global": global,
                "project": scope_project,
                "count": rows.len(),
                "items": rows,
                "unit": match unit { crate::cli::args::stats::StatsEffortUnit::Hours=>"hours", crate::cli::args::stats::StatsEffortUnit::Days=>"days", crate::cli::args::stats::StatsEffortUnit::Weeks=>"weeks", crate::cli::args::stats::StatsEffortUnit::Points=>"points", crate::cli::args::stats::StatsEffortUnit::Auto=>"auto" },
            });
            renderer.emit_json(&obj);
        }
        _ => {
            if rows.is_empty() {
                renderer.emit_success("No tasks with effort found.");
            } else {
                for r in &rows {
                    let key = r["key"].as_str().filter(|key| !key.trim().is_empty()).unwrap_or("(none)");
                    let (val_str, suffix) = match unit {
                        crate::cli::args::stats::StatsEffortUnit::Hours => (format!("{:.2}", r["hours"].as_f64().unwrap_or(0.0)), "h"),
                        crate::cli::args::stats::StatsEffortUnit::Days => (format!("{:.2}", r["days"].as_f64().unwrap_or(0.0)), "d"),
                        crate::cli::args::stats::StatsEffortUnit::Weeks => (format!("{:.2}", r["weeks"].as_f64().unwrap_or(0.0)), "w"),
                        crate::cli::args::stats::StatsEffortUnit::Points => (format!("{}", r["points"].as_f64().unwrap_or(0.0)), "pt"),
                        crate::cli::args::stats::StatsEffortUnit::Auto => {
                            let unit = r["auto_unit"].as_str().unwrap_or("hours");
                            let v = r["auto_value"].as_f64().unwrap_or(0.0);
                            let suf = if unit == "points" { "pt" } else { "h" };
                            (format!("{:.2}", v), suf)
                        }
                    };
                    let is_capped = |kind: &str| r["capped"].as_array().is_some_and(|kinds| kinds.iter().any(|capped| capped == kind));
                    // The total this row doesn't show, so it isn't taken for missing (DEV-1965).
                    let (shown, other) = if suffix == "pt" { ("points", "hours") } else { ("hours", "points") };
                    let amount = r[other].as_f64().unwrap_or(0.0);
                    let capped = if is_capped(shown) { " (too large, capped)" } else { "" };
                    let other_note = if amount > 0.0 {
                        let kind = if other == "points" { EffortKind::Points(amount) } else { EffortKind::TimeHours(amount) };
                        format!("  (+{}{})", kind.canonical(), if is_capped(other) { ", too large, capped" } else { "" })
                    } else {
                        String::new()
                    };
                    renderer.emit_raw_stdout(format_args!("{val_str:>8}{suffix}  {key}{capped}{other_note}"));
                }
            }
        }
    }
    Ok(())
}
