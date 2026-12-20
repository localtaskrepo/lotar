//! Runaway agent work (DEV-1478): a profile that loops, running far more jobs
//! in the last hour than it usually does, and a ticket that ran many jobs in a
//! day. `GET /api/status` lists them in `odd`; a job start whose job makes one
//! true fires the `agent_anomaly` rules on its ticket, once per window.

use crate::api_types::{StatusJobActivity, StatusOdd};
use crate::config::types::AgentAnomalyConfig;
use crate::services::automation_service::{AutomationEvent, AutomationService, report_automation_failure};
use crate::storage::manager::Storage;
use fs2::FileExt;
use jiff::{SignedDuration, Timestamp};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const PROFILE_LOOP: &str = "profile_loop";
pub const TICKET_JOBS: &str = "ticket_jobs";

/// The hours before the last one that make a profile's usual rate.
const USUAL_HOURS: f64 = 23.0;

/// The anomaly config of the tasks folder; the defaults when it can't be read.
pub fn config(tasks_dir: &Path) -> AgentAnomalyConfig {
    crate::config::manager::ConfigManager::new_manager_with_tasks_dir_readonly(tasks_dir)
        .map(|config| config.get_resolved_config().agent_anomaly.clone())
        .unwrap_or_default()
}

/// The loops (most runs first), then the tickets (most jobs first), in the
/// 24 hours `activity` covers. Links start at `base`.
pub fn odd(activity: &StatusJobActivity, config: &AgentAnomalyConfig, base: &str) -> Vec<StatusOdd> {
    let mut loops = Vec::new();
    if config.loop_runs > 0 {
        // A bare runner's jobs have no profile to loop.
        for (profile, stats) in activity.profiles.iter().filter(|(profile, _)| !profile.is_empty()) {
            let last_hour = stats.runs_per_hour[0];
            let usual = count(stats.runs_per_hour[1..].iter().sum()) / USUAL_HOURS;
            if last_hour >= config.loop_runs && count(last_hour) > config.loop_factor * usual {
                loops.push(StatusOdd {
                    kind: PROFILE_LOOP.to_string(),
                    profile: Some(profile.clone()),
                    ticket_id: None,
                    count: last_hour,
                    usual: Some((usual * 10.0).round() / 10.0),
                    text: format!("{profile}: {last_hour} runs in the last hour, usually {usual:.1}"),
                    url: format!("{base}/agents?agent={}", query_value(profile)),
                });
            }
        }
    }
    let mut tickets = Vec::new();
    if config.ticket_jobs > 0 {
        for (ticket, jobs) in activity.runs_by_ticket.iter().filter(|(_, jobs)| **jobs >= config.ticket_jobs) {
            tickets.push(StatusOdd {
                kind: TICKET_JOBS.to_string(),
                profile: None,
                ticket_id: Some(ticket.clone()),
                count: *jobs,
                usual: None,
                text: format!("{ticket}: {jobs} jobs in 24\u{a0}h"),
                url: format!("{base}/agents?ticket={}", query_value(ticket)),
            });
        }
    }
    // Stable sorts: equal counts keep the maps' name order.
    loops.sort_by_key(|a| std::cmp::Reverse(a.count));
    tickets.sort_by_key(|a| std::cmp::Reverse(a.count));
    loops.extend(tickets);
    loops
}

fn count(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

/// Profile names and ticket IDs are letters, digits, `-` and `_`; anything
/// else is percent-encoded.
fn query_value(value: &str) -> String {
    value
        .bytes()
        .map(|byte| if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') { (byte as char).to_string() } else { format!("%{byte:02X}") })
        .collect()
}

/// How long one event covers its subject: a loop counts the last hour, a
/// ticket the last day.
fn window(kind: &str) -> SignedDuration {
    if kind == PROFILE_LOOP { SignedDuration::from_hours(1) } else { SignedDuration::from_hours(24) }
}

/// After a job started on `ticket_id` with `profile`: fires `agent_anomaly`
/// on the ticket for each condition this start makes true that has no event
/// in its window yet. Failures are reported, never returned: the job runs on.
pub fn check_job_start(tasks_dir: &Path, ticket_id: &str, profile: Option<&str>) {
    let config = config(tasks_dir);
    if config.loop_runs == 0 && config.ticket_jobs == 0 {
        return;
    }
    let now = Timestamp::now();
    let activity = crate::services::agent_job_service::job_activity(tasks_dir, "", now);
    let ours: Vec<StatusOdd> = odd(&activity, &config, "")
        .into_iter()
        .filter(|odd| match odd.kind.as_str() {
            PROFILE_LOOP => odd.profile.as_deref() == profile,
            _ => odd.ticket_id.as_deref() == Some(ticket_id),
        })
        .collect();
    if ours.is_empty() {
        return;
    }
    let fresh = match note_events(tasks_dir, &ours, now) {
        Ok(fresh) => fresh,
        Err(err) => {
            report_automation_failure(ticket_id, "agent_anomaly", &format!("Runaway agent work on {ticket_id} wasn't sent: {err}"));
            return;
        }
    };
    if fresh.is_empty() {
        return;
    }
    let mut storage = Storage::new(tasks_dir);
    let task = match crate::services::task_service::TaskService::get(&storage, ticket_id, None) {
        Ok(task) => task,
        Err(err) => {
            report_automation_failure(ticket_id, "agent_anomaly", &format!("Runaway agent work on {ticket_id} wasn't sent: {err}"));
            return;
        }
    };
    for odd in fresh {
        let subject = odd.profile.clone().or_else(|| odd.ticket_id.clone()).unwrap_or_default();
        let vars = [
            ("anomaly.kind", odd.kind.clone()),
            ("anomaly.subject", subject),
            ("anomaly.count", odd.count.to_string()),
            ("anomaly.usual", odd.usual.map(|usual| format!("{usual:.1}")).unwrap_or_default()),
            ("anomaly.text", odd.text.clone()),
        ];
        if let Err(err) = AutomationService::apply_task_event(&mut storage, AutomationEvent::AgentAnomaly, &task, None, &vars) {
            eprintln!("[lotar][warn] The agent_anomaly rules on {ticket_id} failed: {err}");
        }
    }
}

/// Records an event for each of `found` whose subject has none within its
/// window, and returns those. The record is locked, so processes starting
/// jobs at once send each event once.
fn note_events(tasks_dir: &Path, found: &[StatusOdd], now: Timestamp) -> Result<Vec<StatusOdd>, String> {
    let path = crate::services::agent_queue_service::anomaly_state_path(tasks_dir);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| format!("Cannot create {}: {err}", dir.display()))?;
    }
    let mut file =
        OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).map_err(|err| format!("Cannot open {}: {err}", path.display()))?;
    file.lock_exclusive().map_err(|err| format!("Cannot lock {}: {err}", path.display()))?;
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|err| format!("Cannot read {}: {err}", path.display()))?;
    let mut sent = record(&text, now);
    let fresh = fresh_events(&mut sent, found, now);
    if !fresh.is_empty() {
        let json = serde_json::to_string_pretty(&sent).map_err(|err| err.to_string())?;
        file.set_len(0)
            .and_then(|()| file.seek(SeekFrom::Start(0)))
            .and_then(|_| file.write_all(json.as_bytes()))
            .map_err(|err| format!("Cannot write {}: {err}", path.display()))?;
    }
    file.unlock().map_err(|err| format!("Cannot unlock {}: {err}", path.display()))?;
    Ok(fresh)
}

/// The events sent, by `<kind>:<subject>`, without those older than a day:
/// no window is longer. A record that doesn't parse starts empty.
fn record(text: &str, now: Timestamp) -> BTreeMap<String, String> {
    let mut sent: BTreeMap<String, String> = serde_json::from_str(text).unwrap_or_default();
    let day_ago = now - SignedDuration::from_hours(24);
    sent.retain(|_, at| at.parse::<Timestamp>().is_ok_and(|at| at > day_ago));
    sent
}

fn fresh_events(sent: &mut BTreeMap<String, String>, found: &[StatusOdd], now: Timestamp) -> Vec<StatusOdd> {
    let mut fresh = Vec::new();
    for odd in found {
        let subject = odd.profile.as_deref().or(odd.ticket_id.as_deref()).unwrap_or_default();
        let key = format!("{}:{subject}", odd.kind);
        let within = sent.get(&key).and_then(|at| at.parse::<Timestamp>().ok()).is_some_and(|at| now.duration_since(at) < window(&odd.kind));
        if !within {
            sent.insert(key, now.to_string());
            fresh.push(odd.clone());
        }
    }
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_types::StatusJobProfile;

    fn profile(last_hour: usize, before: usize) -> StatusJobProfile {
        let mut runs_per_hour = [0; 24];
        runs_per_hour[0] = last_hour;
        // Spread over the 23 hours before.
        for hour in 0..before {
            runs_per_hour[1 + hour % 23] += 1;
        }
        StatusJobProfile { runs_per_hour, ..StatusJobProfile::default() }
    }

    fn activity(profiles: &[(&str, StatusJobProfile)], tickets: &[(&str, usize)]) -> StatusJobActivity {
        StatusJobActivity {
            profiles: profiles.iter().map(|(name, stats)| ((*name).to_string(), stats.clone())).collect(),
            runs_by_ticket: tickets.iter().map(|(id, jobs)| ((*id).to_string(), *jobs)).collect(),
            failed_jobs: Vec::new(),
        }
    }

    fn kinds(found: &[StatusOdd]) -> Vec<String> {
        found.iter().map(|odd| odd.text.clone()).collect()
    }

    #[test]
    fn a_profile_loops_at_ten_runs_an_hour_over_three_times_its_usual_rate() {
        let config = AgentAnomalyConfig::default();
        let found = odd(&activity(&[("fix", profile(10, 23)), ("review", profile(9, 0))], &[]), &config, "http://lotar");
        assert_eq!(kinds(&found), ["fix: 10 runs in the last hour, usually 1.0"], "9 runs is under the 10, whatever the usual rate");
        assert_eq!(found[0].kind, PROFILE_LOOP);
        assert_eq!(found[0].profile.as_deref(), Some("fix"));
        assert_eq!(found[0].count, 10);
        assert_eq!(found[0].usual, Some(1.0));
        assert_eq!(found[0].url, "http://lotar/agents?agent=fix");
    }

    #[test]
    fn a_busy_profile_at_its_usual_rate_is_no_loop() {
        let config = AgentAnomalyConfig::default();
        // 12 an hour, usually 4 (92 in 23 hours): exactly 3 times is not over it.
        let at_three_times = odd(&activity(&[("fix", profile(12, 92))], &[]), &config, "");
        assert!(at_three_times.is_empty(), "{at_three_times:?}");
        let over = odd(&activity(&[("fix", profile(13, 92))], &[]), &config, "");
        assert_eq!(kinds(&over), ["fix: 13 runs in the last hour, usually 4.0"]);
    }

    #[test]
    fn a_ticket_runs_away_at_six_jobs_in_a_day() {
        let config = AgentAnomalyConfig::default();
        let found = odd(&activity(&[], &[("DEV-1", 5), ("DEV-2", 6), ("DEV-3", 9)]), &config, "http://lotar");
        assert_eq!(kinds(&found), ["DEV-3: 9 jobs in 24\u{a0}h", "DEV-2: 6 jobs in 24\u{a0}h"]);
        assert_eq!(found[1].kind, TICKET_JOBS);
        assert_eq!(found[1].ticket_id.as_deref(), Some("DEV-2"));
        assert_eq!(found[1].url, "http://lotar/agents?ticket=DEV-2");
    }

    #[test]
    fn the_thresholds_are_settings_and_zero_turns_a_check_off() {
        let busy = activity(&[("fix", profile(5, 0)), ("", profile(50, 0))], &[("DEV-1", 3)]);
        let low = AgentAnomalyConfig { loop_runs: 5, loop_factor: 1.0, ticket_jobs: 3 };
        assert_eq!(
            kinds(&odd(&busy, &low, "")),
            ["fix: 5 runs in the last hour, usually 0.0", "DEV-1: 3 jobs in 24\u{a0}h"],
            "a bare runner has no profile to loop"
        );
        let off = AgentAnomalyConfig { loop_runs: 0, loop_factor: 1.0, ticket_jobs: 0 };
        assert!(odd(&busy, &off, "").is_empty());
    }

    #[test]
    fn an_event_is_sent_once_per_subject_and_window() {
        let now: Timestamp = "2026-12-19T12:00:00Z".parse().unwrap();
        let config = AgentAnomalyConfig::default();
        let found = odd(&activity(&[("fix", profile(10, 0))], &[("DEV-1", 6)]), &config, "");
        let mut sent = BTreeMap::new();
        assert_eq!(fresh_events(&mut sent, &found, now).len(), 2);
        assert!(fresh_events(&mut sent, &found, now + SignedDuration::from_mins(59)).is_empty(), "both still in their window");
        let later = now + SignedDuration::from_mins(61);
        assert_eq!(
            kinds(&fresh_events(&mut sent, &found, later)),
            ["fix: 10 runs in the last hour, usually 0.0"],
            "the loop's hour is over, the ticket's day isn't"
        );
        let next_day = now + SignedDuration::from_hours(25);
        let text = serde_json::to_string(&sent).unwrap();
        let mut reloaded = record(&text, next_day);
        assert_eq!(reloaded.len(), 1, "only the loop's event of an hour later is younger than a day");
        assert_eq!(fresh_events(&mut reloaded, &found, next_day).len(), 2);
    }

    #[test]
    fn a_record_that_does_not_parse_starts_empty() {
        assert!(record("{not json", Timestamp::now()).is_empty());
    }
}
