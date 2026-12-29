//! Checks that fail because the network or DNS is down (DEV-2286). A merge
//! agent can't mend that, so lotar waits until the main branch's remote
//! answers again and runs the check once more. Output alone can mislead (a
//! test may print such an error on purpose), so only a remote that can't be
//! reached makes the merge wait. The wait holds neither the check lock nor
//! the merge slot, like the one for CI (DEV-1079).

use super::*;
use crate::services::agent_job_service::check_watch;
use crate::services::agent_job_service::pause::pause_cause_in;
use crate::services::text::duration_text;
use std::io::BufRead;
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
/// How often the wait asks the remote: first after `FIRST_POLL`, twice as
/// long each time up to `POLL`.
const FIRST_POLL: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_mins(1);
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

/// A failed run of a check: its output's tail and the file with all of it.
pub(super) struct FailedRun {
    pub output: String,
    pub file: Option<PathBuf>,
}

impl FailedRun {
    /// The first line that shows the network failing. `None` as well when a
    /// line shows a full disk or signing failing: waiting mends neither.
    pub(super) fn offline_line(&self) -> Option<String> {
        match self.file.as_ref().and_then(|file| std::fs::File::open(file).ok()) {
            Some(file) => {
                let lines = std::io::BufReader::new(file).split(b'\n').map_while(Result::ok);
                offline_line_in(lines.map(|line| String::from_utf8_lossy(&line).into_owned()))
            }
            None => offline_line_in(self.output.lines().map(str::to_string)),
        }
    }
}

fn offline_line_in(lines: impl Iterator<Item = String>) -> Option<String> {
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

fn wait_limit() -> Duration {
    std::env::var(WAIT_ENV).ok().and_then(|value| check_watch::limit(&value)).map_or(WAIT, Option::unwrap_or_default)
}

impl Merge<'_> {
    /// The check `command` failed, and `failed` is its rerun. When the
    /// output shows a network error, run it again: at once while the remote
    /// answers, else after a wait for it. A run that fails while the network
    /// works decides; the merge then hands off, as it does for any other
    /// failure. `first_file` has the first run's output; `explained` sees the
    /// deciding run's.
    pub(super) fn check_without_network(
        &mut self,
        command: &str,
        dir: &Path,
        mut failed: FailedRun,
        first_file: &Option<PathBuf>,
        explained: &mut dyn FnMut(&str, Option<&Path>) -> bool,
    ) -> Result<(), Stop> {
        let limit = wait_limit();
        // When this check first found the network down.
        let mut since: Option<Instant> = None;
        let mut ran_again = false;
        let mut note = String::new();
        while let Some(line) = failed.offline_line() {
            match self.network()? {
                Network::Unknown => break,
                Network::Works(remote) => {
                    if ran_again {
                        break;
                    }
                    note = format!(", and once more because of `{line}`, though `{remote}` can be reached");
                    self.progress(&format!("The check `{command}` failed with `{line}`, but `{remote}` can be reached: running it once more"));
                }
                Network::Down(_) if limit.is_zero() => break,
                Network::Down(remote) => {
                    let since = *since.get_or_insert_with(Instant::now);
                    // Until the wait ends well, a stop is the network's doing.
                    self.network_stop = true;
                    if !self.wait_for_network(command, dir, &line, &remote, (since, limit))? {
                        return Err(hand_off(format!(
                            "the check `{command}` failed with `{line}`, and `{remote}` still couldn't be reached after a wait of {} for the network (at most {}, `{WAIT_ENV}`){}:\n```\n{}\n```",
                            duration_text(since.elapsed()),
                            duration_text(limit),
                            output_note(&[("full output", &failed.file), ("first run", first_file)]),
                            last_lines(&failed.output, OUTPUT_TAIL_LINES)
                        )));
                    }
                    self.network_stop = false;
                    note = format!(", and again after a wait for the network, which was down (`{line}`)");
                }
            }
            ran_again = true;
            let (ran, file) = run_check(self.job_id, command, dir, self.check_env(), self.watch.as_mut())?;
            let passed = matches!(ran, Ok((true, _)));
            self.checks.push(ReportCheck {
                command: command.to_string(),
                result: if passed { "passed" } else { "failed" }.to_string(),
                reason: Some(if since.is_some() { "run again after a wait for the network" } else { "run again after a network error" }.to_string()),
                ..ReportCheck::default()
            });
            match ran {
                Ok((true, _)) => {
                    self.done.push(format!("The check `{command}` failed twice with a network error (`{line}`), then passed when run again"));
                    return Ok(());
                }
                Ok((false, output)) => failed = FailedRun { output, file },
                Err(err) => {
                    return Err(hand_off(format!(
                        "the check `{command}` failed twice, and its next run could not run or finish: {err}{}",
                        output_note(&[("its output", &file), ("first run", first_file)])
                    )));
                }
            }
        }
        explained(&failed.output, failed.file.as_deref());
        Err(hand_off(format!(
            "the check `{command}` failed, and again when rerun on its own{note}{}:\n```\n{}\n```",
            output_note(&[("full output", &failed.file), ("first run", first_file)]),
            last_lines(&failed.output, OUTPUT_TAIL_LINES)
        )))
    }

    /// Wait until `remote` can be reached, without the check lock and the
    /// merge slot, and take both back; `false` when `limit` since `since`
    /// passed first, then with the slot only. Main or the branch may have
    /// moved meanwhile: the checks that passed before don't count then.
    fn wait_for_network(&mut self, command: &str, dir: &Path, line: &str, remote: &str, (since, limit): (Instant, Duration)) -> Result<bool, Stop> {
        let tips = |merge: &Self| (rev_parse(dir, "HEAD"), rev_parse(dir, &format!("refs/heads/{}", merge.branch)));
        let before = tips(self);
        self.lock = None;
        self.watch = None;
        super::super::free_merge_slot(self.job_id);
        self.progress(&format!(
            "The check `{command}` failed with `{line}`, and `{remote}` can't be reached. Waiting up to {} for the network, then the check runs again; other merges can run meanwhile",
            duration_text(limit.saturating_sub(since.elapsed()))
        ));
        let started = Instant::now();
        let mut poll = FIRST_POLL;
        let back = loop {
            let left = limit.saturating_sub(since.elapsed());
            if left.is_zero() {
                break false;
            }
            self.pause(poll.min(left))?;
            if !matches!(self.network()?, Network::Down(_)) {
                break true;
            }
            poll = (poll * 2).min(POLL);
        };
        let waited = duration_text(started.elapsed());
        self.take_merge_slot_back("The wait for the network is over", "the wait for the network")?;
        if !back {
            return Ok(false);
        }
        let note = format!("Waited {waited} for the network: the check `{command}` had failed with `{line}`, and `{remote}` couldn't be reached");
        self.progress(&note);
        self.done.push(note);
        if tips(self) != before {
            return Err(hand_off(format!("`{}` moved during the wait for the network", self.branch)));
        }
        let main = rev_parse(&self.repo_root, "HEAD").unwrap_or_default();
        if git(dir, &["merge-base", "--is-ancestor", &main, "HEAD"]).is_err() {
            return Err(Stop::Rebase(format!("`{}` moved on during the wait for the network", self.main)));
        }
        self.check_lock(dir)?;
        self.progress(&format!("Running the check `{command}` again in {}", dir.display()));
        Ok(true)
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
    use super::*;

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
