//! The environment variables lotar-agent reads for its own settings, in one
//! place: what a person sets (`LOTAR_AGENT_*`) and the `LOTAR_TEST_*` hooks
//! tests set to avoid waiting minutes. Each read trims the value; one that
//! doesn't parse counts as unset.

use std::str::FromStr;
use std::time::Duration;

/// Seconds a session may take to start (default 300; `0` counts as unset).
pub const SESSION_START_TIMEOUT_SECONDS: &str = "LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS";
/// Seconds a paused job waits before it is tried again.
pub const PAUSE_RETRY_SECONDS: &str = "LOTAR_AGENT_PAUSE_RETRY_SECONDS";
/// Seconds a job that met a usage limit without a reset time waits.
pub const USAGE_LIMIT_WAIT_SECONDS: &str = "LOTAR_AGENT_USAGE_LIMIT_WAIT_SECONDS";
/// Seconds between looks at the T3 Code threads of resumed jobs.
pub const RESUMED_LOOK_SECONDS: &str = "LOTAR_AGENT_RESUMED_LOOK_SECONDS";
/// The folder of the machine's agent queue, else [`crate::services::state_dir`]'s default.
pub const QUEUE_DIR: &str = "LOTAR_AGENT_QUEUE_DIR";
/// Set: no background worker starts.
pub const QUEUE_DISABLE_WORKER: &str = "LOTAR_AGENT_QUEUE_DISABLE_WORKER";
/// Set: the worker logs each round.
pub const WORKER_VERBOSE: &str = "LOTAR_AGENT_WORKER_VERBOSE";
/// A program every agent command runs under.
pub const WRAPPER: &str = "LOTAR_AGENT_WRAPPER";
/// The folder of automation state: cooldowns and `@round_robin` turns.
pub const AUTOMATION_STATE_DIR: &str = "LOTAR_AUTOMATION_STATE_DIR";
/// The folder of the notifications' state: the push key and the subscribed devices.
pub const PUSH_STATE_DIR: &str = "LOTAR_PUSH_STATE_DIR";
/// The ssh program for agent hosts.
pub const SSH: &str = "LOTAR_SSH";
/// `1`: this process runs under the machine's check lock.
pub const CHECK_LOCK_HELD: &str = "LOTAR_CHECK_LOCK_HELD";

/// The origin of a test's push service, accepted besides the browsers' own.
pub const TEST_PUSH_ORIGIN: &str = "LOTAR_TEST_PUSH_ORIGIN";
/// Milliseconds a resumed t3 session waits for its thread lookup.
pub const TEST_T3_THREAD_LOOKUP_MS: &str = "LOTAR_TEST_T3_THREAD_LOOKUP_MS";
/// Milliseconds a session stays open without a turn.
pub const TEST_SESSION_IDLE_TTL_MS: &str = "LOTAR_TEST_SESSION_IDLE_TTL_MS";
/// Milliseconds the T3 Code calls of a job's end work may take.
pub const TEST_T3_LIMIT_MS: &str = "LOTAR_TEST_T3_LIMIT_MS";
/// Milliseconds of end work before the job log reports it.
pub const TEST_END_WORK_REPORT_MS: &str = "LOTAR_TEST_END_WORK_REPORT_MS";
/// Milliseconds a job whose ticket moved on may still run.
pub const TEST_MOVED_ON_GRACE_MS: &str = "LOTAR_TEST_MOVED_ON_GRACE_MS";

/// `name`'s value, trimmed and parsed.
pub fn number<T: FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok().and_then(|value| value.trim().parse().ok())
}

/// `name` in seconds, else `default`.
pub fn seconds(name: &str, default: Duration) -> Duration {
    number(name).map_or(default, Duration::from_secs)
}

/// `name` in milliseconds, else `default`: a test hook.
pub fn millis(name: &str, default: Duration) -> Duration {
    number(name).map_or(default, Duration::from_millis)
}

/// `limit`, or for a test the milliseconds `LOTAR_TEST_T3_LIMIT_MS` sets: the
/// limits on T3 Code calls a job's end work makes (DEV-969).
pub fn t3_limit(limit: Duration) -> Duration {
    millis(TEST_T3_LIMIT_MS, limit)
}

/// `name` as a path, unless it is unset or blank.
pub fn path(name: &str) -> Option<std::path::PathBuf> {
    std::env::var_os(name).filter(|value| !value.to_string_lossy().trim().is_empty()).map(std::path::PathBuf::from)
}

/// Whether `name` is set at all.
pub fn is_set(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

/// Whether `name` is `1`.
pub fn is_one(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| value == "1")
}

pub use lotar_core::env::test_silent;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_that_does_not_parse_counts_as_unset() {
        // A name no test sets, so this reads the default.
        assert_eq!(seconds("LOTAR_TEST_AGENT_ENV_UNSET", Duration::from_secs(7)), Duration::from_secs(7));
        assert_eq!(number::<u64>("LOTAR_TEST_AGENT_ENV_UNSET"), None);
        assert!(!is_one("LOTAR_TEST_AGENT_ENV_UNSET"));
    }
}
