use crate::cli::args::stats::StatsEffortUnit;
use crate::errors::LoTaRResult;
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
    let scope_project = super::common::scope_project(global, project, resolver);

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
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let repo_root = match crate::utils::git::find_repo_root(&cwd) {
            Some(p) => p,
            None => {
                return Err("Not in a git repository; --transitions requires git history".into());
            }
        };
        renderer.log_debug(format_args!("[START] tasks_pre={} cwd={}", tasks.len(), cwd.to_string_lossy()));
        let tasks_abs = resolver.path.clone();
        // Canonical forms avoid /var vs /private/var mismatches on macOS and similar
        let repo_root_real = std::fs::canonicalize(&repo_root).unwrap_or(repo_root.clone());
        let tasks_abs_real = std::fs::canonicalize(&tasks_abs).unwrap_or(tasks_abs.clone());
        // Fall back to the tasks directory name to stay repo-relative
        let tasks_rel = crate::utils::git::repo_relative_path(&repo_root, &tasks_abs)
            .unwrap_or_else(|| tasks_abs.file_name().map(std::path::PathBuf::from).unwrap_or(tasks_abs.clone()));
        renderer.log_debug(format_args!(
            "[PATHS] repo_root_real={} tasks_abs_real={} tasks_rel={}",
            repo_root_real.to_string_lossy(),
            tasks_abs_real.to_string_lossy(),
            tasks_rel.to_string_lossy()
        ));
        tasks.retain(|(id, _t)| {
            // Find the corresponding file via the canonical ID parse
            let Ok(parsed) = crate::storage::TaskId::parse(id) else {
                return false;
            };
            let Some(file_abs) = crate::storage::operations::StorageOperations::get_file_path_for_id(&tasks_abs_real.join(&parsed.project), id) else {
                return false;
            };
            let file_rel = tasks_rel.join(file_abs.strip_prefix(&tasks_abs_real).unwrap_or(&file_abs));
            let mut commits = match crate::services::git_history::GitHistory::list_commits_for_task(&repo_root_real, &tasks_abs_real, &file_rel) {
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
                if let Ok(content) = crate::services::git_history::GitHistory::show_file_at(&repo_root_real, &c.commit, &c.path)
                    && let Some(ts) = parse_status_from_yaml(&content)
                {
                    let curr_status = ts.to_string();
                    renderer.log_debug(format_args!("  - commit @{} status={} (prev={:?})", c.date.to_rfc3339(), curr_status, prev_status));
                    if c.date >= since_dt && c.date <= until_dt {
                        // Detect transition into target within the window
                        if prev_status.as_deref() != Some(curr_status.as_str()) && curr_status == trans_status {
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

    // Unified field resolver: returns optional grouping key for a task given a key pattern
    let resolve_group_key = |id: &str, t: &crate::api_types::TaskDTO, key: &str, cfg: &crate::config::types::ResolvedConfig| -> Option<Vec<String>> {
        crate::utils::custom_fields::resolve_task_filter_values(id, t, key, cfg)
    };

    // Custom field keys for grouping resolve against the base configuration.
    let cfg = crate::config::resolution::load_and_merge_configs(Some(resolver.path.as_path())).map_err(|e| format!("Failed to load config: {}", e))?;

    // Aggregate: keep both time hours and points totals to support unit modes
    let mut agg: BTreeMap<String, Group> = BTreeMap::new();
    for (id, t) in tasks {
        // Parse effort into hours or points
        let (hours, points, effort_kind) = if let Some(e) = t.effort.as_deref() {
            match crate::utils::effort::parse_effort(e) {
                Ok(parsed) => match parsed.kind {
                    crate::utils::effort::EffortKind::TimeHours(h) => (h, 0.0, "hours".to_string()),
                    crate::utils::effort::EffortKind::Points(p) => (0.0, p, "points".to_string()),
                },
                Err(_) => (0.0, 0.0, "invalid".to_string()),
            }
        } else {
            (0.0, 0.0, "none".to_string())
        };

        // Use literal assignee value for grouping and filtering
        // Config for resolving custom field grouping key
        let mut keys = resolve_group_key(&id, &t, by, &cfg).unwrap_or_else(|| vec![String::new()]);
        if by.trim().to_lowercase() == "assignee"
            && let Some(a) = &t.assignee
        {
            keys = vec![a.clone()];
        }
        let keys = if keys.is_empty() { vec![String::new()] } else { keys };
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
    // Sort by hours desc
    rows.sort_by(|a, b| b["hours"].as_f64().partial_cmp(&a["hours"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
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
                    let key = r["key"].as_str().unwrap_or("");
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
                    let shown = if suffix == "pt" { "points" } else { "hours" };
                    let capped = r["capped"].as_array().is_some_and(|units| units.iter().any(|unit| unit == shown));
                    let note = if capped { " (too large, capped)" } else { "" };
                    renderer.emit_raw_stdout(format_args!("{:>8}{}  {}{}", val_str, suffix, key, note));
                }
            }
        }
    }
    Ok(())
}
