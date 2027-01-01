//! What a check that failed twice gets before the merge hands off: another
//! run when the network was down (DEV-2286, [`super::network`]) or the machine
//! overloaded (DEV-2312, [`super::load`]), after a wait for that to end. The
//! wait holds neither the check lock nor the merge slot, like the one for CI
//! (DEV-1079).

use super::load::{Loads, PeakLoad, measured};
use super::network::offline_line_in;
use super::*;
use crate::services::agent_job_service::check_watch;
use crate::services::text::duration_text;
use std::io::BufRead;
use std::time::Instant;

/// How often a wait looks whether it is over: first after `FIRST_POLL`, twice
/// as long each time up to `POLL`.
const FIRST_POLL: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_mins(1);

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

/// The failed runs of a check so far.
pub(super) struct Failures<'a> {
    pub command: &'a str,
    pub dir: &'a Path,
    /// The file with the first run's output.
    pub first_file: Option<PathBuf>,
    pub last: FailedRun,
    /// Of every failed run, in order.
    pub loads: Loads,
}

impl Failures<'_> {
    /// The end of a hand-off's reason: the loads, the output files and the
    /// last run's last lines.
    pub(super) fn quoted(&self) -> String {
        format!(
            "{}{}:\n```\n{}\n```",
            self.loads.note(),
            output_note(&[("full output", &self.last.file), ("first run", &self.first_file)]),
            last_lines(&self.last.output, OUTPUT_TAIL_LINES)
        )
    }
}

/// Why a check runs again.
pub(super) struct Again {
    /// What a hand-off adds when this run fails too.
    pub failed: String,
    /// How the comment goes on after "failed twice" when it passes.
    pub passed: String,
    /// The run's reason in the report.
    pub reason: &'static str,
}

/// A wait before a check runs again.
pub(super) struct WaitFor<'a> {
    /// `for the network`.
    pub what: &'a str,
    /// Why the merge waits, as a sentence without its full stop.
    pub why: &'a str,
    /// `limit` counts from here.
    pub since: Instant,
    pub limit: Duration,
}

/// The limit of a wait that `env` sets: minutes, or a number with `s`, `m`
/// or `h`; `0` doesn't wait.
pub(super) fn wait_limit(env: &str, default: Duration) -> Duration {
    std::env::var(env).ok().and_then(|value| check_watch::limit(&value)).map_or(default, Option::unwrap_or_default)
}

impl Merge<'_> {
    /// Run a check, and note the machine's load meanwhile.
    pub(super) fn run_measured(&mut self, command: &str, dir: &Path) -> Result<(Ran, Option<PathBuf>, Option<PeakLoad>), Stop> {
        let tasks_dir = self.tasks_dir;
        let command = check_sandbox::wrapped(self.sandbox.as_ref(), command);
        let (ran, load) = measured(tasks_dir, || run_check(self.job_id, &command, dir, self.check_env(), self.watch.as_mut()));
        let (ran, file) = ran?;
        Ok((ran, file, load))
    }

    /// The check failed and so did its rerun: run it again while the network
    /// or the load may be why, else hand off, as for any other failure. A
    /// network error goes first, as its wait also gives the load time to fall.
    /// `explained` sees the deciding run's output (DEV-2302).
    pub(super) fn check_again(&mut self, mut failures: Failures<'_>, explained: &mut dyn FnMut(&str, Option<&Path>) -> bool) -> Result<(), Stop> {
        let command = failures.command;
        let mut network_since = None;
        let mut waited_for_load = false;
        let mut ran_again = false;
        let mut note = String::new();
        loop {
            let again = match self.again_for_network(&failures, ran_again, &mut network_since)? {
                Some(again) => again,
                None if waited_for_load => break,
                None => match self.again_for_load(&failures)? {
                    Some(again) => {
                        waited_for_load = true;
                        again
                    }
                    None => break,
                },
            };
            ran_again = true;
            note.push_str(&again.failed);
            let (ran, file, load) = self.run_measured(command, failures.dir)?;
            let passed = matches!(ran, Ok((true, _)));
            self.checks.push(ReportCheck {
                command: command.to_string(),
                result: if passed { "passed" } else { "failed" }.to_string(),
                reason: Some(again.reason.to_string()),
                ..ReportCheck::default()
            });
            match ran {
                Ok((true, _)) => {
                    self.done.push(format!("The check `{command}` failed twice {}{}", again.passed, failures.loads.note()));
                    return Ok(());
                }
                Ok((false, output)) => {
                    self.progress(&format!("The check `{command}` failed again{}", load.map(PeakLoad::note).unwrap_or_default()));
                    failures.loads.0.push(load);
                    failures.last = FailedRun { output, file };
                }
                Err(err) => {
                    failures.loads.0.push(load);
                    return Err(hand_off(format!(
                        "the check `{command}` failed twice, and its next run could not run or finish: {err}{}{}",
                        failures.loads.note(),
                        output_note(&[("its output", &file), ("first run", &failures.first_file)])
                    )));
                }
            }
        }
        explained(&failures.last.output, failures.last.file.as_deref());
        Err(hand_off(format!("the check `{command}` failed, and again when rerun on its own{note}{}", failures.quoted())))
    }

    /// Wait until `over`, without the check lock and the merge slot, and take
    /// both back; `false` when the wait's limit passed first, then with the
    /// slot only. Main or the branch may have moved meanwhile: the checks that
    /// passed before don't count then.
    pub(super) fn wait_for(&mut self, failures: &Failures<'_>, wait: &WaitFor<'_>, over: &mut dyn FnMut(&Self) -> Result<bool, Stop>) -> Result<bool, Stop> {
        let (command, dir) = (failures.command, failures.dir);
        let WaitFor { what, why, since, limit } = *wait;
        let tips = |merge: &Self| (rev_parse(dir, "HEAD"), rev_parse(dir, &format!("refs/heads/{}", merge.branch)));
        let before = tips(self);
        // Until the wait ends well, a stop is not the checked work's doing.
        self.wait_stop = true;
        self.lock = None;
        self.watch = None;
        super::super::free_merge_slot(self.job_id);
        self.progress(&format!(
            "{why}. Waiting up to {} {what}, then the check runs again; other merges can run meanwhile",
            duration_text(limit.saturating_sub(since.elapsed()))
        ));
        let started = Instant::now();
        let mut poll = FIRST_POLL;
        let ended = loop {
            let left = limit.saturating_sub(since.elapsed());
            if left.is_zero() {
                break false;
            }
            self.pause(poll.min(left))?;
            if over(self)? {
                break true;
            }
            poll = (poll * 2).min(POLL);
        };
        let waited = duration_text(started.elapsed());
        self.take_merge_slot_back(&format!("The wait {what} is over"), &format!("the wait {what}"))?;
        if !ended {
            return Ok(false);
        }
        let note = format!("Waited {waited} {what}. {why}, before the wait");
        self.progress(&note);
        self.done.push(note);
        if tips(self) != before {
            return Err(hand_off(format!("`{}` moved during the wait {what}", self.branch)));
        }
        let main = rev_parse(&self.repo_root, "HEAD").unwrap_or_default();
        if git(dir, &["merge-base", "--is-ancestor", &main, "HEAD"]).is_err() {
            return Err(Stop::Rebase(format!("`{}` moved on during the wait {what}", self.main)));
        }
        self.check_lock(dir)?;
        self.wait_stop = false;
        self.progress(&format!("Running the check `{command}` again in {}", dir.display()));
        Ok(true)
    }
}
