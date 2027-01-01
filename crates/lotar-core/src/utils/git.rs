use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// Anchor Git to the command's working directory, not the invoking process's repo.
/// Keep SSH/askpass and author/committer identity variables; injected Git config
/// is removed because it can override core.worktree and repository discovery.
const REPOSITORY_ROUTING_KEYS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_GRAFT_FILE",
    "GIT_SHALLOW_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_PREFIX",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_SUPER_PREFIX",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];

pub fn clear_repository_env(command: &mut Command) {
    let config_keys: Vec<_> = std::env::vars_os()
        .map(|(key, _)| key)
        .chain(command.get_envs().map(|(key, _)| key.to_os_string()))
        .filter(|key| key.to_str().is_some_and(|key| key.to_ascii_uppercase().starts_with("GIT_CONFIG")))
        .collect();
    for key in REPOSITORY_ROUTING_KEYS {
        command.env_remove(key);
    }
    for key in config_keys {
        command.env_remove(key);
    }
}

thread_local! {
    static EXTRA_CONFIG: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

/// While it lives, every [`git_command`] of this thread runs with these config
/// entries over those of the config files, and so do the gits that one starts
/// (DEV-2517). A `-c` of the command itself still wins. Other threads are not
/// affected.
#[must_use]
pub struct ExtraGitConfig {
    outer: Vec<(String, String)>,
    /// Belongs to the thread that made it.
    _thread: std::marker::PhantomData<*const ()>,
}

impl ExtraGitConfig {
    pub fn set(entries: Vec<(String, String)>) -> Self {
        Self { outer: EXTRA_CONFIG.replace(entries), _thread: std::marker::PhantomData }
    }
}

impl Drop for ExtraGitConfig {
    fn drop(&mut self) {
        EXTRA_CONFIG.set(std::mem::take(&mut self.outer));
    }
}

/// A git child in `root`. Its [`GitCommand::output`] and
/// [`GitCommand::status`] stop it after [`GIT_TIMEOUT`], or
/// [`GIT_LONG_TIMEOUT`] for the subcommands in [`LONG_SUBCOMMANDS`], unless
/// [`GitCommand::timeout`] says otherwise (DEV-812).
pub fn git_command(root: &Path) -> GitCommand {
    let mut command = Command::new("git");
    command.current_dir(root);
    clear_repository_env(&mut command);
    EXTRA_CONFIG.with_borrow(|entries| {
        if !entries.is_empty() {
            command.env("GIT_CONFIG_COUNT", entries.len().to_string());
        }
        for (index, (key, value)) in entries.iter().enumerate() {
            command.env(format!("GIT_CONFIG_KEY_{index}"), key).env(format!("GIT_CONFIG_VALUE_{index}"), value);
        }
    });
    GitCommand { command, timeout: None, retry: None }
}

/// How long a read-only git call may take (DEV-466). A git that blocks, for
/// example on a config file macOS holds behind a permission prompt, must not
/// hold up a request forever or pile up processes.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a git call that can run long by design may take: a commit that
/// runs hooks, network transfers, history rewrites, `add` or `worktree add`
/// in a large checkout (DEV-812).
pub const GIT_LONG_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How long the second try of a read-only git call may take, for callers
/// that ask for one ([`GitCommand::retry`]): an agent job must not fail over
/// one git call a loaded machine slowed down (DEV-1619).
pub const GIT_RETRY_TIMEOUT: Duration = Duration::from_secs(60);

/// The subcommands [`GitCommand::retry`] runs again: they change nothing a
/// second run could trip over.
const READ_SUBCOMMANDS: &[&str] =
    &["check-ignore", "diff", "for-each-ref", "log", "ls-files", "ls-tree", "merge-base", "rev-list", "rev-parse", "show-ref", "status", "symbolic-ref"];

/// The subcommands that get [`GIT_LONG_TIMEOUT`].
const LONG_SUBCOMMANDS: &[&str] = &["add", "am", "cherry-pick", "clone", "commit", "fetch", "gc", "merge", "pull", "push", "rebase", "worktree"];

/// The subcommands that can hold the checkout's `index.lock` while they run.
const INDEX_SUBCOMMANDS: &[&str] =
    &["add", "am", "checkout", "cherry-pick", "commit", "merge", "pull", "rebase", "reset", "restore", "revert", "stash", "switch"];

/// How long a git past its timeout gets to exit on SIGTERM, which lets it
/// remove its lock files, before it is killed (DEV-1200).
const GIT_TERM_GRACE: Duration = Duration::from_secs(5);

/// A git command that never waits on its child without a timeout: there is
/// no untimed `output` or `status` to call (DEV-812).
pub struct GitCommand {
    command: Command,
    timeout: Option<Duration>,
    retry: Option<Duration>,
}

impl GitCommand {
    pub fn arg(&mut self, arg: impl AsRef<std::ffi::OsStr>) -> &mut Self {
        self.command.arg(arg);
        self
    }

    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.command.args(args);
        self
    }

    pub fn current_dir(&mut self, dir: impl AsRef<Path>) -> &mut Self {
        self.command.current_dir(dir);
        self
    }

    pub fn env(&mut self, key: impl AsRef<std::ffi::OsStr>, value: impl AsRef<std::ffi::OsStr>) -> &mut Self {
        self.command.env(key, value);
        self
    }

    /// How long [`Self::output`] and [`Self::status`] wait before they stop
    /// the command.
    pub fn timeout(&mut self, timeout: Duration) -> &mut Self {
        self.timeout = Some(timeout);
        self
    }

    /// Run a read-only command ([`READ_SUBCOMMANDS`]) that ran out of time
    /// once more, for up to `timeout` (DEV-1619). Other commands run once.
    pub fn retry(&mut self, timeout: Duration) -> &mut Self {
        self.retry = Some(timeout);
        self
    }

    /// [`output_within`] the command's timeout, except that a git past it
    /// first gets SIGTERM and [`GIT_TERM_GRACE`] to exit and remove its
    /// lock files (DEV-1200). A git that has to be killed instead leaves its
    /// `index.lock` behind: that lock is removed when it was not there before
    /// the command started, so later git calls in the checkout still work.
    pub fn output(&mut self) -> std::io::Result<Output> {
        let timeout = self.effective_timeout();
        let first = self.output_for(timeout);
        let Some(retry) = self.retry.filter(|_| self.is_read()) else {
            return first;
        };
        match first {
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => self.output_for(retry).map_err(|again| {
                if again.kind() != std::io::ErrorKind::TimedOut {
                    return again;
                }
                std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{error}, nor within {}s when tried again", retry.as_secs()))
            }),
            first => first,
        }
    }

    fn output_for(&mut self, timeout: Duration) -> std::io::Result<Output> {
        self.output_until(timeout, expires_after(timeout))
    }

    fn output_until(&mut self, timeout: Duration, expired: impl FnMut() -> bool) -> std::io::Result<Output> {
        let lock = self.index_lock();
        let lock_was_there = lock.as_deref().is_some_and(Path::exists);
        output_until(&mut self.command, timeout, expired, |child| stop_git(child, GIT_TERM_GRACE, lock.as_deref().filter(|_| !lock_was_there)))
    }

    fn is_read(&self) -> bool {
        self.command.get_args().next().and_then(|arg| arg.to_str()).is_some_and(|subcommand| READ_SUBCOMMANDS.contains(&subcommand))
    }

    /// The `index.lock` of the checkout the command runs in, when its
    /// subcommand can take it.
    fn index_lock(&self) -> Option<PathBuf> {
        let subcommand = self.command.get_args().next()?.to_str()?;
        if !INDEX_SUBCOMMANDS.contains(&subcommand) {
            return None;
        }
        let root = find_repo_root(self.command.get_current_dir()?)?;
        let (git_dir, _) = metadata_dirs(&root.join(".git"))?;
        Some(git_dir.join("index.lock"))
    }

    fn effective_timeout(&self) -> Duration {
        self.timeout.unwrap_or_else(|| {
            let subcommand = self.command.get_args().next().and_then(|arg| arg.to_str());
            if subcommand.is_some_and(|subcommand| LONG_SUBCOMMANDS.contains(&subcommand)) { GIT_LONG_TIMEOUT } else { GIT_TIMEOUT }
        })
    }

    /// The exit status of [`Self::output`]; the output is discarded.
    pub fn status(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.output().map(|output| output.status)
    }

    /// The command itself, for a caller that runs it as a long-lived
    /// process and times each exchange (`git cat-file --batch`).
    pub fn command_mut(&mut self) -> &mut Command {
        crate::storage::safety::check_no_storage_lock("git");
        &mut self.command
    }

    /// The command itself, for a runner that applies a time limit of its
    /// own (the merge job's `git push`).
    pub fn into_command(self) -> Command {
        crate::storage::safety::check_no_storage_lock("git");
        self.command
    }
}

/// How [`git_out`] runs git.
#[derive(Debug, Clone, Copy, Default)]
pub struct GitOpts {
    /// How long git may take; unset: [`git_command`]'s limit for the subcommand.
    pub timeout: Option<Duration>,
    /// How long a second try of a read-only command may take; unset: no
    /// second try ([`GitCommand::retry`]).
    pub retry: Option<Duration>,
    /// `GIT_EDITOR=true`: a merge, rebase or commit that would open an editor
    /// takes its default message instead.
    pub no_editor: bool,
}

/// Why [`git_out`] has no output.
#[derive(Debug)]
pub enum GitError {
    /// Git did not start, or did not finish within its time limit (`TimedOut`).
    Run(std::io::Error),
    /// Git failed: its stderr, else its stdout, trimmed.
    Failed(String),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Run(err) => write!(f, "could not run git: {err}"),
            Self::Failed(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for GitError {}

/// `git <args>` in `dir`: its stdout as it printed it, or why it failed.
pub fn git_out(dir: &Path, args: &[&str], opts: GitOpts) -> Result<String, GitError> {
    let mut git = git_command(dir);
    git.args(args);
    if let Some(timeout) = opts.timeout {
        git.timeout(timeout);
    }
    if let Some(retry) = opts.retry {
        git.retry(retry);
    }
    if opts.no_editor {
        git.env("GIT_EDITOR", "true");
    }
    let output = git.output().map_err(GitError::Run)?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(GitError::Failed(if stderr.is_empty() { String::from_utf8_lossy(&output.stdout).trim().to_string() } else { stderr }))
}

/// The shared git directory of the repository `dir` is in, which its
/// worktrees share too; `None` outside a repository.
pub fn common_dir(dir: &Path) -> Option<PathBuf> {
    let common = git_out(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"], GitOpts::default()).ok()?;
    fs::canonicalize(common.trim()).ok()
}

/// [`Command::output`] that stops the command and its children after
/// `timeout` and answers with a `TimedOut` error. Stdin is empty. The timeout
/// covers the output as well: a command that exits while a process it started
/// keeps stdout or stderr open has not finished.
pub fn output_within(command: &mut Command, timeout: Duration) -> std::io::Result<Output> {
    output_until(command, timeout, expires_after(timeout), kill_process_group)
}

/// Whether `timeout` has passed since the first call, which is made once the
/// child runs: a wait for a free process to start it in doesn't count
/// (DEV-2486).
fn expires_after(timeout: Duration) -> impl FnMut() -> bool {
    let mut deadline = None;
    move || Instant::now() >= *deadline.get_or_insert_with(|| Instant::now() + timeout)
}

/// [`output_within`] with the clock passed in: `expired` answers whether
/// `timeout` has passed, so a test decides when it does instead of racing a
/// real timer under load (DEV-1087). `timeout` only names the limit in the
/// error. `stop` ends and reaps a child that did not finish.
fn output_until(command: &mut Command, timeout: Duration, mut expired: impl FnMut() -> bool, stop: impl FnOnce(&mut Child)) -> std::io::Result<Output> {
    check_no_storage_lock_for(command);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn_in_process_group(command)?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let result = collect_until(&mut child, &stdout, &stderr, &mut expired);
    if !matches!(result, Ok(Some(_))) {
        stop(&mut child);
    }
    result?.ok_or_else(|| {
        let program = command.get_program().to_string_lossy().into_owned();
        std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{program} did not finish within {}s", timeout.as_secs()))
    })
}

/// Reads a pipe to its end on a thread of its own. The thread is never
/// joined: it ends when the last process holding the pipe open is gone.
fn drain<R: std::io::Read + Send + 'static>(pipe: Option<R>) -> Receiver<Vec<u8>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = sender.send(bytes);
    });
    receiver
}

/// How often [`collect_until`] looks at the child and asks its clock.
const POLL: Duration = Duration::from_millis(10);

/// The child's exit status and complete output, or `None` when `expired`
/// says the timeout passed first.
fn collect_until(
    child: &mut Child,
    stdout: &Receiver<Vec<u8>>,
    stderr: &Receiver<Vec<u8>>,
    expired: &mut impl FnMut() -> bool,
) -> std::io::Result<Option<Output>> {
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if expired() {
            return Ok(None);
        }
        std::thread::sleep(POLL);
    };
    let mut until_expired = |pipe: &Receiver<Vec<u8>>| loop {
        match pipe.recv_timeout(POLL) {
            Ok(bytes) => return Some(bytes),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if expired() => return None,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    let Some(stdout) = until_expired(stdout) else { return Ok(None) };
    let Some(stderr) = until_expired(stderr) else { return Ok(None) };
    Ok(Some(Output { status, stdout, stderr }))
}

/// A child process is about to start: debug builds and tests panic when this
/// thread holds a task or sprint lock (DEV-815). Checked where it starts, not
/// where it is built, so a command built earlier cannot slip through.
fn check_no_storage_lock_for(command: &Command) {
    crate::storage::safety::check_no_storage_lock(&command.get_program().to_string_lossy());
}

/// Starts `command` as the leader of its own process group, so that
/// [`kill_process_group`] also reaches the processes it starts.
pub fn spawn_in_process_group(command: &mut Command) -> std::io::Result<Child> {
    check_no_storage_lock_for(command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    super::spawn::spawn(command)
}

/// Kills a child started by [`spawn_in_process_group`] together with its
/// children, and reaps it. Children that started a process group of their
/// own, as a nested `lotar` call's run command does, are killed with their
/// group too (DEV-808).
pub fn kill_process_group(child: &mut Child) {
    #[cfg(unix)]
    kill_tree(child.id(), &[]);
    let _ = child.kill();
    let _ = child.wait();
}

/// Stops a git child that did not finish (DEV-1200): SIGTERM to its process
/// group, up to `grace` for git to exit, then [`kill_process_group`] for what
/// is left, such as a hook that ignores SIGTERM. Git removes its lock files
/// on SIGTERM, not on SIGKILL: when git had to be killed, `stale_lock` is
/// removed, the `index.lock` only that git can have held.
fn stop_git(child: &mut Child, grace: Duration, stale_lock: Option<&Path>) {
    let exited = stop_process_tree(child, grace);
    if let Some(lock) = stale_lock.filter(|_| !exited) {
        let _ = fs::remove_file(lock);
    }
}

/// Stops a child started by [`spawn_in_process_group`] and everything it
/// started, gracefully (DEV-1187, DEV-1200): SIGTERM to its process group,
/// each process below it and the group each of those leads (some CLIs run
/// commands in a group of their own), up to `grace` for them to exit, then
/// SIGKILL to what is left and what it started meanwhile. Reaps the child
/// and answers whether it exited within `grace`. On Windows the tree is
/// killed at once.
pub fn stop_process_tree(child: &mut Child, grace: Duration) -> bool {
    #[cfg(unix)]
    {
        let root = child.id();
        let Ok(group) = i32::try_from(root) else {
            kill_process_group(child);
            return false;
        };
        let tree = descendants(&[group]);
        signal_tree(group, &tree, libc::SIGTERM);
        let deadline = Instant::now() + grace;
        let mut exited = false;
        loop {
            exited = exited || !matches!(child.try_wait(), Ok(None));
            if exited && !alive(-group) && tree.iter().all(|&pid| !alive(pid)) {
                let _ = child.wait();
                return true;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(POLL * 5);
        }
        kill_tree(root, &tree);
        let _ = child.kill();
        let _ = child.wait();
        exited
    }
    #[cfg(not(unix))]
    {
        kill_process_tree(child.id());
        let _ = child.kill();
        let _ = child.wait();
        false
    }
}

/// Sends `signal` to `root`'s process group, each of `tree` and the group
/// each of `tree` leads.
#[cfg(unix)]
fn signal_tree(root: i32, tree: &[i32], signal: i32) {
    // SAFETY: plain kill(2) on processes and groups this process started;
    // getpgid(2) only reads a process's group.
    unsafe {
        libc::kill(-root, signal);
        for &pid in tree {
            if libc::getpgid(pid) == pid {
                libc::kill(-pid, signal);
            }
            libc::kill(pid, signal);
        }
    }
}

/// Whether the process `pid`, or the group `-pid`, still exists.
#[cfg(unix)]
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process or group exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Kills the process `pid`, which need not be this process's child, with its
/// process group and every process below it (DEV-1188): a job's runner or
/// merge check that a process which died left running.
pub fn kill_process_tree(pid: u32) {
    #[cfg(unix)]
    kill_tree(pid, &[]);
    #[cfg(windows)]
    {
        let _ = super::spawn::output(Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]));
    }
}

/// How long a directory walk waits for git to name the global excludes file.
pub const EXCLUDES_TIMEOUT: Duration = Duration::from_secs(5);

/// Makes `builder` honour git's global excludes file without reading git's
/// config in this process (DEV-812): the `ignore` crate's own lookup opens
/// `~/.gitconfig`, and an open macOS holds behind a permission check blocks
/// the walk with no way to time it out. Git names the file instead, within
/// [`EXCLUDES_TIMEOUT`]; a `TimedOut` error means git did not answer and the
/// walk has no global excludes.
pub fn apply_global_excludes(builder: &mut ignore::WalkBuilder, root: &Path) -> std::io::Result<()> {
    builder.git_global(false);
    if let Some(path) = excludes_file(root)?.filter(|path| path.is_file()) {
        // A broken pattern drops that pattern only, as git does.
        let _ = builder.add_ignore(path);
    }
    Ok(())
}

/// Git's `core.excludesFile` as seen from `root`, else git's default
/// (`$XDG_CONFIG_HOME/git/ignore`, `~/.config/git/ignore`). Missing git or a
/// git error count as unset; only a git that does not answer is an error.
pub fn excludes_file(root: &Path) -> std::io::Result<Option<PathBuf>> {
    match git_command(root).args(["config", "--path", "--get", "core.excludesFile"]).timeout(EXCLUDES_TIMEOUT).output() {
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => Err(error),
        Ok(output) if output.status.success() => {
            let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
            Ok(if value.is_empty() { default_excludes_file() } else { Some(root.join(value)) })
        }
        _ => Ok(default_excludes_file()),
    }
}

fn default_excludes_file() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").filter(|dir| !dir.is_empty()).map(|home| PathBuf::from(home).join(".config")))?;
    Some(config.join("git").join("ignore"))
}

/// Stops `root`'s process group and every process below `root` or `known`
/// (processes found below `root` earlier, which may have lost their parent
/// link since) with its group. The processes are stopped before they are
/// listed and killed, so none can start a new one in between or lose its
/// parent link to `root`.
#[cfg(unix)]
fn kill_tree(root: u32, known: &[i32]) {
    let Ok(root) = i32::try_from(root) else { return };
    let signal = |pid: i32, signal: i32| {
        // SAFETY: plain kill(2) on a pid or, when negative, a process group.
        unsafe { libc::kill(pid, signal) };
    };
    let roots: Vec<i32> = std::iter::once(root).chain(known.iter().copied()).collect();
    signal(-root, libc::SIGSTOP);
    let mut tree = descendants(&roots);
    for &pid in known {
        if !tree.contains(&pid) {
            tree.push(pid);
        }
    }
    tree.iter().for_each(|&pid| signal(pid, libc::SIGSTOP));
    for pid in descendants(&roots) {
        if !tree.contains(&pid) {
            signal(pid, libc::SIGSTOP);
            tree.push(pid);
        }
    }
    // SAFETY: getpgrp(2) and getpgid(2) only read process groups.
    let own_group = unsafe { libc::getpgrp() };
    for &pid in &tree {
        let group = unsafe { libc::getpgid(pid) };
        if group > 1 && group != own_group && group != root {
            signal(-group, libc::SIGKILL);
        }
        signal(pid, libc::SIGKILL);
    }
    signal(-root, libc::SIGKILL);
}

/// Every process below `roots`, from the process table `ps` lists.
#[cfg(unix)]
fn descendants(roots: &[i32]) -> Vec<i32> {
    let Ok(ps) = super::spawn::output(Command::new("ps").args(["-A", "-o", "pid=", "-o", "ppid="])) else {
        return Vec::new();
    };
    let pairs: Vec<(i32, i32)> = String::from_utf8_lossy(&ps.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map(str::parse::<i32>);
            Some((fields.next()?.ok()?, fields.next()?.ok()?))
        })
        .collect();
    let mut found: Vec<i32> = Vec::new();
    let mut parents = roots.to_vec();
    while let Some(parent) = parents.pop() {
        for &(pid, ppid) in &pairs {
            if ppid == parent && !roots.contains(&pid) && !found.contains(&pid) {
                found.push(pid);
                parents.push(pid);
            }
        }
    }
    found
}

/// Repository routing keys removed by [`clear_repository_env`]: presence in
/// an environment can direct Git discovery and writes outside the command's
/// working directory, and injected `GIT_CONFIG*` keys can override
/// `core.worktree`. Transport/auth/identity variables (SSH, askpass,
/// author/committer) are deliberately NOT routing keys. Matching is
/// case-insensitive so Windows env folds cannot slip a variant through.
pub fn is_repository_routing_key(key: &str) -> bool {
    REPOSITORY_ROUTING_KEYS.iter().any(|routing| routing.eq_ignore_ascii_case(key)) || key.to_ascii_uppercase().starts_with("GIT_CONFIG")
}

/// Verify discovery did not select a parent/foreign checkout and identify its repo.
pub fn verified_common_dir(root: &Path) -> std::io::Result<PathBuf> {
    let root = fs::canonicalize(root)?;
    let output = git_command(&root).args(["rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir"]).retry(GIT_RETRY_TIMEOUT).output()?;
    if !output.status.success() {
        return Err(std::io::Error::other("Cannot verify Git working directory"));
    }
    let text = String::from_utf8(output.stdout).map_err(std::io::Error::other)?;
    let mut lines = text.lines();
    let top = lines.next().ok_or_else(|| std::io::Error::other("Missing Git top-level"))?;
    let common = lines.next().ok_or_else(|| std::io::Error::other("Missing Git common directory"))?;
    if lines.next().is_some() || fs::canonicalize(top)? != root {
        return Err(std::io::Error::other("Git top-level differs from intended checkout"));
    }
    fs::canonicalize(common)
}

/// Find the git repo root by walking up from start until a .git directory or file is found.
pub fn find_repo_root(start: &Path) -> Option<PathBuf> {
    // A relative start such as `.tasks` would otherwise walk up to the empty
    // path and return that as the root, which no command can run in.
    let absolute;
    let mut cur = if start.is_absolute() {
        start
    } else {
        absolute = std::env::current_dir().ok()?.join(start);
        absolute.as_path()
    };
    loop {
        let candidate = cur.join(".git");
        if candidate.is_dir() || candidate.is_file() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
}

/// Express `path` relative to `repo_root`, the form Git pathspecs expect.
///
/// The direct prefix is tried first. When either side goes through a symlink
/// (for example macOS `/tmp` -> `/private/tmp`, or a symlinked workspace),
/// both sides are canonicalized and compared again. Returns `None` when the
/// path is not inside the repository.
pub fn repo_relative_path(repo_root: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(repo_root) {
        return Some(rel.to_path_buf());
    }
    let root_real = fs::canonicalize(repo_root).ok()?;
    let path_real = fs::canonicalize(path).ok()?;
    path_real.strip_prefix(&root_real).ok().map(Path::to_path_buf)
}

/// The repository that holds `tasks_dir`, and the tasks directory relative to
/// its root (empty when it is the root): what every view of git history reads.
/// Symlinks are followed, so the folder the tasks really are in decides. The
/// root keeps the spelling of `tasks_dir` when that names the same folder.
/// `None` when the tasks directory is in no repository.
pub fn tasks_repository(tasks_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let Ok(real) = fs::canonicalize(tasks_dir) else {
        // Not created yet: the path as written is all there is.
        let absolute = std::path::absolute(tasks_dir).ok()?;
        let root = find_repo_root(&absolute)?;
        let relative = repo_relative_path(&root, &absolute)?;
        return Some((root, relative));
    };
    let real_root = find_repo_root(&real)?;
    let relative = repo_relative_path(&real_root, &real)?;
    let root = find_repo_root(tasks_dir).filter(|root| fs::canonicalize(root).is_ok_and(|root| root == real_root)).unwrap_or(real_root);
    Some((root, relative))
}

/// One file in `git status`, its path relative to the repository root.
#[derive(Debug, PartialEq, Eq)]
pub struct StatusEntry {
    pub path: PathBuf,
    /// The path before a rename; `None` for every other change, copies too.
    pub renamed_from: Option<PathBuf>,
}

/// Parse `git status --porcelain -z`. Without `-z` git quotes paths with
/// spaces or non-ASCII letters.
pub fn parse_status(stdout: &[u8]) -> Vec<StatusEntry> {
    let text = String::from_utf8_lossy(stdout);
    let mut entries = text.split('\0');
    let mut files = Vec::new();
    while let Some(entry) = entries.next() {
        let (Some(status), Some(path)) = (entry.get(..2), entry.get(3..).filter(|path| !path.is_empty())) else {
            continue;
        };
        // Renames and copies are followed by their original path.
        let origin = if status.contains(['R', 'C']) { entries.next() } else { None };
        files.push(StatusEntry { path: PathBuf::from(path), renamed_from: origin.filter(|_| status.contains('R')).map(PathBuf::from) });
    }
    files
}

/// Read the checkout's own HEAD, including gitdir-file linked worktrees.
pub fn read_current_branch(repo_root: &Path) -> Option<String> {
    read_branch_at(&repo_root.join(".git"))
}

fn read_branch_at(git_entry: &Path) -> Option<String> {
    let (git_dir, _) = metadata_dirs(git_entry)?;
    let head = git_dir.join("HEAD");
    let line = metadata_line(&head)?;
    let branch = line.strip_prefix("ref: refs/heads/")?;
    if branch.is_empty() || branch.chars().any(|c| c.is_ascii_whitespace() || c.is_ascii_control()) {
        return None;
    }
    Some(branch.to_string())
}

/// The commit of `HEAD` or of a full branch name such as `refs/heads/main`,
/// `None` when there is none. Read from git's own files: a git process for
/// each branch takes seconds on a loaded machine (DEV-2509). Git answers
/// where they can't, as in a repository with reftables.
pub fn read_commit(repo_root: &Path, name: &str) -> Option<String> {
    if let Ok(commit) = read_commit_at(&repo_root.join(".git"), name) {
        return commit;
    }
    let output = git_command(repo_root).args(["rev-parse", "--verify", "--quiet", name]).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string()).filter(|commit| !commit.is_empty())
}

/// `Err` when the files don't say.
fn read_commit_at(git_entry: &Path, name: &str) -> Result<Option<String>, ()> {
    let (git_dir, common_dir) = metadata_dirs(git_entry).ok_or(())?;
    if common_dir.join("reftable").exists() {
        return Err(());
    }
    let commit = |text: &str| (matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| text.to_string());
    let head;
    let name = if name == "HEAD" {
        head = metadata_line(&git_dir.join("HEAD")).ok_or(())?;
        match head.strip_prefix("ref: ") {
            Some(name) => name,
            None => return commit(&head).map(Some).ok_or(()),
        }
    } else {
        name
    };
    if !name.starts_with("refs/heads/") || name.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Err(());
    }
    // The loose file first, as git does: it is newer than the packed entry,
    // and git deletes it only once that is written.
    let loose = common_dir.join(name);
    match fs::read_to_string(&loose) {
        Ok(text) => return commit(text.trim_end()).map(Some).ok_or(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound || loose.is_dir() => {}
        Err(_) => return Err(()),
    }
    match fs::read_to_string(common_dir.join("packed-refs")) {
        Ok(packed) => packed
            .lines()
            .find_map(|line| line.split_once(' ').filter(|(_, packed)| *packed == name))
            .map_or(Ok(None), |(id, _)| commit(id).map(Some).ok_or(())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

/// Parse local remotes from the shared Git config, not the worktree admin directory.
pub fn read_remotes(repo_root: &Path) -> Vec<String> {
    read_remotes_at(&repo_root.join(".git"))
}

fn read_remotes_at(git_entry: &Path) -> Vec<String> {
    let Some((_, common_dir)) = metadata_dirs(git_entry) else {
        return vec![];
    };
    let config_path = common_dir.join("config");
    let contents = match fs::read_to_string(&config_path) {
        Ok(c) => c,
        Err(_) => return vec![],
    };
    let mut remotes = Vec::new();
    let mut in_remote = false;
    for line in contents.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_remote = t.starts_with("[remote ");
            continue;
        }
        if in_remote && t.starts_with("url = ") {
            remotes.push(t.trim_start_matches("url = ").trim().to_string());
        }
    }
    remotes
}

/// The web page of a commit for a remote on a known host, without the hash
/// (e.g. `https://github.com/o/r/commit/`); `None` for other hosts (DEV-490).
pub fn commit_url_prefix(remote: &str) -> Option<String> {
    let remote = remote.trim();
    // https://host/o/r(.git), ssh://git@host/o/r.git or git@host:o/r.git
    let rest = match remote.split_once("://") {
        Some((_, rest)) => rest,
        None => remote,
    };
    let rest = rest.rsplit_once('@').map_or(rest, |(_, rest)| rest);
    let (host, path) = match rest.split_once('/') {
        Some((host, path)) if !host.contains(':') || remote.contains("://") => (host.split(':').next()?, path),
        _ => rest.split_once(':')?,
    };
    let path = path.trim_matches('/').trim_end_matches(".git");
    if path.is_empty() || path.split('/').count() < 2 {
        return None;
    }
    let commit = match host.to_ascii_lowercase().as_str() {
        "github.com" | "codeberg.org" => "commit",
        "gitlab.com" => "-/commit",
        "bitbucket.org" => "commits",
        _ => return None,
    };
    Some(format!("https://{host}/{path}/{commit}/"))
}

/// The top folder of every checkout of the repository `repo_root` belongs
/// to: the main checkout and each linked worktree, `repo_root` included.
/// Read from Git's metadata files, so no `git` process runs; missing or
/// pruned worktrees are left out. A relative `gitdir` line resolves against
/// its admin folder, not the process's working directory.
pub fn checkout_tops(repo_root: &Path) -> Vec<PathBuf> {
    let Some((_, common_dir)) = metadata_dirs(&repo_root.join(".git")) else {
        return vec![];
    };
    let mut tops = Vec::new();
    if common_dir.file_name().is_some_and(|name| name == ".git")
        && let Some(main) = common_dir.parent()
    {
        tops.push(main.to_path_buf());
    }
    let admins = fs::read_dir(common_dir.join("worktrees")).into_iter().flatten().flatten();
    for admin in admins {
        // Git 2.48+ writes the line relative to the admin folder for
        // worktrees added with --relative-paths (DEV-825).
        let admin = admin.path();
        let top = metadata_line(&admin.join("gitdir")).filter(|line| !line.is_empty()).and_then(|line| fs::canonicalize(admin.join(line).parent()?).ok());
        if let Some(top) = top.filter(|top| top.is_dir() && !tops.contains(top)) {
            tops.push(top);
        }
    }
    tops
}

/// Read-only metadata location, not the ownership verification used for Git writes.
pub fn metadata_dirs(git_entry: &Path) -> Option<(PathBuf, PathBuf)> {
    let git_dir = if git_entry.is_dir() {
        fs::canonicalize(git_entry).ok()?
    } else {
        let marker = metadata_line(git_entry)?;
        metadata_directory(marker.strip_prefix("gitdir: ")?, git_entry.parent()?)?
    };
    let common_file = git_dir.join("commondir");
    let common_dir = match fs::symlink_metadata(&common_file) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => git_dir.clone(),
        Ok(_) => metadata_directory(&metadata_line(&common_file)?, &git_dir)?,
        Err(_) => return None,
    };
    Some((git_dir, common_dir))
}

fn metadata_line(path: &Path) -> Option<String> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let contents = fs::read_to_string(path).ok()?;
    let mut lines = contents.lines();
    let line = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    Some(line.to_string())
}

fn metadata_directory(value: &str, base: &Path) -> Option<PathBuf> {
    if value.is_empty() || value.contains('\0') {
        return None;
    }
    let path = Path::new(value);
    let directory = fs::canonicalize(if path.is_absolute() { path.to_path_buf() } else { base.join(path) }).ok()?;
    directory.is_dir().then_some(directory)
}

#[cfg(test)]
#[path = "../../tests/common/dev73_git_metadata_cases.rs"]
mod metadata_tests;

#[cfg(test)]
mod read_commit_tests {
    use super::{git_command, read_commit, read_commit_at};
    use std::path::Path;

    fn git(root: &Path, args: &[&str]) -> String {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgSign=false"];
        let output = git_command(root).args(identity).args(args).output().expect("git");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Each name as git resolves it, also in a linked worktree.
    #[test]
    fn commits_are_read_as_git_names_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (root, linked) = (dir.path().join("repo"), dir.path().join("linked"));
        std::fs::create_dir(&root).expect("repo");
        git(&root, &["init", "-q", "-b", "main"]);
        assert_eq!(read_commit_at(&root.join(".git"), "HEAD"), Ok(None), "no commit yet");
        git(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&root, &["branch", "agent/T-1"]);
        git(&root, &["branch", "agent/T-10"]);
        git(&root, &["pack-refs", "--all"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "second"]);
        git(&root, &["worktree", "add", "-q", "--detach", &linked.to_string_lossy(), "agent/T-1"]);
        git(&root, &["branch", "-f", "agent/T-10", "main"]);
        let (first, second) = (git(&root, &["rev-parse", "main~1"]), git(&root, &["rev-parse", "main"]));

        let commits = [("HEAD", &second), ("refs/heads/main", &second), ("refs/heads/agent/T-1", &first), ("refs/heads/agent/T-10", &second)];
        for (name, commit) in commits {
            assert_eq!(read_commit_at(&root.join(".git"), name), Ok(Some(commit.clone())), "{name}");
        }
        assert_eq!(read_commit_at(&linked.join(".git"), "HEAD"), Ok(Some(first)), "its own, detached");
        assert_eq!(read_commit_at(&linked.join(".git"), "refs/heads/main"), Ok(Some(second)));
        for none in ["refs/heads/agent/T-2", "refs/heads/agent"] {
            assert_eq!(read_commit_at(&root.join(".git"), none), Ok(None), "{none}");
        }
    }

    #[test]
    fn git_answers_what_its_files_do_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        git(dir.path(), &["init", "-q", "-b", "main"]);
        git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "first"]);
        let commit = Some(git(dir.path(), &["rev-parse", "HEAD"]));
        // A branch that names another one.
        git(dir.path(), &["symbolic-ref", "refs/heads/alias", "refs/heads/main"]);
        assert_eq!(read_commit_at(&dir.path().join(".git"), "refs/heads/alias"), Err(()));
        assert_eq!(read_commit(dir.path(), "refs/heads/alias"), commit);
        std::fs::create_dir(dir.path().join(".git/reftable")).expect("reftable");
        assert_eq!(read_commit_at(&dir.path().join(".git"), "HEAD"), Err(()));
        assert_eq!(read_commit(dir.path(), "HEAD"), commit);
    }
}

#[cfg(test)]
mod commit_url_tests {
    use super::commit_url_prefix;

    #[test]
    fn known_hosts_give_a_commit_page() {
        let github = Some("https://github.com/localtaskrepo/lotar/commit/".to_string());
        assert_eq!(commit_url_prefix("git@github.com:localtaskrepo/lotar.git"), github);
        assert_eq!(commit_url_prefix("https://github.com/localtaskrepo/lotar.git"), github);
        assert_eq!(commit_url_prefix("https://token@github.com/localtaskrepo/lotar"), github);
        assert_eq!(commit_url_prefix("ssh://git@github.com:22/localtaskrepo/lotar.git"), github);
        assert_eq!(commit_url_prefix("git@gitlab.com:group/sub/app.git"), Some("https://gitlab.com/group/sub/app/-/commit/".to_string()));
        assert_eq!(commit_url_prefix("https://bitbucket.org/team/app"), Some("https://bitbucket.org/team/app/commits/".to_string()));
    }

    #[test]
    fn other_remotes_give_none() {
        assert_eq!(commit_url_prefix("nyx:repos/app.git"), None);
        assert_eq!(commit_url_prefix("/srv/git/app.git"), None);
        assert_eq!(commit_url_prefix("https://git.example.com/o/r.git"), None);
        assert_eq!(commit_url_prefix("git@github.com:lotar"), None);
    }
}

#[cfg(test)]
mod status_tests {
    use super::{StatusEntry, parse_status};

    #[test]
    fn renames_and_copies_take_their_origin_along() {
        let entry = |path: &str, from: Option<&str>| StatusEntry { path: path.into(), renamed_from: from.map(Into::into) };
        assert_eq!(
            parse_status(" M my app/1.yml\0R  new.yml\0old.yml\0C  copy.yml\0source.yml\0?? büro/2.yml\0".as_bytes()),
            [entry("my app/1.yml", None), entry("new.yml", Some("old.yml")), entry("copy.yml", None), entry("büro/2.yml", None)]
        );
        assert_eq!(parse_status(b""), []);
    }
}

#[cfg(test)]
mod routing_tests {
    use super::is_repository_routing_key;

    /// The lib-test ctor scrubs routing variables once per process; nothing
    /// that matches the shared inventory may be present afterwards.
    #[test]
    fn lib_test_baseline_has_no_repository_routing_env() {
        for (key, _) in std::env::vars() {
            assert!(!is_repository_routing_key(&key), "routing variable {key} survived the lib-test baseline");
        }
    }
}

#[cfg(all(test, unix))]
mod timeout_tests {
    use super::{output_until, output_within};
    use std::path::Path;
    use std::process::Command;
    use std::time::{Duration, Instant};

    /// The limit the fake clocks below name in their errors; no test waits on it.
    const LIMIT: Duration = Duration::from_secs(1);

    /// A clock whose timeout passes once the stub wrote `marker`, so the
    /// timeout never fires before the stub started what must be killed, at
    /// any load (DEV-1087).
    fn expires_once(marker: &Path) -> impl FnMut() -> bool + '_ {
        move || marker.exists()
    }

    /// A command that hangs is stopped with its children and answers with an
    /// error instead of blocking the caller (DEV-466).
    #[test]
    fn hanging_command_is_killed_at_the_timeout() {
        let dir = tempfile::tempdir().expect("temp dir");
        let pid_file = dir.path().join("pid");
        let mut command = Command::new("sh");
        command.arg("-c").arg(format!("sleep 600 & echo $! > {0}.tmp && mv {0}.tmp {0}; wait", pid_file.display()));
        let error = output_until(&mut command, LIMIT, expires_once(&pid_file), super::kill_process_group).expect_err("hanging command must time out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        let pid = std::fs::read_to_string(&pid_file).expect("pid file");
        assert!(stops_running(pid.trim()), "the hanging child {pid} is still running");
    }

    /// A command that exits while a process it started still holds its output
    /// open: collecting the output must stop at the timeout too (DEV-466).
    /// The child names itself only after its parent was reaped, so the clock
    /// expires while the output is being collected, not before (DEV-1087).
    #[test]
    fn child_holding_the_output_open_is_killed_at_the_timeout() {
        let dir = tempfile::tempdir().expect("temp dir");
        let pid_file = dir.path().join("pid");
        let child = format!("while kill -0 $0 2>/dev/null; do sleep 0.01; done; echo $$ > {0}.tmp && mv {0}.tmp {0}; exec sleep 600", pid_file.display());
        let mut command = Command::new("sh");
        command.arg("-c").arg("sh -c \"$1\" $$ & exit 0").arg("stub").arg(child);
        let error = output_until(&mut command, LIMIT, expires_once(&pid_file), super::kill_process_group).expect_err("open output must time out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        let pid = std::fs::read_to_string(&pid_file).expect("pid file");
        assert!(stops_running(pid.trim()), "the child {pid} holding the output is still running");
    }

    /// Whether `pid` is gone or a zombie. A killed child stays in the process
    /// table until its new parent reaps it (DEV-654). The minute is a ceiling
    /// for a loaded machine, not a budget: a killed child is gone at once.
    fn stops_running(pid: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let ps = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().expect("ps");
            if !ps.status.success() || String::from_utf8_lossy(&ps.stdout).trim_start().starts_with('Z') {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A git child blocked opening its global config (macOS holding
    /// `~/.gitconfig` behind a permission check, here a FIFO nobody writes)
    /// is stopped at its timeout (DEV-812).
    #[test]
    fn git_blocked_on_its_config_times_out() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(Command::new("mkfifo").arg(dir.path().join(".gitconfig")).status().expect("mkfifo").success());
        let error = super::git_command(dir.path())
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join("xdg"))
            .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .timeout(Duration::from_millis(500))
            .output()
            .expect_err("git must time out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    /// A repository whose `git status` always takes a second or longer: git
    /// waits for its fsmonitor hook.
    fn slow_repo(seconds: u32) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        git(dir.path(), &["init", "--quiet"]);
        let hook = dir.path().join(".git").join("slow-fsmonitor");
        std::fs::write(&hook, format!("#!/bin/sh\nsleep {seconds}\nprintf 'token\\0/\\0'\n")).expect("hook");
        assert!(Command::new("chmod").arg("+x").arg(&hook).status().expect("chmod").success());
        std::fs::write(dir.path().join("file"), "a").expect("file");
        git(dir.path(), &["add", "file"]);
        git(dir.path(), &["config", "core.fsmonitor", &hook.to_string_lossy()]);
        dir
    }

    /// A read-only git that runs out of time gets its second, longer try
    /// only when the caller asked for one (DEV-1619).
    #[test]
    fn slow_read_is_tried_again() {
        let repo = slow_repo(1);
        let opts = super::GitOpts { timeout: Some(Duration::from_millis(200)), ..Default::default() };
        let args = ["status", "--porcelain"];
        let Err(super::GitError::Run(error)) = super::git_out(repo.path(), &args, opts) else { panic!("one try must time out") };
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        let output = super::git_out(repo.path(), &args, super::GitOpts { retry: Some(Duration::from_secs(120)), ..opts }).expect("second try");
        assert_eq!(output, "A  file\n");
    }

    /// A git that hangs on both tries still ends, and says it had two.
    #[test]
    fn hanging_read_fails_after_its_second_try() {
        let repo = slow_repo(600);
        let error = super::git_command(repo.path())
            .args(["status", "--porcelain"])
            .timeout(Duration::from_millis(200))
            .retry(Duration::from_secs(1))
            .output()
            .expect_err("both tries must time out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(error.to_string(), "git did not finish within 0s, nor within 1s when tried again");
    }

    /// A command that changes something is not run twice.
    #[test]
    fn only_reads_are_tried_again() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(super::git_command(dir.path()).args(["status", "--porcelain"]).is_read());
        for write in ["add", "branch", "commit", "config", "merge", "reset", "update-ref", "worktree"] {
            assert!(!super::git_command(dir.path()).arg(write).is_read(), "{write}");
        }
    }

    /// Subcommands that run hooks or transfers get the long limit; the rest
    /// the read-only one (DEV-812).
    #[test]
    fn long_subcommands_get_the_long_timeout() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(super::git_command(dir.path()).args(["commit", "-m", "x"]).effective_timeout(), super::GIT_LONG_TIMEOUT);
        assert_eq!(super::git_command(dir.path()).args(["worktree", "add", "x"]).effective_timeout(), super::GIT_LONG_TIMEOUT);
        assert_eq!(super::git_command(dir.path()).args(["rev-parse", "HEAD"]).effective_timeout(), super::GIT_TIMEOUT);
        assert_eq!(super::git_command(dir.path()).arg("push").timeout(Duration::from_secs(1)).effective_timeout(), Duration::from_secs(1));
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git").current_dir(dir).args(args).output().expect("git");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }

    /// A commit whose hook outlasts the timeout is stopped with SIGTERM, so
    /// git removes its `index.lock` and later git calls in the checkout work
    /// (DEV-1200).
    #[test]
    fn git_past_its_timeout_leaves_no_index_lock() {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        let marker = dir.path().join("hook-started");
        std::fs::create_dir_all(repo.join("hooks")).expect("hooks dir");
        git(&repo, &["init", "--quiet"]);
        for (key, value) in [("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false"), ("core.hooksPath", "hooks")] {
            git(&repo, &["config", key, value]);
        }
        std::fs::write(repo.join("file"), "a").expect("file");
        git(&repo, &["add", "file"]);
        git(&repo, &["commit", "--quiet", "-m", "a"]);
        let hook = repo.join("hooks").join("pre-commit");
        std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\nexec sleep 600\n", marker.display())).expect("hook");
        assert!(Command::new("chmod").arg("+x").arg(&hook).status().expect("chmod").success());
        std::fs::write(repo.join("file"), "b").expect("file");

        let error = super::git_command(&repo)
            .args(["commit", "--quiet", "--amend", "--no-edit", "--", "file"])
            .output_until(LIMIT, expires_once(&marker))
            .expect_err("the commit must time out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(!repo.join(".git").join("index.lock").exists(), "the stopped commit left index.lock");
        git(&repo, &["add", "file"]);
    }

    /// A child that ignores SIGTERM is killed after the grace, and the lock
    /// it left is removed; a lock that was there before is the caller's to
    /// keep (DEV-1200).
    #[test]
    fn killed_git_leaves_no_new_lock_behind() {
        let dir = tempfile::tempdir().expect("temp dir");
        let lock = dir.path().join("index.lock");
        let ready = dir.path().join("ready");
        for stale_lock in [Some(lock.as_path()), None] {
            let _ = std::fs::remove_file(&ready);
            let script = format!("trap '' TERM; touch '{}' '{}'; while :; do sleep 1; done", lock.display(), ready.display());
            let mut command = Command::new("sh");
            command.arg("-c").arg(script);
            let mut child = super::spawn_in_process_group(&mut command).expect("spawn");
            while !ready.exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
            super::stop_git(&mut child, Duration::from_millis(100), stale_lock);
            assert!(child.try_wait().expect("try_wait").is_some(), "the child still runs");
            assert_eq!(lock.exists(), stale_lock.is_none());
        }
    }

    /// The extra config reaches this thread's gits only, and the outer one is
    /// back once the inner is dropped (DEV-2517).
    #[test]
    fn extra_config_holds_for_its_thread_while_it_lives() {
        let dir = tempfile::tempdir().expect("temp dir");
        let read = |root: &std::path::Path| {
            let output = super::git_command(root).args(["config", "--get", "lotar.test"]).output().expect("git config");
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        let entry = |value: &str| vec![("lotar.test".to_string(), value.to_string())];
        assert_eq!(read(dir.path()), "");
        {
            let _outer = super::ExtraGitConfig::set(entry("outer"));
            assert_eq!(read(dir.path()), "outer");
            {
                let _inner = super::ExtraGitConfig::set(entry("in ner"));
                assert_eq!(read(dir.path()), "in ner");
            }
            assert_eq!(read(dir.path()), "outer");
            assert_eq!(std::thread::scope(|scope| scope.spawn(|| read(dir.path())).join().expect("thread")), "");
        }
        assert_eq!(read(dir.path()), "");
    }

    #[test]
    fn finished_command_returns_its_output() {
        let output = output_within(Command::new("sh").arg("-c").arg("echo out; echo err >&2; exit 3"), Duration::from_secs(10)).expect("output");
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
    }
}
