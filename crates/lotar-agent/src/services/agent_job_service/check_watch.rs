//! The limits of a merge's checks (DEV-1153, DEV-1161, DEV-1190): a check
//! that runs past `LOTAR_CHECK_LOCK_MAX` or makes no CPU progress for
//! `LOTAR_CHECK_LOCK_STALL` is ended with its process tree. They hold for
//! every build: a check under the check gate ([`super::check_gate`]), each
//! check of lotar's own merge round, a merge's install and a finding check.
//! Each try of the merge's push has them too (DEV-2228), with at least
//! [`PUSH_STALL`]. A watch that runs under a held gate puts how long it held
//! and since when the check made no progress in the holder's line, so waiters
//! can tell.

use crate::errors::AgentResult;
use crate::services::check_gate::HolderLine;
use crate::services::text::duration_text;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

/// How long a check may run under the check gate (DEV-1153): minutes, or with `s`, `m` or `h`; `0` without a limit.
pub(super) const MAX_ENV: &str = "LOTAR_CHECK_LOCK_MAX";
/// How long a check may run without CPU progress, read as [`MAX_ENV`].
pub(super) const STALL_ENV: &str = "LOTAR_CHECK_LOCK_STALL";
/// [`MAX_ENV`] when unset: well above a full suite.
pub(super) const MAX: Duration = Duration::from_secs(90 * 60);
/// [`STALL_ENV`] when unset.
const STALL: Duration = Duration::from_secs(10 * 60);
/// The least stall time of a merge's push (DEV-2228): a slow upload uses
/// hardly any CPU.
const PUSH_STALL: Duration = crate::utils::git::GIT_LONG_TIMEOUT;
/// How often a holder looks at its check's CPU time.
const SAMPLE: Duration = Duration::from_secs(10);
/// The exit code of a check its limits ended, as `timeout(1)`'s.
pub(super) const ENDED: i32 = 124;

/// The signal (SIGTERM, SIGINT, SIGHUP) `lotar agent check-lock` got, `0`
/// while none came (DEV-1188).
static SIGNALLED: AtomicI32 = AtomicI32::new(0);

#[cfg(unix)]
extern "C" fn on_signal(signal: libc::c_int) {
    SIGNALLED.store(signal, Ordering::SeqCst);
}

/// Note SIGTERM, SIGINT and SIGHUP instead of dying of them (DEV-1188), so
/// [`run_in`] ends the check's process group and frees the gate first: a
/// harness timeout or a closed terminal would leave the check running
/// without the gate. SIGKILL can't be caught.
pub(crate) fn catch_signals() {
    #[cfg(unix)]
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let handler: extern "C" fn(libc::c_int) = on_signal;
        // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
}

/// The signal caught by [`catch_signals`], if one came.
pub(super) fn signalled() -> Option<i32> {
    Some(SIGNALLED.load(Ordering::SeqCst)).filter(|signal| *signal != 0)
}

/// How long a check may run (DEV-1153): past `max`, or without
/// CPU progress for `stall`, it is ended; `None` sets no such limit.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(super) max: Option<Duration>,
    pub(super) stall: Option<Duration>,
    /// How often the check's CPU time is read.
    pub(super) every: Duration,
}

impl Limits {
    /// `LOTAR_CHECK_LOCK_MAX` and `LOTAR_CHECK_LOCK_STALL`, else [`MAX`] and [`STALL`].
    pub(crate) fn from_env() -> Self {
        let read = |name: &str, default: Duration| std::env::var(name).ok().and_then(|value| limit(&value)).unwrap_or(Some(default));
        Self { max: read(MAX_ENV, MAX), stall: read(STALL_ENV, STALL), every: SAMPLE }
    }

    /// [`Limits::from_env`] for one try of a merge's push, which may go at
    /// least [`PUSH_STALL`] without CPU progress.
    pub(super) fn for_push() -> Self {
        Self::from_env().with_push_stall()
    }

    fn with_push_stall(self) -> Self {
        Self { stall: self.stall.map(|stall| stall.max(PUSH_STALL)), ..self }
    }

    /// A check's limits, looked at every `every`.
    #[cfg(test)]
    pub(super) fn new(max: Option<Duration>, stall: Option<Duration>, every: Duration) -> Self {
        Self { max, stall, every }
    }
}

/// A limit's setting: minutes, or a number with `s`, `m` or `h`; `0` is no
/// limit (`Some(None)`); `None` when it doesn't read as one.
pub(super) fn limit(value: &str) -> Option<Option<Duration>> {
    let value = value.trim();
    let (number, unit) = match value.char_indices().last()? {
        (at, 's') => (&value[..at], 1),
        (at, 'm') => (&value[..at], 60),
        (at, 'h') => (&value[..at], 3600),
        _ => (value, 60),
    };
    let secs: u64 = number.trim().parse().ok()?;
    Some((secs > 0).then(|| Duration::from_secs(secs.saturating_mul(unit))))
}

/// What a check's CPU time since its last progress says.
struct Progress {
    /// When the check last gained [`Limits::stall`] / 100 of CPU time.
    at: Instant,
    at_wall: jiff::Timestamp,
    /// Its process tree's CPU time then, in ms.
    cpu: u64,
}

/// The compile cache's client: cargo runs every rustc through it
/// (`rustc-wrapper`), and its server, a daemon outside the check's process
/// tree, runs the cacheable compiles (DEV-1189).
pub(super) const CACHE_CLIENT: &str = "sccache";

/// Xcode's command line. macOS, not `xcodebuild`, starts the app its tests run
/// in, so that app is no process below the check (DEV-2332).
pub(super) const XCODEBUILD: &str = "xcodebuild";

/// Where Xcode builds without `-derivedDataPath`, below the home folder.
const DERIVED_DATA: &str = "Library/Developer/Xcode/DerivedData";

/// The folders the `xcodebuild` run as `args` in `cwd` builds its tests into:
/// below its `-derivedDataPath`, else below the folders of `derived_data`
/// whose `info.plist` names its project.
fn xcode_products(args: &[std::ffi::OsString], cwd: &Path, derived_data: &Path) -> Vec<String> {
    let flag = |name: &str| args.windows(2).find(|pair| pair[0] == name).map(|pair| cwd.join(&pair[1]));
    let folders = flag("-derivedDataPath").map_or_else(
        || {
            // Neither: the project, or the Swift package, in the folder it runs in.
            let project = flag("-workspace").or_else(|| flag("-project")).unwrap_or_else(|| cwd.to_path_buf());
            let projects = spellings(&project);
            let folders = std::fs::read_dir(derived_data).into_iter().flatten().flatten().map(|entry| entry.path());
            folders
                .filter(|folder| {
                    workspace_path(folder).is_some_and(|built| projects.iter().any(|project| built == *project || built.parent() == Some(project)))
                })
                .collect()
        },
        |folder| vec![folder],
    );
    folders.iter().flat_map(|folder| spellings(folder)).map(|folder| format!("{}/Build/Products/", folder.display())).collect()
}

/// `path` as given and as resolved, without the `/private` macOS resolves
/// `/tmp` and `/var` to.
fn spellings(path: &Path) -> Vec<PathBuf> {
    // Its components leave out each `.`, which a process's own path doesn't have.
    let plain = |path: &Path| match path.strip_prefix("/private") {
        Ok(rest) => Path::new("/").join(rest).components().collect::<PathBuf>(),
        Err(_) => path.components().collect(),
    };
    let mut found = vec![plain(path)];
    found.extend(path.canonicalize().map(|path| plain(&path)));
    found.dedup();
    found
}

/// The project a folder of Xcode's derived data belongs to.
fn workspace_path(folder: &Path) -> Option<PathBuf> {
    let plist = std::fs::read_to_string(folder.join("info.plist")).ok()?;
    let (_, value) = plist.split_once("<key>WorkspacePath</key>")?;
    let (path, _) = value.split_once("<string>")?.1.split_once("</string>")?;
    spellings(Path::new(path)).into_iter().next()
}

/// What a check's process tree shows of its progress.
struct Tree {
    /// The CPU time of its processes, in ms.
    cpu: u64,
    /// Whether one of them waits on the compile cache's server, which
    /// compiles for it.
    compiling: bool,
}

/// `root` and every process below it in `system`'s process list, `root` first.
fn tree_pids(system: &sysinfo::System, root: u32) -> Vec<sysinfo::Pid> {
    let mut tree = vec![sysinfo::Pid::from_u32(root)];
    add_below(system, &mut tree, 0);
    tree
}

/// Add every process below those of `tree` from its `found`th on.
fn add_below(system: &sysinfo::System, tree: &mut Vec<sysinfo::Pid>, mut found: usize) {
    while found < tree.len() {
        let parent = tree[found];
        found += 1;
        let below: Vec<_> =
            system.processes().iter().filter(|(pid, process)| process.parent() == Some(parent) && !tree.contains(pid)).map(|(pid, _)| *pid).collect();
        tree.extend(below);
    }
}

/// Add the test hosts of each [`XCODEBUILD`] in `tree`, with every process
/// below them: those that started since it did and whose command line or
/// environment names a folder it builds into. An app is run from there; a
/// simulator's app and Xcode's `xctest` get it in `DYLD_FRAMEWORK_PATH`.
fn add_xcode_test_hosts(system: &mut sysinfo::System, tree: &mut Vec<sysinfo::Pid>) {
    let xcodebuilds: Vec<_> = tree.iter().copied().filter(|pid| system.process(*pid).is_some_and(|process| process.name() == XCODEBUILD)).collect();
    let Some(since) = xcodebuilds.iter().filter_map(|pid| system.process(*pid)).map(sysinfo::Process::start_time).min() else { return };
    let recent: Vec<_> = system.processes().iter().filter(|(_, process)| process.start_time() >= since).map(|(pid, _)| *pid).collect();
    let always = sysinfo::UpdateKind::Always;
    let details = sysinfo::ProcessRefreshKind::nothing().with_cmd(always).with_environ(always).with_cwd(always);
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::Some(&recent), false, details);
    let derived_data = dirs::home_dir().unwrap_or_default().join(DERIVED_DATA);
    let found = tree.len();
    for xcodebuild in xcodebuilds.iter().filter_map(|pid| system.process(*pid)) {
        let Some(cwd) = xcodebuild.cwd() else { continue };
        let products = xcode_products(xcodebuild.cmd(), cwd, &derived_data);
        let names_products = |text: &std::ffi::OsString| products.iter().any(|folder| text.to_string_lossy().contains(folder.as_str()));
        for process in recent.iter().filter_map(|pid| system.process(*pid)) {
            let hosts = process.start_time() >= xcodebuild.start_time() && process.cmd().iter().chain(process.environ()).any(names_products);
            if hosts && !tree.contains(&process.pid()) {
                tree.push(process.pid());
            }
        }
    }
    add_below(system, tree, found);
}

/// The pids of `root` and every process below it now; none without a process list.
#[cfg(feature = "machine")]
pub(super) fn process_tree_pids(root: u32) -> Vec<u32> {
    let Ok(mut system) = sysinfo::System::new() else { return Vec::new() };
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, sysinfo::ProcessRefreshKind::nothing());
    tree_pids(&system, root).into_iter().map(sysinfo::Pid::as_u32).collect()
}

/// The CPU time of `root` and every process below it, with that of the
/// children they waited for: a check that runs one short process after
/// another spends its CPU in processes no sample sees (DEV-1322). The test
/// hosts of an `xcodebuild` below `root` count too (DEV-2332). Also
/// whether one of them is a [`CACHE_CLIENT`]; `None` without a process list.
fn process_tree(system: &mut sysinfo::System, root: u32) -> Option<Tree> {
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, sysinfo::ProcessRefreshKind::nothing().with_cpu());
    let mut tree = tree_pids(system, root);
    system.process(tree[0])?;
    add_xcode_test_hosts(system, &mut tree);
    let processes: Vec<_> = tree.iter().filter_map(|pid| system.process(*pid)).collect();
    Some(Tree {
        cpu: processes.iter().map(|process| process.accumulated_cpu_time() + exited_children_cpu(process.pid().as_u32())).sum(),
        compiling: processes.iter().skip(1).any(|process| process.name() == CACHE_CLIENT),
    })
}

/// The CPU time, in ms, of the exited children `pid` waited for, theirs included.
#[cfg(target_os = "macos")]
fn exited_children_cpu(pid: u32) -> u64 {
    static TIMEBASE: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    let (numer, denom) = *TIMEBASE.get_or_init(|| {
        let mut info = mach2::mach_time::mach_timebase_info::default();
        // SAFETY: `info` is a valid, writable timebase struct.
        let ok = unsafe { mach2::mach_time::mach_timebase_info(&mut info) } == mach2::kern_return::KERN_SUCCESS;
        if ok && info.denom > 0 { (u64::from(info.numer), u64::from(info.denom)) } else { (1, 1) }
    });
    let Ok(pid) = libc::c_int::try_from(pid) else { return 0 };
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `info` has room for the RUSAGE_INFO_V2 flavour the call writes.
    if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast()) } != 0 {
        return 0;
    }
    // SAFETY: the call succeeded and filled `info`.
    let info = unsafe { info.assume_init() };
    // In Mach ticks, not ns, on Apple silicon.
    let ticks = u128::from(info.ri_child_user_time) + u128::from(info.ri_child_system_time);
    u64::try_from(ticks * u128::from(numer) / u128::from(denom) / 1_000_000).unwrap_or(u64::MAX)
}

/// The CPU time, in ms, of the exited children `pid` waited for, theirs
/// included: `cutime` and `cstime` in `/proc/<pid>/stat`.
#[cfg(target_os = "linux")]
fn exited_children_cpu(pid: u32) -> u64 {
    // SAFETY: sysconf only reads a configuration value.
    let hz = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).unwrap_or(0).max(1);
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return 0 };
    // The fields after the command name, which may hold spaces, start at the 3rd (state).
    let Some((_, fields)) = stat.rsplit_once(')') else { return 0 };
    let ticks: u64 = fields.split_whitespace().skip(13).take(2).filter_map(|field| field.parse::<u64>().ok()).sum();
    ticks.saturating_mul(1000) / hz
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exited_children_cpu(_pid: u32) -> u64 {
    0
}

/// Run `command` with `env` (a held gate's line: `line`). Past `limits` the
/// command and every process below it are killed and it exits with
/// [`ENDED`] (DEV-1153). It runs in a process group of its own; a signal
/// [`catch_signals`] caught kills that group and every process below the
/// command, and it exits with 128 + the signal (DEV-1188).
pub(crate) fn run_in(line: Option<HolderLine>, env: &[(&str, &str)], command: &[String], limits: Limits, progress: impl Fn(&str)) -> AgentResult<i32> {
    let (program, args) = command.split_first().ok_or("Name the command after `--`")?;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).envs(env.iter().copied());
    let mut child = crate::utils::git::spawn_in_process_group(&mut cmd).map_err(|err| format!("`{program}` could not run: {err}"))?;
    let mut watch = Watch::new(limits, line);
    let status = 'run: loop {
        let waited = Instant::now();
        while waited.elapsed() < limits.every {
            if let Some(status) = child.try_wait().map_err(|err| format!("`{program}` could not be waited for: {err}"))? {
                return Ok(exit_code(status));
            }
            if let Some(signal) = signalled() {
                crate::utils::git::kill_process_group(&mut child);
                progress(&format!("Ended the check `{}`: lotar got signal {signal}", command.join(" ")));
                break 'run 128 + signal;
            }
            std::thread::sleep(limits.every.min(Duration::from_millis(50)));
        }
        if let Some(ended) = watch.check(child.id()) {
            crate::utils::git::kill_process_group(&mut child);
            progress(&format!("Ended the check `{}` {ended}", command.join(" ")));
            break ENDED;
        }
    };
    Ok(status)
}

/// The limits of a hold of the check gate (DEV-1153, DEV-1161): looked at every
/// [`Limits::every`], it says when the hold ran past [`Limits::max`], counted
/// from the watch's start across every check it watches (DEV-1190), or the
/// check it looks at made no CPU progress for [`Limits::stall`], counted per
/// check; under a held gate it puts how long it was held and since when the check made
/// no progress in the holder's line, so waiters can tell.
pub(super) struct Watch {
    limits: Limits,
    system: Option<sysinfo::System>,
    started: Instant,
    /// The check last looked at, and its progress.
    pid: Option<u32>,
    last: Progress,
    /// The line a held gate answers its waiters with.
    line: Option<HolderLine>,
    /// What the ending says the watched run held.
    held: &'static str,
}

impl Watch {
    /// Watch the checks that run under a held gate (`line`; `None`: a gate held above, or none).
    pub(super) fn new(limits: Limits, line: Option<HolderLine>) -> Self {
        let started = Instant::now();
        Self {
            limits,
            system: sysinfo::System::new().ok(),
            started,
            pid: None,
            last: Progress { at: started, at_wall: jiff::Timestamp::now(), cpu: 0 },
            line,
            held: ", which held the machine's check lock",
        }
    }

    /// Watch a step that holds no gate, such as a merge's install (DEV-1190).
    pub(super) fn without_lock(limits: Limits) -> Self {
        Self { held: "", ..Self::new(limits, None) }
    }

    /// How often [`Watch::check`] is to be called.
    pub(super) fn every(&self) -> Duration {
        self.limits.every
    }

    /// Leave the last `time` out of both limits: the watched process waited
    /// for the check lock (DEV-1673).
    pub(super) fn skip(&mut self, time: Duration) {
        self.started += time;
        self.last.at += time;
        self.last.at_wall += time;
    }

    /// Look at the check whose root process is `pid` (another than last
    /// time starts its stall clock): `Some("after <N>, which held the
    /// machine's check lock: <why>")` when it is to be ended.
    pub(super) fn check(&mut self, pid: u32) -> Option<String> {
        let held = self.started.elapsed();
        if self.pid != Some(pid) {
            self.pid = Some(pid);
            self.last = Progress { at: Instant::now(), at_wall: jiff::Timestamp::now(), cpu: 0 };
        }
        if let Some(stall) = self.limits.stall {
            let last = &mut self.last;
            match self.system.as_mut().and_then(|system| process_tree(system, pid)) {
                // A process of the check ended and took its CPU time along.
                Some(tree) if !tree.compiling && tree.cpu < last.cpu => last.cpu = tree.cpu,
                Some(tree) if !tree.compiling && u128::from(tree.cpu - last.cpu) < (stall / 100).as_millis() => {}
                // Progress, compiles in the cache's server, or no process
                // list to tell: no stall.
                tree => *last = Progress { at: Instant::now(), at_wall: jiff::Timestamp::now(), cpu: tree.map_or(last.cpu, |tree| tree.cpu) },
            }
        }
        let idle = self.last.at.elapsed();
        let since = format!("no CPU progress since {}", self.last.at_wall.strftime("%H:%M UTC"));
        let reason = match (self.limits.max, self.limits.stall) {
            (Some(max), _) if held >= max => Some(format!("it ran past {MAX_ENV} ({})", duration_text(max))),
            (_, Some(stall)) if idle >= stall => Some(format!("{since} ({STALL_ENV}: {})", duration_text(stall))),
            _ => None,
        };
        if let Some(line) = &self.line {
            let mut notes = Vec::new();
            if held >= Duration::from_secs(60) {
                notes.push(format!("held {}", duration_text(held)));
            }
            if self.limits.stall.is_some_and(|stall| idle >= stall / 2) {
                notes.push(since);
            }
            line.answer(&notes);
        }
        reason.map(|reason| format!("after {}{}: {reason}", duration_text(held), self.held))
    }
}

/// A finished command's exit code: 128 + the signal that ended it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status);
    #[cfg(not(unix))]
    let signal: Option<i32> = None;
    status.code().or(signal.map(|signal| 128 + signal)).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DEV-1322: a check that runs one short process after another, each
    /// gone before the next sample, makes progress.
    #[cfg(unix)]
    #[test]
    fn a_check_counts_the_cpu_of_children_that_exited_between_two_samples() {
        let dir = tempfile::tempdir().expect("dir");
        let done = dir.path().join("done");
        let busy = "i=0; while [ $i -lt 200000 ]; do i=$((i + 1)); done";
        // Not `exec sleep`: an exec drops the children's CPU time on macOS.
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", &format!("for n in 1 2 3; do sh -c '{busy}'; done; touch '{}'; sleep 60", done.display())]);
        let mut check = crate::utils::git::spawn_in_process_group(&mut cmd).expect("the check started");
        let limits = Limits { stall: Some(Duration::from_secs(5)), ..Limits::new(None, None, Duration::from_millis(50)) };
        let mut watch = Watch::without_lock(limits);
        assert_eq!(watch.check(check.id()), None);
        let deadline = Instant::now() + Duration::from_secs(120);
        while !done.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let before = watch.last.at;
        let ended = watch.check(check.id());
        crate::utils::git::kill_process_group(&mut check);
        assert!(done.exists(), "the check's children finished");
        assert_eq!(ended, None);
        assert!(watch.last.cpu >= 50, "the children's CPU counts: {} ms", watch.last.cpu);
        assert!(watch.last.at > before, "the children's CPU is progress");
    }

    /// DEV-2332: macOS starts the test host of `xcodebuild test`, outside the
    /// check's process tree; its CPU time is the check's while the
    /// `xcodebuild` that built it runs below the check.
    #[cfg(unix)]
    #[test]
    fn a_check_counts_the_cpu_of_its_own_xcode_test_host() {
        let dir = tempfile::tempdir().expect("dir");
        let bash = std::process::Command::new("sh").args(["-c", "command -v bash"]).output().expect("bash on PATH");
        let link = |path: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
            std::os::unix::fs::symlink(String::from_utf8_lossy(&bash.stdout).trim(), &path).expect("a link to bash");
            path
        };
        let own = link("own/Build/Products/Debug/App.app/Contents/MacOS/App");
        let foreign = link("foreign/Build/Products/Debug/App.app/Contents/MacOS/App");
        let (xctest, xcodebuild, other) = (link("xctest"), link(XCODEBUILD), link("not-xcodebuild"));
        let limits = Limits { stall: Some(Duration::from_secs(2)), ..Limits::new(None, None, Duration::from_millis(50)) };
        // The check waits for `client`, which builds into `own`; once that runs, `host` starts as a daemon (parent launchd).
        let run = |client: &Path, host: &Path, work: &str| {
            let (ready, pid) = (dir.path().join("ready"), dir.path().join("pid"));
            let _ = std::fs::remove_file(&ready);
            let script = format!(
                "cd '{dir}'; '{client}' -c 'echo > ready; sleep 5; :' xcodebuild test -derivedDataPath ./own & client=$!; \
                 until [ -e ready ]; do sleep 0.1; done; \
                 ('{host}' -c 'echo $$ > pid; {work}' host \"$PWD/own/{arg}\" >/dev/null 2>&1 &); wait $client; exit 5",
                dir = dir.path().display(),
                client = client.display(),
                host = host.display(),
                arg = if host == xctest { "Build/Products/Debug/AppTests.xctest" } else { "" },
            );
            let code = run_in(None, &[], &["sh".to_string(), "-c".to_string(), script], limits, |_| {}).expect("the check ran");
            let host = std::fs::read_to_string(&pid).expect("the host ran");
            let _ = std::process::Command::new("kill").args(["-9", host.trim()]).output();
            std::fs::remove_file(&pid).expect("the host's pid");
            code
        };
        let busy = "while :; do :; done";
        assert_eq!(run(&xcodebuild, &own, busy), 5, "its busy test host is progress");
        assert_eq!(run(&xcodebuild, &xctest, busy), 5, "so is an xctest told of its products");
        assert_eq!(run(&xcodebuild, &own, "sleep 9; :"), ENDED, "its idle test host is none");
        assert_eq!(run(&xcodebuild, &foreign, busy), ENDED, "another project's busy app is none");
        assert_eq!(run(&other, &own, busy), ENDED, "without xcodebuild the app isn't the check's");
    }

    /// DEV-2332: without `-derivedDataPath`, Xcode's own folder for the project.
    #[cfg(unix)]
    #[test]
    fn xcode_products_are_those_of_the_project() {
        let dir = tempfile::tempdir().expect("dir");
        for (name, project) in [("App-abc", "/work/one/App.xcodeproj"), ("App-def", "/work/two/App.xcodeproj")] {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).expect("folder");
            std::fs::write(folder.join("info.plist"), format!("<dict>\n<key>WorkspacePath</key>\n\t<string>{project}</string>\n</dict>")).expect("plist");
        }
        let products = |args: &[&str], cwd: &str| {
            let args: Vec<_> = args.iter().map(Into::into).collect();
            xcode_products(&args, Path::new(cwd), dir.path())
        };
        let named = |found: &[String], name: &str| !found.is_empty() && found.iter().all(|folder| folder.ends_with(&format!("/{name}/Build/Products/")));
        assert!(named(&products(&["xcodebuild", "test", "-project", "App.xcodeproj"], "/work/one"), "App-abc"));
        assert!(named(&products(&["xcodebuild", "test"], "/work/two"), "App-def"), "the project in its folder");
        assert!(products(&["xcodebuild", "test"], "/work").is_empty(), "another folder's");
        assert_eq!(products(&["xcodebuild", "-derivedDataPath", "build", "test"], "/work/one"), ["/work/one/build/Build/Products/"]);
    }

    /// DEV-2228: a short stall time for checks doesn't cut off a push's upload.
    #[test]
    fn a_push_gets_at_least_ten_minutes_without_progress() {
        let push = |stall| Limits::new(Some(Duration::from_secs(60)), stall, SAMPLE).with_push_stall();
        assert_eq!(push(Some(Duration::from_secs(60))).stall, Some(Duration::from_secs(600)));
        assert_eq!(push(Some(Duration::from_secs(1200))).stall, Some(Duration::from_secs(1200)));
        assert_eq!(push(None).stall, None, "no limit stays none");
        assert_eq!(push(None).max, Some(Duration::from_secs(60)));
    }

    #[test]
    fn limits_read_in_minutes_or_with_a_unit() {
        assert_eq!(limit("90"), Some(Some(Duration::from_secs(5400))));
        assert_eq!(limit("30s"), Some(Some(Duration::from_secs(30))));
        assert_eq!(limit("2h"), Some(Some(Duration::from_secs(7200))));
        assert_eq!(limit("0"), Some(None), "no limit");
        assert_eq!(limit("soon"), None);
    }
}
