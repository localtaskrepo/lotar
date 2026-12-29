use crate::output::{LogLevel, OutputFormat, OutputRenderer};
use fs2::FileExt;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const SPRINT_LOCK_NAME: &str = "sprints";
/// The lock of the global config, in the tasks root ([`crate::config::lock`]).
pub const CONFIG_LOCK_NAME: &str = "config";
const MAX_PROJECT_PREFIX_LEN: usize = 64;

static REPORTED_CORRUPT_FILES: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn is_valid_project_prefix(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_PROJECT_PREFIX_LEN {
        return false;
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_alphanumeric() => {}
        _ => return false,
    }
    name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

pub fn validate_project_prefix(name: &str) -> Result<(), String> {
    if is_valid_project_prefix(name) {
        Ok(())
    } else {
        Err(format!("Invalid project prefix '{name}': use letters, digits, '-' and '_', starting with a letter or digit, up to {MAX_PROJECT_PREFIX_LEN} bytes"))
    }
}

pub fn warn_corrupt_once(path: &Path, reason: &str) {
    let should_report = REPORTED_CORRUPT_FILES.lock().map(|mut seen| seen.insert(path.to_path_buf())).unwrap_or(false);
    if should_report {
        OutputRenderer::new(OutputFormat::Text, LogLevel::Warn)
            .log_warn(format_args!("Skipping unreadable task file {} ({reason}); fix or remove it to restore the item", path.display()));
    }
}

/// Warn once per process that a task ID is stored in more than one file.
pub fn warn_duplicate_once(id: &str) {
    static REPORTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
    let should_report = REPORTED.lock().map(|mut seen| seen.insert(id.to_string())).unwrap_or(false);
    if should_report {
        OutputRenderer::new(OutputFormat::Text, LogLevel::Warn).log_warn(format_args!(
            "Task {id} is stored in more than one file; listing one of them. `lotar show {id}` names the files; delete the extra copy or give it a new number with `lotar task renumber {id} --file <path>`. Changes to {id} are refused until then"
        ));
    }
}

pub fn sprint_lock_name() -> &'static str {
    SPRINT_LOCK_NAME
}

#[doc(hidden)]
pub fn is_lock_contention(error: &std::io::Error, native_code: Option<i32>) -> bool {
    error.kind() == std::io::ErrorKind::WouldBlock || native_code.is_some_and(|code| error.raw_os_error() == Some(code))
}

thread_local! {
    /// The task, sprint and config locks this thread holds, oldest first (DEV-815).
    static HELD_LOCKS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A storage lock; dropping it releases the lock. Task, sprint and config locks,
/// which every CLI and web UI write waits for, are tracked per thread, so
/// [`check_no_storage_lock`] can tell when a thread runs a child process
/// under them (DEV-815).
#[derive(Debug)]
pub struct StorageLock {
    file: File,
    tracked: Option<PathBuf>,
    _budget: LockBudget,
}

impl StorageLock {
    /// A lock file this thread has locked by its own means (the
    /// relationship snapshot's shared locks), tracked like a task or sprint lock.
    pub fn tracked(file: File, path: PathBuf) -> Self {
        HELD_LOCKS.with(|held| held.borrow_mut().push(path.clone()));
        Self { file, tracked: Some(path), _budget: LockBudget::share() }
    }
}

impl std::ops::Deref for StorageLock {
    type Target = File;
    fn deref(&self) -> &File {
        &self.file
    }
}

impl Drop for StorageLock {
    fn drop(&mut self) {
        if let Some(path) = self.tracked.take() {
            // A lock dropped on another thread than it was taken on is not
            // in this thread's list; nothing to remove then.
            let _ = HELD_LOCKS.try_with(|held| {
                let mut held = held.borrow_mut();
                if let Some(index) = held.iter().rposition(|entry| *entry == path) {
                    held.remove(index);
                }
            });
        }
    }
}

/// The task, sprint and config locks this thread holds.
pub fn held_storage_locks() -> Vec<PathBuf> {
    HELD_LOCKS.try_with(|held| held.borrow().clone()).unwrap_or_default()
}

/// Called before this thread runs a child process (git, t3, an automation
/// `run` command) or waits for something such a process holds up. Every
/// write waits at most a few seconds for the task and sprint locks, so
/// holding one meanwhile turns other writers away (DEV-643, DEV-815). Debug
/// builds and tests panic with the locks and `what`; release builds go on.
pub fn check_no_storage_lock(what: &str) {
    if !cfg!(any(debug_assertions, test)) {
        return;
    }
    let held = held_storage_locks();
    if !held.is_empty() {
        let held: Vec<String> = held.iter().map(|path| path.display().to_string()).collect();
        panic!("{what} runs while this thread holds {}", held.join(", "));
    }
}

/// Overrides how long [`acquire_storage_lock`] waits for a busy lock
/// (milliseconds), in a command too.
pub const STORAGE_LOCK_WAIT_ENV: &str = "LOTAR_STORAGE_LOCK_WAIT_MS";
const DEFAULT_STORAGE_LOCK_WAIT: Duration = Duration::from_secs(2);

/// How long a command's write waits (DEV-1614): nobody sends it again.
const COMMAND_LOCK_WAIT: Duration = Duration::from_secs(30);

/// How long [`acquire_storage_lock`] waits for a busy lock in a process that
/// serves others (web UI, REST, MCP, the queue worker).
pub fn storage_lock_wait() -> Duration {
    crate::utils::time::env_millis(STORAGE_LOCK_WAIT_ENV, DEFAULT_STORAGE_LOCK_WAIT)
}

/// This process runs one command and ends.
static IS_COMMAND: AtomicBool = AtomicBool::new(false);
/// A write of this command gave up on a busy lock. Its later writes wait the
/// ordinary time, so an edit of many tasks doesn't wait 30 s for each.
static GAVE_UP: AtomicBool = AtomicBool::new(false);

/// From now on writes wait as a command's do ([`command_lock_wait`]).
pub fn wait_as_command() {
    IS_COMMAND.store(true, Ordering::Relaxed);
}

/// How long one write of this command waits for busy locks in total; `None`
/// in a process that serves others.
pub fn command_lock_wait() -> Option<Duration> {
    let default = if GAVE_UP.load(Ordering::Relaxed) { DEFAULT_STORAGE_LOCK_WAIT } else { COMMAND_LOCK_WAIT };
    IS_COMMAND.load(Ordering::Relaxed).then(|| crate::utils::time::env_millis(STORAGE_LOCK_WAIT_ENV, default))
}

/// A write of this command waited its whole [`command_lock_wait`] in vain.
pub fn gave_up_on_lock() {
    GAVE_UP.store(true, Ordering::Relaxed);
}

thread_local! {
    /// How many [`LockBudget`]s this thread holds, and how long it waited for
    /// locks since the first.
    static WAITED: std::cell::Cell<(usize, Duration)> = const { std::cell::Cell::new((0, Duration::ZERO)) };
}

/// While one is held, the waits of this thread count together against
/// [`command_lock_wait`]. Every [`StorageLock`] holds one, so a write that
/// takes several locks waits that long in total, not for each.
#[derive(Debug)]
pub struct LockBudget(());

impl LockBudget {
    pub fn share() -> Self {
        WAITED.with(|cell| {
            let (held, waited) = cell.get();
            cell.set((held + 1, waited));
        });
        Self(())
    }

    /// What is left of a command's wait; `None` in a process that serves others.
    pub fn left() -> Option<Duration> {
        command_lock_wait().map(|wait| wait.saturating_sub(WAITED.get().1))
    }
}

impl Drop for LockBudget {
    fn drop(&mut self) {
        let _ = WAITED.try_with(|cell| {
            let (held, waited) = cell.get();
            cell.set(if held > 1 { (held - 1, waited) } else { (0, Duration::ZERO) });
        });
    }
}

/// The refusal of a write whose lock at `path` stayed busy for `waited`.
pub fn busy_lock_message(path: &str, waited: Duration) -> String {
    let waited = if waited < Duration::from_secs(1) { format!("{} ms", waited.as_millis()) } else { format!("{} seconds", waited.as_secs()) };
    format!("Storage lock {path} is still busy after {waited}; retry after the other writer finishes; mutation was not run")
}

/// The lock a refusal ([`busy_lock_message`]) names. `None` for any other
/// text, also one that quotes a refusal: that write may have run in part.
pub fn refusing_lock(message: &str) -> Option<&str> {
    let (path, rest) = message.strip_prefix("Storage lock ")?.split_once(" is still busy after ")?;
    rest.ends_with("; mutation was not run").then_some(path)
}

/// Whether `text` (a command's output) holds a write a busy storage lock
/// refused: that write did not run, and runs once the lock frees (DEV-1265).
pub fn names_busy_storage_lock(text: &str) -> bool {
    text.lines().any(|line| line.contains("is still busy after") && line.contains("mutation was not run"))
}

/// Acquire an exclusive advisory directory lock, retrying contention for up
/// to [`storage_lock_wait`], or what is left of a command's longer wait
/// ([`LockBudget::left`]). The returned file owns the lock; dropping it releases the
/// lock on success, error, or panic. Only [`remove_unused_lock_file`] removes a
/// lock file: a lock taken on a file it removed is taken again on the new one.
/// Do not sweep atomic-write temp files here: other writers need not hold this
/// lock, so even an exclusive lock does not prove that their temp files are orphaned.
pub fn acquire_storage_lock(target_dir: &Path, lock_name: &str) -> std::io::Result<StorageLock> {
    match LockBudget::left() {
        Some(left) => acquire_from_budget(target_dir, lock_name, left),
        None => acquire_storage_lock_within(target_dir, lock_name, storage_lock_wait()),
    }
}

/// [`acquire_storage_lock`] for a thread that holds another lock: a command
/// too waits only the ordinary time, so the other lock's writers get their turn.
pub fn acquire_storage_lock_briefly(target_dir: &Path, lock_name: &str) -> std::io::Result<StorageLock> {
    match LockBudget::left() {
        Some(left) => acquire_from_budget(target_dir, lock_name, left.min(DEFAULT_STORAGE_LOCK_WAIT)),
        None => acquire_storage_lock_within(target_dir, lock_name, storage_lock_wait()),
    }
}

/// Wait for the lock and count the time against the command's budget; a
/// refusal names all the time this write waited.
fn acquire_from_budget(target_dir: &Path, lock_name: &str, wait: Duration) -> std::io::Result<StorageLock> {
    let _budget = LockBudget::share();
    let start = Instant::now();
    let result = acquire_storage_lock_within(target_dir, lock_name, wait);
    let (held, before) = WAITED.get();
    let waited = before + start.elapsed();
    WAITED.set((held, waited));
    result.map_err(|error| match refusing_lock(&error.to_string()) {
        Some(path) => {
            if LockBudget::left().is_some_and(|left| left.is_zero()) {
                gave_up_on_lock();
            }
            std::io::Error::new(error.kind(), busy_lock_message(path, waited))
        }
        None => error,
    })
}

/// [`acquire_storage_lock`] with its own wait for a busy lock.
pub fn acquire_storage_lock_within(target_dir: &Path, lock_name: &str, wait: Duration) -> std::io::Result<StorageLock> {
    let lock_path = target_dir.join(format!(".{lock_name}.lock"));
    // Task, sprint and finding locks live one level below the tasks root (a
    // project folder, `@sprints`); give the root its runtime .gitignore (DEV-271).
    if matches!(lock_name, "task" | "finding" | SPRINT_LOCK_NAME)
        && let Some(root) = target_dir.parent()
        && root.join("config.yml").is_file()
    {
        crate::storage::manager::ensure_runtime_gitignore(root);
    }
    let open = || {
        File::options().write(true).create(true).truncate(false).open(&lock_path).map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!("Cannot open storage lock {}: {e}; check the directory and permissions; mutation was not run", lock_path.display()),
            )
        })
    };
    let mut file = open()?;
    let start = Instant::now();
    let contention_code = fs2::lock_contended_error().raw_os_error();
    loop {
        match file.try_lock_exclusive() {
            Ok(()) if !is_current_lock_file(&file, &lock_path) => file = open()?,
            Ok(()) => {
                let shared = matches!(lock_name, "task" | SPRINT_LOCK_NAME | CONFIG_LOCK_NAME);
                return Ok(if shared { StorageLock::tracked(file, lock_path) } else { StorageLock { file, tracked: None, _budget: LockBudget::share() } });
            }
            Err(e) if is_lock_contention(&e, contention_code) => {
                if start.elapsed() >= wait {
                    return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, busy_lock_message(&lock_path.display().to_string(), start.elapsed())));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(std::io::Error::new(
                    e.kind(),
                    format!("Cannot acquire storage lock {}: {e}; check filesystem locking support and permissions; mutation was not run", lock_path.display()),
                ));
            }
        }
    }
}

/// Whether the locked `file` is still the one at `path`, and not one
/// [`remove_unused_lock_file`] removed after it was opened (DEV-1342).
pub fn is_current_lock_file(file: &File, path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (file.metadata(), fs::metadata(path)) {
            (Ok(open), Ok(named)) => open.dev() == named.dev() && open.ino() == named.ino(),
            (_, Err(err)) => err.kind() != std::io::ErrorKind::NotFound,
            (Err(_), Ok(_)) => true,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (file, path);
        true
    }
}

/// Remove the lock file at `path` when nobody holds it and it is older than
/// `older_than`, under its own lock, so a lock taken on it meanwhile is taken
/// again on a new file ([`is_current_lock_file`], DEV-1342). Whether it went.
/// Unix only: elsewhere an open file can't be removed.
pub fn remove_unused_lock_file(path: &Path, older_than: Duration) -> bool {
    if cfg!(not(unix)) {
        return false;
    }
    let Ok(file) = File::options().write(true).open(path) else {
        return false;
    };
    let old = file.metadata().and_then(|meta| meta.modified()).ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age >= older_than);
    old && file.try_lock_exclusive().is_ok() && is_current_lock_file(&file, path) && fs::remove_file(path).is_ok()
}

/// Run a mutation only after acquiring an exclusive advisory directory lock.
/// Contention is retried for up to two seconds. Dropping the file releases the
/// lock on success, error, or panic; only [`remove_unused_lock_file`] removes a lock file.
/// Do not sweep atomic-write temp files here: other writers need not hold this
/// lock, so even an exclusive lock does not prove that their temp files are orphaned.
pub fn with_storage_lock<T, E: From<std::io::Error>>(target_dir: &Path, lock_name: &str, f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    let _file = acquire_storage_lock(target_dir, lock_name)?;
    refuse_under_pending_transaction(target_dir)?;
    f()
}

/// Fail closed when a pending multi-file transaction journal exists for the
/// workspace this directory belongs to and journals a file inside this
/// directory (DEV-55 review L3). Checked after the advisory lock is acquired,
/// never before, so a journal cannot appear or be recovered around the check.
/// A transaction holds the task lock of every project it journals (and the
/// sprints lock, and the config lock when it journals the global config), so
/// a journal that touches the directory whose task or sprint lock we now hold
/// belongs to a crashed writer. A journal for other directories may be another
/// process's live transaction (DEV-823) and its rollback never restores files
/// here, so it does not apply. An unreadable
/// journal is treated as touching every directory. Refusing keeps
/// non-participating writers (task comments, direct sprint edits, scan
/// creation, project config changes) from mutating files a pending rollback
/// would need to restore.
fn refuse_under_pending_transaction(target_dir: &Path) -> std::io::Result<()> {
    let (Some(root), Some(owner)) = (target_dir.parent(), target_dir.file_name().and_then(|name| name.to_str())) else {
        return Ok(());
    };
    refuse_under_transaction_on(root, owner)
}

/// The same for the global config, whose lock the caller holds (DEV-2293): a
/// ticket write that adds a member journals it.
pub(crate) fn refuse_global_config_under_pending_transaction(root: &Path) -> std::io::Result<()> {
    refuse_under_transaction_on(root, crate::storage::transaction::GLOBAL_CONFIG)
}

fn refuse_under_transaction_on(root: &Path, owner: &str) -> std::io::Result<()> {
    let journal = root.join(crate::storage::transaction::JOURNAL_FILE_NAME);
    if crate::storage::transaction::pending_journal_touches(&journal, owner) {
        return Err(std::io::Error::other(PendingJournalRefusal(format!(
            "A pending task/sprint transaction journal exists at {}; a crashed multi-file mutation is waiting to be rolled back. Run any task create/update, sprint assignment, or sprint cleanup operation to trigger recovery, then retry this change",
            journal.display()
        ))));
    }
    Ok(())
}

/// Typed marker wrapping the pending-transaction refusal message (DEV-58):
/// REST error classification recognizes this client-correctable
/// coordination state by downcasting the `io::Error` payload instead of
/// matching on message text. Display is exactly the refusal message, so
/// existing diagnostics are unchanged.
#[derive(Debug)]
pub struct PendingJournalRefusal(pub String);

impl std::fmt::Display for PendingJournalRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PendingJournalRefusal {}

/// Sync the new file before atomically publishing it. Callers requiring durable
/// directory entries must also sync the parent directory after this succeeds.
/// Existing destination permissions are applied before writing any temp contents.
pub fn atomic_write_file(path: &Path, contents: &str) -> std::io::Result<()> {
    atomic_write_file_with_io(
        path,
        |file| {
            file.write_all(contents.as_bytes())?;
            file.sync_all()
        },
        |temp, target| fs::rename(temp, target),
    )
}

/// Byte-oriented variant of [`atomic_write_file`] for rollback payloads that
/// must reproduce exact original bytes (including non-UTF-8 content).
pub fn atomic_write_bytes(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    atomic_write_file_with_io(
        path,
        |file| {
            file.write_all(contents)?;
            file.sync_all()
        },
        |temp, target| fs::rename(temp, target),
    )
}

// Keep failure injection local so tests never depend on global hooks or privileges.
// Public only for tests/storage_safety_test.rs.
#[doc(hidden)]
pub fn atomic_write_file_with_io(
    path: &Path,
    prepare: impl FnOnce(&mut File) -> std::io::Result<()>,
    publish: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("target path has no parent directory"))?;
    let file_name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| std::io::Error::other("target path has no file name"))?;
    let permissions = match fs::metadata(path) {
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let unique = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".{}.tmp-{}-{}", file_name, std::process::id(), unique));
    // Exclusive creation means failure cleanup can only remove our own temp.
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(permissions) = &permissions {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Avoid even an empty temp being opened with broader access before chmod.
        options.mode(permissions.mode());
    }
    let mut file = options.open(&tmp_path)?;
    let prepared = permissions.map_or(Ok(()), |permissions| file.set_permissions(permissions)).and_then(|()| prepare(&mut file));
    drop(file);
    let result = prepared.and_then(|()| publish(&tmp_path, path));
    if result.is_err() {
        // Never unlink the destination or bypass its permissions to retry.
        let _ = fs::remove_file(&tmp_path);
    }
    result
}
