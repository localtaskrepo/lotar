//! Checks that fail because the network or DNS is down (DEV-2286). A merge
//! agent can't mend that, so lotar waits until the main branch's remote
//! answers again and runs the check once more. Output alone can mislead (a
//! test may print such an error on purpose), so only a remote that can't be
//! reached makes the merge wait ([`super::rerun`]).

use super::rerun::{Again, Failures, WaitFor, wait_limit};
use super::*;
use crate::services::agent_job_service::pause::pause_cause_in;
use crate::services::text::duration_text;
use std::time::Instant;

/// Output that shows a host name didn't resolve or no network was there.
const OFFLINE: [&str; 18] = [
    "could not resolve host",
    "couldn't resolve host",
    "could not resolve proxy",
    "dns error",
    "failed to lookup address information",
    "temporary failure in name resolution",
    "name or service not known",
    "nodename nor servname",
    "no address associated with hostname",
    "no such host",
    "enotfound",
    "eai_again",
    "network is unreachable",
    "network is down",
    "enetunreach",
    "enetdown",
    "no route to host",
    "ehostunreach",
];
/// What git says besides when it gets no connection to a remote. A check's
/// output doesn't count with these: its own test server can refuse one.
const NO_CONNECTION: [&str; 5] = ["connection refused", "timed out", "failed to connect", "couldn't connect", "connection reset"];
/// How long the remote may take to answer.
const PROBE_LIMIT: Duration = Duration::from_secs(30);
/// How long a merge waits for the network, unless `WAIT_ENV` sets it.
const WAIT: Duration = Duration::from_hours(2);
/// Minutes, or a number with `s`, `m` or `h`; `0` doesn't wait.
const WAIT_ENV: &str = "LOTAR_MERGE_NETWORK_WAIT";

/// Whether the main branch's remote, by its name, can be reached.
enum Network {
    Works(String),
    Down(String),
    /// No remote to ask.
    Unknown,
}

pub(super) fn offline_line_in(lines: impl Iterator<Item = String>) -> Option<String> {
    let mut found = None;
    for line in lines {
        if pause_cause_in([line.as_str()]).is_some() {
            return None;
        }
        if found.is_none() && names_any(&line, &OFFLINE) {
            found = Some(without_colour_codes(&line, false).trim().replace('`', "'").chars().take(300).collect());
        }
    }
    found
}

fn names_any(text: &str, patterns: &[&str]) -> bool {
    let lower = text.to_lowercase().replace('\u{2019}', "'");
    patterns.iter().any(|pattern| lower.contains(pattern))
}

impl Merge<'_> {
    /// Whether to run the failed check again because its last output shows a
    /// network error: at once while the remote answers, unless it `ran_again`
    /// already, else after a wait for the remote. `since` keeps when this
    /// check first found the network down.
    pub(super) fn again_for_network(&mut self, failures: &Failures<'_>, ran_again: bool, since: &mut Option<Instant>) -> Result<Option<Again>, Stop> {
        let command = failures.command;
        let Some(line) = failures.last.offline_line() else { return Ok(None) };
        let passed = format!("with a network error (`{line}`), then passed when run again");
        let limit = wait_limit(WAIT_ENV, WAIT);
        let remote = match self.network()? {
            Network::Unknown => return Ok(None),
            Network::Works(_) if ran_again => return Ok(None),
            Network::Works(remote) => {
                self.progress(&format!("The check `{command}` failed with `{line}`, but `{remote}` can be reached: running it once more"));
                let failed = format!(", and once more because of `{line}`, though `{remote}` can be reached");
                return Ok(Some(Again { failed, passed, reason: "run again after a network error" }));
            }
            Network::Down(_) if limit.is_zero() => return Ok(None),
            Network::Down(remote) => remote,
        };
        let since = *since.get_or_insert_with(Instant::now);
        let why = format!("The check `{command}` failed with `{line}`, and `{remote}` can't be reached");
        let waited = self.wait_for(failures, &WaitFor { what: "for the network", why: &why, since, limit }, &mut |merge| {
            Ok(!matches!(merge.network()?, Network::Down(_)))
        })?;
        if !waited {
            return Err(hand_off(format!(
                "the check `{command}` failed with `{line}`, and `{remote}` still couldn't be reached after a wait of {} for the network (at most {}, `{WAIT_ENV}`){}",
                duration_text(since.elapsed()),
                duration_text(limit),
                failures.quoted()
            )));
        }
        let failed = format!(", and again after a wait for the network, which was down (`{line}`)");
        Ok(Some(Again { failed, passed, reason: "run again after a wait for the network" }))
    }

    /// Ask the main branch's remote. An answer of any kind, also a refused
    /// login, shows that the network works.
    fn network(&self) -> Result<Network, Stop> {
        let remote = ci_remote(&self.repo_root, &self.main);
        if git(&self.repo_root, &["remote", "get-url", &remote]).is_err() {
            return Ok(Network::Unknown);
        }
        let mut ask = git_command(&self.repo_root);
        ask.args(["ls-remote", "--quiet", &remote, "HEAD"]).env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
        let down = match run_process(Some(self.job_id), ask.into_command(), Some(PROBE_LIMIT), None)? {
            Ok((true, _)) => false,
            Ok((false, output)) => names_any(&output, &OFFLINE) || names_any(&output, &NO_CONNECTION),
            Err(_) => true,
        };
        Ok(if down { Network::Down(remote) } else { Network::Works(remote) })
    }
}

#[cfg(test)]
mod tests {
    use crate::services::agent_job_service::merge::rerun::FailedRun;

    fn line_in(output: &str) -> Option<String> {
        FailedRun { output: output.to_string(), file: None }.offline_line()
    }

    #[test]
    fn a_line_of_the_output_shows_the_network_failing() {
        for line in [
            "fatal: unable to access 'https://files.example/': Could not resolve host: files.example",
            "curl: (6) Could not resolve hostname files.example",
            "npm error code ENOTFOUND",
            "error: dns error: failed to lookup address information: nodename nor servname provided, or not known",
            "connect: Network is unreachable",
        ] {
            assert_eq!(line_in(&format!("compiling\n\x1b[31m{line}\x1b[0m\ndone")).as_deref(), Some(line));
        }
        for other in ["assertion failed", "Connection refused (os error 61)", "test timed out"] {
            assert_eq!(line_in(other), None, "{other}");
        }
    }

    /// A full disk and signing keep their own way, wherever their line is.
    #[test]
    fn a_full_disk_or_signing_failure_is_no_network_failure() {
        for other in ["No space left on device", "error: gpg failed to sign the data"] {
            assert_eq!(line_in(&format!("Could not resolve host: a\n{other}")), None);
            assert_eq!(line_in(&format!("{other}\nCould not resolve host: a")), None);
        }
    }

    /// The error can come long before the tail that lotar keeps.
    #[test]
    fn the_whole_output_file_counts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("out.log");
        std::fs::write(&file, b"Could not resolve host: a\n\xff\nthe end\n").expect("write");
        let failed = FailedRun { output: "the end\n".to_string(), file: Some(file) };
        assert_eq!(failed.offline_line().as_deref(), Some("Could not resolve host: a"));
    }
}
