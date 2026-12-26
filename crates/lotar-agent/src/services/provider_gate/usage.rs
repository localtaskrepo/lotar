//! Usage holds (DEV-987): a provider's `lotar usage` readings at or over
//! `max_used_percent` hold its jobs, with feature `machine`.

use super::*;
use crate::services::provider_usage::UsageReading;

/// A reading this old holds nothing: no job ran on the provider since, and
/// its limit may have been reset by hand. The next job reads it again.
const STALE_AFTER: SignedDuration = SignedDuration::from_hours(6);

/// A reading with room this much newer than a saved usage hold and than
/// the provider's last reading at its limit lifts the hold: a job that
/// ran into the limit may still report a moment later.
const LIFT_MARGIN: SignedDuration = SignedDuration::from_mins(2);

/// The share of a window a provider keeps back: `max_used_percent`, given
/// up within `reserve_window_hours` of the window's reset (DEV-1403).
#[derive(Debug, Clone, Copy)]
struct Reserve {
    percent: u8,
    window: SignedDuration,
}

impl Reserve {
    fn of(config: &AgentProviderGateConfig) -> Self {
        Self { percent: config.max_used_percent, window: SignedDuration::from_hours(i64::from(config.reserve_window_hours)) }
    }

    /// Whether `reading`'s percent leaves no room: 100 or more, or at or
    /// over `percent` while its reset is more than `window` away. A reading
    /// without a reset time keeps the reserve.
    fn full(self, reading: &UsageReading, now: Timestamp) -> bool {
        let Some(used) = reading.used_percent else {
            return false;
        };
        let resets_soon = || {
            !self.window.is_zero()
                && reading.resets_at.as_deref().and_then(|at| at.parse::<Timestamp>().ok()).is_some_and(|resets| resets.duration_since(now) <= self.window)
        };
        used >= 100.0 || (used >= f64::from(self.percent) && !resets_soon())
    }
}

/// The reserve at which a reading has no room; `max_used_percent` 0: 100.
fn room_reserve(tasks_dir: &Path) -> Reserve {
    let reserve = Reserve::of(&config(tasks_dir));
    match reserve.percent {
        0 => Reserve { percent: 100, ..reserve },
        _ => reserve,
    }
}

/// A reading at the limit holds until its reset; one without a reset time
/// (a paused job's rejection) only until it is [`STALE_AFTER`] old: else a
/// window no newer reading reports stays at its limit for good (DEV-1203).
fn at_limit(reading: &UsageReading, threshold: Reserve, now: Timestamp) -> bool {
    let full = reading.status == "rejected" || threshold.full(reading, now);
    full && match reading.resets_at.as_deref().and_then(|at| at.parse::<Timestamp>().ok()) {
        Some(resets) => resets > now,
        None => reading.read_at.parse::<Timestamp>().is_ok_and(|read| now.duration_since(read) <= STALE_AFTER),
    }
}

/// The provider's newest reading at its limit, which a usage hold set now
/// waits for (DEV-987): its account, window and time. `None`: no reading
/// shows the limit, so nothing but its deadline ends the hold.
pub fn hold_limit(tasks_dir: &Path, provider: &str) -> Option<HoldLimit> {
    limit_of(
        &crate::services::provider_usage::readings(&crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir))).unwrap_or_default(),
        provider,
        room_reserve(tasks_dir),
        Timestamp::now(),
    )
}

fn limit_of(readings: &[UsageReading], provider: &str, threshold: Reserve, now: Timestamp) -> Option<HoldLimit> {
    readings
        .iter()
        .filter(|reading| reading.provider == provider && at_limit(reading, threshold, now))
        .filter_map(|reading| Some((reading.read_at.parse::<Timestamp>().ok()?, reading)))
        .max_by_key(|(read_at, _)| *read_at)
        .map(|(_, reading)| HoldLimit { account: reading.account.clone(), window: reading.window.clone(), read_at: reading.read_at.clone() })
}

/// The provider's newest reading at its limit read by `since` (and
/// [`LIFT_MARGIN`]): the limit a hold saved without one began on.
fn limit_before(readings: &[UsageReading], provider: &str, since: &str, threshold: Reserve, now: Timestamp) -> Option<HoldLimit> {
    let by = since.parse::<Timestamp>().ok()?.saturating_add(LIFT_MARGIN).ok()?;
    let earlier: Vec<UsageReading> = readings.iter().filter(|reading| reading.read_at.parse::<Timestamp>().is_ok_and(|at| at <= by)).cloned().collect();
    limit_of(&earlier, provider, threshold, now)
}

/// The providers whose saved usage holds a newer reading with room lifts
/// (DEV-987): the reading the hold waits for, or a newer one for the same
/// account and window, has room again; the provider was reset by hand or
/// early. Each tasks folder lifts its own on its next look.
pub fn lifted_providers(tasks_dir: &Path, pauses: &[QueuePause]) -> HashSet<String> {
    if !pauses.iter().any(|pause| pause.reason == PauseReason::Usage && !pause.gate && pause.function.is_none()) {
        return HashSet::new();
    }
    lifted_from(
        &crate::services::provider_usage::readings(&crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir))).unwrap_or_default(),
        pauses,
        room_reserve(tasks_dir),
        Timestamp::now(),
    )
}

/// A hold lifts when its account's reading for the window it waits for (any
/// window when the limit named none) has room, more than [`LIFT_MARGIN`]
/// after the hold began and after the account's last reading at the limit.
/// A reading for another account or window proves nothing. A hold saved
/// without its limit (by a version before it saved one) waits for the
/// provider's newest reading at the limit from before it began; when the
/// usage file kept none (a newer reading of that window replaced it), it
/// lifts on any reading with room more than [`LIFT_MARGIN`] after it began
/// while no reading of the provider is at the limit. Within the reserve
/// window of its reset, a reading under 100% has room (DEV-1403).
fn lifted_from(readings: &[UsageReading], pauses: &[QueuePause], threshold: Reserve, now: Timestamp) -> HashSet<String> {
    let has_room = |reading: &UsageReading| reading.status != "rejected" && !threshold.full(reading, now);
    let read_at = |reading: &UsageReading| reading.read_at.parse::<Timestamp>().ok();
    pauses
        .iter()
        // A quota function's hold is the operator's: no reading lifts it (DEV-1010).
        .filter(|pause| pause.reason == PauseReason::Usage && !pause.gate && pause.function.is_none())
        .filter_map(|pause| {
            let provider = pause.provider.as_deref()?;
            let Some(limit) = pause.limit.clone().or_else(|| limit_before(readings, provider, &pause.since, threshold, now)) else {
                if pause.limit_read {
                    return None;
                }
                let began = pause.since.parse::<Timestamp>().ok()?;
                let ours = || readings.iter().filter(|reading| reading.provider == provider);
                if ours().any(|reading| at_limit(reading, threshold, now)) {
                    return None;
                }
                let room = ours().filter(|reading| has_room(reading)).filter_map(read_at).max()?;
                return (room.duration_since(began) > LIFT_MARGIN).then(|| provider.to_string());
            };
            let limit = &limit;
            let began = pause.since.parse::<Timestamp>().ok()?.max(limit.read_at.parse::<Timestamp>().ok()?);
            let account = || readings.iter().filter(|reading| reading.provider == provider && reading.account == limit.account);
            let last_limit = account().filter(|reading| at_limit(reading, threshold, now)).filter_map(read_at).max().map_or(began, |at| at.max(began));
            let room = account()
                .filter(|reading| limit.window.is_none() || reading.window == limit.window)
                .filter(|reading| has_room(reading))
                .filter_map(read_at)
                .max()?;
            (room.duration_since(last_limit) > LIFT_MARGIN).then(|| provider.to_string())
        })
        .collect()
}

/// The usage holds the newest readings call for, one per provider; none
/// with `max_used_percent` 0.
pub(super) fn holds(tasks_dir: &Path, now: Timestamp) -> Vec<QueuePause> {
    let threshold = Reserve::of(&config(tasks_dir));
    if threshold.percent == 0 {
        return Vec::new();
    }
    holds_from(
        &crate::services::provider_usage::readings(&crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir))).unwrap_or_default(),
        threshold,
        now,
    )
}

/// One hold per provider with a fresh reading over its reserve
/// ([`Reserve::full`]), until its window resets; the latest reset when two
/// windows are over. A reading without a percent (a paused job's) holds
/// nothing.
fn holds_from(readings: &[UsageReading], threshold: Reserve, now: Timestamp) -> Vec<QueuePause> {
    let mut holds: HashMap<&str, (Timestamp, &UsageReading, f64)> = HashMap::new();
    for reading in readings {
        let Some(used) = reading.used_percent.filter(|_| threshold.full(reading, now)) else {
            continue;
        };
        let Some(resets) = reading.resets_at.as_deref().and_then(|at| at.parse::<Timestamp>().ok()).filter(|at| *at > now) else {
            continue;
        };
        if reading.read_at.parse::<Timestamp>().ok().is_none_or(|read| now.duration_since(read) > STALE_AFTER) {
            continue;
        }
        if holds.get(reading.provider.as_str()).is_none_or(|(later, _, _)| resets > *later) {
            holds.insert(&reading.provider, (resets, reading, used));
        }
    }
    let mut holds: Vec<QueuePause> = holds
        .into_values()
        .map(|(resets, reading, used)| QueuePause {
            reason: PauseReason::Usage,
            provider: Some(reading.provider.clone()),
            runner: None,
            message: format!(
                "{} used {used}% of its {} window (agent.provider_gate.max_used_percent {})",
                reading.provider,
                reading.window.as_deref().unwrap_or("usage"),
                threshold.percent
            ),
            since: reading.read_at.clone(),
            next_try_at: resets.to_rfc3339(),
            job_id: String::new(),
            ticket_id: String::new(),
            trying: None,
            gate: true,
            start_failed: false,
            recheck_at: None,
            limit: None,
            limit_read: true,
            function: None,
        })
        .collect();
    holds.sort_by(|a, b| a.provider.cmp(&b.provider));
    holds
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pct(percent: u8) -> Reserve {
        Reserve { percent, window: SignedDuration::ZERO }
    }

    fn reading(provider: &str, window: &str, used: Option<f64>, resets_at: &str, read_at: &str) -> UsageReading {
        UsageReading {
            provider: provider.into(),
            account: None,
            window: Some(window.into()),
            status: "allowed_warning".into(),
            used_percent: used,
            resets_at: Some(resets_at.into()),
            read_at: read_at.into(),
            job_id: None,
        }
    }

    fn hold(provider: &str, since: &str, limit: Option<HoldLimit>) -> QueuePause {
        QueuePause {
            reason: PauseReason::Usage,
            provider: Some(provider.into()),
            runner: None,
            message: format!("{provider} usage hold"),
            since: since.into(),
            next_try_at: "2026-12-08T21:15:00Z".into(),
            job_id: String::new(),
            ticket_id: String::new(),
            trying: None,
            gate: false,
            start_failed: false,
            recheck_at: None,
            limit,
            limit_read: true,
            function: None,
        }
    }

    /// DEV-987 review: a hold remembers the reading it waits for, so a newer
    /// reading for that account and window lifts it after it replaced that
    /// reading, and one for another window or account does not.
    #[test]
    fn a_newer_reading_for_the_held_window_lifts_the_hold() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let over = reading("codex", "seven_day", Some(92.0), "2026-12-08T21:15:00Z", "2026-12-01T21:15:00Z");
        let limit = limit_of(std::slice::from_ref(&over), "codex", pct(90), now);
        assert_eq!(limit, Some(HoldLimit { account: None, window: Some("seven_day".into()), read_at: "2026-12-01T21:15:00Z".into() }));
        let pauses = [hold("codex", "2026-12-01T21:16:00Z", limit), hold("claude", "2026-12-01T21:15:00Z", None)];
        let room = |window: &str, read_at: &str| reading("codex", window, Some(3.0), "2026-12-09T05:50:00Z", read_at);

        // Codex was reset early: the seven_day reading at 4% replaced the 92%.
        assert_eq!(lifted_from(&[room("seven_day", "2026-12-02T05:50:00Z")], &pauses, pct(90), now), HashSet::from(["codex".to_string()]));
        // Within the margin of the hold: may still be the job that ran into it.
        assert!(lifted_from(&[room("seven_day", "2026-12-01T21:17:00Z")], &pauses, pct(90), now).is_empty());
        // Another window has room; the held one is still over.
        assert!(lifted_from(&[room("five_hour", "2026-12-02T05:50:00Z"), over.clone()], &pauses, pct(90), now).is_empty());
        // Another account's reading proves nothing for this one.
        let other = UsageReading { account: Some("/Users/x/.codex-work".into()), ..room("seven_day", "2026-12-02T05:50:00Z") };
        assert!(lifted_from(&[other, over.clone()], &pauses, pct(90), now).is_empty());
        // A later reading at the limit holds again.
        let mut rejected = reading("codex", "five_hour", None, "2026-12-02T09:00:00Z", "2026-12-02T05:55:00Z");
        rejected.status = "rejected".into();
        assert!(lifted_from(&[room("seven_day", "2026-12-02T05:50:00Z"), rejected], &pauses, pct(90), now).is_empty());
        // At or over the threshold has no room.
        let full = reading("codex", "seven_day", Some(95.0), "2026-12-09T05:50:00Z", "2026-12-02T05:50:00Z");
        assert!(lifted_from(&[full], &pauses, pct(90), now).is_empty());
    }

    /// A limit that named no window (a paused job's rejection) lifts on any
    /// window of its account with room.
    #[test]
    fn a_limit_without_a_window_lifts_on_any_window_with_room() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let limit = HoldLimit { account: None, window: None, read_at: "2026-12-01T21:15:00Z".into() };
        let pauses = [hold("codex", "2026-12-01T21:15:00Z", Some(limit))];
        let readings = [reading("codex", "five_hour", Some(3.0), "2026-12-02T10:00:00Z", "2026-12-02T05:50:00Z")];
        assert_eq!(lifted_from(&readings, &pauses, pct(90), now), HashSet::from(["codex".to_string()]));
    }

    /// DEV-987 review #17: a hold saved before holds kept their limit lifts
    /// on its window's newer reading with room, from the reading at the limit
    /// it began on.
    #[test]
    fn dev987_a_hold_saved_without_its_limit_lifts_when_its_window_recovers() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let mut rejected = reading("codex", "seven_day", None, "2026-12-08T21:15:00Z", "2026-12-01T21:15:00Z");
        rejected.status = "rejected".into();
        let legacy: QueuePause = serde_json::from_value(serde_json::json!({
            "reason": "usage",
            "provider": "codex",
            "message": "codex usage limit",
            "since": "2026-12-01T21:15:30Z",
            "next_try_at": "2026-12-08T21:15:00Z",
        }))
        .unwrap();
        assert_eq!(legacy.limit, None);
        let room = reading("codex", "seven_day", Some(4.0), "2026-12-09T05:50:00Z", "2026-12-02T05:50:00Z");
        let lifted = lifted_from(&[rejected.clone(), room.clone()], std::slice::from_ref(&legacy), pct(90), now);
        assert_eq!(lifted, HashSet::from(["codex".to_string()]));
        // Another window's room proves nothing for the held one.
        let five_hour = reading("codex", "five_hour", Some(4.0), "2026-12-02T10:00:00Z", "2026-12-02T05:50:00Z");
        assert!(lifted_from(&[rejected, five_hour], std::slice::from_ref(&legacy), pct(90), now).is_empty());
        // A reading at the limit from after the hold began isn't the one it began on.
        let late = reading("codex", "seven_day", Some(95.0), "2026-12-08T21:15:00Z", "2026-12-01T23:00:00Z");
        assert!(lifted_from(&[late, room], std::slice::from_ref(&legacy), pct(90), now).is_empty());
    }

    /// DEV-1203: a rejection without a reset time stops blocking a legacy
    /// hold's lift once it is stale; fresh, it still holds.
    #[test]
    fn dev1203_a_stale_rejection_without_a_reset_lets_a_legacy_hold_lift() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let rejected = |read_at: &str| UsageReading { status: "rejected".into(), window: None, resets_at: None, ..reading("codex", "x", None, "-", read_at) };
        let legacy: QueuePause = serde_json::from_value(serde_json::json!({
            "reason": "usage", "provider": "codex", "message": "codex usage limit",
            "since": "2026-12-01T21:15:30Z", "next_try_at": "2026-12-08T21:15:00Z",
        }))
        .unwrap();
        let room = reading("codex", "five_hour", Some(4.0), "2026-12-02T10:00:00Z", "2026-12-02T05:50:00Z");
        let stale = rejected("2026-12-01T21:15:00Z");
        assert_eq!(limit_of(std::slice::from_ref(&stale), "codex", pct(90), now), None);
        assert_eq!(lifted_from(&[stale, room.clone()], std::slice::from_ref(&legacy), pct(90), now), HashSet::from(["codex".to_string()]));
        // Read an hour ago, it is still the limit: no lift.
        let fresh = rejected("2026-12-02T05:00:00Z");
        assert!(limit_of(std::slice::from_ref(&fresh), "codex", pct(90), now).is_some());
        assert!(lifted_from(&[fresh, room], std::slice::from_ref(&legacy), pct(90), now).is_empty());
    }

    #[test]
    fn an_operators_hold_without_a_limit_reading_stays() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let readings = [reading("claude", "seven_day", Some(60.0), "2026-12-08T16:00:00Z", "2026-12-02T05:50:00Z")];
        assert_eq!(limit_of(&readings, "claude", pct(90), now), None);
        assert!(lifted_from(&readings, &[hold("claude", "2026-12-02T04:00:00Z", None)], pct(90), now).is_empty());
    }

    #[test]
    fn a_fresh_reading_over_the_threshold_holds_its_provider_until_the_reset() {
        let now: Timestamp = "2026-12-01T21:00:00Z".parse().unwrap();
        let readings = [
            reading("codex", "five_hour", Some(40.0), "2026-12-01T23:00:00Z", "2026-12-01T20:55:00Z"),
            reading("codex", "seven_day", Some(92.0), "2026-12-08T19:23:00Z", "2026-12-01T20:55:00Z"),
            reading("claude", "seven_day", Some(28.0), "2026-12-08T16:00:00Z", "2026-12-01T20:55:00Z"),
        ];
        let holds = holds_from(&readings, pct(90), now);
        assert_eq!(holds.len(), 1, "{holds:?}");
        assert_eq!((holds[0].provider.as_deref(), holds[0].next_try_at.as_str()), (Some("codex"), "2026-12-08T19:23:00+00:00"));
        assert!(holds[0].waits_for().contains("codex used 92% of its seven_day window (agent.provider_gate.max_used_percent 90)"), "{}", holds[0].waits_for());
        // At the threshold holds; under it doesn't.
        assert_eq!(holds_from(&readings, pct(92), now).len(), 1);
        assert!(holds_from(&readings, pct(93), now).is_empty());
    }

    /// DEV-1403: within `reserve_window_hours` of its reset, a window
    /// keeps no reserve: only 100% or a rejection holds the provider.
    #[test]
    fn dev1403_a_window_resetting_within_the_reserve_window_keeps_no_reserve() {
        let now: Timestamp = "2026-12-14T16:00:00Z".parse().unwrap();
        let reserve = Reserve { percent: 95, window: SignedDuration::from_hours(24) };
        let claude = |used: f64, resets_at: &str| reading("claude", "seven_day", Some(used), resets_at, "2026-12-14T15:55:00Z");
        // Exactly 24 hours to the reset: inside the window, no hold.
        assert!(holds_from(&[claude(96.0, "2026-12-15T16:00:00Z")], reserve, now).is_empty());
        // A second more than 24 hours: the reserve holds.
        assert_eq!(holds_from(&[claude(96.0, "2026-12-15T16:00:01Z")], reserve, now).len(), 1);
        // 100% holds whatever the reset.
        assert_eq!(holds_from(&[claude(100.0, "2026-12-14T17:00:00Z")], reserve, now).len(), 1);
        // 0 hours: today's behaviour, the reserve always holds.
        assert_eq!(holds_from(&[claude(96.0, "2026-12-14T17:00:00Z")], pct(95), now).len(), 1);
        // A rejection stays the limit; a reading without a reset keeps the reserve.
        let rejected = UsageReading { status: "rejected".into(), ..claude(96.0, "2026-12-14T17:00:00Z") };
        assert!(limit_of(std::slice::from_ref(&rejected), "claude", reserve, now).is_some());
        let no_reset = UsageReading { resets_at: None, ..claude(96.0, "-") };
        assert!(limit_of(std::slice::from_ref(&no_reset), "claude", reserve, now).is_some());
        assert!(limit_of(&[claude(96.0, "2026-12-15T16:00:00Z")], "claude", reserve, now).is_none());

        // A saved hold lifts once the held window's reset comes within the window.
        let limit = HoldLimit { account: None, window: Some("seven_day".into()), read_at: "2026-12-13T10:00:00Z".into() };
        let pauses = [hold("claude", "2026-12-13T10:00:00Z", Some(limit))];
        assert_eq!(lifted_from(&[claude(97.0, "2026-12-15T16:00:00Z")], &pauses, reserve, now), HashSet::from(["claude".to_string()]));
        assert!(lifted_from(&[claude(97.0, "2026-12-15T16:00:01Z")], &pauses, reserve, now).is_empty());
        assert!(lifted_from(&[claude(100.0, "2026-12-14T17:00:00Z")], &pauses, reserve, now).is_empty());
    }

    #[test]
    fn a_rejected_past_or_stale_reading_holds_nothing() {
        let now: Timestamp = "2026-12-01T21:00:00Z".parse().unwrap();
        // A paused job's reading has no percent: a hand reset would else wait a week.
        let rejected = UsageReading { status: "rejected".into(), ..reading("codex", "seven_day", None, "2026-12-08T19:23:00Z", "2026-12-01T20:55:00Z") };
        assert!(holds_from(&[rejected], pct(90), now).is_empty());
        // The window reset already.
        assert!(holds_from(&[reading("codex", "five_hour", Some(99.0), "2026-12-01T20:00:00Z", "2026-12-01T19:00:00Z")], pct(90), now).is_empty());
        // Read more than six hours ago.
        assert!(holds_from(&[reading("codex", "seven_day", Some(99.0), "2026-12-08T19:23:00Z", "2026-12-01T14:00:00Z")], pct(90), now).is_empty());
    }
}
