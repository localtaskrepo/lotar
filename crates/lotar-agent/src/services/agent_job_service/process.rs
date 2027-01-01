//! Runner processes: wrapper, environment, spawn, output reading and termination.

use super::*;

pub fn make_job_id() -> String {
    let stamp = Timestamp::now().strftime("%Y%m%dT%H%M%S%.3fZ").to_string();
    let counter = JOB_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("job-{stamp}-{counter}")
}

pub(super) fn wrap_runner_command(
    command: crate::services::agent_runner::RunnerCommand,
    job_id: &str,
    ticket_id: &str,
    runner: &str,
    tasks_dir: &std::path::Path,
) -> crate::services::agent_runner::RunnerCommand {
    let Some(wrapper_program) = resolve_wrapper_program() else {
        return command;
    };

    let mut args = vec![
        "--job-id".to_string(),
        job_id.to_string(),
        "--ticket-id".to_string(),
        ticket_id.to_string(),
        "--runner".to_string(),
        runner.to_string(),
        "--tasks-dir".to_string(),
        tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf()).to_string_lossy().to_string(),
        "--".to_string(),
        command.program.clone(),
    ];
    args.extend(command.args.iter().cloned());

    crate::services::agent_runner::RunnerCommand { program: wrapper_program, args, env: command.env }
}

pub(super) fn is_executable_file(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0)).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

pub(crate) fn resolve_wrapper_program() -> Option<String> {
    if let Ok(raw) = std::env::var(crate::services::agent_env::WRAPPER) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join(wrapper_executable_name());
        if is_executable_file(&candidate) {
            return Some(candidate.to_string_lossy().to_string());
        }
    }

    let path = std::env::var_os("PATH")?;
    for entry in std::env::split_paths(&path) {
        let candidate = entry.join(wrapper_executable_name());
        if is_executable_file(&candidate) {
            return Some(candidate.to_string_lossy().to_string());
        }
    }

    None
}

pub(super) fn wrapper_executable_name() -> &'static str {
    if cfg!(windows) { "lotar-agent-wrapper.exe" } else { "lotar-agent-wrapper" }
}

/// Seconds a stopped runner and what it started have after SIGTERM before
/// SIGKILL.
pub(super) const TERMINATE_GRACE: Duration = Duration::from_secs(5);

/// Stop a runner and everything it started: SIGTERM, then SIGKILL after
/// [`TERMINATE_GRACE`] to what is left (DEV-1187), so a process that ignores
/// SIGTERM doesn't outlive the job or a merge check's lock; also the
/// processes some CLIs (Codex, Copilot) start in a group of their own. The
/// caller holds the child's lock, which a cancel takes too: it doesn't wait
/// for a free process to list them (DEV-2493).
pub(super) fn terminate_child(child: &mut Child) {
    let _no_wait = crate::utils::spawn::NoStartPatience::new();
    crate::utils::git::stop_process_tree(child, TERMINATE_GRACE);
}

/// Stop what a runner or merge check that exited by itself left in its
/// process group (DEV-1226): what still runs [`OUTPUT_DRAIN_LIMIT`] after
/// `exited` gets SIGTERM, then SIGKILL after [`TERMINATE_GRACE`]. A shared
/// `sccache` server and the compilers it runs stay: it lives in the group of
/// the build that started it and serves every other job's build. Processes
/// the command moved to a group of their own are no longer found once it
/// exited.
#[cfg(unix)]
pub(super) fn sweep_leftovers(root: u32, exited: Instant) {
    let mut left = group_leftovers(root);
    let deadline = exited + OUTPUT_DRAIN_LIMIT;
    while !left.is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
        left = group_leftovers(root);
    }
    if left.is_empty() {
        return;
    }
    signal_each(&left, libc::SIGTERM);
    let deadline = Instant::now() + TERMINATE_GRACE;
    while !left.is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
        left = group_leftovers(root);
    }
    signal_each(&left, libc::SIGKILL);
}

/// The processes of `root`'s group, except an `sccache` server and the
/// compilers it runs for other jobs.
#[cfg(unix)]
fn group_leftovers(root: u32) -> Vec<u32> {
    let Ok(group) = i32::try_from(root) else { return Vec::new() };
    let Ok(mut system) = sysinfo::System::new() else {
        return Vec::new();
    };
    // The command line too: a server started through a link has the target's
    // name but the link's as `argv[0]`.
    let refresh = sysinfo::ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::OnlyIfNotSet);
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, refresh);
    let processes = system.processes();
    let is_sccache = |name: &std::ffi::OsStr| std::path::Path::new(name).file_stem().is_some_and(|stem| stem == "sccache");
    let below_sccache = |pid: &sysinfo::Pid| {
        let mut next = Some(*pid);
        // A parent cycle can't happen, but a pid reused mid-listing could make one.
        for _ in 0..64 {
            let Some(process) = next.and_then(|pid| processes.get(&pid)) else { return false };
            if is_sccache(process.name()) || process.cmd().first().is_some_and(|argv0| is_sccache(argv0)) {
                return true;
            }
            next = process.parent();
        }
        false
    };
    processes
        .keys()
        // SAFETY: getpgid(2) only reads the process's group.
        .filter(|pid| i32::try_from(pid.as_u32()).is_ok_and(|pid| unsafe { libc::getpgid(pid) } == group))
        .filter(|pid| !below_sccache(pid))
        .map(|pid| pid.as_u32())
        .collect()
}

#[cfg(unix)]
fn signal_each(pids: &[u32], signal: i32) {
    for pid in pids {
        // SAFETY: plain signal delivery to processes LoTaR's runner started.
        if let Ok(pid) = i32::try_from(*pid) {
            unsafe { libc::kill(pid, signal) };
        }
    }
}

/// The identity variable a job's agent records comments and tickets under.
pub const REPORTER_VAR: &str = "LOTAR_DEFAULT_REPORTER";

/// The name a job's lotar commands record as author and reporter (DEV-853):
/// the profile's own `env` value, else the agent's name, the runner's or, for
/// t3, its provider's (`claudeAgent` is `claude`), so `comment.author`
/// conditions on `claude` or `codex` match. `None` for a `command` runner,
/// which can be any program, and a t3 profile without a provider.
pub(super) fn job_reporter(
    providers: &crate::services::provider_registry::ProviderRegistry,
    profile: &AgentProfileDetail,
    runner_kind: AgentRunnerKind,
) -> Option<String> {
    if let Some(value) = crate::services::agent_runner::expand_env_map(&profile.env).remove(REPORTER_VAR) {
        return Some(value);
    }
    runner_backend(runner_kind).reporter(runner_kind, providers, profile)
}

/// The environment of a job's agent: LOTAR_* variables with the task it
/// works on, and this lotar build first on PATH.
pub(super) fn job_env(
    job_id: &str,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    profile: &AgentProfileDetail,
    runner_kind: AgentRunnerKind,
) -> HashMap<String, String> {
    let mut env = HashMap::new();
    if let Some(storage) = Storage::try_open(tasks_dir)
        && let Ok(task) = TaskService::get(&storage, ticket_id, None)
    {
        env.extend(build_lotar_env(&task, config, tasks_dir, None, job_context_for(job_id).as_ref()));
    }
    // The agent's lotar commands record it as author and reporter, not the
    // person whose lotar runs the job (DEV-853).
    if let Some(reporter) = job_reporter(&crate::services::provider_registry::ProviderRegistry::of(config), profile, runner_kind) {
        env.insert(REPORTER_VAR.to_string(), reporter);
    }
    // Not an automation `run` command, also when this lotar was started by
    // one: the agent's status and assignee changes are the job's outcome
    // (DEV-531).
    env.insert("LOTAR_AUTOMATION_EVENT".to_string(), String::new());
    // The agent calls the CLI itself; point it at this build, not whatever
    // `lotar` is first on its PATH (login shells and some CLIs reorder PATH).
    // The prompt names this binary by its absolute path (Claude Code refuses
    // a variable as the command), and its directory goes first on PATH.
    if let Some(bin) = current_lotar_binary() {
        if let Some(dir) = bin.parent() {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let mut dirs = vec![dir.to_path_buf()];
            dirs.extend(std::env::split_paths(&path));
            if let Ok(joined) = std::env::join_paths(dirs) {
                env.insert("PATH".to_string(), joined.to_string_lossy().to_string());
            }
        }
        env.insert("LOTAR_BIN".to_string(), bin.to_string_lossy().to_string());
    }
    env
}

/// Give the job the identity its lotar commands write with (DEV-2516), and
/// its environment the file that holds it.
pub(super) fn identify(
    job_id: &str,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    env: &mut HashMap<String, String>,
    worktree: Option<&std::path::Path>,
) -> std::io::Result<()> {
    use crate::services::job_identity::{IDENTITY_VAR, Start, issue};
    let profile = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id)?.record.agent_profile.clone());
    let agent = env.get(REPORTER_VAR).map(String::as_str);
    let file = issue(&Start { job: job_id, ticket: ticket_id, tasks_dir, agent, profile: profile.as_deref(), worktree })?;
    env.insert(IDENTITY_VAR.to_string(), file.to_string_lossy().to_string());
    Ok(())
}

/// Publish the job's spawned process, unless the job was cancelled or is
/// gone meanwhile: false then, and the caller stops the process.
pub(super) fn publish_process(job_id: &str, child: &Arc<Mutex<std::process::Child>>) -> bool {
    let Ok(mut registry) = JOB_REGISTRY.lock() else {
        return false;
    };
    match registry.jobs.get_mut(job_id) {
        Some(state) if state.record.status != AgentJobStatus::Cancelled => {
            state.runtime = Some(AgentJobRuntime::Process(Arc::clone(child)));
            true
        }
        _ => false,
    }
}

/// Run a `command` runner's program through the wrapper and log its output
/// lines.
#[expect(clippy::too_many_arguments, reason = "the job's independent inputs from run_job")]
pub(super) fn run_command(
    job_id: &str,
    profile: &AgentProfileDetail,
    job_prompt: &JobPrompt,
    env: HashMap<String, String>,
    working_dir: &std::path::Path,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    mut active_record: Option<crate::services::agent_active_jobs::ActiveJob>,
) -> RunEnd {
    let prompt = job_prompt.text.as_str();
    let prompt_file = match crate::services::agent_active_jobs::write_prompt(tasks_dir, job_id, prompt) {
        Ok(path) => path,
        Err(err) => return RunEnd::Failed(format!("Failed to write the prompt file: {err}")),
    };
    let mut command = match build_command(profile, prompt, &prompt_file) {
        Ok(command) => wrap_runner_command(command, job_id, ticket_id, AgentRunnerKind::Command.as_str(), tasks_dir),
        Err(err) => return RunEnd::Failed(err.to_string()),
    };
    command.env.extend(env);
    run_inputs::record(job_id, run_inputs::command_inputs(job_prompt, run_inputs::agent_profile_of(job_id), profile, working_dir, command.env.keys().cloned()));
    crate::storage::safety::check_no_storage_lock("the agent command");
    let mut cmd = Command::new(&command.program);
    cmd.args(&command.args).envs(command.env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.current_dir(working_dir);
    clear_repository_env(&mut cmd);

    if should_stop_job(job_id) {
        return RunEnd::Stopped;
    }
    // Spawned outside the job registry's lock, which every job's events and
    // cancels take: a slow fork under load stalls none of them (DEV-1207).
    let child = match crate::utils::git::spawn_in_process_group(&mut cmd) {
        Ok(child) => child,
        // A missing working directory and a missing program give the same OS error (DEV-2025).
        Err(err) if !working_dir.is_dir() => return RunEnd::Failed(format!("could not use the working directory '{}': {err}", working_dir.display())),
        Err(err) => return RunEnd::Failed(format!("could not start '{}': {err}", command.program)),
    };
    let child = Arc::new(Mutex::new(child));
    let stdout = child.lock().ok().and_then(|mut c| c.stdout.take());
    let stderr = child.lock().ok().and_then(|mut c| c.stderr.take());
    // A cancel that came during the spawn found no process to stop: this
    // stops it. Published under the lock, a later cancel stops it itself.
    if !publish_process(job_id, &child) {
        if let Ok(mut c) = child.lock() {
            terminate_child(&mut c);
            let _ = c.wait();
        }
        return RunEnd::Stopped;
    }
    if let Some(record) = active_record.as_mut() {
        record.child_pid = child.lock().map(|c| c.id()).unwrap_or_default();
        record.child_started = crate::services::agent_active_jobs::process_started(record.child_pid);
        crate::services::agent_active_jobs::register(tasks_dir, record);
    }

    let exited = Arc::new(AtomicBool::new(false));
    let prefixes = working_dir_prefixes(working_dir);
    let readers: Vec<_> =
        [stdout.map(|pipe| spawn_line_reader(pipe, job_id, &exited, &prefixes)), stderr.map(|pipe| spawn_line_reader(pipe, job_id, &exited, &prefixes))]
            .into_iter()
            .flatten()
            .collect();

    let mut watch = watch::JobWatch::new(job_id, tasks_dir, ticket_id, profile.stall_timeout_seconds).with_max_runtime(profile.max_runtime_minutes);
    let mut stalled = None;
    #[cfg(unix)]
    let mut exited_by_itself = None;
    let status = loop {
        // A cancel asked for by another process (`lotar agent cancel`).
        if crate::services::agent_active_jobs::cancel_requested(tasks_dir, job_id) {
            let _ = AgentJobService::cancel_job(job_id);
        }
        match watch.check() {
            Some(watch::WatchEnd::MovedOn) => {
                let _ = AgentJobService::cancel_job(job_id);
            }
            Some(watch::WatchEnd::Failed(why)) => {
                if let Ok(mut c) = child.lock() {
                    terminate_child(&mut c);
                    let _ = c.wait();
                }
                stalled = Some(why);
                break Err(std::io::Error::other("stalled"));
            }
            None => {}
        }
        if should_stop_job(job_id)
            && let Ok(mut c) = child.lock()
        {
            terminate_child(&mut c);
            break c.wait();
        }
        let status = child.lock().map_err(|_| std::io::Error::other("Job process unavailable")).and_then(|mut c| c.try_wait());
        match status {
            Ok(Some(status)) => {
                #[cfg(unix)]
                {
                    exited_by_itself = Some(Instant::now());
                }
                break Ok(status);
            }
            Ok(None) => {}
            Err(err) => {
                if let Ok(mut c) = child.lock() {
                    terminate_child(&mut c);
                    let _ = c.wait();
                }
                break Err(err);
            }
        }
        thread::sleep(Duration::from_millis(200));
    };
    exited.store(true, Ordering::Release);
    // Never join while holding the registry or child lock: readers publish events.
    let mut output_error = None;
    for reader in readers {
        let result = reader.join().unwrap_or_else(|_| Err(std::io::Error::other("Output reader panicked")));
        output_error = output_error.or(result.err());
    }
    #[cfg(unix)]
    if let Some(exited) = exited_by_itself
        && let Ok(root) = child.lock().map(|c| c.id())
    {
        sweep_leftovers(root, exited);
    }
    if should_stop_job(job_id) {
        return RunEnd::Stopped;
    }
    if let Some(why) = stalled {
        return RunEnd::Failed(why);
    }
    match (status, output_error) {
        (Ok(status), None) => RunEnd::Exited(status.code()),
        (Err(error), _) | (Ok(_), Some(error)) => RunEnd::Failed(format!("Runner output/process failed: {error}")),
    }
}

/// Log each output line of a `command` runner as progress.
pub(super) fn spawn_line_reader(
    pipe: impl JobOutputPipe + Send + 'static,
    job_id: &str,
    exited: &Arc<AtomicBool>,
    prefixes: &[String],
) -> thread::JoinHandle<std::io::Result<()>> {
    let job_id = job_id.to_string();
    let exited = Arc::clone(exited);
    let prefixes = prefixes.to_vec();
    thread::spawn(move || {
        read_job_output(pipe, &exited, OUTPUT_DRAIN_LIMIT, |line| {
            let msg = strip_prefixes(line.trim(), &prefixes);
            update_job(&job_id, |state| {
                state.agent_signs += 1;
                if !msg.is_empty() {
                    state.record.last_message = Some(msg.clone());
                    record_and_emit(state, "agent_job_progress", Some(msg.clone()));
                }
            });
        })
    })
}

/// Tool lines name files relative to the job's working directory. Agents
/// may report either spelling of it (macOS /var vs /private/var).
pub(super) fn working_dir_prefixes(working_dir: &std::path::Path) -> Vec<String> {
    let mut prefixes = vec![format!("{}/", working_dir.display())];
    if let Ok(canonical) = working_dir.canonicalize() {
        prefixes.push(format!("{}/", canonical.display()));
    }
    prefixes.sort_by_key(|prefix| std::cmp::Reverse(prefix.len()));
    prefixes.dedup();
    prefixes
}

pub(super) fn strip_prefixes(text: &str, prefixes: &[String]) -> String {
    prefixes.iter().fold(text.to_string(), |text, prefix| text.replace(prefix.as_str(), ""))
}

pub(super) trait JobOutputPipe: Read {
    fn output_ready(&self) -> std::io::Result<bool>;
    /// Bytes waiting to be read.
    fn output_available(&self) -> std::io::Result<usize>;
}

#[cfg(unix)]
impl<T: Read + std::os::fd::AsRawFd> JobOutputPipe for T {
    fn output_ready(&self) -> std::io::Result<bool> {
        let mut poll = libc::pollfd { fd: self.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // One reader owns this pipe; readiness permits a nonblocking-sized read.
        let result = unsafe { libc::poll(&mut poll, 1, 0) };
        if result < 0 { Err(std::io::Error::last_os_error()) } else { Ok(result > 0) }
    }

    fn output_available(&self) -> std::io::Result<usize> {
        let mut available: libc::c_int = 0;
        let result = unsafe { libc::ioctl(self.as_raw_fd(), libc::FIONREAD, &mut available) };
        if result < 0 { Err(std::io::Error::last_os_error()) } else { Ok(usize::try_from(available).unwrap_or(0)) }
    }
}

/// Bytes waiting in a pipe; `None` once the writer closed it (broken pipe).
#[cfg(windows)]
pub(super) fn peek_named_pipe_available(handle: std::os::windows::io::RawHandle) -> std::io::Result<Option<u32>> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        #[link_name = "PeekNamedPipe"]
        fn peek_named_pipe(
            handle: *mut std::ffi::c_void,
            buffer: *mut std::ffi::c_void,
            size: u32,
            read: *mut u32,
            available: *mut u32,
            remaining: *mut u32,
        ) -> i32;
    }
    let mut available = 0;
    let result = unsafe { peek_named_pipe(handle, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut available, std::ptr::null_mut()) };
    if result != 0 {
        return Ok(Some(available));
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(109) { Ok(None) } else { Err(error) }
}

#[cfg(windows)]
impl<T: Read + std::os::windows::io::AsRawHandle> JobOutputPipe for T {
    fn output_ready(&self) -> std::io::Result<bool> {
        // A closed pipe is ready: the read returns its end.
        Ok(peek_named_pipe_available(self.as_raw_handle())?.is_none_or(|available| available > 0))
    }

    fn output_available(&self) -> std::io::Result<usize> {
        Ok(peek_named_pipe_available(self.as_raw_handle())?.map_or(0, |available| usize::try_from(available).unwrap_or(0)))
    }
}

pub(super) fn read_job_output(mut pipe: impl JobOutputPipe, exited: &AtomicBool, drain_limit: Duration, mut on_line: impl FnMut(&str)) -> std::io::Result<()> {
    let mut pending = Vec::new();
    let mut buffer = [0; 8192];
    let mut drain_started = None;
    let mut unread_at_exit = None;
    loop {
        let process_exited = exited.load(Ordering::Acquire);
        if process_exited {
            // What the runner wrote before it exited is read however long its
            // lines take; only output after that (from descendants holding the
            // streams) is limited (DEV-358).
            let unread = *unread_at_exit.get_or_insert_with(|| pipe.output_available().unwrap_or(0));
            if unread == 0 && drain_started.get_or_insert_with(Instant::now).elapsed() > drain_limit {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("Runner output drain exceeded {drain_limit:?} after exit")));
            }
        }
        match pipe.output_ready() {
            Ok(true) => {}
            Ok(false) => {
                if process_exited {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                pending.extend_from_slice(&buffer[..count]);
                if let Some(unread) = unread_at_exit.as_mut() {
                    *unread = unread.saturating_sub(count);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
        let mut consumed = 0;
        for (index, byte) in pending.iter().enumerate() {
            if *byte == b'\n' {
                on_line(&String::from_utf8_lossy(&pending[consumed..=index]));
                consumed = index + 1;
            }
        }
        pending.drain(..consumed);
    }
    if !pending.is_empty() {
        on_line(&String::from_utf8_lossy(&pending));
    }
    Ok(())
}

pub struct RunningJobSlot<'a> {
    pub job_id: &'a str,
    pub ticket_id: &'a str,
    pub tasks_dir: &'a std::path::Path,
    /// When the job began to run: its provider slot was taken before, the
    /// slot of the ticket's next job after (DEV-987).
    pub started: jiff::Timestamp,
}

impl Drop for RunningJobSlot<'_> {
    fn drop(&mut self) {
        // All process/output teardown and context writes precede ownership transfer.
        // Keep this slot counted while cancellation automation schedules a successor.
        finalize_cancelled_job(self.job_id);
        // The rest runs for a cancelled job too, without a wait (DEV-2493).
        let _once = should_stop_job(self.job_id).then(crate::utils::spawn::NoStartPatience::new);
        // A job that ended before its runner launched leaves the queue (DEV-964).
        let unlaunched = JOB_REGISTRY.lock().ok().and_then(|mut registry| registry.jobs.get_mut(self.job_id)?.queue_entry.take());
        if let Some(entry) = unlaunched {
            let _ = AgentQueueService::launched(self.tasks_dir, &entry);
        }
        crate::services::agent_active_jobs::unregister(self.tasks_dir, self.job_id);
        // An end whose rules never ran, such as one cancelled as it ended.
        crate::services::automation_service::drop_held_job_end(self.tasks_dir, self.job_id);
        // A job that ended before its record was seen still holds the slot
        // its start took (DEV-987). It goes back before the job counts as
        // settled: a process that waits for that exits right then.
        crate::services::provider_gate::release(self.tasks_dir, self.ticket_id, Some(self.started));
        if let Ok(mut registry) = JOB_REGISTRY.lock() {
            if registry.active_by_ticket.get(self.ticket_id).is_some_and(|id| id == self.job_id) {
                registry.active_by_ticket.remove(self.ticket_id);
            }
            if let Some(state) = registry.jobs.get_mut(self.job_id) {
                state.runtime = None;
                state.worker_running = false;
            }
            registry.running_count = registry.running_count.saturating_sub(1);
        }
        process_pending_queue();
    }
}
