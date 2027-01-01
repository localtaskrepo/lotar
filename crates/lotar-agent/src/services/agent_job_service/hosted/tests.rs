use super::super::RunnerBackend;
use super::*;
use crate::config::AgentConfigExt;
use crate::errors::AgentResult;
use crate::services::agent_active_jobs::{process_alive, stops_running};
use crate::services::agent_hosts::{self, ThreadHost};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;

/// A Mac checkout and a "host" in one temp folder: the fake ssh runs each
/// command here, with `<root>/mac` paths rewritten to `<root>/host`, logs
/// it to `<root>/ssh.log`, and fakes `-R` (a socket at the forwarded
/// path) and `-L` (a TCP forward). With `<root>/host-off` the host is
/// down; with `<root>/hold` a `true` it got waits; with `<root>/at-fetch` a
/// fetch from it first creates the file that names. The host has a `t3` whose
/// version is in `<root>/host-version` and T3 Code's state in `<root>/host-t3`.
struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    /// This machine's check of the host: here one that takes every host.
    local: Arc<dyn ThreadHost>,
    /// Of the `HARNESSMUX_HOME` a test puts at `<root>/harnessmux`.
    _sockets: crate::test_harnessmux_sockets::HarnessmuxSockets,
}

/// A host check that takes every host: the t3 runner's own check is crate
/// lotar-agent-t3's (DEV-1516).
#[derive(Debug)]
struct AnyHost;

impl ThreadHost for AnyHost {
    fn probe(&self, _host: &AgentHostConfig) -> crate::services::agent_hosts::Probe {
        crate::services::agent_hosts::Probe::Ready
    }
}

/// The runner of host threads in these tests, in place of crate
/// lotar-agent-t3's: it stops a routed thread by asking the host for its
/// T3 Code server state over ssh, so a host without `<root>/host-t3`'s
/// runtime state refuses the stop, and notes each thread it stopped.
struct HostThreads;

static THREAD_ROUTES: std::sync::LazyLock<Mutex<std::collections::HashMap<String, agent_hosts::Ssh>>> = std::sync::LazyLock::new(Default::default);
static STOPPED: Mutex<Vec<String>> = Mutex::new(Vec::new());

impl RunnerBackend for HostThreads {
    fn runs_on(&self) -> bool {
        true
    }

    fn server_down(&self, error: &str) -> bool {
        error.contains("the T3 Code server doesn't run")
    }

    fn route_thread(&self, thread: &str, ssh: &agent_hosts::Ssh) {
        THREAD_ROUTES.lock().expect("routes").insert(thread.to_string(), ssh.clone());
    }

    fn stop_host_thread(&self, thread: &str, _why: &str) -> AgentResult<()> {
        let ssh = THREAD_ROUTES.lock().expect("routes").get(thread).cloned().ok_or_else(|| format!("{thread} runs on no host"))?;
        ssh.run(r#"cat "$T3CODE_HOME/userdata/server-runtime.json""#).map_err(|err| format!("T3 Code's server on {} isn't running: {err}", ssh.target))?;
        STOPPED.lock().expect("stopped").push(thread.to_string());
        Ok(())
    }
}

/// The threads stopped so far.
fn stopped() -> Vec<String> {
    STOPPED.lock().expect("stopped").clone()
}

fn script(path: &Path, text: &str) {
    std::fs::write(path, text).expect("write script");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    git(dir, args).unwrap_or_else(|err| panic!("git {args:?}: {err}"))
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().canonicalize().expect("canonical");
    for sub in ["mac", "host", "bin", "host-bin"] {
        std::fs::create_dir_all(root.join(sub)).expect("mkdir");
    }
    script(
        &root.join("bin/ssh"),
        &format!(
            r#"#!/bin/sh
remote= local=
while [ $# -gt 0 ]; do
  case "$1" in
    -R) remote="$2"; shift 2 ;;
    -L) local="$2"; shift 2 ;;
    -o) shift 2 ;;
    -N|-T) shift ;;
    *) break ;;
  esac
done
shift
[ "$1" = "--" ] && shift
if [ -n "$remote" ]; then
  exec python3 -c 'import os, socket, sys, time
os.path.exists(sys.argv[1]) and os.remove(sys.argv[1])
s = socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.listen()
time.sleep(600)' "${{remote%%:*}}"
fi
if [ -n "$local" ]; then
  exec python3 -c 'import socket, sys, threading
_, port, host, to = sys.argv[1].split(":")
server = socket.socket(); server.bind(("127.0.0.1", int(port))); server.listen()
def pipe(a, b):
    while data := a.recv(65536):
        b.sendall(data)
    b.shutdown(socket.SHUT_WR)
while True:
    a, _ = server.accept()
    b = socket.create_connection((host, int(to)))
    threading.Thread(target=pipe, args=(a, b), daemon=True).start()
    threading.Thread(target=pipe, args=(b, a), daemon=True).start()' "$local"
fi
[ -e {root}/host-off ] && {{ echo 'ssh: connect to host dyson port 22: Host is down' >&2; exit 255; }}
cmd="$*"
printf '%s\n' "$cmd" >> {root}/ssh.log
case "$cmd" in "sh -lc true"|"sh -lc 'true'") while [ -e {root}/hold ]; do sleep 0.02; done ;; esac
case "$cmd" in *git-upload-pack*) [ ! -e {root}/at-fetch ] || : > "$(cat {root}/at-fetch)" ;; esac
case "$cmd" in "sh -lc "*) cmd="sh -c ${{cmd#sh -lc }}" ;; esac
cmd=$(printf '%s' "$cmd" | sed "s#{root}/mac#{root}/host#g")
T3CODE_HOME="{root}/host-t3" PATH="{root}/host-bin:$PATH" exec sh -c "$cmd"
"#,
            root = root.display()
        ),
    );
    std::fs::write(root.join("host-version"), "0.1.13\n").expect("version");
    script(
        &root.join("host-bin/t3"),
        &format!(
            "#!/bin/sh\ncase \"$1 $2 $3\" in --version*) cat {}/host-version ;; project*) echo added ;; 'auth session issue') echo '{{\"sessionId\":\"s1\",\"token\":\"secret\"}}' ;; esac\n",
            root.display()
        ),
    );
    script(
        &root.join("bin/t3"),
        "#!/bin/sh\ncase \"$1\" in --version) echo 0.1.13 ;; environment) echo '[{\"environmentId\":\"df0b\",\"label\":\"dyson\",\"status\":\"reachable\"}]' ;; esac\n",
    );
    // A signer git accepts, so the test sees which commits were signed here.
    script(
        &root.join("bin/gpg"),
        "#!/bin/sh\ncat > /dev/null\necho '[GNUPG:] SIG_CREATED ' >&2\nprintf -- '-----BEGIN PGP SIGNATURE-----\\n\\nfake\\n-----END PGP SIGNATURE-----\\n'\n",
    );
    // In HOME: lotar's own git calls drop GIT_CONFIG_* (DEV-938), and a
    // CI runner has no identity of its own.
    std::fs::write(root.join(".gitconfig"), "[user]\n\tname = Mac\n\temail = mac@example.com\n[init]\n\tdefaultBranch = main\n").expect("gitconfig");
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_SSH", root.join("bin/ssh"));
        std::env::set_var("HOME", &root);
        std::env::remove_var("XDG_CONFIG_HOME");
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        // The caller's own would take the place of the fake ssh in git.
        std::env::remove_var("GIT_SSH_COMMAND");
    }
    let repo = root.join("mac/repo");
    std::fs::create_dir_all(&repo).expect("repo");
    run_git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("README"), "one\n").expect("readme");
    run_git(&repo, &["add", "README"]);
    run_git(&repo, &["commit", "-q", "-m", "first"]);
    run_git(&repo, &["config", "commit.gpgsign", "true"]);
    run_git(&repo, &["config", "gpg.program", &root.join("bin/gpg").to_string_lossy()]);
    run_git(&repo, &["worktree", "add", "-q", "-b", "agent/DEV-1", &root.join("mac/wt").to_string_lossy()]);
    super::super::register_runner_backend(crate::config::types::AgentRunnerKind::T3, &HostThreads);
    let local: Arc<dyn ThreadHost> = Arc::new(AnyHost);
    let _sockets = crate::test_harnessmux_sockets::HarnessmuxSockets::of(&root.join("harnessmux"));
    Fixture { _dir: dir, root, local, _sockets }
}

fn dyson() -> AgentHostConfig {
    AgentHostConfig {
        ssh: "dyson".to_string(),
        t3_environment: "dyson".to_string(),
        max_jobs: 1,
        hours: None,
        timezone: None,
        wake: None,
        repos: Vec::new(),
        note: None,
    }
}

fn set_up(fixture: &Fixture) -> AgentResult<(Hosted, Vec<String>)> {
    set_up_in(fixture, None)
}

fn set_up_in(fixture: &Fixture, check_sandbox: Option<&AgentCheckSandbox>) -> AgentResult<(Hosted, Vec<String>)> {
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings =
        ThreadSettings { deny: vec!["mcp__claude_ai_Gmail".to_string()], env: BTreeMap::from([("LOTAR_DEFAULT_REPORTER".to_string(), "claude".to_string())]) };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox };
    Hosted::set_up("job-1", "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Thread(fixture.local.clone())), &|| false)
}

#[test]
fn a_headless_agents_host_job_gets_the_worktree_without_thread_settings() {
    let fixture = fixture();
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings = ThreadSettings { deny: vec!["mcp__claude_ai_Gmail".to_string()], env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    script(&fixture.root.join("host-bin/t3"), &format!("#!/bin/sh\ntouch {}/t3-called\n", fixture.root.display()));
    let (hosted, _) =
        Hosted::set_up("job-1", "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["sh".to_string()])), &|| false).expect("set up");
    assert!(!hosted.thread);
    let host_tree = fixture.root.join("host/wt");
    assert_eq!(run_git(&host_tree, &["rev-parse", "HEAD"]), run_git(&worktree, &["rev-parse", "HEAD"]));
    assert!(!host_tree.join(SETTINGS_FILE).exists() && !host_tree.join(".mcp.json").exists());
    assert!(!fixture.root.join("t3-called").exists(), "no `t3 project add` for a headless agent");

    let refused = Hosted::set_up("job-2", "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["no-such-agent".to_string()])), &|| false);
    assert_eq!(refused.err().map(|err| err.to_string()).as_deref(), Some("no-such-agent is not on its PATH"));
}

/// DEV-2493 review: the end of a cancelled job on a host waited up to 10
/// minutes for a free process just to remove the bridge's socket there. It
/// tries that once, and still waits to bring the commits back.
#[test]
#[cfg(target_os = "macos")]
fn a_cancelled_host_job_closes_its_bridge_without_a_wait_and_its_commits_still_come_back() {
    use crate::services::agent_job_service::test_support::set_process_limit;
    use crate::services::agent_job_service::{AgentJobStatus, JOB_REGISTRY, RunEnd, finish_on_host};
    let fixture = fixture();
    let job_id = "job-dev2493-host";
    let tasks_dir = job_in_registry(&fixture, job_id, "claude");
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let (mut hosted, _) =
        Hosted::set_up(job_id, "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["sh".to_string()])), &|| false).expect("set up");
    // Under /tmp: a socket's path holds about 100 characters, and the Mac's
    // own temporary folder already takes most of them.
    let sockets = tempfile::Builder::new().prefix("dev2493").tempdir_in("/tmp").expect("sockets");
    let (local, remote) = (sockets.path().join("l"), sockets.path().join("r"));
    let server = McpServer { program: PathBuf::from("true"), env: BTreeMap::new(), on_lost: Box::new(|_| {}) };
    hosted.bridge = Some(Bridge::open_at(&hosted.ssh, local.clone(), remote.to_string_lossy().into_owned(), server).expect("bridge"));
    assert!(local.exists() && remote.exists(), "the forward is open");
    commit_on_host(&fixture, "work.txt");
    let host_head = run_git(&fixture.root.join("host/wt"), &["rev-parse", "HEAD^{tree}"]);
    JOB_REGISTRY.lock().expect("registry").jobs.get_mut(job_id).expect("job").record.status = AgentJobStatus::Cancelled;

    // No process is free from here until the close has had its one try: its
    // socket here goes just before that try.
    let before = set_process_limit(1);
    let closed = local.clone();
    let free_again = std::thread::spawn(move || {
        let started = Instant::now();
        while closed.exists() && started.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(20));
        }
        // More than the second between two tries of a start that waits.
        std::thread::sleep(Duration::from_millis(2500));
        set_process_limit(before);
    });
    let patience = crate::utils::spawn::StartPatience::up_to_unless(Duration::from_secs(60), || true);
    let end = finish_on_host(job_id, "DEV-1", &tasks_dir, hosted, RunEnd::Stopped, "session");
    drop(patience);
    free_again.join().expect("the limit is back");
    set_process_limit(before);

    assert!(matches!(end, RunEnd::Stopped), "the job ends as stopped");
    assert!(remote.exists(), "the close waited for a free process to remove the socket on the host");
    assert_eq!(run_git(&worktree, &["rev-parse", "HEAD^{tree}"]), host_head, "the commits came back: {:?}", progress(job_id));
}

/// DEV-1197: a job cancelled while the host is readied stops between the
/// steps, before the worktree there.
#[test]
fn a_cancelled_set_up_stops_between_steps() {
    let fixture = fixture();
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let asked = std::cell::Cell::new(0);
    let cancelled = || {
        asked.set(asked.get() + 1);
        asked.get() > 1
    };
    let failed = Hosted::set_up("job-1", "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["sh".to_string()])), &cancelled);
    assert_eq!(failed.err().map(|err| err.to_string()).as_deref(), Some("the job was cancelled"));
    let log = std::fs::read_to_string(fixture.root.join("ssh.log")).unwrap_or_default();
    assert!(log.contains("git init") && !log.contains("worktree add"), "{log}");
}

/// DEV-1238: a push or fetch whose git hangs on the host stops at its limit
/// and fails as a host that doesn't answer.
#[test]
fn a_push_or_fetch_that_hangs_on_the_host_ends_at_its_limit() {
    let fixture = fixture();
    let (hosted, _) = set_up(&fixture).expect("set up");
    script(&fixture.root.join("bin/hang"), "#!/bin/sh\nexec sleep 600\n");
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_SSH", fixture.root.join("bin/hang"));
        std::env::set_var("LOTAR_TEST_T3_LIMIT_MS", "300");
    }
    let started = Instant::now();
    let pushed = hosted.push().expect_err("push stopped").to_string();
    assert!(pushed.starts_with("pushing agent/DEV-1 to dyson failed: dyson doesn't answer over ssh: nothing within"), "{pushed}");
    let fetched = hosted.fetch().expect_err("fetch stopped").to_string();
    assert!(fetched.starts_with("fetching agent/DEV-1 from dyson failed: dyson doesn't answer over ssh: nothing within"), "{fetched}");
    assert!(started.elapsed() < Duration::from_secs(20), "took {:?}", started.elapsed());
}

/// DEV-1034: t3 0.1.13 prints why `t3 project add` failed on stdout and
/// nothing on stderr; a project that exists already doesn't send the job
/// back to the Mac, another failure says why.
#[test]
fn t3_project_add_reads_its_error_from_stdout() {
    let fixture = fixture();
    let host_t3 = fixture.root.join("host-bin/t3");
    let t3 = |error: &str| {
        format!(
            "#!/bin/sh\ncase \"$1 $2\" in --version*) cat {}/host-version ;; 'project add') echo '[15:30:54.922] ERROR (#2): {error}'; echo '    at runProjectMutation (file:///t3:1:1)'; exit 1 ;; esac\n",
            fixture.root.display()
        )
    };
    script(&host_t3, &t3("ProjectAlreadyExistsError: An active project already exists for the repo."));
    set_up(&fixture).expect("an existing project is no failure");

    script(&host_t3, &t3("ProjectAddError: the disk is full."));
    let failed = set_up(&fixture).err().expect("fails").to_string();
    assert!(failed.starts_with("`t3 project add` failed there: ") && failed.contains("the disk is full"), "{failed}");
}

fn headless(fixture: &Fixture, command: &[&str], env: &[(&str, &str)]) -> Vec<String> {
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let (hosted, _) =
        Hosted::set_up("job-1", "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["sh".to_string()])), &|| false).expect("set up");
    let mut table = crate::services::agent_runner::agent_table().expect("table");
    let mut spec = table.get("claude").expect("claude").clone();
    if !command.is_empty() {
        spec.command = command.iter().map(|part| (*part).to_string()).collect();
        spec.adapter = None;
    }
    table.insert(spec).expect("insert");
    let env = env.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect();
    hosted.agent_table(table, "claude", &env).expect("table").get("claude").expect("claude").command.clone()
}

#[test]
fn a_headless_agent_runs_over_ssh_in_the_worktree_there_with_the_profile_env() {
    let fixture = fixture();
    let line = headless(&fixture, &[], &[("CLAUDE_CODE_EFFORT", "high")]);
    assert_eq!(line[1..6], ["-T", "-o", "ControlMaster=no", "-o", "ControlPath=none"]);
    let script = line.last().expect("script");
    let target = line.iter().position(|part| part == "dyson").expect("target");
    assert_eq!(line[target + 1], "--");
    assert!(script.starts_with("sh -lc "), "{script}");
    assert!(script.contains(&format!("cd '\\''{}'\\'' && exec env", fixture.root.join("mac/wt").display())), "{script}");
    assert!(script.contains("CLAUDE_CODE_EFFORT=high"), "{script}");
    assert!(script.contains("npx") && script.contains("--package=@agentclientprotocol/claude-agent-acp@") && script.contains("claude-agent-acp"), "{script}");
    assert!(!script.contains("PATH=") && !script.contains("LOTAR_"), "{script}");

    let spec = crate::services::agent_runner::agent_table().expect("table").get("claude").expect("claude").clone();
    assert_eq!(remote_programs(&spec), ["python3", "npx", "claude"]);
    let own = headless(&fixture, &["my-claude", "--fast"], &[]);
    let script = own.last().expect("script");
    assert!(script.contains("my-claude") && script.contains("--fast") && !script.contains("npx"), "{script}");
}

/// The launch line, run through the fake ssh: the guard passes stdin and
/// stdout through, in the host's worktree.
#[test]
fn the_guard_passes_the_agents_stdio_through() {
    let fixture = fixture();
    let line = headless(&fixture, &["sh", "-c", "pwd; echo \"$GREETING\"; head -n 1"], &[("GREETING", "hi there")]);
    let mut child = Command::new(&line[0]).args(&line[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn");
    // The connection stays open until the agent is done: closing it stops the agent.
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(b"from lotar\n").expect("write");
    let mut stdout = child.stdout.take().expect("stdout");
    let mut text = String::new();
    stdout.read_to_string(&mut text).expect("read");
    drop(stdin);
    let output = child.wait_with_output().expect("wait");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(text, format!("{}\nhi there\nfrom lotar\n", fixture.root.join("host/wt").display()));
}

fn guard(args: &[&str]) -> Child {
    Command::new("python3").args(["-c", GUARD, "1"]).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("python3")
}

fn wait_for(path: &Path) -> String {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.ends_with('\n')
        {
            return text;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{} never came", path.display());
}

/// A closed connection (stdin) stops the agent's whole process group:
/// SIGTERM, then SIGKILL for what ignores it.
#[test]
fn the_guard_stops_the_agents_group_when_the_connection_closes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pids = dir.path().join("pids");
    let program = format!("trap '' TERM; sleep 60 & echo $! > {}; wait", pids.display());
    let mut child = guard(&["sh", "-c", &program]);
    let pid = wait_for(&pids);
    assert!(process_alive(pid.trim().parse().expect("a pid")));
    drop(child.stdin.take());
    let status = child.wait().expect("wait");
    assert!(!status.success(), "the agent was killed");
    assert!(stops_running(&pid), "the agent's child that ignored SIGTERM got SIGKILL");
}

/// An agent that exits leaves nothing behind there.
#[test]
fn the_guard_stops_what_the_agent_leaves_running() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pids = dir.path().join("pids");
    let program = format!("sleep 60 & echo $! > {}; exit 3", pids.display());
    let mut child = guard(&["sh", "-c", &program]);
    // Its connection stays open: `wait` alone would close stdin first.
    let _stdin = child.stdin.take();
    assert_eq!(child.wait().expect("wait").code(), Some(3));
    let pid = wait_for(&pids);
    assert!(stops_running(&pid));
}

fn commit_on_host(fixture: &Fixture, file: &str) {
    let tree = fixture.root.join("host/wt");
    std::fs::write(tree.join(file), "from the host\n").expect("write");
    run_git(&tree, &["add", file]);
    run_git(&tree, &["-c", "commit.gpgsign=false", "commit", "-q", "-m", &format!("DEV-1 add {file}")]);
}

#[test]
fn a_host_job_gets_the_branch_and_settings_and_its_commits_come_back_signed() {
    let fixture = fixture();
    let (mut hosted, notes) = set_up(&fixture).expect("set up");
    assert!(notes.iter().any(|note| note.starts_with("Runs on dyson")), "{notes:?}");
    let host_tree = fixture.root.join("host/wt");
    assert_eq!(run_git(&host_tree, &["rev-parse", "HEAD"]), run_git(&fixture.root.join("mac/wt"), &["rev-parse", "HEAD"]));
    let settings = std::fs::read_to_string(host_tree.join(SETTINGS_FILE)).expect("settings");
    assert!(settings.contains("mcp__claude_ai_Gmail") && settings.contains("LOTAR_DEFAULT_REPORTER"), "{settings}");
    assert_eq!(run_git(&host_tree, &["status", "--porcelain"]), "", "the settings stay out of commits");

    commit_on_host(&fixture, "work.txt");
    std::fs::write(host_tree.join("left.txt"), "uncommitted\n").expect("leftover");
    let notes = hosted.bring_back(Some("DEV-1 It's the title")).expect("bring back");
    assert!(notes.iter().any(|note| note.contains("Brought 2 commits back from dyson")), "{notes:?}");

    let mac = fixture.root.join("mac/wt");
    assert!(mac.join("work.txt").is_file() && mac.join("left.txt").is_file());
    assert_eq!(run_git(&mac, &["log", "-1", "--format=%s"]), "DEV-1 It's the title");
    for commit in ["HEAD", "HEAD~1"] {
        assert!(run_git(&mac, &["cat-file", "commit", commit]).contains("gpgsig"), "{commit} is signed here");
    }
    assert!(!host_tree.exists(), "the host's worktree goes");
    assert!(git(&fixture.root.join("host/repo"), &["rev-parse", "--verify", "refs/heads/agent/DEV-1"]).is_err(), "and its branch");
    assert!(git(&mac, &["rev-parse", "--verify", "refs/lotar-host/agent/DEV-1"]).is_err(), "the fetched ref goes");
}

/// The branch the host gets may have changed this machine's hooks (DEV-2517).
#[test]
fn hooks_run_in_the_sandbox_for_every_git_call_of_a_host_job() {
    let fixture = fixture();
    let log = fixture.root.join("hooks.log");
    script(&fixture.root.join("box"), "#!/bin/sh\nBOXED=yes exec \"$@\"\n");
    for hook in ["pre-push", "post-merge", "reference-transaction"] {
        script(
            &fixture.root.join("mac/repo/.git/hooks").join(hook),
            &format!("#!/bin/sh\ncat > /dev/null\necho \"{hook} boxed=${{BOXED:-no}}\" >> {}\n", log.display()),
        );
    }
    // What ran since the last look.
    let ran = || {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(&log);
        text
    };
    let sandbox = AgentCheckSandbox { command: fixture.root.join("box").to_string_lossy().into_owned(), outside: Vec::new() };

    let (mut hosted, _) = set_up_in(&fixture, Some(&sandbox)).expect("set up");
    let hooks = ran();
    assert!(hooks.contains("pre-push boxed=yes") && !hooks.contains("boxed=no"), "set up: {hooks}");

    commit_on_host(&fixture, "asked.txt");
    hosted.bring_back_so_far().expect("so far");
    let hooks = ran();
    assert!(hooks.contains("post-merge boxed=yes") && hooks.contains("pre-push boxed=yes") && !hooks.contains("boxed=no"), "so far: {hooks}");

    // The next job finds the worktree with a commit this machine lacks, and fetches it.
    commit_on_host(&fixture, "later.txt");
    assert!(set_up_in(&fixture, Some(&sandbox)).is_err(), "the commit isn't in the branch here");
    let hooks = ran();
    assert!(hooks.contains("reference-transaction boxed=yes") && !hooks.contains("boxed=no"), "earlier worktree: {hooks}");

    hosted.bring_back(None).expect("bring back");
    let hooks = ran();
    assert!(hooks.contains("post-merge boxed=yes") && !hooks.contains("boxed=no"), "bring back: {hooks}");
}

#[test]
fn a_thread_that_waits_brings_its_commits_back_and_the_answered_rest_follows() {
    let fixture = fixture();
    let (mut hosted, _) = set_up(&fixture).expect("set up");
    let (mac, host_tree) = (fixture.root.join("mac/wt"), fixture.root.join("host/wt"));
    commit_on_host(&fixture, "asked.txt");
    std::fs::write(host_tree.join("draft.txt"), "uncommitted\n").expect("draft");
    let notes = hosted.bring_back_so_far().expect("so far");
    assert!(notes.iter().any(|note| note.contains("Brought 1 commits back from dyson")), "{notes:?}");
    assert!(mac.join("asked.txt").is_file() && !mac.join("draft.txt").exists(), "commits come back, not the draft");
    assert!(run_git(&mac, &["cat-file", "commit", "HEAD"]).contains("gpgsig"), "signed here");
    let signed = run_git(&mac, &["rev-parse", "HEAD"]);
    assert_eq!(run_git(&host_tree, &["rev-parse", "HEAD"]), signed, "the host's branch moves to the signed commits");
    assert_eq!(run_git(&host_tree, &["status", "--porcelain"]), "?? draft.txt", "the draft stays there");
    assert!(git(&fixture.root.join("host/repo"), &["rev-parse", "--verify", "refs/lotar-mac/agent/DEV-1"]).is_err(), "the side ref goes");

    // The owner answers; the thread goes on and ends.
    commit_on_host(&fixture, "answered.txt");
    let notes = hosted.bring_back(Some("DEV-1 It's the title")).expect("bring back");
    assert!(notes.iter().any(|note| note.contains("Brought 2 commits back from dyson")), "{notes:?}");
    assert!(mac.join("answered.txt").is_file() && mac.join("draft.txt").is_file());
    assert_eq!(run_git(&mac, &["rev-parse", "HEAD~2"]), signed, "the commits up to the question keep their signed hashes");
    for commit in ["HEAD", "HEAD~1"] {
        assert!(run_git(&mac, &["cat-file", "commit", commit]).contains("gpgsig"), "{commit} is signed here");
    }
    assert!(!host_tree.exists(), "the host's worktree goes");
}

#[test]
fn a_thread_taken_over_after_a_restart_brings_its_commits_back() {
    let fixture = fixture();
    let (mut hosted, _) = set_up(&fixture).expect("set up");
    commit_on_host(&fixture, "asked.txt");
    hosted.bring_back_so_far().expect("so far");
    drop(hosted);
    commit_on_host(&fixture, "answered.txt");
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let mut attached = Hosted::attach("dyson", &dyson(), &checkout, true).expect("attach");
    let notes = attached.bring_back(Some("DEV-1 It's the title")).expect("bring back");
    assert!(notes.iter().any(|note| note.contains("Brought 1 commits back from dyson")), "{notes:?}");
    assert!(worktree.join("answered.txt").is_file());
    assert!(!fixture.root.join("host/wt").exists());
}

#[test]
fn a_new_job_after_a_waiting_thread_takes_the_hosts_worktree_over() {
    let fixture = fixture();
    let (mut hosted, _) = set_up(&fixture).expect("set up");
    commit_on_host(&fixture, "asked.txt");
    hosted.bring_back_so_far().expect("so far");
    drop(hosted);
    let (_, notes) = set_up(&fixture).expect("its commits are on the Mac");
    assert!(notes.iter().any(|note| note.starts_with("Removed the worktree of an earlier job")), "{notes:?}");
}

#[test]
fn commits_that_cant_come_back_keep_the_hosts_worktree() {
    let fixture = fixture();
    let (mut hosted, _) = set_up(&fixture).expect("set up");
    commit_on_host(&fixture, "work.txt");
    let mac = fixture.root.join("mac/wt");
    std::fs::write(mac.join("mac.txt"), "here\n").expect("write");
    run_git(&mac, &["add", "mac.txt"]);
    run_git(&mac, &["commit", "-q", "-m", "on the Mac meanwhile"]);
    let err = hosted.bring_back(Some("DEV-1 It's the title")).expect_err("can't fast-forward").to_string();
    assert!(err.contains("can't fast-forward") && err.contains("holds commits dyson lacks"), "{err}");
    assert!(fixture.root.join("host/wt/work.txt").is_file(), "the host's worktree stays");
}

/// Main moves on the Mac after the job's first commit came back signed;
/// the host gets that main and rebases the branch onto it (DEV-1082).
fn rebase_on_host(fixture: &Fixture) -> String {
    let repo = fixture.root.join("mac/repo");
    std::fs::write(repo.join("main.txt"), "on main\n").expect("write");
    run_git(&repo, &["add", "main.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "main moves on"]);
    run_git(&repo, &["push", "-q", &fixture.root.join("host/repo").to_string_lossy(), "main:refs/remotes/mac/main"]);
    let tree = fixture.root.join("host/wt");
    run_git(&tree, &["-c", "commit.gpgsign=false", "rebase", "-q", "mac/main"]);
    run_git(&repo, &["rev-parse", "main"])
}

#[test]
fn a_branch_the_host_rebased_comes_back_when_the_mac_holds_nothing_else() {
    let fixture = fixture();
    let (mut hosted, _) = set_up(&fixture).expect("set up");
    let mac = fixture.root.join("mac/wt");
    commit_on_host(&fixture, "asked.txt");
    hosted.bring_back_so_far().expect("so far");
    let old_tip = run_git(&mac, &["rev-parse", "HEAD"]);
    let main = rebase_on_host(&fixture);
    commit_on_host(&fixture, "after.txt");
    std::fs::write(mac.join("draft.txt"), "uncommitted here\n").expect("draft");

    let notes = hosted.bring_back(Some("DEV-1 It's the title")).expect("a rewritten branch comes back");
    assert!(notes.iter().any(|note| note.contains("dyson rewrote agent/DEV-1") && note.contains(&old_tip[..12])), "{notes:?}");
    assert!(notes.iter().any(|note| note.contains("Brought 2 commits back from dyson")), "{notes:?}");
    assert_eq!(run_git(&mac, &["rev-parse", "HEAD~2"]), main, "main's commits keep their hashes");
    for commit in ["HEAD", "HEAD~1"] {
        assert!(run_git(&mac, &["cat-file", "commit", commit]).contains("gpgsig"), "{commit} is signed here");
    }
    assert!(mac.join("asked.txt").is_file() && mac.join("after.txt").is_file() && mac.join("main.txt").is_file());
    assert_eq!(std::fs::read_to_string(mac.join("draft.txt")).expect("draft"), "uncommitted here\n", "uncommitted work here stays");
    assert_eq!(run_git(&mac, &["rev-parse", "refs/lotar-replaced/agent/DEV-1"]), old_tip, "the old tip stays in a backup ref");
    assert!(!fixture.root.join("host/wt").exists(), "the host's worktree goes");
}

#[test]
fn a_branch_the_host_rebased_stops_when_the_mac_has_commits_of_its_own() {
    let fixture = fixture();
    let (mut hosted, _) = set_up(&fixture).expect("set up");
    let mac = fixture.root.join("mac/wt");
    commit_on_host(&fixture, "asked.txt");
    hosted.bring_back_so_far().expect("so far");
    rebase_on_host(&fixture);
    std::fs::write(mac.join("mac.txt"), "here\n").expect("write");
    run_git(&mac, &["add", "mac.txt"]);
    run_git(&mac, &["commit", "-q", "-m", "on the Mac meanwhile"]);
    let mine = run_git(&mac, &["rev-parse", "HEAD"]);

    let err = hosted.bring_back(Some("DEV-1 It's the title")).expect_err("a real divergence stops").to_string();
    assert!(err.contains("can't fast-forward") && err.contains("holds commits dyson lacks"), "{err}");
    assert_eq!(run_git(&mac, &["rev-parse", "HEAD"]), mine, "the Mac's commits stay");
    assert!(git(&mac, &["rev-parse", "--verify", "refs/lotar-replaced/agent/DEV-1"]).is_err(), "nothing was replaced");
    assert!(fixture.root.join("host/wt/asked.txt").is_file(), "the host's worktree stays");
}

#[test]
fn an_earlier_jobs_worktree_with_work_the_mac_lacks_keeps_the_job_here() {
    let fixture = fixture();
    let (hosted, _) = set_up(&fixture).expect("set up");
    drop(hosted);
    std::fs::write(fixture.root.join("host/wt/README"), "changed there\n").expect("write");
    let Err(err) = set_up(&fixture) else { panic!("refused") };
    assert!(err.to_string().contains("uncommitted work of an earlier job"), "{err}");
    run_git(&fixture.root.join("host/wt"), &["checkout", "--", "README"]);
    let (_, notes) = set_up(&fixture).expect("an earlier clean worktree goes");
    assert!(notes.iter().any(|note| note.starts_with("Removed the worktree of an earlier job")), "{notes:?}");
}

/// The fixture's host job with lotar's MCP connection: the forward's
/// socket on this machine and on the host.
fn set_up_with_mcp(fixture: &Fixture, job_id: &str) -> (Hosted, PathBuf, PathBuf) {
    // The test runner's temp folder is too deep for a socket's path.
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var("TMPDIR", "/tmp") };
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let server = McpServer { program: PathBuf::from("true"), env: BTreeMap::new(), on_lost: Box::new(|_| {}) };
    let (hosted, _) =
        Hosted::set_up(job_id, "dyson", &dyson(), &checkout, &settings, Some(server), Ok(Check::Thread(fixture.local.clone())), &|| false).expect("set up");
    let bridge = hosted.bridge.as_ref().expect("an MCP connection");
    let (local, remote) = (bridge.local.clone(), PathBuf::from(&bridge.remote));
    assert!(local.exists() && remote.exists(), "the forward is open");
    (hosted, local, remote)
}

/// The tasks directory with the ticket DEV-1.
fn tasks(fixture: &Fixture) -> PathBuf {
    let tasks_dir = fixture.root.join(".tasks");
    std::fs::create_dir_all(&tasks_dir).expect("tasks");
    std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEV\n").expect("config");
    let task = crate::api_types::TaskCreate { title: "Waits on dyson".to_string(), project: Some("DEV".to_string()), ..Default::default() };
    crate::services::task_service::TaskService::create(&mut crate::storage::manager::Storage::new(&tasks_dir), task).expect("ticket");
    tasks_dir
}

/// T3 Code's server on the host, so a stop of a thread there goes through.
fn t3_server_on_host(fixture: &Fixture) {
    std::fs::create_dir_all(fixture.root.join("host-t3/userdata")).expect("t3 home");
    std::fs::write(fixture.root.join("host-t3/userdata/server-runtime.json"), r#"{"origin":"http://127.0.0.1:3773"}"#).expect("runtime");
}

fn comments(tasks_dir: &Path) -> Vec<String> {
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let task = crate::services::task_service::TaskService::get(&storage, "DEV-1", None).expect("ticket");
    task.comments.into_iter().map(|comment| comment.text).collect()
}

/// DEV-929: a new job of the ticket brings the waiting thread's commits
/// back, closes its MCP connection, then stops the thread on the host.
#[test]
fn a_new_job_stops_the_thread_that_waits_on_the_host() {
    use crate::services::agent_job_service::{WAITING_ON_HOST, collect_waiting_on_host, wait_on_host};
    let fixture = fixture();
    let tasks_dir = tasks(&fixture);
    let (mut hosted, local, remote) = set_up_with_mcp(&fixture, "job-dev929-asked");
    commit_on_host(&fixture, "asked.txt");
    hosted.bring_back_so_far().expect("so far");
    crate::services::agent_job_service::host_thread_backend().route_thread("thread-asked", &hosted.ssh);
    wait_on_host("DEV-1", "job-dev929-asked", Some("thread-asked".to_string()), hosted);
    commit_on_host(&fixture, "after.txt");
    t3_server_on_host(&fixture);

    collect_waiting_on_host("job-dev929-new", "DEV-1", &tasks_dir);
    assert_eq!(stopped(), ["thread-asked"], "the stop reached T3 Code on the host");
    assert!(fixture.root.join("mac/wt/after.txt").is_file(), "its commits came back");
    assert!(!fixture.root.join("host/wt").exists(), "the host's worktree went");
    assert!(!local.exists() && !remote.exists(), "the MCP connection closed");
    assert!(WAITING_ON_HOST.lock().expect("lock").is_empty());
    let log = std::fs::read_to_string(fixture.root.join("ssh.log")).expect("ssh log");
    let (fetched, stopped) = (log.rfind("git-upload-pack").expect("fetched"), log.find("server-runtime.json").expect("stopped"));
    assert!(fetched < stopped, "the commits come back before the thread stops:\n{log}");
    assert!(comments(&tasks_dir).is_empty(), "{:?}", comments(&tasks_dir));
}

/// DEV-929: a stop that fails leaves the new job to run, says why on the
/// ticket, and the MCP connection still closes.
#[test]
fn a_thread_that_cant_be_stopped_is_named_on_the_ticket() {
    use crate::services::agent_job_service::{WAITING_ON_HOST, collect_waiting_on_host, wait_on_host};
    let fixture = fixture();
    let tasks_dir = tasks(&fixture);
    let (hosted, local, remote) = set_up_with_mcp(&fixture, "job-dev929-unstoppable");
    crate::services::agent_job_service::host_thread_backend().route_thread("thread-unstoppable", &hosted.ssh);
    wait_on_host("DEV-1", "job-dev929-unstoppable", Some("thread-unstoppable".to_string()), hosted);

    collect_waiting_on_host("job-dev929-next", "DEV-1", &tasks_dir);
    let comments = comments(&tasks_dir);
    assert!(comments.iter().any(|text| text.starts_with("Could not stop the thread thread-unstoppable") && text.contains("isn't running")), "{comments:?}");
    assert!(!local.exists() && !remote.exists(), "the MCP connection closed");
    assert!(WAITING_ON_HOST.lock().expect("lock").is_empty());
}

/// DEV-929: a question the ticket drops while its thread waits on the
/// host ends the wait at the next look: the commits come back, the MCP
/// connection closes and the thread stops. A job that comes later finds
/// nothing left to stop.
fn a_dropped_question_ends_the_wait(patch: crate::api_types::TaskUpdate, job_id: &str, thread: &str) {
    use crate::services::agent_job_service::{WAITING_ON_HOST, close_dropped_waits_on_host, collect_waiting_on_host, note_question_on_host, wait_on_host};
    let fixture = fixture();
    let tasks_dir = tasks(&fixture);
    let (hosted, local, remote) = set_up_with_mcp(&fixture, job_id);
    crate::services::agent_job_service::host_thread_backend().route_thread(thread, &hosted.ssh);
    wait_on_host("DEV-1", job_id, Some(thread.to_string()), hosted);
    close_dropped_waits_on_host(&tasks_dir);
    assert!(WAITING_ON_HOST.lock().expect("lock").contains_key("DEV-1"), "the job's end hasn't left the question yet");
    note_question_on_host(job_id, "DEV-1", &tasks_dir);
    close_dropped_waits_on_host(&tasks_dir);
    assert!(local.exists() && remote.exists(), "the question still waits");

    commit_on_host(&fixture, "after.txt");
    t3_server_on_host(&fixture);
    crate::services::task_service::TaskService::update(&mut crate::storage::manager::Storage::new(&tasks_dir), "DEV-1", patch).expect("drop");
    close_dropped_waits_on_host(&tasks_dir);
    assert_eq!(stopped(), [thread], "the stop reached T3 Code on the host");
    assert!(!local.exists() && !remote.exists(), "the MCP connection closed");
    assert!(fixture.root.join("mac/wt/after.txt").is_file(), "its commits came back");
    assert!(WAITING_ON_HOST.lock().expect("lock").is_empty());

    let before = std::fs::read_to_string(fixture.root.join("ssh.log")).expect("ssh log");
    collect_waiting_on_host("job-dev929-later", "DEV-1", &tasks_dir);
    assert_eq!(std::fs::read_to_string(fixture.root.join("ssh.log")).expect("ssh log"), before, "the later job has nothing to do");
    assert!(comments(&tasks_dir).is_empty(), "{:?}", comments(&tasks_dir));
}

/// DEV-929: a takeover moves the ticket to its agent before its job
/// takes the entry; the look leaves that job its thread and connection.
#[test]
fn a_thread_taken_over_keeps_its_wait_while_its_job_runs() {
    use crate::services::agent_job_service::{JOB_REGISTRY, WAITING_ON_HOST, close_dropped_waits_on_host, note_question_on_host, wait_on_host};
    let fixture = fixture();
    let tasks_dir = tasks(&fixture);
    let (hosted, local, remote) = set_up_with_mcp(&fixture, "job-dev929-answered");
    crate::services::agent_job_service::host_thread_backend().route_thread("thread-answered", &hosted.ssh);
    wait_on_host("DEV-1", "job-dev929-answered", Some("thread-answered".to_string()), hosted);
    note_question_on_host("job-dev929-answered", "DEV-1", &tasks_dir);
    let patch = crate::api_types::TaskUpdate { assignee: Some("@claude".to_string()), ..Default::default() };
    crate::services::task_service::TaskService::update(&mut crate::storage::manager::Storage::new(&tasks_dir), "DEV-1", patch).expect("take over");
    JOB_REGISTRY.lock().expect("registry").active_by_ticket.insert("DEV-1".to_string(), "job-dev929-takeover".to_string());

    close_dropped_waits_on_host(&tasks_dir);
    assert!(WAITING_ON_HOST.lock().expect("lock").contains_key("DEV-1"), "the takeover's job takes the entry");
    assert!(local.exists() && remote.exists(), "the MCP connection stays open");
    let log = std::fs::read_to_string(fixture.root.join("ssh.log")).expect("ssh log");
    assert!(!log.contains("server-runtime.json"), "the thread isn't stopped:\n{log}");
    JOB_REGISTRY.lock().expect("registry").active_by_ticket.remove("DEV-1");
    let mut entry = super::super::take_waiting_on_host("DEV-1").expect("entry");
    entry.hosted.close();
}

#[test]
fn a_ticket_closed_while_its_thread_waits_ends_the_wait() {
    let patch = crate::api_types::TaskUpdate { status: Some("Done".to_string()), ..Default::default() };
    a_dropped_question_ends_the_wait(patch, "job-dev929-closed", "thread-closed");
}

#[test]
fn a_ticket_reassigned_while_its_thread_waits_ends_the_wait_before_a_later_job() {
    let patch = crate::api_types::TaskUpdate { assignee: Some("sam".to_string()), ..Default::default() };
    a_dropped_question_ends_the_wait(patch, "job-dev929-reassigned", "thread-reassigned");
}

/// DEV-1198: a second wait for the ticket in the same worktree ends the
/// first: its thread stops and its MCP connection closes; the worktree
/// stays for the second, whose bring-back covers the same branch.
#[test]
fn a_second_wait_for_the_ticket_stops_the_first_thread() {
    use crate::services::agent_job_service::{WAITING_ON_HOST, wait_on_host};
    let fixture = fixture();
    let (first, first_local, first_remote) = set_up_with_mcp(&fixture, "job-dev1198-first");
    crate::services::agent_job_service::host_thread_backend().route_thread("thread-first", &first.ssh);
    wait_on_host("DEV-1", "job-dev1198-first", Some("thread-first".to_string()), first);
    let (second, second_local, second_remote) = set_up_with_mcp(&fixture, "job-dev1198-second");
    t3_server_on_host(&fixture);

    wait_on_host("DEV-1", "job-dev1198-second", Some("thread-second".to_string()), second);
    assert_eq!(stopped(), ["thread-first"], "the stop reached T3 Code on the host");
    assert!(!first_local.exists() && !first_remote.exists(), "the first MCP connection closed");
    assert!(second_local.exists() && second_remote.exists(), "the second MCP connection stays open");
    assert!(fixture.root.join("host/wt").is_dir(), "the shared worktree stays on the host");
    let mut entry = super::super::take_waiting_on_host("DEV-1").expect("entry");
    assert_eq!(entry.job_id, "job-dev1198-second");
    assert!(WAITING_ON_HOST.lock().expect("lock").is_empty());
    entry.hosted.close();
}

/// A waiting job whose bridge's ssh connection broke.
fn waiting_with_a_lost_bridge(fixture: &Fixture, job_id: &str) -> (PathBuf, PathBuf) {
    use crate::services::agent_job_service::wait_on_host;
    let (hosted, local, remote) = set_up_with_mcp(fixture, job_id);
    hosted.bridge.as_ref().expect("bridge").ssh.lock().expect("ssh").kill().expect("kill");
    let started = std::time::Instant::now();
    while hosted.lost().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "the watcher marks the bridge lost");
        std::thread::sleep(Duration::from_millis(100));
    }
    wait_on_host("DEV-1", job_id, None, hosted);
    (local, remote)
}

fn dyson_config() -> crate::config::types::ResolvedConfig {
    let mut config = crate::config::types::ResolvedConfig::from_global(crate::config::types::GlobalConfig::default());
    config.agent_mut().agent_hosts.insert("dyson".to_string(), dyson());
    config
}

/// DEV-1198: the answered thread's job opens a bridge that broke while
/// the thread waited again, at the same socket there, and ends well.
#[test]
fn a_bridge_lost_while_the_thread_waits_opens_again_on_resume() {
    use crate::services::agent_job_service::{RunEnd, finish_on_host, resumed_on_host};
    let fixture = fixture();
    let tasks_dir = tasks(&fixture);
    let (local, remote) = waiting_with_a_lost_bridge(&fixture, "job-dev1198-lost");

    let hosted = resumed_on_host("job-dev1198-resumed", "DEV-1", Some("dyson"), &tasks_dir, &dyson_config(), true, "session").expect("on dyson");
    assert_eq!(hosted.lost(), None, "the bridge is open again");
    assert!(hosted.has_mcp() && local.exists() && remote.exists(), "at the same sockets");
    let end = finish_on_host("job-dev1198-resumed", "DEV-1", &fixture.root.join(".tasks"), hosted, RunEnd::Exited(Some(0)), "session");
    assert!(matches!(end, RunEnd::Exited(Some(0))), "the job ends well");
}

/// DEV-1259: a bridge that breaks while the thread waits for an answer
/// doesn't stop the thread: the job's log notes it, and the answered
/// thread's job opens it again.
#[test]
fn a_bridge_that_breaks_while_the_thread_waits_leaves_the_thread_running() {
    use crate::services::agent_job_service::{lost_host_connection, resumed_on_host, wait_on_host};
    let fixture = fixture();
    let job_id = "job-dev1259-waits";
    let tasks_dir = job_in_registry(&fixture, job_id, "t3");
    let session = "lotar-dev1259-t3";
    let record = serde_json::json!({
        "name": session, "agent": "t3", "cwd": fixture.root.join("mac/wt"), "agent_session": "thread-waits",
        "created": "2026-12-09T08:00:00Z", "last_used": "2026-12-09T09:00:00Z", "state": "idle",
    });
    crate::services::agent_runner::registry().save(&serde_json::from_value(record).expect("record")).expect("save");
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var("TMPDIR", "/tmp") };
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let on_lost = lost_host_connection(job_id, session, agent_hosts::Ssh::new(&dyson().ssh), true);
    let server = McpServer { program: PathBuf::from("true"), env: BTreeMap::new(), on_lost };
    let (hosted, _) =
        Hosted::set_up(job_id, "dyson", &dyson(), &checkout, &settings, Some(server), Ok(Check::Thread(fixture.local.clone())), &|| false).expect("set up");
    crate::services::agent_job_service::host_thread_backend().route_thread("thread-waits", &hosted.ssh);
    let bridge_ssh = Arc::clone(&hosted.bridge.as_ref().expect("bridge").ssh);
    wait_on_host("DEV-1", job_id, Some("thread-waits".to_string()), hosted);
    std::fs::write(fixture.root.join("ssh.log"), "").expect("clear the ssh log");

    bridge_ssh.lock().expect("ssh").kill().expect("kill");
    let started = std::time::Instant::now();
    let note = loop {
        if let Some(note) = progress(job_id).into_iter().find(|note| note.contains("for lotar's MCP server broke")) {
            break note;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "the job's log notes the break");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(note.contains("while its thread waits for an answer"), "{note}");
    let log = std::fs::read_to_string(fixture.root.join("ssh.log")).expect("ssh log");
    assert!(!log.contains("server-runtime.json"), "no stop went to the waiting thread:\n{log}");

    let mut hosted = resumed_on_host("job-dev1259-resumed", "DEV-1", Some("dyson"), &tasks_dir, &config_with_dyson(), true, "session").expect("on dyson");
    assert_eq!(hosted.lost(), None, "the answered thread's job opens the bridge again");
    hosted.close();
}

/// DEV-1198: a bridge that can't open again stays lost, so a run that
/// ends well fails: its ticket changes may be missing.
#[test]
fn a_bridge_that_cant_open_again_fails_the_resumed_job() {
    use crate::services::agent_job_service::{RunEnd, finish_on_host, resumed_on_host};
    let fixture = fixture();
    let tasks_dir = tasks(&fixture);
    waiting_with_a_lost_bridge(&fixture, "job-dev1198-gone");
    std::fs::write(fixture.root.join("host-off"), "").expect("host off");

    let hosted = resumed_on_host("job-dev1198-unopened", "DEV-1", Some("dyson"), &tasks_dir, &dyson_config(), true, "session").expect("on dyson");
    assert!(hosted.lost().is_some(), "the bridge stays lost");
    let end = finish_on_host("job-dev1198-unopened", "DEV-1", &fixture.root.join(".tasks"), hosted, RunEnd::Exited(Some(0)), "session");
    let RunEnd::Failed(message) = end else { panic!("the job fails") };
    assert!(message.contains("for lotar's MCP server broke"), "{message}");
}

/// DEV-1198: the bridge reaps each MCP server whose connection ended
/// while the job runs, not only at its close.
#[test]
fn the_bridge_reaps_ended_mcp_servers_as_it_runs() {
    let dir = tempfile::Builder::new().prefix("dev1198").tempdir_in("/tmp").expect("tempdir");
    let (server, log, socket) = (dir.path().join("server"), dir.path().join("served"), dir.path().join("s.sock"));
    script(&server, &format!("#!/bin/sh\necho served >> {}\ncat > /dev/null\n", log.display()));
    let (stop, servers) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
    accept(listen(&socket).expect("listen"), (server, BTreeMap::new()), Arc::clone(&stop), Arc::clone(&servers));
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let started = std::time::Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(10), "{what}: {} servers kept", servers.lock().expect("servers").len());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let streams: Vec<_> = (0..30).map(|_| std::os::unix::net::UnixStream::connect(&socket).expect("connect")).collect();
    let served = || std::fs::read_to_string(&log).map_or(0, |text| text.lines().count());
    wait_for("all connections served", &|| served() == 30 && servers.lock().expect("servers").len() == 30);
    drop(streams);
    wait_for("the ended servers reaped", &|| servers.lock().expect("servers").is_empty());
    stop.store(true, Ordering::SeqCst);
}

/// DEV-931: a headless agent's job taken over after lotar restarted goes
/// on over ssh in the host's worktree, and its commits come back.
#[test]
fn a_headless_job_taken_over_after_a_restart_runs_on_the_host_and_brings_its_commits_back() {
    use crate::services::agent_job_service::{JOB_REGISTRY, RunEnd, finish_on_host, host_agent_table, resumed_on_host, tests::unit_job_state};
    let fixture = fixture();
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let (hosted, _) = Hosted::set_up("job-dev931-old", "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["sh".to_string()])), &|| false)
        .expect("set up");
    // lotar restarts: the agent goes on there.
    drop(hosted);
    commit_on_host(&fixture, "work.txt");
    std::fs::write(fixture.root.join("host/wt/left.txt"), "uncommitted\n").expect("leftover");

    let job_id = "job-dev931-takeover";
    let mut state = unit_job_state(job_id);
    state.record.worktree_path = Some(worktree.to_string_lossy().into_owned());
    state.record.worktree_branch = Some("agent/DEV-1".to_string());
    JOB_REGISTRY.lock().expect("registry").jobs.insert(job_id.to_string(), state);
    let mut config = crate::config::types::ResolvedConfig::from_global(crate::config::types::GlobalConfig::default());
    config.agent_mut().agent_hosts.insert("dyson".to_string(), dyson());
    let hosted = resumed_on_host(job_id, "DEV-1", Some("dyson"), &repo.join(".tasks"), &config, false, "session").expect("on dyson");
    assert!(!hosted.thread);

    let profile = crate::config::types::AgentProfileDetail { runner: "claude".to_string(), ..Default::default() };
    let table = host_agent_table(&hosted, crate::services::agent_runner::agent_table().expect("table"), "claude", &profile).expect("table");
    let line = table.get("claude").expect("claude").command.clone();
    assert!(line.contains(&"dyson".to_string()) && line.last().is_some_and(|script| script.contains("exec env")), "{line:?}");

    // It had no lotar MCP connection, so its ticket changes may be
    // missing: it fails instead of counting as done (DEV-983).
    let end = finish_on_host(job_id, "DEV-1", &fixture.root.join(".tasks"), hosted, RunEnd::Exited(Some(0)), "session");
    let RunEnd::Failed(message) = end else { panic!("the job fails") };
    assert!(message.contains("without lotar's MCP connection"), "{message}");
    assert!(worktree.join("work.txt").is_file() && worktree.join("left.txt").is_file(), "its commits and leftovers came back");
    assert!(!fixture.root.join("host/wt").exists(), "the host's worktree went");
    JOB_REGISTRY.lock().expect("registry").jobs.remove(job_id);
}

/// An ACP agent on stdio: it logs where it runs and each method it gets
/// to `$FAKE_LOG`, refuses `session/resume` with `$FAKE_NO_RESUME`, and
/// answers a prompt after a commit of `resumed.txt` when it runs in the
/// host's worktree. With `$FAKE_CUT_OFF` (a folder) its first prompt
/// powers the host off there (`host-off`, DEV-998) and dies once a
/// `release` file there says the loss reaches lotar.
const FAKE_ACP_AGENT: &str = r#"#!/bin/sh
printf 'runs in %s\n' "$PWD" >> "$FAKE_LOG"
[ -n "$FAKE_SLOW_START" ] && sleep "$FAKE_SLOW_START"
respond() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  method=$(printf '%s' "$line" | sed -nE 's/.*"method":"([^"]*)".*/\1/p')
  printf '%s\n' "$method" >> "$FAKE_LOG"
  case "$method" in
    initialize) respond "$id" '{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}},"agentInfo":{"name":"fake-acp","version":"1.0.0"},"authMethods":[]}' ;;
    session/new) respond "$id" '{"sessionId":"fake-1"}' ;;
    session/resume|session/load)
      if [ -n "$FAKE_NO_RESUME" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32002,"message":"Resource not found: sessionId fake-1"}}\n' "$id"
      else
        respond "$id" '{}'
      fi ;;
    session/prompt)
      if [ -n "$FAKE_CUT_OFF" ] && [ ! -e "$FAKE_CUT_OFF/cut" ]; then
        touch "$FAKE_CUT_OFF/cut" "$FAKE_CUT_OFF/host-off"
        while [ ! -e "$FAKE_CUT_OFF/release" ]; do sleep 0.05; done
        exit 1
      fi
      case "$PWD" in */host/wt) echo resumed > resumed.txt && git add resumed.txt && git -c commit.gpgsign=false commit -q -m 'DEV-1 resumed' >/dev/null 2>&1 ;; esac
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done"}}}}\n'
      respond "$id" '{"stopReason":"end_turn"}' ;;
    *) if [ -n "$id" ]; then respond "$id" '{}'; fi ;;
  esac
done
"#;

/// DEV-933: a headless job on dyson whose lotar exited mid-turn, as
/// `finish_orphaned_job` hands it to `resume_session_to_end`: its
/// session started there (by the fake agent, `env` its profile's), the
/// host's worktree holds a commit and a leftover, and the job's record
/// names the Mac worktree. Returns the tasks directory, the session's
/// name and the job's profile; `ssh.log` starts empty.
fn headless_job_to_take_over(fixture: &Fixture, job_id: &str, env: &[(&str, &str)]) -> (PathBuf, String, crate::config::types::AgentProfileDetail) {
    use crate::services::agent_runner::{Open, Opener, block_on, open_session, registry, session_profile};
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let agent = fixture.root.join("bin/fake-acp");
    script(&agent, FAKE_ACP_AGENT);
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var("HARNESSMUX_HOME", fixture.root.join("harnessmux")) };
    let log = fixture.root.join("agent.log");
    let mut profile_env = vec![("FAKE_LOG".to_string(), log.to_string_lossy().into_owned())];
    profile_env.extend(env.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())));
    let profile = crate::config::types::AgentProfileDetail {
        runner: "claude".to_string(),
        command: Some(agent.to_string_lossy().into_owned()),
        env: profile_env.into_iter().collect(),
        ..Default::default()
    };

    // The job before the restart: its session starts on dyson.
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let (hosted, _) =
        Hosted::set_up(job_id, "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["sh".to_string()])), &|| false).expect("set up");
    let table = crate::services::agent_job_service::host_agent_table(
        &hosted,
        crate::services::agent_runner::job_agent_table("claude", &profile).expect("table"),
        "claude",
        &profile,
    )
    .expect("host table");
    let name = format!("lotar-dev933-{job_id}");
    let session = open_session(
        &name,
        "claude",
        &worktree,
        &table,
        &session_profile(&profile, std::collections::HashMap::new()).expect("profile"),
        Open::New,
        Opener { stop: &|| false, note: &|_| {} },
    )
    .expect("session");
    drop(session);
    // lotar exits: its session closes, the agent's work stays on dyson.
    block_on(harnessmux::client::request(&registry(), &name, &harnessmux::ipc::Request::Close)).expect("close");
    // Its record stays resumable, as a process that exits leaves it.
    let mut record = registry().load(&name).expect("record");
    record.state = harnessmux::SessionState::Idle;
    registry().save(&record).expect("save");
    drop(hosted);
    crate::services::agent_hosts::release(job_id);
    commit_on_host(fixture, "work.txt");
    std::fs::write(fixture.root.join("host/wt/left.txt"), "uncommitted\n").expect("leftover");
    std::fs::write(fixture.root.join("ssh.log"), "").expect("clear the ssh log");
    std::fs::write(&log, "").expect("clear the agent log");

    let tasks_dir = job_in_registry(fixture, job_id, "claude");
    (tasks_dir, name, profile)
}

/// The job `job_id` of DEV-1 on `runner`, in the Mac's worktree, as lotar
/// runs it; returns the tasks directory, in the Mac's repository, as a
/// takeover finds the checkout from it.
fn job_in_registry(fixture: &Fixture, job_id: &str, runner: &str) -> PathBuf {
    use crate::services::agent_job_service::{JOB_REGISTRY, tests::unit_job_state};
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let tasks_dir = repo.join(".tasks");
    std::fs::create_dir_all(&tasks_dir).expect("tasks");
    std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEV\n").expect("config");
    let task = crate::api_types::TaskCreate { title: "Runs on dyson".to_string(), project: Some("DEV".to_string()), ..Default::default() };
    crate::services::task_service::TaskService::create(&mut crate::storage::manager::Storage::new(&tasks_dir), task).expect("ticket");
    let mut state = unit_job_state(job_id);
    state.record.ticket_id = "DEV-1".to_string();
    state.record.tasks_dir = tasks_dir.clone();
    state.record.runner = runner.to_string();
    state.record.worktree_path = Some(worktree.to_string_lossy().into_owned());
    state.record.worktree_branch = Some("agent/DEV-1".to_string());
    state.request = Some(crate::api_types::AgentJobCreateRequest {
        ticket_id: "DEV-1".to_string(),
        prompt: "Fix it".to_string(),
        agent: Some("fix".to_string()),
        ..Default::default()
    });
    JOB_REGISTRY.lock().expect("registry").jobs.insert(job_id.to_string(), state);
    tasks_dir
}

fn config_with_dyson() -> crate::config::types::ResolvedConfig {
    let mut config = crate::config::types::ResolvedConfig::from_global(crate::config::types::GlobalConfig::default());
    config.agent_mut().agent_hosts.insert("dyson".to_string(), dyson());
    config
}

fn progress(job_id: &str) -> Vec<String> {
    crate::services::agent_job_service::AgentJobService::events_for(job_id)
        .into_iter()
        .filter(|event| event.kind == "agent_job_progress")
        .filter_map(|event| event.message)
        .collect()
}

/// DEV-933: the takeover resumes a headless job's session over dyson's
/// ssh, in the worktree there, and its commits come back to the Mac.
#[test]
fn a_taken_over_headless_job_resumes_its_session_on_the_host_and_brings_its_commits_back() {
    use crate::config::types::AgentRunnerKind;
    use crate::services::agent_job_service::{AgentJobService, resume_session_to_end};
    let fixture = fixture();
    let job_id = "job-dev933-resumed";
    let (tasks_dir, name, profile) = headless_job_to_take_over(&fixture, job_id, &[]);

    resume_session_to_end(job_id, AgentRunnerKind::Claude, "claude", &name, &profile, &tasks_dir, "DEV-1", &config_with_dyson(), "lotar exited", Some("dyson"));

    let host_tree = fixture.root.join("host/wt");
    let agent_log = std::fs::read_to_string(fixture.root.join("agent.log")).expect("agent log");
    assert!(agent_log.contains(&format!("runs in {}", host_tree.display())), "the agent ran in dyson's worktree: {agent_log}");
    assert!(agent_log.contains("session/resume") && agent_log.contains("session/prompt"), "{agent_log}");
    let worktree = fixture.root.join("mac/wt");
    let ssh_log = std::fs::read_to_string(fixture.root.join("ssh.log")).expect("ssh log");
    let launch = format!("sh -lc 'cd '\\''{}'\\'' && exec env", worktree.display());
    assert!(ssh_log.contains(&launch) && ssh_log.contains("bin/fake-acp"), "it started over dyson's ssh: {ssh_log}");
    for file in ["work.txt", "left.txt", "resumed.txt"] {
        assert!(worktree.join(file).is_file(), "{file} came back: {:?}", progress(job_id));
    }
    assert!(run_git(&worktree, &["cat-file", "commit", "HEAD"]).contains("gpgsig"), "signed here");
    assert!(!host_tree.exists(), "the host's worktree went");
    assert_eq!(agent_hosts::job_host(job_id), None, "its slot on dyson is free");
    let job = AgentJobService::get_job(job_id).expect("job");
    // Without lotar's MCP connection its ticket changes may be missing: it fails (DEV-983).
    assert_eq!(job.status, "failed", "{job:?}");
    assert!(job.last_message.as_deref().is_some_and(|message| message.contains("without lotar's MCP connection")), "{job:?}");
}

/// DEV-933: a headless job on dyson whose session can't be resumed
/// brings its commits and leftovers back and is queued again.
#[test]
fn a_taken_over_headless_job_whose_session_cant_be_resumed_brings_its_work_back_and_runs_again() {
    use crate::config::types::AgentRunnerKind;
    use crate::services::agent_job_service::{AgentJobService, resume_session_to_end};
    let fixture = fixture();
    let queue = fixture.root.join("queue");
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", &queue);
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    }
    let job_id = "job-dev933-not-resumed";
    let (tasks_dir, name, profile) = headless_job_to_take_over(&fixture, job_id, &[("FAKE_NO_RESUME", "1")]);

    resume_session_to_end(job_id, AgentRunnerKind::Claude, "claude", &name, &profile, &tasks_dir, "DEV-1", &config_with_dyson(), "lotar exited", Some("dyson"));

    let job = AgentJobService::get_job(job_id).expect("job");
    assert_eq!(job.status, "paused", "{job:?}");
    let reason = job.summary.unwrap_or_default();
    assert!(reason.contains("could not be resumed") && reason.contains("runs again in a new session"), "{reason}");
    let worktree = fixture.root.join("mac/wt");
    assert!(worktree.join("work.txt").is_file() && worktree.join("left.txt").is_file(), "its commits and leftovers came back: {:?}", progress(job_id));
    let agent_log = std::fs::read_to_string(fixture.root.join("agent.log")).expect("agent log");
    assert!(agent_log.contains("session/resume") && !agent_log.contains("session/prompt"), "dyson's agent refused the resume: {agent_log}");
    assert!(!worktree.join("resumed.txt").exists(), "the agent got no turn");
    assert!(!fixture.root.join("host/wt").exists(), "the host's worktree went");
    assert_eq!(agent_hosts::job_host(job_id), None, "its slot on dyson is free");
    let pending = crate::services::agent_queue_service::AgentQueueService::list_pending(&tasks_dir).expect("queue");
    let retry = pending.iter().find(|entry| entry.ticket_id == "DEV-1").unwrap_or_else(|| panic!("the job is queued again: {pending:?}"));
    assert_eq!((retry.agent.as_str(), retry.prompt.as_str()), ("fix", "Fix it"), "{retry:?}");
    assert_eq!(retry.session, Some(crate::config::types::AgentSession::Fresh), "{retry:?}");
}

/// Has another process cancel the job as its commits come back from dyson.
fn cancel_at_fetch(fixture: &Fixture, tasks_dir: &Path, job_id: &str) {
    let requests = crate::services::agent_active_jobs::dir(tasks_dir);
    std::fs::create_dir_all(&requests).expect("requests");
    std::fs::write(fixture.root.join("at-fetch"), requests.join(format!("{job_id}.cancel")).to_string_lossy().as_bytes()).expect("cancel at the fetch");
}

/// The job [`cancel_at_fetch`] cancelled has its commits here and isn't queued again.
fn assert_cancelled_with_its_commits(fixture: &Fixture, tasks_dir: &Path, job_id: &str) {
    assert!(fixture.root.join("mac/wt/work.txt").is_file(), "its commits came back: {:?}", progress(job_id));
    assert!(!fixture.root.join("host/wt").exists(), "the host's worktree went");
    let pending = crate::services::agent_queue_service::AgentQueueService::list_pending(tasks_dir).expect("queue");
    assert!(pending.is_empty(), "the cancelled job doesn't run again: {pending:?}");
    let job = crate::services::agent_job_service::AgentJobService::get_job(job_id).expect("job");
    assert_eq!(job.status, "cancelled", "{job:?}");
    assert_eq!(agent_hosts::job_host(job_id), None, "its slot on dyson is free");
}

/// DEV-2502: a taken-over job whose session can't be resumed, cancelled while
/// its commits came back, was queued to run again.
#[test]
#[cfg(target_os = "macos")]
fn a_taken_over_job_cancelled_while_its_commits_come_back_is_not_queued_again() {
    use crate::config::types::AgentRunnerKind;
    use crate::services::agent_job_service::resume_session_to_end;
    let fixture = fixture();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", fixture.root.join("queue"));
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    }
    let job_id = "job-dev2502-not-resumed";
    let (tasks_dir, name, mut profile) = recorded_job_to_take_over(&fixture, job_id);
    let broken = fixture.root.join("bin/broken-acp");
    script(&broken, "#!/bin/sh\nexit 1\n");
    profile.command = Some(broken.to_string_lossy().into_owned());
    cancel_at_fetch(&fixture, &tasks_dir, job_id);

    resume_session_to_end(job_id, AgentRunnerKind::Claude, "claude", &name, &profile, &tasks_dir, "DEV-1", &config_with_dyson(), "lotar exited", Some("dyson"));

    assert_cancelled_with_its_commits(&fixture, &tasks_dir, job_id);
}

/// [`headless_job_to_take_over`] for a job that never gets its session
/// resumed: the session is a record only. Its short names keep its socket out
/// of `/tmp`, which an agent sandbox refuses.
#[cfg(target_os = "macos")]
fn recorded_job_to_take_over(fixture: &Fixture, job_id: &str) -> (PathBuf, String, crate::config::types::AgentProfileDetail) {
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let agent = fixture.root.join("bin/fake-acp");
    script(&agent, FAKE_ACP_AGENT);
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var("HARNESSMUX_HOME", fixture.root.join("h")) };
    let profile = crate::config::types::AgentProfileDetail {
        runner: "claude".to_string(),
        command: Some(agent.to_string_lossy().into_owned()),
        env: std::iter::once(("FAKE_LOG".to_string(), fixture.root.join("agent.log").to_string_lossy().into_owned())).collect(),
        ..Default::default()
    };
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let (hosted, _) =
        Hosted::set_up(job_id, "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["sh".to_string()])), &|| false).expect("set up");
    drop(hosted);
    agent_hosts::release(job_id);
    commit_on_host(fixture, "work.txt");
    let mut record = harnessmux::SessionRecord::new("s", "claude", &worktree, harnessmux::Profile::default()).expect("record");
    record.agent_session = Some("session-1".to_string());
    record.state = harnessmux::SessionState::Idle;
    crate::services::agent_runner::registry().save(&record).expect("save");
    (job_in_registry(fixture, job_id, "claude"), "s".to_string(), profile)
}

/// Takes the job over as after a lotar restart, with no process free, and
/// cancels it from another process while it waits. Whether it ended within
/// `limit` of that, before processes are free again; and it has ended.
#[cfg(target_os = "macos")]
fn cancelled_takeover_ends_early(
    job_id: &str,
    (tasks_dir, name, profile): (PathBuf, String, crate::config::types::AgentProfileDetail),
    host: Option<&str>,
    limit: Duration,
) -> bool {
    use crate::services::agent_active_jobs::{ActiveJob, register, request_cancel};
    use crate::services::agent_job_service::{AgentJobService, JOB_REGISTRY, orphans::finish_orphaned_job, test_support::set_process_limit};
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var(crate::trust::TRUST_ALL_ENV, "1") };
    let job: ActiveJob = serde_json::from_value(serde_json::json!({
        "job_id": job_id, "ticket_id": "DEV-1", "runner": "claude", "owner_pid": std::process::id(), "child_pid": 0,
        "started_at": crate::utils::time::now_rfc3339(), "session_id": name, "host": host,
    }))
    .expect("record");
    register(&tasks_dir, &job);
    JOB_REGISTRY.lock().expect("registry").running_count = 1;
    let before = set_process_limit(1);
    let takeover = {
        let tasks_dir = tasks_dir.clone();
        std::thread::spawn(move || {
            finish_orphaned_job(&job, crate::config::types::AgentRunnerKind::Claude, &profile, &tasks_dir, "DEV-1", &config_with_dyson(), None);
        })
    };
    std::thread::sleep(Duration::from_secs(3));
    let waits = !takeover.is_finished();
    let requested = request_cancel(&tasks_dir, job_id);
    let cancelled = Instant::now();
    while !takeover.is_finished() && cancelled.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(50));
    }
    let early = takeover.is_finished();
    set_process_limit(before);
    takeover.join().expect("the takeover ends");
    assert!(waits, "it waited for a free process: {:?}", progress(job_id));
    assert!(requested, "the cancel found the job");
    assert_eq!(AgentJobService::queue_stats().running, 0, "its slot is free");
    assert_eq!(AgentJobService::get_job(job_id).expect("job").status, "cancelled");
    early
}

/// DEV-2501: a job taken over after a lotar restart kept its slot for the rest
/// of the 10 minutes it waits for a free process.
#[test]
#[cfg(target_os = "macos")]
fn a_taken_over_job_cancelled_while_it_waits_for_a_free_process_frees_its_slot() {
    let fixture = fixture();
    let job_id = "job-dev2501-local";
    let job = recorded_job_to_take_over(&fixture, job_id);
    assert!(cancelled_takeover_ends_early(job_id, job, None, Duration::from_secs(20)), "the cancelled job still held its slot");
    assert!(!fixture.root.join("agent.log").exists(), "its agent didn't start");
}

/// DEV-2501: the cancel ends the taken-over job's own wait, not its end rules'.
#[test]
#[cfg(target_os = "macos")]
fn a_cancelled_taken_over_jobs_end_rules_still_wait_for_a_free_process() {
    let fixture = fixture();
    let job_id = "job-dev2501-rules";
    let job = recorded_job_to_take_over(&fixture, job_id);
    let ran = fixture.root.join("ran");
    let rules = format!("automation:\n  rules:\n    - name: End\n      on:\n        job_cancelled:\n          run: touch {}\n", ran.display());
    std::fs::write(job.0.join("automation.yml"), rules).expect("rules");
    assert!(!cancelled_takeover_ends_early(job_id, job, None, Duration::from_secs(4)), "the rule's command didn't wait");
    assert!(ran.exists(), "the rule's command ran once a process was free");
}

/// DEV-2501: a taken-over job on a host, cancelled before its worktree there
/// was attached, still brings its commits back.
#[test]
#[cfg(target_os = "macos")]
fn a_cancelled_taken_over_host_job_still_brings_its_commits_back() {
    let fixture = fixture();
    let job_id = "job-dev2501-host";
    let job = recorded_job_to_take_over(&fixture, job_id);
    assert!(!cancelled_takeover_ends_early(job_id, job, Some("dyson"), Duration::from_secs(4)), "it didn't wait to bring its commits back");
    let worktree = fixture.root.join("mac/wt");
    assert!(worktree.join("work.txt").is_file(), "its commit came back: {:?}", progress(job_id));
    assert!(!fixture.root.join("agent.log").exists(), "its agent didn't start");
    assert_eq!(agent_hosts::job_host(job_id), None, "its slot on dyson is free");
}

/// DEV-998: dyson powers off ten minutes after its hours, mid-turn, and
/// its runner reports the loss only 90 minutes later (as T3 Code does,
/// waiting for an unreachable environment). The job doesn't fail or
/// queue a retry: it waits for the next day's hours, wakes dyson with
/// its `wake` command, resumes its session there and its commits come
/// back.
#[test]
fn a_job_cut_off_at_the_end_of_its_hosts_hours_resumes_there_the_next_day() {
    use crate::config::types::AgentRunnerKind;
    use crate::services::agent_job_service::{AgentJobService, resume_session_to_end};
    let fixture = fixture();
    let queue = fixture.root.join("queue");
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", &queue);
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        std::env::set_var("SHELL", "/bin/sh");
    }
    let job_id = "job-dev998-cut-off";
    let cut_off = fixture.root.to_string_lossy().into_owned();
    let (tasks_dir, name, profile) = headless_job_to_take_over(&fixture, job_id, &[("FAKE_CUT_OFF", &cut_off)]);
    // Its hours ended 10 minutes ago, after an hour and 50 minutes.
    let now = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let clock = |ago: i64| now.checked_sub(jiff::SignedDuration::from_mins(ago)).expect("time").strftime("%H:%M").to_string();
    let mut config = config_with_dyson();
    let dyson = config.agent_mut().agent_hosts.get_mut("dyson").expect("dyson");
    dyson.hours = Some(format!("{}-{}", clock(120), clock(10)));
    dyson.timezone = Some("UTC".to_string());
    dyson.wake = Some(format!("rm -f '{}'", fixture.root.join("host-off").display()));

    let job = {
        let (tasks_dir, name, profile) = (tasks_dir.clone(), name.clone(), profile.clone());
        std::thread::spawn(move || {
            resume_session_to_end(job_id, AgentRunnerKind::Claude, "claude", &name, &profile, &tasks_dir, "DEV-1", &config, "lotar exited", Some("dyson"));
        })
    };
    let noted = |job_id: &str, start: &str| progress(job_id).iter().any(|note| note.starts_with(start));
    let wait_for = |start: &str| {
        let started = Instant::now();
        while !noted(job_id, start) && !job.is_finished() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(noted(job_id, start), "{start}: {:?}", progress(job_id));
    };
    wait_for("dyson doesn't answer since");
    assert!(agent_hosts::was_cut_off(job_id), "a restart of lotar now still takes it over as cut off");
    // The loss reaches lotar 90 minutes later, past the hour after the hours.
    agent_hosts::CLOCK_AHEAD.store(90 * 60, std::sync::atomic::Ordering::SeqCst);
    std::fs::write(fixture.root.join("release"), "").expect("release");
    wait_for("Waits for dyson's hours");
    let notes = progress(job_id);
    assert!(notes.iter().any(|note| note.starts_with("Paused, not failed: dyson went away after its hours ended")), "{notes:?}");
    assert_eq!(AgentJobService::get_job(job_id).expect("job").status, "running", "not failed");
    assert_eq!(agent_hosts::job_host(job_id).as_deref(), Some("dyson"), "it keeps its slot there");
    let pending = crate::services::agent_queue_service::AgentQueueService::list_pending(&tasks_dir).expect("queue");
    assert!(pending.is_empty(), "no retry: {pending:?}");
    assert!(fixture.root.join("host/wt/work.txt").is_file(), "its work waits on dyson");
    assert!(fixture.root.join("host-off").exists(), "dyson stays off until its hours");

    // The next day, an hour before its hours end: lotar wakes dyson.
    agent_hosts::CLOCK_AHEAD.store(23 * 3600, std::sync::atomic::Ordering::SeqCst);
    job.join().expect("job thread");

    let notes = progress(job_id);
    assert!(notes.iter().any(|note| note.starts_with("Woke dyson at")), "{notes:?}");
    let worktree = fixture.root.join("mac/wt");
    for file in ["work.txt", "left.txt", "resumed.txt"] {
        assert!(worktree.join(file).is_file(), "{file} came back: {notes:?}");
    }
    let agent_log = std::fs::read_to_string(fixture.root.join("agent.log")).expect("agent log");
    assert_eq!(agent_log.matches("session/prompt").count(), 2, "cut off, then resumed: {agent_log}");
    assert!(!fixture.root.join("host/wt").exists(), "the host's worktree went");
    assert_eq!(agent_hosts::job_host(job_id), None, "its slot on dyson is free");
    let job = AgentJobService::get_job(job_id).expect("job");
    // Without lotar's MCP connection its ticket changes may be missing: it fails (DEV-983).
    assert_eq!(job.status, "failed", "{job:?}");
    assert!(job.last_message.as_deref().is_some_and(|message| message.contains("without lotar's MCP connection")), "{job:?}");
}

/// DEV-998: a t3 job on dyson whose session can't be resumed at the
/// takeover fails and frees its slot there.
#[test]
fn a_taken_over_t3_job_whose_session_cant_be_resumed_frees_its_host() {
    use crate::config::types::AgentRunnerKind;
    use crate::services::agent_job_service::{AgentJobService, resume_session_to_end};
    let fixture = fixture();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", fixture.root.join("queue"));
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    }
    let job_id = "job-dev998-t3-gone";
    let (tasks_dir, _, profile) = headless_job_to_take_over(&fixture, job_id, &[]);
    agent_hosts::assign_resumed(job_id, "dyson");

    resume_session_to_end(
        job_id,
        AgentRunnerKind::T3,
        "t3",
        "lotar-dev998-gone",
        &profile,
        &tasks_dir,
        "DEV-1",
        &config_with_dyson(),
        "lotar exited",
        Some("dyson"),
    );

    let job = AgentJobService::get_job(job_id).expect("job");
    assert_eq!(job.status, "failed", "{job:?}");
    assert_eq!(agent_hosts::job_host(job_id), None, "its slot on dyson is free");
}

/// DEV-998: lotar restarts after dyson cut a job off, and dyson is back
/// that night. The takeover still waits for the next day's hours, then
/// resumes the session there.
#[test]
fn a_job_taken_over_after_a_cut_off_waits_for_the_hours_also_when_its_host_is_back() {
    use crate::config::types::AgentRunnerKind;
    use crate::services::agent_job_service::{AgentJobService, resume_session_to_end};
    let fixture = fixture();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", fixture.root.join("queue"));
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        std::env::set_var("SHELL", "/bin/sh");
    }
    let job_id = "job-dev998-taken-over-early";
    let (tasks_dir, name, profile) = headless_job_to_take_over(&fixture, job_id, &[]);
    // Its hours ended 10 minutes ago; it went then and is back now.
    let now = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let clock = |ago: i64| now.checked_sub(jiff::SignedDuration::from_mins(ago)).expect("time").strftime("%H:%M").to_string();
    let mut config = config_with_dyson();
    let dyson = config.agent_mut().agent_hosts.get_mut("dyson").expect("dyson");
    dyson.hours = Some(format!("{}-{}", clock(120), clock(10)));
    dyson.timezone = Some("UTC".to_string());
    let opens = agent_hosts::hours_just_ended(dyson, agent_hosts::now()).expect("its hours just ended");
    agent_hosts::mark_cut_off(job_id, opens);

    let job = {
        let tasks_dir = tasks_dir.clone();
        std::thread::spawn(move || {
            resume_session_to_end(job_id, AgentRunnerKind::Claude, "claude", &name, &profile, &tasks_dir, "DEV-1", &config, "lotar exited", Some("dyson"));
        })
    };
    let started = Instant::now();
    while !progress(job_id).iter().any(|note| note.starts_with("Waits for dyson's hours")) && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(!job.is_finished(), "it doesn't go on that night: {:?}", progress(job_id));
    let agent_log = || std::fs::read_to_string(fixture.root.join("agent.log")).unwrap_or_default();
    assert_eq!(agent_log().matches("session/prompt").count(), 0, "no turn before the hours: {}", agent_log());

    // The next day, within its hours: it answers, and the session goes on.
    agent_hosts::CLOCK_AHEAD.store(23 * 3600, std::sync::atomic::Ordering::SeqCst);
    job.join().expect("job thread");
    assert_eq!(agent_log().matches("session/prompt").count(), 1, "{}", agent_log());
    assert!(fixture.root.join("mac/wt/resumed.txt").is_file(), "its commits came back: {:?}", progress(job_id));
    // Without lotar's MCP connection its ticket changes may be missing: it fails (DEV-983).
    assert_eq!(AgentJobService::get_job(job_id).expect("job").status, "failed");
}

/// DEV-998: at the takeover, a job's worktree on this machine is gone, so
/// its work on dyson can't be attached. Its session doesn't go on here,
/// and nothing runs it again: the ticket goes back.
#[test]
fn a_taken_over_job_whose_host_work_cant_be_attached_goes_back() {
    use crate::config::types::AgentRunnerKind;
    use crate::services::agent_job_service::{AgentJobService, resume_session_to_end};
    let fixture = fixture();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", fixture.root.join("queue"));
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        std::env::set_var("SHELL", "/bin/sh");
    }
    let job_id = "job-dev998-unattached";
    let (tasks_dir, name, profile) = headless_job_to_take_over(&fixture, job_id, &[]);
    std::fs::rename(fixture.root.join("mac/wt"), fixture.root.join("mac/wt-gone")).expect("lose the Mac's worktree");

    resume_session_to_end(job_id, AgentRunnerKind::Claude, "claude", &name, &profile, &tasks_dir, "DEV-1", &config_with_dyson(), "lotar exited", Some("dyson"));

    let job = AgentJobService::get_job(job_id).expect("job");
    assert_eq!(job.status, "failed", "{job:?}");
    let reason = job.last_message.unwrap_or_default();
    assert!(reason.contains("can't be attached") && reason.contains("doesn't run again by itself"), "{reason}");
    let agent_log = std::fs::read_to_string(fixture.root.join("agent.log")).unwrap_or_default();
    assert!(!agent_log.contains("session/"), "no session here: {agent_log}");
    let pending = crate::services::agent_queue_service::AgentQueueService::list_pending(&tasks_dir).expect("queue");
    assert!(pending.is_empty(), "no retry: {pending:?}");
    assert!(fixture.root.join("host/wt").exists(), "its work stays on dyson");
    assert_eq!(agent_hosts::job_host(job_id), None, "its slot on dyson is free");
}

/// DEV-998: a t3 job started on dyson as usual. dyson powers off between
/// the last two times lotar asks it, at the end of the hour after its
/// hours, and T3 Code reports the loss 90 minutes after they ended. The
/// job waits for the next day's hours and wakes dyson; its thread's run
/// doesn't go on there, so the thread stops, its commits come back and
/// the job runs again in a new session.
#[test]
fn a_t3_job_cut_off_at_the_end_of_its_hosts_hours_brings_its_work_back_the_next_day_and_runs_again() {
    use crate::services::agent_job_service::AgentJobService;
    let fixture = fixture();
    let job_id = "job-dev998-t3-cut-off";
    let tasks_dir = t3_job_cut_off_until_the_next_day(&fixture, job_id, Night::Off);
    let notes = progress(job_id);
    assert!(fixture.root.join("mac/wt/work.txt").is_file(), "its commits came back: {notes:?}");
    assert!(!fixture.root.join("host/wt").exists(), "the host's worktree went");
    let job = AgentJobService::get_job(job_id).expect("job");
    assert_eq!(job.status, "paused", "{job:?}");
    let reason = job.summary.unwrap_or_default();
    assert!(reason.contains("didn't go on once the hours started") && reason.contains("runs again in a new session"), "{reason}");
    let pending = crate::services::agent_queue_service::AgentQueueService::list_pending(&tasks_dir).expect("queue");
    let retry = pending.iter().find(|entry| entry.ticket_id == "DEV-1").unwrap_or_else(|| panic!("the job runs again: {pending:?}"));
    assert_eq!(retry.session, Some(crate::config::types::AgentSession::Fresh), "{retry:?}");
}

/// DEV-998: as above, but dyson is back half an hour after it went,
/// before T3 Code reports the loss. The job still waits for the next
/// day's hours, and only then goes on there.
#[test]
fn a_t3_job_whose_host_comes_back_early_still_waits_for_its_hours() {
    use crate::services::agent_job_service::AgentJobService;
    let fixture = fixture();
    let job_id = "job-dev998-t3-back-early";
    t3_job_cut_off_until_the_next_day(&fixture, job_id, Night::BackEarly);
    assert!(fixture.root.join("mac/wt/work.txt").is_file(), "its commits came back: {:?}", progress(job_id));
    let job = AgentJobService::get_job(job_id).expect("job");
    assert!(job.summary.unwrap_or_default().contains("runs again in a new session"), "{:?}", progress(job_id));
}

/// DEV-998: as above, but its commits can't come back from dyson after
/// the wake, and its thread's run there ended on a usage limit. The job
/// doesn't run again without them, neither in a new session nor as a
/// failure's or the limit's retry: it hands the ticket back.
#[test]
fn a_t3_job_cut_off_whose_commits_cant_come_back_runs_no_retry() {
    use crate::services::agent_job_service::AgentJobService;
    let fixture = fixture();
    let job_id = "job-dev998-t3-stranded";
    let tasks_dir = t3_job_cut_off_until_the_next_day(&fixture, job_id, Night::Stranded);
    let job = AgentJobService::get_job(job_id).expect("job");
    assert_eq!(job.status, "failed", "handed back: {job:?}");
    let reason = job.last_message.unwrap_or_default();
    assert!(reason.contains("didn't come back") && reason.contains("doesn't run again by itself"), "{reason}");
    let pending = crate::services::agent_queue_service::AgentQueueService::list_pending(&tasks_dir).expect("queue");
    assert!(pending.is_empty(), "no run without its commits: {pending:?}");
}

/// DEV-2502: as above, but the job is cancelled while its commits come back:
/// it was queued to run again.
#[test]
fn a_t3_job_cut_off_and_cancelled_while_its_commits_come_back_is_not_queued_again() {
    let fixture = fixture();
    let job_id = "job-dev2502-t3-cut-off";
    let tasks_dir = t3_job_cut_off_until_the_next_day(&fixture, job_id, Night::Cancelled);
    assert_cancelled_with_its_commits(&fixture, &tasks_dir, job_id);
}

/// What happens to dyson in the night after it cut a t3 job off.
#[derive(Clone, Copy, PartialEq)]
enum Night {
    /// It stays off until lotar wakes it.
    Off,
    /// It comes back before T3 Code reports the loss.
    BackEarly,
    /// It stays off, its worktree breaks, and the thread's run there
    /// ended on a usage limit.
    Stranded,
    /// It stays off, and the job is cancelled once its commits come back.
    Cancelled,
}

/// A t3 job on dyson cut off at the end of its hours, through the next
/// day's wake and the stop of its thread there. Returns the tasks directory.
fn t3_job_cut_off_until_the_next_day(fixture: &Fixture, job_id: &'static str, night: Night) -> PathBuf {
    use crate::config::types::AgentRunnerKind;
    use crate::services::agent_job_service::{AgentJobService, JobRun, end_on_host, watch_host};
    use std::sync::atomic::Ordering::SeqCst;
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", fixture.root.join("queue"));
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        std::env::set_var("HARNESSMUX_HOME", fixture.root.join("harnessmux"));
        std::env::set_var("SHELL", "/bin/sh");
    }
    let tasks_dir = job_in_registry(fixture, job_id, "t3");
    // Its hours ended 10 minutes ago, after an hour and 50 minutes.
    let now = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let clock = |ago: i64| now.checked_sub(jiff::SignedDuration::from_mins(ago)).expect("time").strftime("%H:%M").to_string();
    let mut config = config_with_dyson();
    let dyson = config.agent_mut().agent_hosts.get_mut("dyson").expect("dyson");
    dyson.hours = Some(format!("{}-{}", clock(120), clock(10)));
    dyson.timezone = Some("UTC".to_string());
    dyson.wake = Some(format!("rm -f '{}'", fixture.root.join("host-off").display()));
    let dyson = dyson.clone();
    // Its thread on dyson's T3 Code; its run doesn't go on after the power-off.
    let no_t3 = fixture.root.join("bin/no-t3");
    script(&no_t3, "#!/bin/sh\nexit 1\n");
    let profile =
        crate::config::types::AgentProfileDetail { runner: "t3".to_string(), command: Some(no_t3.to_string_lossy().into_owned()), ..Default::default() };
    let name = "lotar-dev998-t3";
    let record = serde_json::json!({
        "name": name, "agent": "t3", "cwd": fixture.root.join("mac/wt"), "agent_session": "thread-1",
        "created": "2026-12-02T08:00:00Z", "last_used": "2026-12-02T20:00:00Z", "state": "idle",
    });
    crate::services::agent_runner::registry().save(&serde_json::from_value(record).expect("record")).expect("save");

    // The job sets up on dyson and its thread runs there.
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let (hosted, _) = Hosted::set_up(job_id, "dyson", &dyson, &checkout, &settings, None, Ok(Check::Thread(fixture.local.clone())), &|| false).expect("set up");
    assert!(hosted.thread);
    commit_on_host(fixture, "work.txt");
    std::fs::write(fixture.root.join("ssh.log"), "").expect("clear the ssh log");
    let asks = || {
        std::fs::read_to_string(fixture.root.join("ssh.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| matches!(*line, "sh -lc true" | "sh -lc 'true'"))
            .count()
    };
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let started = Instant::now();
        while !done() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(done(), "{what}: {:?}", progress(job_id));
    };
    std::fs::write(fixture.root.join("hold"), "").expect("hold");
    let watch = watch_host(job_id, &hosted);
    assert!(watch.is_some(), "dyson has hours");
    // lotar asks dyson within the hour after its hours; it answers once
    // the hour is over, and is off when lotar asks next.
    until("lotar asks dyson", &|| asks() == 1);
    agent_hosts::CLOCK_AHEAD.store(90 * 60, SeqCst);
    std::fs::write(fixture.root.join("host-off"), "").expect("power off");
    std::fs::remove_file(fixture.root.join("hold")).expect("answer");
    until("the watch sees dyson go", &|| progress(job_id).iter().any(|note| note.starts_with("dyson doesn't answer since")));
    assert_eq!(asks(), 1, "the second ask didn't get through");
    assert!(agent_hosts::was_cut_off(job_id), "before T3 Code reports it, a restart of lotar takes it over as cut off");
    if night == Night::BackEarly {
        std::fs::remove_file(fixture.root.join("host-off")).expect("dyson is back");
    }
    if night == Night::Stranded {
        let limit = harnessmux::Failure {
            resets_at: Some("2099-01-01T00:00:00Z".to_string()),
            ..harnessmux::Failure::new("You've hit your usage limit", harnessmux::FailureKind::RateLimited)
        };
        crate::services::agent_job_service::update_job(job_id, |state| state.runner_errors.push(limit.clone()));
    }

    // T3 Code reports the loss 90 minutes after the hours ended.
    let end = crate::services::agent_job_service::RunEnd::Failed("T3 Code's environment dyson isn't reachable".to_string());
    let job = {
        let (tasks_dir, profile) = (tasks_dir.clone(), profile.clone());
        std::thread::spawn(move || {
            let run = JobRun {
                job_id,
                runner_kind: AgentRunnerKind::T3,
                agent: Some("t3"),
                name,
                profile: &profile,
                tasks_dir: &tasks_dir,
                ticket_id: "DEV-1",
                config: &config,
            };
            end_on_host(&run, hosted, end, watch, &mut Vec::new())
        })
    };
    until("the job waits", &|| progress(job_id).iter().any(|note| note.starts_with("Waits for dyson's hours")));
    let notes = progress(job_id);
    assert!(notes.iter().any(|note| note.starts_with("Paused, not failed: dyson went away after its hours ended")), "{notes:?}");
    assert_eq!(AgentJobService::get_job(job_id).expect("job").status, "running", "not failed");
    assert_eq!(agent_hosts::job_host(job_id).as_deref(), Some("dyson"), "it keeps its slot there");
    let pending = crate::services::agent_queue_service::AgentQueueService::list_pending(&tasks_dir).expect("queue");
    assert!(pending.is_empty(), "no retry: {pending:?}");
    // Not before the hours: also not when dyson answers meanwhile.
    std::thread::sleep(Duration::from_millis(500));
    assert!(!job.is_finished(), "it goes on only after the hours start: {:?}", progress(job_id));

    if night == Night::Stranded {
        let dot_git = fixture.root.join("host/wt/.git");
        let _ = std::fs::remove_dir_all(&dot_git);
        let _ = std::fs::remove_file(&dot_git);
        std::fs::write(&dot_git, "gitdir: /nowhere\n").expect("break dyson's worktree");
    }

    if night == Night::Cancelled {
        cancel_at_fetch(fixture, &tasks_dir, job_id);
    }

    // The next day, within its hours: lotar wakes dyson, and its T3 Code
    // takes the stop of the old thread.
    t3_server_on_host(fixture);
    agent_hosts::CLOCK_AHEAD.store(23 * 3600, SeqCst);
    assert!(job.join().expect("job thread").is_none(), "the job went on with the resume");

    let notes = progress(job_id);
    assert_eq!(notes.iter().any(|note| note.starts_with("Woke dyson at")), night != Night::BackEarly, "{notes:?}");
    assert_eq!(stopped(), ["thread-1"], "the stop reached T3 Code on the host");
    assert_eq!(agent_hosts::job_host(job_id), None, "its slot on dyson is free");
    assert!(!agent_hosts::was_cut_off(job_id), "its cut-off mark went with the resume");
    tasks_dir
}

/// DEV-1892: a t3 job on dyson starts and is followed through this
/// machine's T3 Code server, so it pauses the t3 jobs when that server
/// doesn't run, and one that completes on dyson ends the pause. A failure
/// of dyson's own T3 Code pauses nothing.
#[test]
fn a_t3_job_on_a_host_pauses_and_resumes_the_queue_with_this_machines_server() {
    use crate::services::agent_job_service::{AgentJobService, finalize_job, update_job};
    use crate::services::agent_queue_service::{AgentQueueService, JobScope, PauseReason};
    let fixture = fixture();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", fixture.root.join("queue"));
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    }
    let config = config_with_dyson();
    let scope = JobScope { commits: true, provider: "claude".to_string(), runner: "t3".to_string(), function: None };
    let end = |job_id: &str, error: Option<&str>| {
        let tasks_dir = job_in_registry(&fixture, job_id, "t3");
        agent_hosts::assign_resumed(job_id, "dyson");
        update_job(job_id, |state| {
            state.scope = scope.clone();
            state.runner_failed = error.is_some();
            state.runner_errors.extend(error.map(|error| harnessmux::Failure::new(error, harnessmux::FailureKind::Other)));
        });
        finalize_job(job_id, "DEV-1", Some(i32::from(error.is_some())), &[], &tasks_dir, &config);
        let open: Vec<_> = AgentQueueService::pauses(&tasks_dir).into_iter().map(|pause| (pause.reason, pause.runner)).collect();
        (AgentJobService::get_job(job_id).expect("job").status, open)
    };

    assert_eq!(end("job-dev1892-host", Some("the T3 Code environment dyson didn't answer for 60 minutes")), ("failed".to_string(), vec![]));
    let down = "the T3 Code server doesn't run (/h/.t3/userdata/server-runtime.json: No such file or directory (os error 2))";
    assert_eq!(end("job-dev1892-down", Some(down)), ("paused".to_string(), vec![(PauseReason::Runner, Some("t3".to_string()))]));
    assert_eq!(end("job-dev1892-back", None), ("completed".to_string(), vec![]));
}

/// DEV-936: a headless job on dyson cancelled while the takeover resumes
/// its session gets no turn; its commits come back, its slot frees, and
/// what it left uncommitted stays in dyson's worktree, which is kept.
/// Its agent starts slowly, so the cancel stops the resume (DEV-1146).
#[test]
fn a_headless_job_cancelled_during_its_takeover_brings_its_commits_back_and_frees_the_host() {
    use crate::config::types::AgentRunnerKind;
    use crate::services::agent_job_service::{AgentJobStatus, JOB_REGISTRY, resume_session_to_end};
    let fixture = fixture();
    let job_id = "job-dev936-cancelled";
    let (tasks_dir, name, profile) = headless_job_to_take_over(&fixture, job_id, &[("FAKE_SLOW_START", "1")]);
    JOB_REGISTRY.lock().expect("registry").jobs.get_mut(job_id).expect("job").record.status = AgentJobStatus::Cancelled;

    resume_session_to_end(job_id, AgentRunnerKind::Claude, "claude", &name, &profile, &tasks_dir, "DEV-1", &config_with_dyson(), "lotar exited", Some("dyson"));

    let agent_log = std::fs::read_to_string(fixture.root.join("agent.log")).expect("agent log");
    assert!(!agent_log.contains("session/prompt"), "the agent got no turn: {agent_log}");
    let worktree = fixture.root.join("mac/wt");
    assert!(worktree.join("work.txt").is_file(), "its commits came back: {:?}", progress(job_id));
    assert!(run_git(&worktree, &["cat-file", "commit", "HEAD"]).contains("gpgsig"), "signed here");
    let host_tree = fixture.root.join("host/wt");
    assert!(!worktree.join("left.txt").exists() && host_tree.join("left.txt").is_file(), "the leftover stays on dyson");
    assert_eq!(run_git(&host_tree, &["status", "--porcelain"]), "?? left.txt", "uncommitted there");
    assert!(progress(job_id).iter().any(|note| note.starts_with("Kept the worktree")), "{:?}", progress(job_id));
    assert_eq!(agent_hosts::job_host(job_id), None, "its slot on dyson is free");
    assert_eq!(JOB_REGISTRY.lock().expect("registry").jobs.get(job_id).expect("job").record.status, AgentJobStatus::Cancelled);
}

/// DEV-931: a headless agent that asks a question has ended its turn:
/// its leftovers are committed there, all comes back, nothing waits.
#[test]
fn a_headless_agent_that_asks_brings_everything_back() {
    use crate::services::agent_job_service::{RunEnd, WAITING_ON_HOST, finish_on_host};
    let fixture = fixture();
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let settings = ThreadSettings { deny: Vec::new(), env: BTreeMap::new() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let (hosted, _) = Hosted::set_up("job-dev931-asks", "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["sh".to_string()])), &|| false)
        .expect("set up");
    commit_on_host(&fixture, "asked.txt");
    std::fs::write(fixture.root.join("host/wt/draft.txt"), "uncommitted\n").expect("draft");

    let end = finish_on_host("job-dev931-asks", "DEV-1", &fixture.root.join(".tasks"), hosted, RunEnd::WaitingForAnswer("Which one?".to_string()), "session");
    let RunEnd::WaitingForAnswer(message) = end else { panic!("it waits for the answer") };
    assert!(message.starts_with("Which one?") && message.contains("its commits, with what it left uncommitted there, are on this machine"), "{message}");
    assert!(worktree.join("asked.txt").is_file() && worktree.join("draft.txt").is_file());
    assert!(run_git(&worktree, &["cat-file", "commit", "HEAD"]).contains("gpgsig"), "signed here");
    assert!(!fixture.root.join("host/wt").exists(), "the host's worktree went");
    assert!(!WAITING_ON_HOST.lock().expect("lock").contains_key("DEV-1"), "nothing waits on the host");

    let (_, notes) =
        Hosted::set_up("job-dev931-answered", "dyson", &dyson(), &checkout, &settings, None, Ok(Check::Programs(vec!["sh".to_string()])), &|| false)
            .expect("the answered job may run there");
    assert!(!notes.iter().any(|note| note.starts_with("Removed")), "{notes:?}");
}

/// A headless host job with lotar's MCP connection, its profile without `mcp.lotar`.
fn headless_with_mcp(fixture: &Fixture, job_id: &str) -> Hosted {
    use crate::services::agent_job_service::host_thread_settings;
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var("TMPDIR", "/tmp") };
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let profile = crate::config::types::AgentProfileDetail { runner: "codex".to_string(), ..Default::default() };
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let server = McpServer { program: PathBuf::from("true"), env: BTreeMap::new(), on_lost: Box::new(|_| {}) };
    let (hosted, _) = Hosted::set_up(
        job_id,
        "dyson",
        &dyson(),
        &checkout,
        &host_thread_settings(&profile),
        Some(server),
        Ok(Check::Programs(vec!["sh".to_string()])),
        &|| false,
    )
    .expect("set up");
    hosted
}

/// DEV-983: the lotar CLI on the host sees no tickets, so a host job gets
/// lotar's MCP server without `mcp.lotar`: a review's verdict reaches the ticket.
#[test]
fn a_host_job_gets_lotars_mcp_server_without_mcp_lotar() {
    let fixture = fixture();
    let mut hosted = headless_with_mcp(&fixture, "job-dev983-mcp");
    assert!(hosted.lotar_mcp_server().is_some(), "the agent there gets lotar's MCP server");
    hosted.close();
}

/// DEV-983: a headless agent whose MCP connection broke may have lost its
/// ticket changes (a review's verdict): its job fails instead of completing.
#[test]
fn a_headless_job_whose_mcp_connection_broke_fails() {
    use crate::services::agent_job_service::{RunEnd, finish_on_host};
    let fixture = fixture();
    let hosted = headless_with_mcp(&fixture, "job-dev983-lost");
    *hosted.bridge.as_ref().expect("bridge").lost.lock().expect("lost") = Some("the ssh connection to dyson for lotar's MCP server broke".to_string());
    let end = finish_on_host("job-dev983-lost", "DEV-1", &fixture.root.join(".tasks"), hosted, RunEnd::Exited(Some(0)), "session");
    let RunEnd::Failed(message) = end else { panic!("the job fails") };
    assert!(message.contains("for lotar's MCP server broke") && message.contains("ticket"), "{message}");
}

/// DEV-1115: a t3 thread taken over after a restart has no MCP connection
/// either (the old ssh connection forwarded its socket): ending well, its
/// job fails instead of completing, and its commits still come back.
#[test]
fn a_thread_taken_over_without_an_mcp_connection_fails() {
    use crate::services::agent_job_service::{RunEnd, finish_on_host};
    let fixture = fixture();
    let (mut hosted, _) = set_up(&fixture).expect("set up");
    hosted.bring_back_so_far().expect("so far");
    drop(hosted);
    commit_on_host(&fixture, "answered.txt");
    let (repo, worktree) = (fixture.root.join("mac/repo"), fixture.root.join("mac/wt"));
    let checkout = Checkout { repo_root: &repo, worktree: &worktree, branch: "agent/DEV-1", check_sandbox: None };
    let attached = Hosted::attach("dyson", &dyson(), &checkout, true).expect("attach");
    let end = finish_on_host("job-dev1115-thread", "DEV-1", &fixture.root.join(".tasks"), attached, RunEnd::Exited(Some(0)), "session");
    let RunEnd::Failed(message) = end else { panic!("the job fails") };
    assert!(message.contains("without lotar's MCP connection"), "{message}");
    assert!(worktree.join("answered.txt").is_file(), "its commits came back");
}

/// DEV-931: a profile the host can't take says what is missing.
#[test]
fn a_host_check_names_what_is_missing() {
    use crate::services::agent_job_service::host_check;
    let profile = |runner: &str| crate::config::types::AgentProfileDetail { runner: runner.to_string(), ..Default::default() };
    assert_eq!(host_check(&profile("command")).err().map(|err| err.to_string()).as_deref(), Some("a command job doesn't run on an agent host"));
    assert!(matches!(host_check(&profile("claude")), Ok(Check::Programs(_))));
    let refused = agent_hosts::cached_probe("dyson", &dyson(), Err("no codex agent command to run there".into()));
    assert_eq!(refused, Probe::Refused("no codex agent command to run there".to_string()));
}

/// DEV-1515: the host note says what lotar knows of every host; what a host
/// may not hold is its config's `note`, read after it.
#[test]
fn a_host_note_adds_the_hosts_configured_note() {
    let plain = host_note("dyson", true, None);
    assert!(plain.contains("This thread runs on dyson, a second machine"), "{plain}");
    assert!(plain.contains("dyson's own check lock"), "{plain}");
    assert!(!plain.contains("secrets"), "the owner's setup comes from config only: {plain}");
    assert_eq!(host_note("dyson", true, Some("  ")), plain);
    let noted = host_note("dyson", true, Some(" dyson holds no secrets: stop and say so when the work needs one. "));
    assert_eq!(noted, format!("{plain}dyson holds no secrets: stop and say so when the work needs one.\n"));
}
