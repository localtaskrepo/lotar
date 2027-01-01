// Shared helpers compiled into every integration test binary; each binary
// uses a different subset, so unused items are expected per binary.
#![allow(dead_code, reason = "each test binary uses a different subset of these helpers")]

use assert_cmd::Command;
use assert_cmd::cargo::CargoError;
use ctor::ctor;
use dtor::dtor;
use lotar::Storage;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

// Re-export shared environment mutex for tests that mutate global env vars.
#[path = "../../../lotar-core/tests/common/env_mutex.rs"]
pub mod env_mutex;

// Removes the sockets of a test's harnessmux sessions (DEV-1786).
#[path = "../../../lotar-core/tests/common/harnessmux_sockets.rs"]
mod harnessmux_sockets;

// Minimal OpenAPI schema validator for semantic contract tests (DEV-82).
// Compiled into every test binary via `mod common`; only contract tests use it.
pub mod openapi_semantics;

// A fake T3 Code server that starts threads with a test's fake `t3` script (DEV-1096).
pub mod fake_t3_code;

// Shared instead of copied per test file (DEV-1219): starting `lotar`,
// running `git`, calling the MCP server in process, a check lock of the test's own.
pub mod check_lock;
pub mod cli;
pub mod git;
pub mod mcp;

/// Write a global config with project `project`, three statuses, types and
/// priorities, followed by `extra` lines; creates `tasks_dir` if needed.
pub fn write_minimal_config(tasks_dir: &std::path::Path, project: &str, extra: &str) {
    let mut content = format!(
        "default.project: {project}\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug, Chore]\nissue.priorities: [Low, Medium, High]\n"
    );
    if !extra.is_empty() {
        content.push_str(extra);
        if !extra.ends_with('\n') {
            content.push('\n');
        }
    }
    fs::create_dir_all(tasks_dir).expect("create tasks dir");
    fs::write(lotar::utils::paths::global_config_path(tasks_dir), content).expect("write config");
}

/// Whether process `pid` still runs (exists and is no zombie).
pub fn process_runs(pid: u32) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|out| out.status.success() && !String::from_utf8_lossy(&out.stdout).trim_start().starts_with('Z'))
}

/// Copy `sleep` to `path`, which must be named `sleep` too: uutils picks its
/// tool by that name. macOS kills a copied system binary until it is signed
/// again.
#[cfg(unix)]
pub fn copy_sleep(path: &std::path::Path) {
    fs::copy("/bin/sleep", path).unwrap();
    if cfg!(target_os = "macos") {
        let signed = std::process::Command::new("codesign").args(["-f", "-s", "-"]).arg(path).output().unwrap();
        assert!(signed.status.success(), "{}", String::from_utf8_lossy(&signed.stderr));
    }
}

/// `<program> 600` in `dir`, whose parent has exited; ended on drop.
#[cfg(unix)]
pub struct Orphan {
    pub pid: u32,
}

#[cfg(unix)]
impl Orphan {
    pub fn start(program: &std::path::Path, dir: &std::path::Path) -> Self {
        let script = r#""$0" 600 > /dev/null 2>&1 & echo $!"#;
        let output = std::process::Command::new("sh").args(["-c", script]).arg(program).current_dir(dir).output().unwrap();
        let orphan = Self { pid: String::from_utf8(output.stdout).unwrap().trim().parse().unwrap() };
        // The program must have replaced the shell's fork, and run on.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let ps = std::process::Command::new("ps").args(["-o", "ppid=,command=", "-p", &orphan.pid.to_string()]).output().unwrap();
        let ps = String::from_utf8_lossy(&ps.stdout).trim().to_string();
        assert!(ps.starts_with("1 ") && ps.contains("sleep 600"), "no orphan: {ps:?}");
        orphan
    }

    pub fn runs(&self) -> bool {
        process_runs(self.pid)
    }
}

#[cfg(unix)]
impl Drop for Orphan {
    fn drop(&mut self) {
        if self.runs() {
            let _ = std::process::Command::new("kill").args(["-9", &self.pid.to_string()]).status();
            while self.runs() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
}

/// Test fixtures to create isolated work directories per test.
pub struct TestFixtures {
    pub temp_dir: TempDir,
    pub tasks_root: PathBuf,
    /// Of the `HARNESSMUX_HOME` a test puts at `harnessmux` in `temp_dir`.
    _sockets: harnessmux_sockets::HarnessmuxSockets,
}

/// A binary of the root package (`lotar`, `lotar-agent-wrapper`, DEV-497).
/// Cargo sets no `CARGO_BIN_EXE_*` for these tests of crates/lotar-lib; the
/// binaries land in the profile directory, an ancestor of this test binary
/// (`target/<profile>/deps/` up to Rust 1.99, `target/<profile>/build/<pkg>/<hash>/out/`
/// from 1.100 on). Cargo builds them when the tests run for the whole workspace
/// (the default); with `-p lotar-lib` alone they may be stale or missing, so a
/// stale one fails the test instead of running old code (DEV-1255).
pub fn workspace_bin(name: &str) -> PathBuf {
    let test_exe = std::env::current_exe().expect("path of the test binary");
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let bin = test_exe.ancestors().skip(1).map(|dir| dir.join(&file)).find(|bin| bin.is_file());
    let bin =
        bin.unwrap_or_else(|| panic!("{file} is missing next to {}: build the whole workspace (cargo build, or run the tests without -p)", test_exe.display()));
    let checkout = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if let Some(reason) = stale_bin_reason(&bin, &checkout) {
        panic!("{} is stale ({reason}): build the whole workspace (cargo build, or run the tests without -p)", bin.display());
    }
    bin
}

/// Why `bin` is older than the code of `checkout` it was built from, per the
/// dep-info file cargo writes next to it (`<bin>.d`: `<bin>: <input> <input> ...`).
/// Its inputs are the files the build read, so test-only modules don't count.
/// `None` when it is current or there is no dep-info to tell.
///
/// Only a plain `cargo build` writes that file: a test build in a `target/`
/// cloned from another checkout leaves the clone's, which names the other
/// checkout, next to a fresh binary. So its inputs are looked up in `checkout`,
/// whose files are newer than a binary that came with the clone (DEV-1582).
pub fn stale_bin_reason(bin: &std::path::Path, checkout: &std::path::Path) -> Option<String> {
    let dep_info = fs::read_to_string(bin.with_extension("d")).ok()?;
    let built = fs::metadata(bin).and_then(|meta| meta.modified()).ok()?;
    // Paths in dep-info escape spaces as `\ `; split on the unescaped ones.
    let escaped = dep_info.lines().next()?.replace("\\ ", "\u{0}");
    let (output, inputs) = escaped.split_once(": ")?;
    let path = |token: &str| PathBuf::from(token.replace('\u{0}', " "));
    let output = path(output);
    let mut inputs: Vec<PathBuf> = inputs.split_whitespace().map(path).collect();
    if output.canonicalize().ok() != bin.canonicalize().ok() {
        // The other checkout is the folder that holds the output and every input.
        let other = output.ancestors().find(|dir| inputs.iter().all(|input| input.starts_with(dir)));
        inputs = inputs.iter().filter_map(|input| Some(checkout.join(input.strip_prefix(other?).ok()?))).filter(|input| input.is_file()).collect();
        if inputs.is_empty() {
            return Some(format!("built as {}, in another checkout", output.display()));
        }
    }
    inputs.iter().find_map(|input| {
        let changed = fs::metadata(input).and_then(|meta| meta.modified()).ok()?;
        (changed > built).then(|| format!("{} changed after it was built", input.display()))
    })
}

/// The `lotar` binary of the root package.
pub fn lotar_bin() -> PathBuf {
    workspace_bin("lotar")
}

/// A shell condition that holds while this test process runs (DEV-861).
///
/// Test jobs that wait for a release file add it to their loop:
/// `while [ ! -f "<release>" ] && <this>; do sleep 0.05; done`. A test that
/// fails, panics in a drop or is killed on a timeout writes no release file;
/// the loop, and with it the detached `lotar agent worker` waiting on the job,
/// would otherwise run until reboot. Contains no quotes, so it fits inside
/// single- and double-quoted shell and YAML strings.
pub fn while_this_test_runs() -> String {
    while_process_runs(std::process::id())
}

/// A shell condition that holds while process `pid` runs.
pub fn while_process_runs(pid: u32) -> String {
    format!("kill -0 {pid} 2>/dev/null")
}

/// Build a `lotar` CLI child command with the test defaults applied
/// child-scoped (DEV-80): the child always runs with
/// `LOTAR_IGNORE_HOME_CONFIG=1` and without `RUST_TEST_THREADS`, independent
/// of the test process environment, which stays owned by guards and the
/// process constructor baseline.
pub fn lotar_cmd() -> Result<Command, CargoError> {
    let mut cmd = Command::new(lotar_bin());
    cmd.env_remove("RUST_TEST_THREADS");
    cmd.env("LOTAR_IGNORE_HOME_CONFIG", "1");
    Ok(cmd)
}

/// `sh` that sets `w` to the pid of the `lotar agent worker` a job runs
/// under: the job's parent is the runner wrapper, the worker is further up.
#[cfg(unix)]
pub const FIND_AGENT_WORKER_SH: &str =
    "w=$PPID; while [ \"$w\" -gt 1 ] && ! ps -o command= -p $w | grep -q ' agent worker$'; do w=$(ps -o ppid= -p $w | tr -d ' '); done";

/// Wait for the queue worker `pid` to exit. Once its lock is free it still
/// runs for a moment, and anything it writes then would recreate a fixture
/// folder the test already removed (DEV-840).
#[cfg(unix)]
pub fn wait_for_worker_exit(pid: &str, limit: std::time::Duration) {
    assert!(pid.parse::<u32>().is_ok_and(|pid| pid > 1), "the job found no worker: {pid:?}");
    let deadline = std::time::Instant::now() + limit;
    while std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().is_ok_and(|status| status.success()) {
        assert!(std::time::Instant::now() < deadline, "the queue worker {pid} did not exit");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[ctor(unsafe)]
unsafe fn init_lotar_test_environment() {
    scrub_repository_routing_env();
    isolate_tmpdir_under_owned_scratch();
    reset_lotar_test_environment();
    // No queue worker from a test's `lotar` calls: one that starts late
    // under load, after its test removed the temp folder, recreates an empty
    // `.tasks` there from `--tasks-dir` (DEV-801). Worker tests remove the
    // variable for their `lotar` commands.
    let _guard = env_mutex::lock_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER");
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    }
    // Tests that call the services in process need automation (DEV-634).
    lotar::install_hooks();
}

/// Remove inherited Git repository-routing variables once per test process.
///
/// Raw fixture helpers that shell out to `Command::new("git")` inherit the
/// launching environment; an absolute `GIT_DIR`/`GIT_WORK_TREE`/injected
/// `GIT_CONFIG*` inherited from a wrapper process could direct fixture git
/// operations outside the test's owned temporary root before any assertion
/// runs. The ctor scrub gives every test process (npm runner and raw nextest
/// alike) a routing-clean baseline while preserving transport auth, SSH,
/// identity, and `PATH`. The key inventory is
/// [`lotar::utils::git::is_repository_routing_key`] — the same policy the
/// production `git_command` factory enforces per child. Case-supplied
/// `EnvVarGuard` scopes in negative tests still run AFTER this scrub and
/// keep working exactly as before.
pub fn scrub_repository_routing_env() {
    let offenders: Vec<String> = std::env::vars().map(|(key, _)| key).filter(|key| lotar::utils::git::is_repository_routing_key(key)).collect();
    for key in offenders {
        let _guard = env_mutex::lock_var(&key);
        // Manipulating process-wide env vars requires `unsafe`. Keep scope
        // tiny; the ctor runs before any test thread exists.
        unsafe {
            std::env::remove_var(&key);
        }
    }
}

/// Process-owned scratch directory that TMPDIR is redirected to (DEV-90).
static OWNED_SCRATCH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

const SCRATCH_BASE_NAME: &str = ".lotar-test-scratch";

/// Keep test fixtures from being siblings of unrelated workspaces (DEV-90).
///
/// `StorageLocator::candidate_task_roots` scans the visible sibling
/// directories of a workspace for extra `.tasks` roots (monorepo discovery).
/// Fixtures created directly under the shared session temp dir therefore sit
/// next to every leftover scratch workspace: a sibling with its own `.tasks`
/// and a colliding project prefix leaks phantom tasks into search results
/// (six deterministic sync-suite failures during DEV-55 verification).
///
/// Redirect TMPDIR to a per-process scratch named `<pid>-<nanos>` nested
/// under a dot-prefixed base — dot directories are invisible to the sibling
/// scan. Under nextest every test runs in its own process, so fixtures of
/// different tests stop being siblings of each other and of unrelated
/// leftovers entirely; multiple fixtures inside one test remain siblings,
/// exactly as before.
///
/// Cleanup: the `#[dtor]` removes this process's scratch (normally empty
/// apart from its automation state) and the base once it is empty, on a
/// regular exit; each new process also sweeps base entries whose owning pid
/// is gone, in case a process was killed before its destructors ran. Leaked
/// scratches are invisible to sibling scans either way.
fn isolate_tmpdir_under_owned_scratch() {
    if OWNED_SCRATCH.get().is_some() {
        return;
    }
    let base = std::env::temp_dir().join(SCRATCH_BASE_NAME);
    sweep_scratches_of_dead_owners(&base);
    let scratch =
        base.join(format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0),));
    // Retry: a finishing process removes the base once it is empty, which can
    // happen between creating the base and the scratch inside it.
    if !(0..3).any(|_| std::fs::create_dir_all(&scratch).is_ok()) {
        return; // keep the shared temp dir behavior on unusable filesystems
    }
    // Manipulating process-wide env vars requires `unsafe`. Keep scope tiny;
    // the ctor runs before any test thread exists.
    unsafe {
        std::env::set_var("TMPDIR", &scratch);
    }
    let _ = OWNED_SCRATCH.set(scratch);
}

/// Remove scratch directories whose creating process no longer exists. A
/// scratch is owned by exactly one short-lived test process; a live owner (or
/// a recycled pid) only makes the sweep skip an entry, never removes a dir
/// still in use. Unix-only, like the fs2 locking these tests exercise.
#[cfg(unix)]
fn sweep_scratches_of_dead_owners(base: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let own_pid = std::process::id();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Some(owner) = name.split('-').next().and_then(|pid| pid.parse::<u32>().ok()) else {
            continue;
        };
        if owner == own_pid {
            continue;
        }
        // Signal 0 probes existence only; ESRCH means the owner is gone.
        let dead = unsafe { libc::kill(owner as i32, 0) == -1 } && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if dead {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(not(unix))]
fn sweep_scratches_of_dead_owners(_base: &std::path::Path) {}

#[dtor(unsafe)]
unsafe fn cleanup_owned_scratch() {
    // Best effort: normally empty because every fixture temp dir removes its
    // own tree on drop. Failures leave only an invisible dot-nested dir that
    // a later process sweeps once this pid is gone.
    if let Some(scratch) = OWNED_SCRATCH.get() {
        let _ = std::fs::remove_dir_all(scratch.join(AUTOMATION_STATE_NAME));
        let _ = std::fs::remove_dir_all(scratch.join(AGENT_QUEUE_NAME));
        let _ = std::fs::remove_dir_all(scratch.join(TRUST_DIR_NAME));
        let _ = std::fs::remove_dir_all(scratch.join(TASK_INDEX_NAME));
        let _ = std::fs::remove_dir_all(scratch.join(PUSH_STATE_NAME));
        let _ = std::fs::remove_dir(scratch);
        if let Some(base) = scratch.parent() {
            let _ = std::fs::remove_dir(base); // only succeeds once no other process uses it
        }
    }
}

const AUTOMATION_STATE_NAME: &str = "automation-state";
const AGENT_QUEUE_NAME: &str = "agent-queue";
const TRUST_DIR_NAME: &str = "trust";
const TASK_INDEX_NAME: &str = "task-index";
const PUSH_STATE_NAME: &str = "push";

/// Remove shared LOTAR environment variables and ignore home config for deterministic tests.
///
/// DEV-80 ownership contract:
/// - The process constructor calls this once before any test thread exists;
///   it is the only environment writer besides `EnvVarGuard` scopes.
/// - Test fixtures (`TestFixtures::new`, [`temp_dir`]) never mutate the
///   process environment; mid-test scopes must use `EnvVarGuard` so previous
///   values are restored.
/// - Each variable's mutex is held only around the mutation itself: a
///   concurrent guard holder is serialized with this reset, never silently
///   clobbered by it. The per-variable mutexes are not reentrant, so callers
///   must not already hold an `EnvVarGuard`/`lock_var` for any listed
///   variable.
pub fn reset_lotar_test_environment() {
    for var in ["LOTAR_TASKS_DIR", "LOTAR_HOME", "LOTAR_TEST_SILENT", "LOTAR_IGNORE_ENV_TASKS_DIR"] {
        let _guard = env_mutex::lock_var(var);
        // Manipulating process-wide env vars requires `unsafe`. Keep scope tiny.
        unsafe {
            std::env::remove_var(var);
        }
    }
    // Config overrides from the caller (an agent's LOTAR_DEFAULT_REPORTER)
    // would beat the fixtures' own config (DEV-336).
    for var in lotar::config::env_overrides::env_override_definitions().flat_map(|definition| definition.env_vars) {
        let _guard = env_mutex::lock_var(var);
        unsafe {
            std::env::remove_var(var);
        }
    }
    let _guard = env_mutex::lock_var("LOTAR_IGNORE_HOME_CONFIG");
    unsafe {
        std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "1");
    }
    // Fixture workspaces are written by the tests themselves; trust their
    // automation commands and agent profiles (DEV-259). Trust-gate tests
    // clear this explicitly and point LOTAR_TRUST_FILE at a temp file.
    let _guard = env_mutex::lock_var("LOTAR_TRUST_ALL");
    unsafe {
        std::env::set_var("LOTAR_TRUST_ALL", "1");
    }
    // Automation cooldowns persist in a state file (DEV-278); keep the
    // tests' out of the user's cache directory, in the process scratch that
    // the destructor removes. Entries are keyed by tasks directory, so tests
    // sharing the file don't see each other's.
    let state_dir = OWNED_SCRATCH.get().cloned().unwrap_or_else(std::env::temp_dir).join(AUTOMATION_STATE_NAME);
    let _guard = env_mutex::lock_var("LOTAR_AUTOMATION_STATE_DIR");
    unsafe {
        std::env::set_var("LOTAR_AUTOMATION_STATE_DIR", state_dir);
    }
    // Agent job records and queue files (DEV-380) likewise; tests that
    // inspect them point the variable at their own fixture instead.
    let queue_dir = OWNED_SCRATCH.get().cloned().unwrap_or_else(std::env::temp_dir).join(AGENT_QUEUE_NAME);
    let _guard = env_mutex::lock_var("LOTAR_AGENT_QUEUE_DIR");
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue_dir);
    }
    // The task index (DEV-1332) likewise; entries are keyed by project
    // folder, so tests sharing it don't see each other's.
    let index_dir = OWNED_SCRATCH.get().cloned().unwrap_or_else(std::env::temp_dir).join(TASK_INDEX_NAME);
    let _guard = env_mutex::lock_var("LOTAR_TASK_INDEX_DIR");
    unsafe {
        std::env::set_var("LOTAR_TASK_INDEX_DIR", index_dir);
    }
    // Push devices and the server's push key (DEV-2515) likewise; push tests
    // set their own folder.
    let push_dir = OWNED_SCRATCH.get().cloned().unwrap_or_else(std::env::temp_dir).join(PUSH_STATE_NAME);
    let _guard = env_mutex::lock_var("LOTAR_PUSH_STATE_DIR");
    unsafe {
        std::env::set_var("LOTAR_PUSH_STATE_DIR", push_dir);
    }
    // Trust records likewise: a test that clears LOTAR_TRUST_ALL and saves
    // automation rules trusts its fixture, and the home folder's trust file
    // collected every one (DEV-1282). Trust tests set their own file.
    let trust_file = OWNED_SCRATCH.get().cloned().unwrap_or_else(std::env::temp_dir).join(TRUST_DIR_NAME).join("trust.yml");
    let _guard = env_mutex::lock_var("LOTAR_TRUST_FILE");
    unsafe {
        std::env::set_var("LOTAR_TRUST_FILE", trust_file);
    }
    // The memory gate (DEV-623) would hold jobs whenever the machine running
    // the tests is short of memory; memory gate tests set their own reading.
    let _guard = env_mutex::lock_var("LOTAR_MEMORY_READING");
    unsafe {
        std::env::set_var("LOTAR_MEMORY_READING", "normal");
    }
    // The disk gate (DEV-837) likewise when the disk is nearly full.
    let _guard = env_mutex::lock_var("LOTAR_DISK_FREE_GB");
    unsafe {
        std::env::set_var("LOTAR_DISK_FREE_GB", "1000");
    }
    // The machine's check lock (DEV-784) would hold a merge job's checks
    // while another run on the machine holds it, past the tests' deadlines
    // (DEV-890). `npm test` sets this for its tests already; a direct
    // `cargo nextest run` doesn't.
    let _guard = env_mutex::lock_var("LOTAR_CHECK_LOCK_HELD");
    unsafe {
        std::env::set_var("LOTAR_CHECK_LOCK_HELD", "1");
    }
}

/// Create an isolated temp directory without mutating the process
/// environment (DEV-80): live `EnvVarGuard` values survive this call.
pub fn temp_dir() -> TempDir {
    TempDir::new().expect("Failed to create temp directory")
}

impl TestFixtures {
    /// Create isolated workspace fixtures.
    ///
    /// DEV-80: fixture construction owns no environment state. Values owned
    /// by live `EnvVarGuard`s survive fixture creation, and the deterministic
    /// baseline (cleared LOTAR vars, `LOTAR_IGNORE_HOME_CONFIG=1`) is owned
    /// by the process constructor plus the child-scoped defaults in
    /// [`lotar_cmd`].
    pub fn new() -> Self {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let tasks_root = temp_dir.path().join(".tasks");
        fs::create_dir_all(&tasks_root).expect("Failed to create tasks directory");

        let _sockets = harnessmux_sockets::HarnessmuxSockets::of(&temp_dir.path().join("harnessmux"));
        Self { temp_dir, tasks_root, _sockets }
    }

    pub fn create_storage(&self) -> Storage {
        Storage::new(&self.tasks_root.clone())
    }

    pub fn get_temp_path(&self) -> &std::path::Path {
        self.temp_dir.path()
    }

    /// Run a lotar command with the given arguments and return the output
    pub fn run_command(&self, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        // Create a basic Cargo.toml if it doesn't exist for project detection
        let cargo_toml_path = self.temp_dir.path().join("Cargo.toml");
        if !cargo_toml_path.exists() {
            std::fs::write(&cargo_toml_path, "[package]\nname = \"test-project\"\nversion = \"0.1.0\"\nedition = \"2021\"")?;

            // Create src directory and main.rs for a valid Rust project
            let src_dir = self.temp_dir.path().join("src");
            std::fs::create_dir_all(&src_dir)?;
            std::fs::write(src_dir.join("main.rs"), "fn main() { println!(\"Hello, world!\"); }")?;
        }

        let mut cmd = lotar_cmd().map_err(|e| -> Box<dyn std::error::Error> { Box::new(e) })?;
        let output = cmd.env("LOTAR_TEST_SILENT", "1").args(args).current_dir(self.temp_dir.path()).output()?;

        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).to_string())
        } else {
            Err(format!("Command failed: {}", String::from_utf8_lossy(&output.stderr)).into())
        }
    }

    /// Create a config file in the specified directory
    pub fn create_config_in_dir(&self, dir: &std::path::Path, content: &str) {
        let config_path = dir.join("config.yml");
        std::fs::write(&config_path, content).expect("Failed to create config file");
    }
}

/// Extract a task identifier from CLI output (text or JSON).
pub fn extract_task_id_from_output(output: &str) -> Option<String> {
    // JSON payloads may nest the task ID within "task" or expose "task_id" directly.
    if let Ok(json) = serde_json::from_str::<Value>(output) {
        if let Some(id) = json.get("task").and_then(|task| task.get("id").and_then(Value::as_str)) {
            return Some(id.to_string());
        }
        if let Some(id) = json.get("task_id").and_then(Value::as_str) {
            return Some(id.to_string());
        }
    }

    // Prefer explicit creation messages when present.
    for line in output.lines() {
        if let Some(id) = line.split("Created task: ").nth(1).and_then(|rest| rest.split_whitespace().next()) {
            return Some(id.to_string());
        }
    }

    // Fallback heuristic: find the first token resembling PREFIX-123.
    output
        .split_whitespace()
        .find(|token| token.contains('-') && token.chars().any(|c| c.is_ascii_digit()))
        .map(|token| token.trim_end_matches(':').to_string())
}

/// Convenience wrapper to parse IDs from binary stdout captures.
pub fn extract_task_id_from_bytes(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    extract_task_id_from_output(&text)
}

/// Command helpers shared across CLI tests
pub fn cargo_bin_silent() -> Command {
    // Spawn lotar with LOTAR_TEST_SILENT=1 to suppress non-essential warnings in tests
    let mut cmd = lotar_cmd().expect("binary 'lotar' not found");
    cmd.env("LOTAR_TEST_SILENT", "1");
    cmd
}

/// Spawn the CLI with LOTAR_TEST_SILENT and cwd set to the fixture dir.
pub fn cargo_bin_in(fixtures: &TestFixtures) -> Command {
    let mut cmd = cargo_bin_silent();
    cmd.current_dir(fixtures.get_temp_path());
    cmd
}

// Note: Test functions for common utilities have been removed to prevent duplication
// across all test files that import this module. Each test file should test its own functionality.

/// Result of the runtime Git capability probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitProbe {
    pub available: bool,
    pub reason: String,
}

/// Whether git-dependent tests can run in this environment.
///
/// Some sandboxed runtimes forbid creating anything named `.git` outside the
/// workspace, which makes every test that runs `git init` fail with
/// "Operation not permitted". Git-dependent tests are always compiled
/// (DEV-79); they live in source-local `git_required` modules that the
/// gitless nextest profile excludes when this probe fails, and guarded tests
/// call `require_git()` to fail closed if selected anyway. This runtime probe
/// performs what the tests actually need — a real `git init` inside an
/// isolated temporary directory — and verifies the `.git` artifact exists
/// afterwards.
///
/// Environment-variable overrides are deliberately not provided; the
/// designated-runner environment contract is tracked separately (DEV-80).
pub fn git_available() -> bool {
    git_capability().available
}

/// Cached outcome of the runtime Git capability probe.
pub fn git_capability() -> &'static GitProbe {
    static CAPABILITY: std::sync::OnceLock<GitProbe> = std::sync::OnceLock::new();
    CAPABILITY.get_or_init(|| probe_git_with_binary(None))
}

/// Fail closed for tests that require Git.
///
/// Guarded tests call this instead of returning silently when Git is
/// unavailable: a selected test that cannot exercise its Git-dependent path
/// must fail with a diagnostic rather than report a pass (DEV-79).
#[track_caller]
pub fn require_git() {
    let probe = git_capability();
    let reason = if probe.reason.is_empty() { "unknown reason" } else { &probe.reason };
    assert!(probe.available, "this test requires Git, but the runtime capability probe failed: {reason}. Failing closed instead of passing silently (DEV-79)");
}

/// Probe Git with the environment-resolved `git` binary in a fresh temp dir.
pub fn probe_git_with_binary(git_binary: Option<&std::path::Path>) -> GitProbe {
    match tempfile::tempdir() {
        Ok(tmp) => probe_git_in(tmp.path(), git_binary),
        Err(err) => GitProbe { available: false, reason: format!("cannot create probe directory: {err}") },
    }
}

/// Pass through the Windows bootstrap variables a child process requires
/// (`SystemRoot` et al.) without leaking any parent Git configuration. HOME
/// bases (`HOME`/`USERPROFILE`/`XDG_CONFIG_HOME`) are always overridden with
/// the owned root by the caller.
#[cfg(windows)]
fn apply_windows_bootstrap_env(command: &mut std::process::Command, owned_root: &std::path::Path) {
    const BOOTSTRAP_KEYS: &[&str] = &["SystemRoot", "windir", "TEMP", "TMP", "COMSPEC"];
    for key in BOOTSTRAP_KEYS {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.env("USERPROFILE", owned_root);
}

#[cfg(not(windows))]
fn apply_windows_bootstrap_env(_command: &mut std::process::Command, _owned_root: &std::path::Path) {}

/// Run the real Git capability probe inside `probe_root`.
///
/// `git_binary` is `None` to resolve `git` from the environment (what the
/// cached capability uses) or a path to a controlled executable, which lets
/// the probe's own tests drive failure and missing-binary outcomes
/// deterministically on any platform.
pub fn probe_git_in(probe_root: &std::path::Path, git_binary: Option<&std::path::Path>) -> GitProbe {
    let repo = probe_root.join("repo");
    if let Err(err) = fs::create_dir(&repo) {
        return GitProbe { available: false, reason: format!("cannot prepare probe repository directory: {err}") };
    }
    let gitconfig = probe_root.join("gitconfig");
    if let Err(err) = fs::write(&gitconfig, "") {
        return GitProbe { available: false, reason: format!("cannot prepare probe gitconfig: {err}") };
    }
    let program = git_binary.unwrap_or_else(|| std::path::Path::new("git"));
    let mut command = std::process::Command::new(program);
    command
        .arg("init")
        .arg("--quiet")
        .arg(&repo)
        // Fresh child environment (DEV-79 review): an inherited absolute
        // GIT_DIR/GIT_WORK_TREE could direct `git init` outside this owned
        // probe root BEFORE the artifact check runs. Only PATH (to resolve
        // the binary) and owned HOME/config variables survive; Windows adds
        // the process bootstrap variables it requires.
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", probe_root)
        .env("USERPROFILE", probe_root)
        .env("XDG_CONFIG_HOME", probe_root.join(".config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &gitconfig)
        .current_dir(probe_root)
        .stdin(std::process::Stdio::null());
    apply_windows_bootstrap_env(&mut command, probe_root);
    let output = command.output();
    match output {
        Ok(output) if output.status.success() => {
            if repo.join(".git").exists() {
                GitProbe { available: true, reason: String::new() }
            } else {
                GitProbe { available: false, reason: format!("`git init` exited successfully but left no .git artifact in {}", repo.display()) }
            }
        }
        Ok(output) => GitProbe {
            available: false,
            reason: format!("`git init` failed with status {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()),
        },
        Err(err) => GitProbe { available: false, reason: format!("cannot run git: {err}") },
    }
}
