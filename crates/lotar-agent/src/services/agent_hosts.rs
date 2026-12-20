//! A second machine agent jobs run on over ssh (DEV-901): `agent.hosts` in
//! the user's home config, and a profile's `host`.
//!
//! The Mac comes first. A job of a profile with a `host` goes there only
//! when the Mac has no free slot, the host is within its `hours`, has a free
//! slot of its own (`max_jobs`), answers with the Mac's T3 Code version (a
//! `claude` or `codex` job: with the programs it runs, DEV-911), and the
//! job's expected duration ends before the window closes. Otherwise the
//! job waits for the Mac and the queue says why. While work waits for a host
//! that doesn't answer within its hours, its `wake` command runs, once per
//! ten minutes.
//!
//! What a host answered is kept for a minute and asked again in the
//! background, so placing a job never waits for ssh.

use crate::config::types::{AgentHostConfig, AgentProfileDetail, HostHours};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// A job with no history of its profile counts as this long.
pub(crate) const DEFAULT_EXPECTED: SignedDuration = SignedDuration::from_mins(60);
/// How many of the profile's last jobs give its expected duration.
const HISTORY: usize = 10;
/// How long a host's answer counts.
const PROBE_TTL: Duration = Duration::from_secs(60);
/// How long an ssh call to a host may take (DEV-1197).
pub(crate) const SSH_LIMIT: Duration = Duration::from_secs(120);
/// A probe still asking after this is taken for hung: the next placement
/// asks again, and an answer this much past [`PROBE_TTL`] no longer counts.
/// A probe is one ssh call and two local `t3` calls, each bounded.
const PROBE_GIVE_UP: Duration = Duration::from_secs(120 + 2 * 60 + 30);
/// How long a profile's expected duration counts before the logs are read again.
const EXPECTED_TTL: Duration = Duration::from_secs(600);
/// A host's `wake` runs at most this often.
const WAKE_EVERY: Duration = Duration::from_secs(600);

/// How lotar reaches a host: `ssh` (or `LOTAR_SSH`, which tests point at a
/// fake), batch mode, never a password prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ssh {
    pub target: String,
}

impl Ssh {
    pub fn new(target: &str) -> Self {
        Self { target: target.trim().to_string() }
    }

    pub fn program() -> PathBuf {
        crate::services::agent_env::path(crate::services::agent_env::SSH).unwrap_or_else(|| PathBuf::from("ssh"))
    }

    /// The options every connection takes.
    pub fn options() -> [&'static str; 6] {
        ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15"]
    }

    /// Options of a connection lotar holds open and stops itself (a forward):
    /// its own, not the user's ControlMaster, where a first `-N` would fork a
    /// master lotar can't stop and that keeps the host from idling (DEV-990).
    pub fn own_connection() -> [&'static str; 4] {
        ["-o", "ControlMaster=no", "-o", "ControlPath=none"]
    }

    /// `core.sshCommand` for git, so a push or fetch takes the same route.
    pub fn git_ssh_command() -> String {
        let mut parts = vec![quote(&Self::program().to_string_lossy())];
        parts.extend(Self::options().iter().map(|option| (*option).to_string()));
        parts.join(" ")
    }

    /// The git remote of `path` on the host.
    pub fn git_url(&self, path: &Path) -> String {
        format!("{}:{}", self.target, path.display())
    }

    /// `script` run on the host by a login shell, so its PATH has `t3` and `git`.
    pub fn command(&self, script: &str) -> Command {
        let mut command = Command::new(Self::program());
        command.args(Self::options()).arg(&self.target).arg(format!("sh -lc {}", quote(script)));
        command.stdin(Stdio::null());
        command
    }

    /// Run `script` on the host; its stdout, or why it failed. ssh stops
    /// after [`SSH_LIMIT`]: ServerAliveInterval ends a dead connection, not a
    /// command that hangs there (a wedged T3 Code, a stuck git lock), and the
    /// queue worker or a job's host slot waits on it (DEV-1197).
    pub fn run(&self, script: &str) -> Result<String, String> {
        self.run_within(script, t3_limit(SSH_LIMIT))
    }

    /// [`Ssh::run`] that stops ssh after `limit`. A host that doesn't answer
    /// in time counts as one that doesn't answer at all (DEV-969, DEV-1197).
    pub fn run_within(&self, script: &str, limit: Duration) -> Result<String, String> {
        let output = crate::utils::git::output_within(&mut self.command(script), limit).map_err(|err| match err.kind() {
            std::io::ErrorKind::TimedOut => {
                format!("{} doesn't answer over ssh: nothing within {}, so ssh was stopped", self.target, crate::services::text::duration_text(limit))
            }
            _ => format!("could not run {}: {err}", Self::program().display()),
        })?;
        self.result(&output)
    }

    fn result(&self, output: &std::process::Output) -> Result<String, String> {
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let (stderr, stdout) = (String::from_utf8_lossy(&output.stderr), String::from_utf8_lossy(&output.stdout));
        // t3 prints its errors on stdout, then a stack trace (DEV-1034).
        let line = last_line(&stderr).or_else(|| stdout.lines().map(str::trim).find(|line| line.contains("ERROR"))).unwrap_or("no error output");
        Err(if output.status.code() == Some(255) { format!("{} doesn't answer over ssh: {line}", self.target) } else { line.to_string() })
    }
}

/// An ssh local forward to `host:port` on the remote machine, on a free port
/// here, for as long as it lives.
#[cfg(feature = "t3")]
pub(crate) struct Forward {
    pub port: u16,
    child: std::process::Child,
}

#[cfg(feature = "t3")]
impl Forward {
    pub fn open(ssh: &Ssh, host: &str, port: u16) -> Result<Self, String> {
        crate::storage::safety::check_no_storage_lock("ssh forward");
        let local =
            std::net::TcpListener::bind("127.0.0.1:0").and_then(|listener| listener.local_addr()).map_err(|err| format!("no free local port: {err}"))?.port();
        let mut child = Command::new(Ssh::program())
            .args(Ssh::options())
            .args(Ssh::own_connection())
            .args(["-N", "-o", "ExitOnForwardFailure=yes", "-L"])
            .arg(format!("127.0.0.1:{local}:{host}:{port}"))
            .arg(&ssh.target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("could not run {}: {err}", Ssh::program().display()))?;
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(15) {
            if let Ok(Some(_)) = child.try_wait() {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    use std::io::Read as _;
                    let _ = pipe.read_to_string(&mut stderr);
                }
                return Err(format!("the ssh forward to {} failed: {}", ssh.target, last_line(&stderr).unwrap_or("no error output")));
            }
            if std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], local)), Duration::from_millis(200)).is_ok() {
                return Ok(Self { port: local, child });
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        stop_child(&mut child);
        Err(format!("the ssh forward to {} didn't open", ssh.target))
    }
}

#[cfg(feature = "t3")]
impl Drop for Forward {
    fn drop(&mut self) {
        stop_child(&mut self.child);
    }
}

/// SIGTERM, then SIGKILL after ten seconds.
pub(crate) fn stop_child(child: &mut std::process::Child) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: signals the forward's own pid, which this process spawned and hasn't reaped.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// T3 Code threads that run on a host, by thread id: rename, settle, stop
/// and show go there.
static THREAD_ROUTES: LazyLock<Mutex<HashMap<String, Ssh>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn route_thread(thread: &str, ssh: &Ssh) {
    if let Ok(mut routes) = THREAD_ROUTES.lock() {
        routes.insert(thread.to_string(), ssh.clone());
    }
}

/// The host a thread runs on, if it is one of a host job.
#[cfg(feature = "t3")]
pub(crate) fn thread_route(thread: &str) -> Option<Ssh> {
    THREAD_ROUTES.lock().ok()?.get(thread).cloned()
}

/// Learn the threads of saved host jobs, so a later process routes them too.
pub(crate) fn route_saved(tasks_dir: &Path, jobs: &[crate::services::agent_log_service::SavedJob]) {
    let hosted: Vec<_> = jobs.iter().filter_map(|job| Some((job.header.host.clone()?, job.status.as_ref()?.agent_session.clone()?))).collect();
    if hosted.is_empty() {
        return;
    }
    let Ok(config) = crate::config::resolution::config_for_project(tasks_dir, None) else {
        return;
    };
    for (host, thread) in hosted {
        if let Some(host) = config.agent_hosts.get(&host) {
            route_thread(&thread, &Ssh::new(&host.ssh));
        }
    }
}

/// `text` quoted for a POSIX shell.
pub(crate) fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The last line of a command's output that isn't Electron's noise.
pub(crate) fn last_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).rev().find(|line| !line.is_empty() && !line.contains(":ERROR:") && !line.contains("electron"))
}

/// Whether the window is open at `now`, and when it closes or opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Window {
    Always,
    Open { closes: Timestamp },
    Closed { opens: Timestamp },
}

/// `hours` in `zone` at `now`.
pub(crate) fn window(hours: Option<HostHours>, zone: &TimeZone, now: Timestamp) -> Window {
    let Some(HostHours { start, end }) = hours else {
        return Window::Always;
    };
    let local = now.to_zoned_datetime(zone.clone());
    let today = local.date();
    let minute = u16::try_from(local.hour()).unwrap_or(0) * 60 + u16::try_from(local.minute()).unwrap_or(0);
    let at = |days: i64, minutes: u16| -> Timestamp {
        let date = today.checked_add(jiff::Span::new().days(days)).unwrap_or(today);
        let (date, minutes) = if minutes >= 24 * 60 { (date.tomorrow().unwrap_or(date), minutes - 24 * 60) } else { (date, minutes) };
        let hour = i8::try_from(minutes / 60).unwrap_or(0);
        let minute = i8::try_from(minutes % 60).unwrap_or(0);
        date.at(hour, minute, 0, 0).to_zoned_datetime(zone.clone()).map_or(now, |zoned| zoned.timestamp())
    };
    if start < end {
        if minute < start {
            Window::Closed { opens: at(0, start) }
        } else if minute < end {
            Window::Open { closes: at(0, end) }
        } else {
            Window::Closed { opens: at(1, start) }
        }
    } else if minute >= start {
        Window::Open { closes: at(1, end) }
    } else if minute < end {
        Window::Open { closes: at(0, end) }
    } else {
        Window::Closed { opens: at(0, start) }
    }
}

/// What a host last answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Probe {
    /// Not asked yet, or being asked.
    Unknown,
    Ready,
    /// ssh doesn't get through: the host sleeps or is off.
    Down(String),
    /// It answers, but a job can't start there (version, environment).
    Refused(String),
}

/// `HH:MM` of `at` in `zone`.
fn clock(at: Timestamp, zone: &TimeZone) -> String {
    at.to_zoned_datetime(zone.clone()).strftime("%H:%M").to_string()
}

/// Whether a job may start on the host `name` now, else why not, in the
/// order: hours, slots, the expected duration, what the host answered.
pub(crate) fn decide(name: &str, host: &AgentHostConfig, running: usize, probe: &Probe, now: Timestamp, expected: SignedDuration) -> Result<(), String> {
    let zone = host.time_zone().map_err(|err| format!("{name}: {err}"))?;
    let hours = host.host_hours().map_err(|err| format!("{name}: {err}"))?;
    match window(hours, &zone, now) {
        Window::Closed { opens } => return Err(format!("{name}: quiet hours until {}", clock(opens, &zone))),
        Window::Open { closes } if now.checked_add(expected).is_ok_and(|end| end > closes) => {
            return Err(format!(
                "{name}: the job takes about {}, past {}",
                crate::services::text::duration_text(expected.unsigned_abs()),
                clock(closes, &zone)
            ));
        }
        _ => {}
    }
    if running >= host.max_jobs {
        return Err(format!("{name}: {running} of max_jobs {} running", host.max_jobs));
    }
    match probe {
        Probe::Ready => Ok(()),
        Probe::Unknown => Err(format!("{name}: asking whether it answers")),
        Probe::Down(why) | Probe::Refused(why) => Err(format!("{name}: {why}")),
    }
}

/// Whether the host is within its hours now.
pub fn within_hours(host: &AgentHostConfig, now: Timestamp) -> bool {
    match (host.time_zone(), host.host_hours()) {
        (Ok(zone), Ok(hours)) => !matches!(window(hours, &zone, now), Window::Closed { .. }),
        _ => false,
    }
}

/// A host that goes away this long after the end of its hours was powered
/// off by them (DEV-998): its job waits for the next hours.
pub(crate) const CUT_OFF_WITHIN: SignedDuration = SignedDuration::from_mins(60);
/// How long a waiting job tries to reach a host after its hours start
/// before it resumes anyway, and fails the way a lost host does.
pub(crate) const WAKE_FOR: SignedDuration = SignedDuration::from_mins(60);

/// The time host hours are read at: tests move it ahead to a host's next
/// hours (DEV-998).
pub(crate) fn now() -> Timestamp {
    #[cfg(test)]
    if let Ok(ahead) = Timestamp::now().checked_add(SignedDuration::from_secs(CLOCK_AHEAD.load(std::sync::atomic::Ordering::SeqCst))) {
        return ahead;
    }
    Timestamp::now()
}

#[cfg(test)]
pub(crate) static CLOCK_AHEAD: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// The mark of a job its host cut off at the end of its hours (DEV-998),
/// in the queue folder: it outlives lotar, so the job's takeover after a
/// restart knows its thread's run there ended with the host.
fn cut_off_mark(job_id: &str) -> PathBuf {
    crate::services::agent_queue_service::queue_dir().join(format!("cut-off-{}", crate::services::text::safe_name(job_id, "-_", '_')))
}

/// Mark the job cut off, with when its host's hours start again: it
/// waits for them also when the host answers before (DEV-998).
pub(crate) fn mark_cut_off(job_id: &str, opens: Timestamp) {
    let mark = cut_off_mark(job_id);
    if let Some(parent) = mark.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(mark, opens.to_string());
}

pub(crate) fn was_cut_off(job_id: &str) -> bool {
    cut_off_mark(job_id).exists()
}

/// When the hours of the host that cut the job off start again.
pub(crate) fn cut_off_until(job_id: &str) -> Option<Timestamp> {
    std::fs::read_to_string(cut_off_mark(job_id)).ok()?.trim().parse().ok()
}

pub(crate) fn clear_cut_off(job_id: &str) {
    let _ = std::fs::remove_file(cut_off_mark(job_id));
}

/// When the host's hours start again, if they ended within
/// [`CUT_OFF_WITHIN`] before `now` (DEV-998): hours shorter than that may
/// have opened and closed again within it.
pub(crate) fn hours_just_ended(host: &AgentHostConfig, now: Timestamp) -> Option<Timestamp> {
    let (zone, hours) = (host.time_zone().ok()?, host.host_hours().ok()?);
    let Window::Closed { opens } = window(hours, &zone, now) else {
        return None;
    };
    let mut at = now.checked_sub(CUT_OFF_WITHIN).ok()?;
    loop {
        match window(hours, &zone, at) {
            Window::Open { closes } => return (closes <= now).then_some(opens),
            Window::Closed { opens: next } if at < next && next <= now => at = next,
            _ => return None,
        }
    }
}

/// What a job that waits for its host's hours (DEV-998) does at `now`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostWait {
    /// Resume there: the host answers, or didn't within [`WAKE_FOR`] of its hours.
    Resume,
    /// Outside its hours: sleep until they start.
    Until(Timestamp),
    /// Within its hours, it doesn't answer yet: wake it and ask again.
    Wake,
}

/// The next step of a job that waits for its host: `answers` is whether
/// ssh gets through now, `opened` when the hours started while it waited.
/// A job the host cut off waits until its hours start again (`cut_off`,
/// from [`cut_off_until`]), also when the host answers before.
pub(crate) fn host_wait(host: &AgentHostConfig, now: Timestamp, answers: bool, opened: Option<Timestamp>, cut_off: Option<Timestamp>) -> HostWait {
    if let Some(opens) = cut_off.filter(|opens| now < *opens) {
        return HostWait::Until(opens);
    }
    let (Ok(zone), Ok(Some(hours))) = (host.time_zone(), host.host_hours()) else {
        return HostWait::Resume;
    };
    match window(Some(hours), &zone, now) {
        Window::Closed { opens } if !answers => HostWait::Until(opens),
        Window::Closed { .. } => HostWait::Resume,
        _ if answers => HostWait::Resume,
        _ if opened.and_then(|opened| opened.checked_add(WAKE_FOR).ok()).is_some_and(|until| now >= until) => HostWait::Resume,
        _ => HostWait::Wake,
    }
}

/// Whether a job taken over on the host waits for it (DEV-998): the host
/// has `hours`, so it may be off outside them or not up yet at their start.
pub(crate) fn scheduled(host: &AgentHostConfig) -> bool {
    matches!(host.host_hours(), Ok(Some(_)))
}

/// Whether a [`HostWatch`] asks the host at `at`, its last answer at
/// `answered`: in the hour after its hours, and once after that hour when
/// the last answer came within it, as the host may have gone between the
/// two. The time it went away when it doesn't answer: `at`, or the last
/// answer for that last ask.
pub(crate) fn watch_ask(host: &AgentHostConfig, at: Timestamp, answered: Option<Timestamp>) -> Option<Timestamp> {
    if hours_just_ended(host, at).is_some() {
        return Some(at);
    }
    answered.filter(|answered| hours_just_ended(host, *answered).is_some())
}

/// How often a [`HostWatch`] asks the host in the hour after its hours.
const WATCH_STEP: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(60) };

/// Watches a job's host in the hour after its hours end (DEV-998): the
/// first time ssh doesn't get through then (see [`watch_ask`]) is when the
/// host went away. A
/// runner may report the loss much later (T3 Code waits for an unreachable
/// environment), so the job judges the cut-off by this time, not by when
/// its runner ended. Stops when dropped.
pub(crate) struct HostWatch {
    lost: std::sync::Arc<Mutex<Option<Timestamp>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl HostWatch {
    /// `None` for a host without `hours`. `on_lost` gets the time once.
    pub fn start(host: &AgentHostConfig, on_lost: impl Fn(Timestamp) + Send + 'static) -> Option<Self> {
        host.host_hours().ok().flatten()?;
        let watch = Self { lost: std::sync::Arc::default(), stop: std::sync::Arc::default() };
        let (lost, stop, host) = (watch.lost.clone(), watch.stop.clone(), host.clone());
        std::thread::spawn(move || {
            let ssh = Ssh::new(&host.ssh);
            let mut answered = None;
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                let at = now();
                if let Some(went) = watch_ask(&host, at, answered) {
                    if ssh.run("true").is_ok() {
                        answered = Some(at);
                    } else if !stop.load(std::sync::atomic::Ordering::SeqCst) {
                        if let Ok(mut lost) = lost.lock() {
                            *lost = Some(went);
                        }
                        on_lost(went);
                        return;
                    }
                }
                std::thread::sleep(WATCH_STEP);
            }
        });
        Some(watch)
    }

    /// When the host went away after its hours, if it did.
    pub fn lost_at(&self) -> Option<Timestamp> {
        *self.lost.lock().ok()?
    }
}

impl Drop for HostWatch {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// How long a `t3` CLI call, here or over ssh on an agent host, may take: a
/// job's end work waits on it (DEV-969).
pub(crate) const CLI_TIMEOUT: Duration = Duration::from_secs(60);

/// `limit`, or for a test the milliseconds `LOTAR_TEST_T3_LIMIT_MS` sets: the
/// limits on T3 Code calls a job's end work makes (DEV-969).
pub(crate) fn t3_limit(limit: Duration) -> Duration {
    crate::services::agent_env::millis(crate::services::agent_env::TEST_T3_LIMIT_MS, limit)
}

/// `HH:MM` of `at` in the host's time zone.
pub(crate) fn host_clock(host: &AgentHostConfig, at: Timestamp) -> String {
    clock(at, &host.time_zone().unwrap_or(TimeZone::UTC))
}

/// The `t3` CLI on this machine, to compare versions and list environments.
#[derive(Debug, Clone)]
pub(crate) struct LocalT3 {
    pub program: PathBuf,
    /// What goes before each `t3` subcommand (`env t3`).
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl LocalT3 {
    fn run(&self, args: &[&str]) -> Result<String, String> {
        crate::storage::safety::check_no_storage_lock("t3");
        let mut command = Command::new(&self.program);
        command.args(&self.args).args(args).envs(self.env.iter().map(|(key, value)| (key, value)));
        let limit = t3_limit(CLI_TIMEOUT);
        let output = crate::utils::git::output_within(&mut command, limit).map_err(|err| match err.kind() {
            std::io::ErrorKind::TimedOut => {
                format!("`t3 {}` did not finish within {} and was stopped", args.join(" "), crate::services::text::duration_text(limit))
            }
            _ => format!("could not run {}: {err}", self.program.display()),
        })?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(format!("`t3 {}` failed: {}", args.join(" "), last_line(&String::from_utf8_lossy(&output.stderr)).unwrap_or("no error output")))
        }
    }
}

/// What a job needs of the host besides ssh.
#[derive(Debug, Clone)]
pub(crate) enum Check {
    /// A T3 Code thread: the host's `t3 --version` is this machine's and its
    /// environment is reachable. Only the `t3` runner asks for it.
    #[cfg_attr(all(not(feature = "t3"), not(test)), expect(dead_code, reason = "only the t3 runner checks a host for a thread"))]
    T3(LocalT3),
    /// A `claude` or `codex` agent over ssh (DEV-911): these programs are
    /// on the host's login PATH.
    Programs(Vec<String>),
}

impl Check {
    /// Tells the cached answers of a host apart.
    fn key(&self) -> String {
        match self {
            Self::T3(_) => "t3".to_string(),
            Self::Programs(programs) => programs.join(" "),
        }
    }

    pub fn run(&self, host: &AgentHostConfig) -> Probe {
        match self {
            Self::T3(local) => probe(host, local),
            Self::Programs(programs) => probe_programs(host, programs),
        }
    }
}

/// Ask the host: ssh gets through and has `programs` on its login PATH.
pub(crate) fn probe_programs(host: &AgentHostConfig, programs: &[String]) -> Probe {
    let names: Vec<String> = programs.iter().map(|program| quote(program)).collect();
    let script = format!("for p in {}; do command -v \"$p\" >/dev/null || {{ echo \"$p is not on its PATH\" >&2; exit 3; }}; done", names.join(" "));
    match Ssh::new(&host.ssh).run(&script) {
        Ok(_) => Probe::Ready,
        Err(err) if err.contains("doesn't answer") => Probe::Down(err),
        Err(err) => Probe::Refused(err),
    }
}

/// Ask the host: ssh gets through, its `t3 --version` is this machine's, and
/// this machine's T3 Code reaches its environment.
pub(crate) fn probe(host: &AgentHostConfig, local: &LocalT3) -> Probe {
    let ssh = Ssh::new(&host.ssh);
    let remote = match ssh.run("t3 --version") {
        Ok(output) => last_line(&output).unwrap_or_default().to_string(),
        Err(err) if err.contains("doesn't answer") => return Probe::Down(err),
        Err(err) => return Probe::Refused(format!("`t3 --version` failed there: {err}")),
    };
    let here = match local.run(&["--version"]) {
        Ok(output) => last_line(&output).unwrap_or_default().to_string(),
        Err(err) => return Probe::Refused(err),
    };
    if remote != here {
        return Probe::Refused(format!("it runs t3 {remote}, this machine {here}"));
    }
    match local.run(&["environment", "list", "--json"]) {
        Ok(listed) => environment_status(&listed, &host.t3_environment).map_or(Probe::Ready, Probe::Refused),
        Err(err) => Probe::Refused(err),
    }
}

/// Why the environment `wanted` (id or label) can't take a thread, from
/// `t3 environment list --json`; `None` when it is reachable.
pub(crate) fn environment_status(listed: &str, wanted: &str) -> Option<String> {
    let json = listed.lines().filter(|line| !line.contains(":ERROR:")).collect::<Vec<_>>().join("\n");
    let Ok(serde_json::Value::Array(links)) = serde_json::from_str::<serde_json::Value>(&json) else {
        return Some("`t3 environment list --json` printed no list".to_string());
    };
    let field = |link: &serde_json::Value, key: &str| link.get(key).and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
    let Some(link) = links.iter().find(|link| field(link, "environmentId") == wanted).or_else(|| links.iter().find(|link| field(link, "label") == wanted))
    else {
        return Some(format!("T3 Code has no linked environment {wanted}"));
    };
    let status = field(link, "status");
    (status != "reachable").then(|| format!("its T3 Code environment {wanted} is {status}"))
}

struct Asked {
    probe: Probe,
    at: Instant,
    /// Since when a background probe asks the host.
    asking: Option<Instant>,
}

static PROBES: LazyLock<Mutex<HashMap<String, Asked>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// When each host (its [`probe_key`]) last answered ready.
static LAST_SEEN: LazyLock<Mutex<HashMap<String, Timestamp>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// What the tests' fake hosts answer, by name, instead of ssh.
#[cfg(test)]
static TEST_PROBES: LazyLock<Mutex<HashMap<String, Probe>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The tests' agent hosts, by profile: a test's config can't name one, as
/// hosts come only from the home config, which tests ignore.
#[cfg(test)]
static TEST_HOSTS: LazyLock<Mutex<HashMap<String, (String, AgentHostConfig)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Run the profile's jobs on the host `name` in this test process.
#[cfg(test)]
pub(crate) fn fake_host(profile: &str, name: &str, host: AgentHostConfig) {
    if let Ok(mut hosts) = TEST_HOSTS.lock() {
        hosts.insert(profile.to_string(), (name.to_string(), host));
    }
}

/// Let the host `name` answer `probe` in this test process.
#[cfg(test)]
pub(crate) fn fake_probe(name: &str, probe: Probe) {
    if let Ok(mut probes) = TEST_PROBES.lock() {
        probes.insert(name.to_string(), probe);
    }
}

fn probe_key(name: &str, host: &AgentHostConfig) -> String {
    format!("{name}\u{0}{}\u{0}", host.ssh)
}

/// The last fresh reachability observation from placement, without asking the host.
pub fn observed_reachability(name: &str, host: &AgentHostConfig) -> Option<bool> {
    let prefix = probe_key(name, host);
    PROBES
        .lock()
        .ok()?
        .iter()
        .filter(|(key, asked)| key.starts_with(&prefix) && asked.at.elapsed() < PROBE_TTL)
        .filter_map(|(_, asked)| match asked.probe {
            Probe::Ready => Some((asked.at, true)),
            Probe::Down(_) => Some((asked.at, false)),
            Probe::Unknown | Probe::Refused(_) => None,
        })
        .max_by_key(|(at, _)| *at)
        .map(|(_, reachable)| reachable)
}

/// What the host last answered to `check`; asks it again in the background
/// once that answer is older than a minute.
pub(crate) fn cached_probe(name: &str, host: &AgentHostConfig, check: Result<Check, String>) -> Probe {
    #[cfg(test)]
    if let Some(probe) = TEST_PROBES.lock().ok().and_then(|probes| probes.get(name).cloned()) {
        return probe;
    }
    let check = match check {
        Ok(check) => check,
        Err(why) => return Probe::Refused(why),
    };
    let Ok(mut probes) = PROBES.lock() else {
        return Probe::Unknown;
    };
    let key = format!("{}{}", probe_key(name, host), check.key());
    let asked = probes.entry(key.clone()).or_insert(Asked { probe: Probe::Unknown, at: Instant::now(), asking: None });
    let stale = asked.probe == Probe::Unknown || asked.at.elapsed() >= PROBE_TTL;
    let answer = if asked.at.elapsed() >= PROBE_TTL + PROBE_GIVE_UP { Probe::Unknown } else { asked.probe.clone() };
    if stale && asked.asking.is_none_or(|since| since.elapsed() >= PROBE_GIVE_UP) {
        asked.asking = Some(Instant::now());
        let host = host.clone();
        let prefix = probe_key(name, &host);
        std::thread::spawn(move || {
            let probe = check.run(&host);
            record(prefix, key, probe);
        });
    }
    answer
}

#[cfg(all(test, unix))]
pub(super) fn prime_probe_cache(name: &str, host: &AgentHostConfig, check: &Check) {
    let key = format!("{}{}", probe_key(name, host), check.key());
    record(probe_key(name, host), key, check.run(host));
}

/// Keep what the host answered under `key`; a ready host was seen now,
/// under its `prefix` (DEV-1477).
fn record(prefix: String, key: String, probe: Probe) {
    if probe == Probe::Ready
        && let Ok(mut seen) = LAST_SEEN.lock()
    {
        seen.insert(prefix, Timestamp::now());
    }
    if let Ok(mut probes) = PROBES.lock() {
        probes.insert(key, Asked { probe, at: Instant::now(), asking: None });
    }
}

/// When the host last answered ready in this process (DEV-1477).
pub fn last_seen(name: &str, host: &AgentHostConfig) -> Option<Timestamp> {
    LAST_SEEN.lock().ok()?.get(&probe_key(name, host)).copied()
}

/// Forget what the host answered, so the next placement asks it again.
pub(crate) fn forget_probe(name: &str, host: &AgentHostConfig) {
    if let Ok(mut probes) = PROBES.lock() {
        let prefix = probe_key(name, host);
        probes.retain(|key, _| !key.starts_with(&prefix));
    }
}

/// Run the host's `wake` command, unless it ran within ten minutes (in any
/// process: the stamp file is shared). Never outside its hours.
pub(crate) fn wake(name: &str, host: &AgentHostConfig, now: Timestamp) -> bool {
    let Some(command) = host.wake.as_deref().map(str::trim).filter(|command| !command.is_empty()) else {
        return false;
    };
    if !within_hours(host, now) {
        return false;
    }
    let stamp = crate::services::agent_queue_service::queue_dir().join(format!("host-{}.woke", crate::services::text::safe_name(name, "-_", '_')));
    let recent = std::fs::metadata(&stamp).and_then(|meta| meta.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age < WAKE_EVERY));
    if recent {
        return false;
    }
    if let Some(parent) = stamp.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&stamp, now.to_string()).is_err() {
        return false;
    }
    let shell = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    let spawned = Command::new(shell).arg("-lc").arg(command).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    match spawned {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

/// A host a placement admitted a job to, with the definition it read: the
/// job launches with that, whatever a later placement or config edit reads
/// (DEV-978).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placement {
    pub name: String,
    pub host: AgentHostConfig,
}

/// This process's jobs that run on a host: job id to host name, with the
/// definition that admitted the job when a placement did.
static HOST_JOBS: LazyLock<Mutex<HashMap<String, HostJob>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// A job's host name, with the definition that admitted it.
type HostJob = (String, Option<AgentHostConfig>);

/// The job runs on the placement's host: it holds a slot there, none on the Mac.
pub(crate) fn assign(job_id: &str, placement: Placement) {
    if let Ok(mut jobs) = HOST_JOBS.lock() {
        jobs.insert(job_id.to_string(), (placement.name, Some(placement.host)));
    }
}

/// The job, resumed, runs on `host` again, as the config defines it now.
pub(crate) fn assign_resumed(job_id: &str, host: &str) {
    if let Ok(mut jobs) = HOST_JOBS.lock() {
        jobs.insert(job_id.to_string(), (host.to_string(), None));
    }
}

/// The job no longer runs on a host: it ended, or waits for the Mac.
pub(crate) fn release(job_id: &str) {
    if let Ok(mut jobs) = HOST_JOBS.lock() {
        jobs.remove(job_id);
    }
}

/// The host this process runs the job on.
pub(crate) fn job_host(job_id: &str) -> Option<String> {
    HOST_JOBS.lock().ok()?.get(job_id).map(|(name, _)| name.clone())
}

/// The host this process runs the job on, with the definition that
/// admitted it, if a placement did.
pub(crate) fn job_placement(job_id: &str) -> Option<HostJob> {
    HOST_JOBS.lock().ok()?.get(job_id).cloned()
}

/// Whether the job, of this process or another, runs on a host.
pub(crate) fn on_host(job_id: &str, others: &[crate::services::agent_active_jobs::ActiveJob]) -> bool {
    job_host(job_id).is_some() || others.iter().any(|job| job.job_id == job_id && job.host.is_some())
}

/// Queue entries placed on a host whose job doesn't exist yet: ticket to placement.
static RESERVED: LazyLock<Mutex<HashMap<String, Placement>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The queue placed the ticket's entry on a host; its job takes the slot as it starts.
pub(crate) fn reserve(ticket_id: &str, placement: Placement) {
    if let Ok(mut reserved) = RESERVED.lock() {
        reserved.insert(ticket_id.to_string(), placement);
    }
}

/// Where the queue placed the ticket's entry, once: its job starts now.
pub(crate) fn take_reserved(ticket_id: &str) -> Option<Placement> {
    RESERVED.lock().ok()?.remove(ticket_id)
}

/// The jobs on each host, in every process, with the entries placed there.
pub(crate) fn running_per_host(others: &[crate::services::agent_active_jobs::ActiveJob]) -> HashMap<String, usize> {
    let mut jobs: HashMap<String, String> = others.iter().filter_map(|job| Some((job.job_id.clone(), job.host.clone()?))).collect();
    if let Ok(own) = HOST_JOBS.lock() {
        jobs.extend(own.iter().map(|(job, (host, _))| (job.clone(), host.clone())));
    }
    if let Ok(reserved) = RESERVED.lock() {
        jobs.extend(reserved.iter().map(|(ticket, placement)| (format!("reserved:{ticket}"), placement.name.clone())));
    }
    let mut counts = HashMap::new();
    for host in jobs.into_values() {
        *counts.entry(host).or_insert(0) += 1;
    }
    counts
}

type ExpectedCache = HashMap<String, (Instant, SignedDuration)>;
static EXPECTED: LazyLock<Mutex<ExpectedCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The median of `durations`, else [`DEFAULT_EXPECTED`].
pub(crate) fn median(mut durations: Vec<SignedDuration>) -> SignedDuration {
    if durations.is_empty() {
        return DEFAULT_EXPECTED;
    }
    durations.sort();
    let middle = durations.len() / 2;
    if durations.len() % 2 == 1 { durations[middle] } else { (durations[middle - 1] + durations[middle]) / 2 }
}

/// How long the profile's jobs take: the median of its last ten finished
/// jobs, from the job logs; without any, [`DEFAULT_EXPECTED`].
pub(crate) fn expected_duration(tasks_dir: &Path, profile: &str, jobs: impl FnOnce() -> Vec<crate::services::agent_log_service::SavedJob>) -> SignedDuration {
    let key = format!("{}\u{0}{profile}", tasks_dir.display());
    if let Some((at, duration)) = EXPECTED.lock().ok().and_then(|cache| cache.get(&key).copied())
        && at.elapsed() < EXPECTED_TTL
    {
        return duration;
    }
    let mut finished: Vec<(String, SignedDuration)> = jobs()
        .into_iter()
        .filter(|job| job.header.agent_profile.as_deref().map(|name| name.trim_start_matches('@')) == Some(profile))
        .filter_map(|job| {
            let status = job.status?;
            if matches!(status.status.as_str(), "running" | "queued") {
                return None;
            }
            let start = crate::utils::time::parse_rfc3339(&job.header.created_at).ok()?;
            let end = crate::utils::time::parse_rfc3339(&status.at).ok()?;
            Some((status.at, end.duration_since(start).max(SignedDuration::ZERO)))
        })
        .collect();
    finished.sort_by(|a, b| b.0.cmp(&a.0));
    let duration = median(finished.into_iter().take(HISTORY).map(|(_, duration)| duration).collect());
    if let Ok(mut cache) = EXPECTED.lock() {
        cache.insert(key, (Instant::now(), duration));
    }
    duration
}

/// The host a job of `agent` (a profile) on the ticket may run on: the
/// profile's `host` and its config, from the ticket's project.
pub(crate) fn profile_host(tasks_dir: &Path, ticket_id: &str, agent: Option<&str>) -> Option<(String, AgentProfileDetail, String, AgentHostConfig)> {
    let profile = agent?.trim().trim_start_matches('@').to_string();
    if profile.is_empty() {
        return None;
    }
    let project = crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project);
    let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?;
    let detail = config.agent_profiles.get(&profile)?.clone();
    #[cfg(test)]
    if let Some((name, host)) = TEST_HOSTS.lock().ok().and_then(|hosts| hosts.get(&profile).cloned()) {
        return Some((profile, detail, name, host));
    }
    let host = detail.host.clone()?.trim().to_string();
    let host_config = config.agent_hosts.get(&host)?.clone();
    Some((profile, detail, host, host_config))
}

/// The repository of `tasks_dir`, by its folder name, when the host's
/// `repos` (DEV-977) doesn't list it; `None` when the host takes its jobs.
/// The repository is the Git root host setup uses (the tasks folder's
/// parent outside Git); an entry names it, the tasks folder or the folder
/// holding it. Relative entries start there too, as in the `repos` map.
fn refused_repo(host: &AgentHostConfig, tasks_dir: &Path) -> Option<String> {
    if host.repos.is_empty() {
        return None;
    }
    let canonical = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let tasks = canonical(tasks_dir);
    let holder = tasks.parent().map_or_else(|| tasks.clone(), Path::to_path_buf);
    let root = crate::utils::git::find_repo_root(&tasks).map_or_else(|| holder.clone(), |root| canonical(&root));
    let listed = host.repos.iter().any(|entry| {
        let entry = entry.trim();
        let path = crate::services::state_dir::expand_home(entry).unwrap_or_else(|| PathBuf::from(entry));
        let path = canonical(&if path.is_relative() { holder.join(path) } else { path });
        path == root || path == holder || path == tasks
    });
    (!listed).then(|| root.file_name().map_or_else(|| root.display().to_string(), |name| name.to_string_lossy().into_owned()))
}

/// Where a job of `agent` on the ticket may run now that the Mac is full
/// or held: `None` when its profile has no host; else the host, or why it
/// waits. With `may_wake`, a host that doesn't answer within its hours is
/// woken; without, the answer only says why it waits (DEV-978).
pub(crate) fn place(
    tasks_dir: &Path,
    ticket_id: &str,
    agent: Option<&str>,
    taken: &HashMap<String, usize>,
    jobs: impl FnOnce() -> Vec<crate::services::agent_log_service::SavedJob>,
    check: impl FnOnce(&AgentProfileDetail) -> Result<Check, String>,
    may_wake: bool,
) -> Option<Result<Placement, String>> {
    let (profile, detail, name, host) = profile_host(tasks_dir, ticket_id, agent)?;
    if let Some(repo) = refused_repo(&host, tasks_dir) {
        return Some(Err(format!("{name}: not for repository {repo}")));
    }
    let others = crate::services::agent_active_jobs::list(tasks_dir);
    let running = running_per_host(&others).get(&name).copied().unwrap_or(0) + taken.get(&name).copied().unwrap_or(0);
    let now = Timestamp::now();
    let expected = expected_duration(tasks_dir, &profile, jobs);
    let probe = if within_hours(&host, now) && running < host.max_jobs { cached_probe(&name, &host, check(&detail)) } else { Probe::Unknown };
    let decided = decide(&name, &host, running, &probe, now, expected);
    if may_wake && matches!(probe, Probe::Down(_)) && wake(&name, &host, now) {
        return Some(Err(format!("{name}: doesn't answer; woken at {}", clock(now, &host.time_zone().unwrap_or(TimeZone::UTC)))));
    }
    Some(decided.map(|()| Placement { name, host }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(hours: Option<&str>) -> AgentHostConfig {
        AgentHostConfig {
            ssh: "dyson".to_string(),
            t3_environment: "dyson".to_string(),
            max_jobs: 2,
            hours: hours.map(str::to_string),
            timezone: Some("America/Los_Angeles".to_string()),
            wake: None,
            repos: Vec::new(),
        }
    }

    #[test]
    fn a_ready_answer_marks_the_host_seen() {
        let host = AgentHostConfig { ssh: "seen-host".to_string(), ..host(None) };
        assert_eq!(last_seen("seen", &host), None);
        record(probe_key("seen", &host), format!("{}a", probe_key("seen", &host)), Probe::Down("off".to_string()));
        assert_eq!(last_seen("seen", &host), None, "a host that is down wasn't seen");
        let before = Timestamp::now();
        record(probe_key("seen", &host), format!("{}a", probe_key("seen", &host)), Probe::Ready);
        assert!(last_seen("seen", &host).is_some_and(|at| at >= before));
    }

    fn at(local: &str) -> Timestamp {
        let zone = TimeZone::get("America/Los_Angeles").unwrap_or(TimeZone::UTC);
        local.parse::<jiff::civil::DateTime>().ok().and_then(|time| time.to_zoned_datetime(zone).ok()).map_or(Timestamp::UNIX_EPOCH, |zoned| zoned.timestamp())
    }

    #[test]
    fn a_job_waits_outside_the_hours_and_says_until_when() {
        let decided = decide("dyson", &host(Some("09:00-21:00")), 0, &Probe::Ready, at("2026-11-26T22:30"), SignedDuration::from_mins(30));
        assert_eq!(decided, Err("dyson: quiet hours until 09:00".to_string()));
        let early = decide("dyson", &host(Some("09:00-21:00")), 0, &Probe::Ready, at("2026-11-26T07:00"), SignedDuration::from_mins(30));
        assert_eq!(early, Err("dyson: quiet hours until 09:00".to_string()));
    }

    #[test]
    fn a_job_that_would_end_past_the_window_stays_on_the_mac() {
        let host = host(Some("09:00-21:00"));
        let late = decide("dyson", &host, 0, &Probe::Ready, at("2026-11-26T20:15"), SignedDuration::from_mins(50));
        assert_eq!(late, Err("dyson: the job takes about 50 min, past 21:00".to_string()));
        assert_eq!(decide("dyson", &host, 0, &Probe::Ready, at("2026-11-26T20:15"), SignedDuration::from_mins(40)), Ok(()));
    }

    #[test]
    fn a_full_host_says_how_many_run() {
        let decided = decide("dyson", &host(None), 2, &Probe::Ready, at("2026-11-26T12:00"), SignedDuration::from_mins(10));
        assert_eq!(decided, Err("dyson: 2 of max_jobs 2 running".to_string()));
    }

    #[test]
    fn a_host_that_doesnt_answer_or_differs_keeps_the_job() {
        let now = at("2026-11-26T12:00");
        let short = SignedDuration::from_mins(10);
        assert_eq!(decide("dyson", &host(None), 0, &Probe::Unknown, now, short), Err("dyson: asking whether it answers".to_string()));
        let refused = Probe::Refused("it runs t3 0.1.12, this machine 0.1.13".to_string());
        assert_eq!(decide("dyson", &host(None), 0, &refused, now, short), Err("dyson: it runs t3 0.1.12, this machine 0.1.13".to_string()));
    }

    #[test]
    fn a_window_past_midnight_is_open_on_both_sides() {
        let zone = TimeZone::get("America/Los_Angeles").unwrap_or(TimeZone::UTC);
        let hours = HostHours::parse("22:00-06:00").ok();
        assert!(matches!(window(hours, &zone, at("2026-11-26T23:00")), Window::Open { closes } if closes == at("2026-11-27T06:00")));
        assert!(matches!(window(hours, &zone, at("2026-11-27T05:00")), Window::Open { closes } if closes == at("2026-11-27T06:00")));
        assert!(matches!(window(hours, &zone, at("2026-11-27T12:00")), Window::Closed { opens } if opens == at("2026-11-27T22:00")));
    }

    /// dyson powers off at 21:30, half an hour after its hours (DEV-998):
    /// a job it cut off waits for 09:00, wakes it, and resumes once it answers.
    #[test]
    fn a_host_cut_off_after_its_hours_waits_for_the_next_days_hours() {
        let dyson = host(Some("09:00-21:00"));
        let morning = at("2026-11-27T09:00");
        assert_eq!(hours_just_ended(&dyson, at("2026-11-26T21:30")), Some(morning));
        assert_eq!(hours_just_ended(&dyson, at("2026-11-26T21:59")), Some(morning), "within the hour after");
        assert_eq!(hours_just_ended(&dyson, at("2026-11-26T22:00")), None, "an hour or more after: the host went away for its own reasons");
        assert_eq!(hours_just_ended(&dyson, at("2026-11-26T20:30")), None, "within its hours");
        assert_eq!(hours_just_ended(&host(None), at("2026-11-26T21:30")), None, "no hours");
        // Hours shorter than the hour after them: what counts is when they closed.
        let short = host(Some("09:00-09:30"));
        assert_eq!(hours_just_ended(&short, at("2026-11-26T09:40")), Some(morning), "ten minutes after they closed");
        assert_eq!(hours_just_ended(&short, at("2026-11-26T10:29")), Some(morning));
        assert_eq!(hours_just_ended(&short, at("2026-11-26T10:30")), None, "an hour after they closed");
        assert_eq!(hours_just_ended(&short, at("2026-11-26T08:50")), None, "before they opened");

        assert_eq!(host_wait(&dyson, at("2026-11-26T21:31"), false, None, None), HostWait::Until(morning));
        assert_eq!(host_wait(&dyson, at("2026-11-27T03:00"), false, None, None), HostWait::Until(morning));
        assert_eq!(host_wait(&dyson, morning, false, Some(morning), None), HostWait::Wake);
        assert_eq!(host_wait(&dyson, at("2026-11-27T09:05"), true, Some(morning), None), HostWait::Resume);
        assert_eq!(host_wait(&dyson, at("2026-11-27T10:00"), false, Some(morning), None), HostWait::Resume, "gives up waking it after an hour");
        assert_eq!(host_wait(&dyson, at("2026-11-26T21:10"), true, None, None), HostWait::Resume, "still up after its hours");
        assert_eq!(host_wait(&host(None), at("2026-11-26T21:31"), false, None, None), HostWait::Resume, "no hours: no wait, no wake");
        // Cut off at 21:30, back at 22:00: it still waits for 09:00.
        assert_eq!(host_wait(&dyson, at("2026-11-26T22:00"), true, None, Some(morning)), HostWait::Until(morning), "back early");
        assert_eq!(host_wait(&dyson, at("2026-11-27T09:01"), true, None, Some(morning)), HostWait::Resume);
        assert!(scheduled(&dyson) && !scheduled(&host(None)), "a host without hours is never waited for");
        // The watch asks in the hour after the hours, and once after it when
        // the host last answered within it: it may have gone in between.
        let (last, after) = (at("2026-11-26T21:59"), at("2026-11-26T22:00"));
        assert_eq!(watch_ask(&dyson, last, None), Some(last));
        assert_eq!(watch_ask(&dyson, after, Some(last)), Some(last), "a loss between the last two asks counts");
        assert_eq!(watch_ask(&dyson, at("2026-11-26T22:01"), Some(after)), None, "it answered after the hour");
        assert_eq!(watch_ask(&dyson, after, None), None);
        assert_eq!(watch_ask(&dyson, at("2026-11-26T20:30"), None), None, "within its hours");
    }

    /// DEV-977: a host with `repos` takes only the jobs of the repositories it lists.
    #[test]
    fn a_host_limited_to_repos_refuses_the_others() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (lotar, local) = (dir.path().join("lotar"), dir.path().join("local"));
        for repo in [&lotar, &local] {
            std::fs::create_dir_all(repo.join(".tasks")).expect("tasks dir");
        }
        let any = host(None);
        assert_eq!(refused_repo(&any, &local.join(".tasks")), None, "no list: any repository");
        let limited = AgentHostConfig { repos: vec![lotar.display().to_string()], ..host(None) };
        assert_eq!(refused_repo(&limited, &lotar.join(".tasks")), None);
        assert_eq!(refused_repo(&limited, &local.join(".tasks")), Some("local".to_string()));
        let by_tasks_dir = AgentHostConfig { repos: vec![local.join(".tasks").display().to_string()], ..host(None) };
        assert_eq!(refused_repo(&by_tasks_dir, &local.join(".tasks")), None, "a tasks folder names its repository too");
    }

    /// DEV-977 review: a relative entry starts at the folder holding the tasks
    /// folder, not the working directory, and the repository is its Git root.
    #[test]
    fn host_repos_match_the_git_root_and_relative_entries_start_at_the_tasks_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("lotar");
        let tasks = repo.join("sub/.tasks");
        std::fs::create_dir_all(&tasks).expect("tasks dir");
        std::fs::create_dir_all(repo.join(".git")).expect("git dir");
        let by_root = AgentHostConfig { repos: vec![repo.display().to_string()], ..host(None) };
        assert_eq!(refused_repo(&by_root, &tasks), None, "the Git root names a nested tasks folder's repository");
        let relative = AgentHostConfig { repos: vec!["./".to_string()], ..host(None) };
        assert_eq!(refused_repo(&relative, &tasks), None, "./ is the folder holding the tasks folder");
        let other = AgentHostConfig { repos: vec!["../../other".to_string()], ..host(None) };
        assert_eq!(refused_repo(&other, &tasks), Some("lotar".to_string()), "named by its Git root");
    }

    #[test]
    fn hours_parse_only_as_hh_mm_ranges() {
        assert_eq!(HostHours::parse("09:00-21:00"), Ok(HostHours { start: 540, end: 1260 }));
        assert_eq!(HostHours::parse("00:00-24:00"), Ok(HostHours { start: 0, end: 1440 }));
        assert!(HostHours::parse("9-21").is_err());
        assert!(HostHours::parse("09:00-09:00").is_err());
        assert!(HostHours::parse("09:61-10:00").is_err());
    }

    #[test]
    fn the_expected_duration_is_the_median_else_an_hour() {
        assert_eq!(median(Vec::new()), DEFAULT_EXPECTED);
        assert_eq!(median(vec![SignedDuration::from_mins(30), SignedDuration::from_mins(10), SignedDuration::from_mins(20)]), SignedDuration::from_mins(20));
        assert_eq!(median(vec![SignedDuration::from_mins(10), SignedDuration::from_mins(20)]), SignedDuration::from_mins(15));
    }

    #[test]
    fn the_environment_must_be_reachable() {
        let listed = r#"[{"environmentId":"df0b","label":"dyson","status":"unreachable"},{"environmentId":"aa","label":"other","status":"reachable"}]"#;
        assert_eq!(environment_status(listed, "dyson"), Some("its T3 Code environment dyson is unreachable".to_string()));
        assert_eq!(environment_status(listed, "aa"), None);
        assert_eq!(environment_status(listed, "nope"), Some("T3 Code has no linked environment nope".to_string()));
    }

    /// The host's `wake` runs once per ten minutes within its hours, never outside.
    #[test]
    fn wake_runs_within_hours_and_at_most_every_ten_minutes() {
        let dir = tempfile::tempdir().expect("tempdir");
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue"));
            std::env::set_var("SHELL", "/bin/sh");
        }
        let woke = dir.path().join("woke");
        let mut dyson = host(Some("09:00-21:00"));
        dyson.wake = Some(format!("echo woke >> {}", woke.display()));
        assert!(!wake("dyson", &dyson, at("2026-11-26T22:00")), "quiet hours");
        assert!(wake("dyson", &dyson, at("2026-11-26T10:00")));
        assert!(!wake("dyson", &dyson, at("2026-11-26T10:05")), "within ten minutes");
        let started = Instant::now();
        // The shell makes the file before `echo` writes it.
        while std::fs::read_to_string(&woke).ok().as_deref() != Some("woke\n") && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(std::fs::read_to_string(&woke).ok().as_deref(), Some("woke\n"));
        assert!(!wake("nyx", &host(None), at("2026-11-26T10:00")), "a host without wake");
    }

    #[cfg(unix)]
    /// The fake ssh: `t3 --version` prints `remote`; without one, or for
    /// another command, it doesn't connect (exit 255).
    fn fake_ssh(dir: &Path, remote: Option<&str>) -> LocalT3 {
        use std::os::unix::fs::PermissionsExt as _;
        let write = |name: &str, text: String| {
            let path = dir.join(name);
            std::fs::write(&path, text).expect("script");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            path
        };
        let answer = remote.map_or_else(|| "echo 'connect: down' >&2; exit 255".to_string(), |remote| format!("echo {remote}"));
        let ssh = write("ssh", format!("#!/bin/sh\ncase \"$*\" in *\"t3 --version\"*) {answer} ;; *) echo 'connect: down' >&2; exit 255 ;; esac\n"));
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_SSH", ssh) };
        let t3 = write("t3", "#!/bin/sh\ncase \"$1\" in --version) echo 0.1.13 ;; *) echo '[{\"environmentId\":\"df0b\",\"label\":\"dyson\",\"status\":\"reachable\"}]' ;; esac\n".to_string());
        LocalT3 { program: t3, args: Vec::new(), env: Vec::new() }
    }

    #[cfg(unix)]
    #[test]
    fn the_probe_compares_t3_versions_and_sees_a_host_that_is_down() {
        let dir = tempfile::tempdir().expect("tempdir");
        let local = fake_ssh(dir.path(), Some("0.1.13"));
        assert_eq!(probe(&host(None), &local), Probe::Ready);
        let local = fake_ssh(dir.path(), Some("0.1.12"));
        assert_eq!(probe(&host(None), &local), Probe::Refused("it runs t3 0.1.12, this machine 0.1.13".to_string()));
        let local = fake_ssh(dir.path(), None);
        assert_eq!(probe(&host(None), &local), Probe::Down("dyson doesn't answer over ssh: connect: down".to_string()));
    }

    #[cfg(unix)]
    /// DEV-911: a claude/codex job needs its programs there, not T3 Code.
    #[test]
    fn the_probe_of_a_headless_agent_looks_for_its_programs() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let ssh = dir.path().join("ssh");
        // Runs the script here, with only `python3` and `claude` on PATH.
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        for program in ["python3", "claude"] {
            std::fs::write(bin.join(program), "#!/bin/sh\n").expect("program");
            std::fs::set_permissions(bin.join(program), std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let fake = format!("#!/bin/sh\nfor last; do :; done\nPATH={} exec /bin/sh -c \"/bin/sh -c ${{last#sh -lc }}\"\n", bin.display());
        std::fs::write(&ssh, fake).expect("ssh");
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_SSH", &ssh) };
        let programs = |list: &[&str]| Check::Programs(list.iter().map(|program| (*program).to_string()).collect());
        assert_eq!(programs(&["python3", "claude"]).run(&host(None)), Probe::Ready);
        assert_eq!(programs(&["python3", "codex"]).run(&host(None)), Probe::Refused("codex is not on its PATH".to_string()));
    }

    #[cfg(unix)]
    /// DEV-1197: a host that takes the connection and hangs counts as one
    /// that doesn't answer once the limit passes, and so does a local `t3`
    /// that hangs: the probe ends, and the cache asks again.
    #[test]
    fn hung_ssh_and_t3_calls_end_at_their_limit() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let hang = dir.path().join("hang");
        std::fs::write(&hang, "#!/bin/sh\nexec sleep 600\n").expect("script");
        std::fs::set_permissions(&hang, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_SSH", &hang);
            std::env::set_var("LOTAR_TEST_T3_LIMIT_MS", "300");
        }
        let started = Instant::now();
        let err = Ssh::new("dyson").run("t3 thread list").expect_err("stopped");
        assert!(err.starts_with("dyson doesn't answer over ssh: nothing within"), "{err}");
        let local = fake_ssh(dir.path(), Some("0.1.13"));
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_SSH", &hang) };
        let down = probe(&host(None), &local);
        assert!(matches!(&down, Probe::Down(why) if why.contains("nothing within")), "{down:?}");
        let hung_t3 = LocalT3 { program: hang.clone(), ..fake_ssh(dir.path(), Some("0.1.13")) };
        let refused = probe(&host(None), &hung_t3);
        assert!(matches!(&refused, Probe::Refused(why) if why.contains("did not finish within")), "{refused:?}");
        assert!(started.elapsed() < Duration::from_secs(20), "took {:?}", started.elapsed());
    }

    #[cfg(unix)]
    /// DEV-1197: a probe that never came back doesn't keep the host's last
    /// answer for good: past the give-up time the cache asks again, and an
    /// answer that old no longer counts.
    #[test]
    fn a_hung_probe_expires() {
        let dir = tempfile::tempdir().expect("tempdir");
        let local = fake_ssh(dir.path(), None);
        let (name, host) = ("hung", host(None));
        let check = Check::T3(local);
        let key = format!("{}{}", probe_key(name, &host), check.key());
        let long_ago = Instant::now().checked_sub(PROBE_TTL + PROBE_GIVE_UP).expect("an uptime past the limits");
        PROBES.lock().expect("cache").insert(key.clone(), Asked { probe: Probe::Ready, at: long_ago, asking: Some(long_ago) });
        assert_eq!(cached_probe(name, &host, Ok(check.clone())), Probe::Unknown, "a Ready this old no longer counts");
        let started = Instant::now();
        while !matches!(PROBES.lock().expect("cache").get(&key).map(|asked| asked.probe.clone()), Some(Probe::Down(_))) {
            assert!(started.elapsed() < Duration::from_secs(10), "the cache asked the host again");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(matches!(cached_probe(name, &host, Ok(check)), Probe::Down(_)));
    }

    #[test]
    fn scripts_are_quoted_for_the_remote_shell() {
        assert_eq!(quote("it's"), r"'it'\''s'");
    }
}
