//! A job on an agent host (DEV-901). Before its thread starts, the ticket's
//! branch is pushed over ssh to a clone at the main checkout's absolute path
//! on the host, and a worktree added there at this machine's worktree path, with
//! the Claude settings and the lotar MCP server the thread reads. The MCP
//! server runs on this machine: the host's `.mcp.json` starts a bridge to a
//! socket that an ssh connection lotar holds for the job forwards here. The
//! tickets stay on this machine.
//!
//! A `claude` or `codex` job (DEV-911) runs its agent over ssh, in the same
//! worktree: [`Hosted::agent_table`] makes ssh the agent's program, with
//! [`GUARD`] around the agent there. Its MCP server is the same bridge, given
//! with the ACP session instead of a `.mcp.json`.
//!
//! When the thread ends, what it left uncommitted is committed there, the
//! branch fetched, fast-forwarded into this machine's worktree and its new commits
//! signed again here. A branch the host rewrote (a rebase) replaces this machine's
//! worktree's when that holds no commits the host lacks (DEV-1082). Then the host's worktree goes. A thread that waits for
//! an answer brings its commits so far back the same way and keeps its
//! worktree and MCP connection there for the answer; a headless agent's turn
//! is over then, so all of it comes back (DEV-931).

use crate::config::types::{AgentCheckSandbox, AgentHostConfig};
use crate::errors::AgentResult;
use crate::services::agent_hosts::{Check, Probe, Ssh, quote, stop_child};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The files the thread reads on the host, kept out of its commits.
const SETTINGS_FILE: &str = ".claude/settings.local.json";
const MCP_FILE: &str = ".mcp.json";

/// Connects the agent's stdio to the socket the ssh connection forwards to
/// this machine's lotar MCP server.
const BRIDGE: &str = r"import os, socket, sys, threading
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
def up():
    while True:
        data = os.read(0, 65536)
        if not data:
            s.shutdown(socket.SHUT_WR)
            return
        s.sendall(data)
threading.Thread(target=up, daemon=True).start()
while True:
    data = s.recv(65536)
    if not data:
        break
    os.write(1, data)
";

/// How long a push or fetch to the host may take: a first push carries the
/// branch's whole history (DEV-1238).
const TRANSFER_LIMIT: Duration = crate::utils::git::GIT_LONG_TIMEOUT;

/// Seconds the agent's process group has on the host after SIGTERM before
/// SIGKILL.
const GRACE_SECONDS: u32 = 10;

/// Runs a `claude`/`codex` agent on the host (DEV-911): `python3 -c GUARD
/// <grace> <agent command>`. The agent gets a process group of its own and
/// the guard passes stdin and stdout through. When stdin closes (the ssh
/// connection broke, or lotar ended the session) or the guard gets SIGHUP
/// or SIGTERM, the group gets SIGTERM, then SIGKILL after `grace` seconds;
/// so does what is left of it when the agent exits by itself.
pub(super) const GUARD: &str = r"import os, signal, subprocess, sys, threading, time
grace = float(sys.argv[1])
agent = subprocess.Popen(sys.argv[2:], stdin=subprocess.PIPE, stdout=subprocess.PIPE, start_new_session=True)
lock, done = threading.Lock(), []
def stop(*_):
    with lock:
        if done:
            return
        done.append(1)
        try:
            os.killpg(agent.pid, signal.SIGTERM)
        except OSError:
            return
        end = time.monotonic() + grace
        while time.monotonic() < end:
            try:
                os.killpg(agent.pid, 0)
            except OSError:
                return
            time.sleep(0.1)
        try:
            os.killpg(agent.pid, signal.SIGKILL)
        except OSError:
            pass
def later(*_):
    threading.Thread(target=stop).start()
signal.signal(signal.SIGHUP, later)
signal.signal(signal.SIGTERM, later)
def up():
    while True:
        try:
            data = os.read(0, 65536)
        except OSError:
            data = b''
        if not data:
            break
        try:
            agent.stdin.write(data)
            agent.stdin.flush()
        except OSError:
            return
    try:
        agent.stdin.close()
    except OSError:
        pass
    stop()
def down():
    while True:
        data = os.read(agent.stdout.fileno(), 65536)
        if not data:
            return
        try:
            os.write(1, data)
        except OSError:
            stop()
            return
threading.Thread(target=up, daemon=True).start()
out = threading.Thread(target=down, daemon=True)
out.start()
code = agent.wait()
stop()
out.join(5)
sys.exit(code if code >= 0 else 128 - code)
";

/// A job's run on a host, from its setup until its commits are back.
pub struct Hosted {
    pub name: String,
    pub host: AgentHostConfig,
    pub ssh: Ssh,
    /// It runs a T3 Code thread there; else a headless agent over ssh.
    pub thread: bool,
    repo_root: PathBuf,
    worktree: PathBuf,
    branch: String,
    head_before: String,
    bridge: Option<Bridge>,
    /// Where the hooks of this machine's worktree run (DEV-2517).
    pub check_sandbox: Option<AgentCheckSandbox>,
}

/// What the host's thread gets: the profile's deny rules and env. It
/// always gets lotar's MCP server, without `mcp.lotar` too: the lotar CLI
/// there sees no tickets (DEV-983).
pub(super) struct ThreadSettings {
    pub deny: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// The lotar MCP server the bridge runs per connection, and what a broken
/// connection to the host does.
pub(super) struct McpServer {
    pub program: PathBuf,
    pub env: BTreeMap<String, String>,
    pub on_lost: Box<dyn Fn(&str) + Send>,
}

/// The job's checkout on this machine, as the host gets it.
pub(super) struct Checkout<'a> {
    pub repo_root: &'a Path,
    pub worktree: &'a Path,
    pub branch: &'a str,
    pub check_sandbox: Option<&'a AgentCheckSandbox>,
}

impl Hosted {
    /// Ready the host for the job: it answers `check` (this machine's T3 Code,
    /// or a `claude`/`codex` agent's programs), its clone has the branch,
    /// its worktree a thread's settings. Any failure leaves the job to
    /// this machine, with why. `cancelled` is asked between the steps, each bounded
    /// by the ssh limit: a cancelled job stops there (DEV-1197).
    #[expect(clippy::too_many_arguments, reason = "the job's independent inputs from its single caller")]
    pub(super) fn set_up(
        job_id: &str,
        name: &str,
        host: &AgentHostConfig,
        checkout: &Checkout<'_>,
        settings: &ThreadSettings,
        mcp: Option<McpServer>,
        check: AgentResult<Check>,
        cancelled: &dyn Fn() -> bool,
    ) -> AgentResult<(Self, Vec<String>)> {
        let Checkout { repo_root, worktree, branch, check_sandbox } = *checkout;
        let check = check?;
        let thread = matches!(check, Check::Thread(_));
        let go_on = || if cancelled() { Err("the job was cancelled".to_string()) } else { Ok(()) };
        match check.run(host) {
            Probe::Ready => {}
            Probe::Down(why) | Probe::Refused(why) => return Err(why.into()),
            Probe::Unknown => return Err("it didn't answer".into()),
        }
        go_on()?;
        let _hooks = super::check_sandbox::hooks(check_sandbox, worktree)?;
        let ssh = Ssh::new(&host.ssh);
        let head_before = git(worktree, &["rev-parse", "HEAD"])?;
        let mut hosted = Self {
            name: name.to_string(),
            host: host.clone(),
            ssh,
            thread,
            repo_root: repo_root.to_path_buf(),
            worktree: worktree.to_path_buf(),
            branch: branch.to_string(),
            head_before,
            bridge: None,
            check_sandbox: check_sandbox.cloned(),
        };
        let mut notes = Vec::new();
        let (repo, tree) = (hosted.remote(repo_root), hosted.remote(worktree));
        hosted.ssh.run(&format!("test -d {repo}/.git || {{ mkdir -p {repo} && git init -q {repo}; }}"))?;
        go_on()?;
        if let Some(note) = hosted.clear_earlier_worktree()? {
            notes.push(note);
        }
        go_on()?;
        hosted.push()?;
        go_on()?;
        let parent = worktree.parent().map_or_else(|| "/".to_string(), |parent| hosted.remote(parent));
        hosted.ssh.run(&format!("mkdir -p {parent} && git -C {repo} worktree prune && git -C {repo} worktree add -q {tree} {}", quote(branch)))?;
        go_on()?;
        if thread {
            match hosted.ssh.run(&format!("t3 project add {repo}")) {
                Ok(_) => {}
                Err(err) if ["already", "exists"].iter().any(|known| err.to_string().contains(known)) => {}
                Err(err) => return Err(format!("`t3 project add` failed there: {err}").into()),
            }
            go_on()?;
        }
        let socket = match mcp {
            Some(server) => {
                let bridge = Bridge::open(&hosted.ssh, job_id, server)?;
                let socket = bridge.remote.clone();
                hosted.bridge = Some(bridge);
                Some(socket)
            }
            None => None,
        };
        // A headless agent takes its rules and MCP servers with its ACP session.
        if thread {
            hosted.write_settings(settings, socket.as_deref())?;
        }
        notes.push(format!("Runs on {name}: pushed {branch} to {} there, in the worktree {} at the same path.", repo_root.display(), worktree.display()));
        Ok((hosted, notes))
    }

    /// lotar's MCP server for a headless agent there (DEV-911): the bridge to
    /// the socket the job's ssh connection forwards to this machine.
    pub fn lotar_mcp_server(&self) -> Option<harnessmux::McpServer> {
        let socket = self.bridge.as_ref()?.remote.clone();
        Some(harnessmux::McpServer::Stdio { command: "python3".to_string(), args: vec!["-c".to_string(), BRIDGE.to_string(), socket], env: BTreeMap::new() })
    }

    /// The job's agent table with `agent` run on the host over ssh
    /// (DEV-911), in the job's worktree there, with its table env and `env`. A profile's own
    /// `command` (already in `table`) runs as it is; else the agent's pinned
    /// adapter through npx.
    pub fn agent_table(&self, mut table: harnessmux::AgentTable, agent: &str, env: &BTreeMap<String, String>) -> AgentResult<harnessmux::AgentTable> {
        let mut spec = table.get(agent).map_err(|err| err.to_string())?.clone();
        // The agent's env from the table and the profile go there; this machine's
        // own (PATH, LOTAR_*) stays with the local ssh.
        let mut remote_env = std::mem::take(&mut spec.env);
        remote_env.extend(env.iter().map(|(key, value)| (key.clone(), value.clone())));
        spec.command = self.agent_over_ssh(&remote_agent_command(&spec), &remote_env);
        spec.adapter = None;
        table.insert(spec).map_err(|err| err.to_string())?;
        Ok(table)
    }

    /// `ssh ... <target> -- sh -lc 'cd <worktree> && exec env <env> python3 -c <guard> 10 <command>'`.
    fn agent_over_ssh(&self, command: &[String], env: &BTreeMap<String, String>) -> Vec<String> {
        let mut script = format!("cd {} && exec env", self.remote(&self.worktree));
        for (key, value) in env {
            script.push_str(&format!(" {}", quote(&format!("{key}={value}"))));
        }
        script.push_str(&format!(" python3 -c {} {GRACE_SECONDS}", quote(GUARD)));
        for part in command {
            script.push_str(&format!(" {}", quote(part)));
        }
        let mut line =
            vec![Ssh::program().to_string_lossy().into_owned(), "-T".into(), "-o".into(), "ControlMaster=no".into(), "-o".into(), "ControlPath=none".into()];
        line.extend(Ssh::options().iter().map(|option| (*option).to_string()));
        line.extend([self.ssh.target.clone(), "--".to_string(), format!("sh -lc {}", quote(&script))]);
        line
    }

    fn remote(&self, path: &Path) -> String {
        quote(&path.to_string_lossy())
    }

    fn git_ssh(&self) -> String {
        format!("core.sshCommand={}", Ssh::git_ssh_command())
    }

    /// An earlier job's worktree at the path: it goes when it holds no work
    /// this machine lacks, else the job stays here.
    fn clear_earlier_worktree(&self) -> AgentResult<Option<String>> {
        let (repo, tree) = (self.remote(&self.repo_root), self.remote(&self.worktree));
        let found = self.ssh.run(&format!("if test -e {tree}; then git -C {tree} status --porcelain; echo '--lotar--'; git -C {tree} rev-parse HEAD; fi"))?;
        let Some((status, head)) = found.split_once("--lotar--") else {
            return Ok(None);
        };
        if !status.trim().is_empty() {
            return Err(format!("{} has uncommitted work of an earlier job in {}; commit or remove it there first", self.name, self.worktree.display()).into());
        }
        let head = head.trim();
        if !head.is_empty() && !self.mac_has(head) {
            self.fetch()?;
            if !self.mac_has(head) {
                return Err(format!(
                    "the worktree {} on {} has commits this machine lacks ({head}); bring them back first",
                    self.worktree.display(),
                    self.name
                )
                .into());
            }
        }
        self.ssh.run(&format!("git -C {repo} worktree remove --force {tree}"))?;
        Ok(Some(format!("Removed the worktree of an earlier job on {}: its commits are on this machine.", self.name)))
    }

    /// The commit is in this machine's branch history.
    fn mac_has(&self, commit: &str) -> bool {
        git(&self.worktree, &["merge-base", "--is-ancestor", commit, "HEAD"]).is_ok()
    }

    fn push(&self) -> AgentResult<()> {
        let refspec = format!("HEAD:refs/heads/{}", self.branch);
        // The prompt names the changes earlier jobs left (DEV-1854).
        let left = format!("{0}*:{0}*", super::left_changes::left_refs(&self.branch));
        self.transfer(&["push", "--force", "--quiet", &self.ssh.git_url(&self.repo_root), &refspec, &left])
            .map_err(|err| format!("pushing {} to {} failed: {err}", self.branch, self.name).into())
    }

    fn fetched_ref(&self) -> String {
        format!("refs/lotar-host/{}", self.branch)
    }

    fn fetch(&self) -> AgentResult<()> {
        let refspec = format!("+refs/heads/{}:{}", self.branch, self.fetched_ref());
        self.transfer(&["fetch", "--quiet", &self.ssh.git_url(&self.repo_root), &refspec])
            .map_err(|err| format!("fetching {} from {} failed: {err}", self.branch, self.name).into())
    }

    /// `git <args>` that reaches the host over ssh, stopped after
    /// [`TRANSFER_LIMIT`]: ServerAliveInterval ends a dead connection, not a
    /// receive-pack or upload-pack that hangs there, and set-up or the job's
    /// end would wait on it and keep the host's slot. A transfer that doesn't
    /// finish in time fails as a host that doesn't answer (DEV-1238).
    fn transfer(&self, args: &[&str]) -> AgentResult<()> {
        let limit = crate::services::agent_env::t3_limit(TRANSFER_LIMIT);
        let git_ssh = self.git_ssh();
        let args: Vec<&str> = ["-c", git_ssh.as_str()].into_iter().chain(args.iter().copied()).collect();
        git_within(&self.worktree, &args, limit, |err| match err.kind() {
            std::io::ErrorKind::TimedOut => {
                format!("{} doesn't answer over ssh: nothing within {}, so git was stopped", self.ssh.target, crate::services::text::duration_text(limit))
            }
            _ => format!("could not run git: {err}"),
        })
        .map(|_| ())
    }

    /// The Claude settings and `.mcp.json` the thread reads, out of its commits.
    fn write_settings(&self, settings: &ThreadSettings, socket: Option<&str>) -> AgentResult<()> {
        let mut claude = serde_json::json!({});
        crate::services::claude_settings::merge(&mut claude, &settings.deny, &settings.env)?;
        let mut files = vec![];
        if let Some(socket) = socket {
            claude["enabledMcpjsonServers"] = serde_json::json!(["lotar"]);
            let mcp = serde_json::json!({"mcpServers": {"lotar": {"command": "python3", "args": ["-c", BRIDGE, socket]}}});
            files.push((MCP_FILE, mcp));
        }
        files.push((SETTINGS_FILE, claude));
        let tree = self.remote(&self.worktree);
        let exclude = format!("\"$(git -C {tree} rev-parse --path-format=absolute --git-common-dir)/info/exclude\"");
        for (file, content) in files {
            let path = self.remote(&self.worktree.join(file));
            let text = serde_json::to_string_pretty(&content).map_err(|err| err.to_string())?;
            let script = format!(
                "mkdir -p \"$(dirname {path})\" && printf '%s\\n' {text} > {path} && mkdir -p \"$(dirname {exclude})\" && {{ grep -qxF {file} {exclude} 2>/dev/null || echo {file} >> {exclude}; }}",
                file = quote(&format!("/{file}")),
                text = quote(&text)
            );
            self.ssh.run(&script).map_err(|err| format!("writing {file} on {} failed: {err}", self.name))?;
        }
        Ok(())
    }

    /// Whether the connection to the MCP server broke while the job ran.
    pub fn lost(&self) -> Option<String> {
        self.bridge.as_ref().and_then(Bridge::lost)
    }

    /// The agent there has lotar's MCP connection; one taken over after a
    /// restart (`attach`) has none, and the lotar CLI there sees no tickets.
    pub fn has_mcp(&self) -> bool {
        self.bridge.is_some()
    }

    /// Whether `other` runs in the same worktree on the same host.
    pub fn same_checkout(&self, other: &Self) -> bool {
        self.name == other.name && self.worktree == other.worktree
    }

    /// A bridge that broke while the thread waited for an answer opens
    /// again at the same socket there, so the thread's settings still reach
    /// lotar's MCP server; `on_lost` takes its next break (DEV-1198).
    /// `Ok(false)`: none to open again. One that can't open stays marked lost.
    pub fn reopen_lost_bridge(&mut self, on_lost: Box<dyn Fn(&str) + Send>) -> AgentResult<bool> {
        let Some(mut old) = self.bridge.take_if(|bridge| bridge.lost().is_some()) else {
            return Ok(false);
        };
        old.close(&self.ssh);
        let server = McpServer { program: old.server.0.clone(), env: old.server.1.clone(), on_lost };
        match Bridge::open_at(&self.ssh, old.local.clone(), old.remote.clone(), server) {
            Ok(bridge) => {
                self.bridge = Some(bridge);
                Ok(true)
            }
            Err(err) => {
                self.bridge = Some(old);
                Err(err)
            }
        }
    }

    /// A thread (`thread`) or headless agent (DEV-931) that already runs on
    /// the host in a worktree an earlier job set up, taken over after lotar
    /// restarted: no MCP connection, and its commits come back when it ends.
    pub(super) fn attach(name: &str, host: &AgentHostConfig, checkout: &Checkout<'_>, thread: bool) -> AgentResult<Self> {
        let Checkout { repo_root, worktree, branch, check_sandbox } = *checkout;
        Ok(Self {
            name: name.to_string(),
            host: host.clone(),
            ssh: Ssh::new(&host.ssh),
            thread,
            repo_root: repo_root.to_path_buf(),
            worktree: worktree.to_path_buf(),
            branch: branch.to_string(),
            head_before: git(worktree, &["rev-parse", "HEAD"])?,
            bridge: None,
            check_sandbox: check_sandbox.cloned(),
        })
    }

    /// Bring the thread's commits back: commit its leftovers there with the
    /// message `leftovers` (given only after a run that ended well), fetch,
    /// fast-forward this machine's worktree and sign the new commits here. The
    /// host's worktree goes once all is back; else it stays and the error says
    /// why.
    pub fn bring_back(&mut self, leftovers: Option<&str>) -> AgentResult<Vec<String>> {
        self.close();
        let _hooks = super::check_sandbox::hooks(self.check_sandbox.as_ref(), &self.worktree)?;
        let mut notes = self.collect(leftovers)?;
        let tree = self.remote(&self.worktree);
        if self.ssh.run(&format!("git -C {tree} status --porcelain")).is_ok_and(|status| status.trim().is_empty()) {
            let repo = self.remote(&self.repo_root);
            let removed = self.ssh.run(&format!("git -C {repo} worktree remove --force {tree} && git -C {repo} branch -q -D {}", quote(&self.branch)));
            if let Err(err) = removed {
                notes.push(format!("Could not remove the worktree on {}: {err}", self.name));
            }
        } else {
            notes.push(format!("Kept the worktree {} on {}: it holds uncommitted changes.", self.worktree.display(), self.name));
        }
        Ok(notes)
    }

    /// The thread waits for an answer: its commits so far come back and are
    /// signed here, and the host's branch moves to those signed commits, so
    /// the answered thread goes on from them. Its worktree, uncommitted
    /// changes and MCP connection stay there.
    pub fn bring_back_so_far(&mut self) -> AgentResult<Vec<String>> {
        let _hooks = super::check_sandbox::hooks(self.check_sandbox.as_ref(), &self.worktree)?;
        let before = self.head_before.clone();
        let notes = self.collect(None)?;
        if self.head_before != before {
            let side = format!("refs/lotar-mac/{}", self.branch);
            self.transfer(&["push", "--force", "--quiet", &self.ssh.git_url(&self.repo_root), &format!("HEAD:{side}")])
                .map_err(|err| format!("pushing the signed commits back to {} failed: {err}", self.name))?;
            let (tree, side) = (self.remote(&self.worktree), quote(&side));
            self.ssh
                .run(&format!("git -C {tree} reset -q --soft {side} && git -C {tree} update-ref -d {side}"))
                .map_err(|err| format!("moving {}'s {} to the signed commits failed: {err}", self.name, self.branch))?;
        }
        Ok(notes)
    }

    /// Commit the leftovers (when given a message), fetch the host's branch,
    /// fast-forward this machine's worktree to it and sign its new commits here.
    /// The caller holds the sandbox for its hooks.
    fn collect(&mut self, leftovers: Option<&str>) -> AgentResult<Vec<String>> {
        let mut notes = Vec::new();
        let tree = self.remote(&self.worktree);
        let status = self.ssh.run(&format!("git -C {tree} status --porcelain"))?;
        if !status.trim().is_empty()
            && let Some(message) = leftovers
        {
            let who = |key: &str| git(&self.worktree, &["config", key]).unwrap_or_default();
            self.ssh.run(&format!(
                "git -C {tree} add -A && git -C {tree} -c commit.gpgsign=false -c user.name={} -c user.email={} commit -q -m {}",
                quote(&who("user.name")),
                quote(&who("user.email")),
                quote(message)
            ))?;
            notes.push(format!("Committed what the agent left uncommitted on {}.", self.name));
        }
        self.fetch()?;
        let fetched = self.fetched_ref();
        let base = match git(&self.worktree, &["merge", "--ff-only", "--quiet", &fetched]) {
            Ok(_) => self.head_before.clone(),
            Err(err) => self.take_rewritten(&fetched, &err.to_string(), &mut notes)?,
        };
        let head = git(&self.worktree, &["rev-parse", "HEAD"])?;
        if head != self.head_before {
            let count = git(&self.worktree, &["rev-list", "--count", &format!("{base}..HEAD")]).unwrap_or_default();
            git(&self.worktree, &["rebase", "--quiet", "--force-rebase", &base]).map_err(|err| {
                let _ = git(&self.worktree, &["rebase", "--abort"]);
                format!("signing the commits from {} again failed: {err}", self.name)
            })?;
            notes.push(format!("Brought {count} commits back from {} and signed them here.", self.name));
            self.head_before = git(&self.worktree, &["rev-parse", "HEAD"])?;
        }
        let _ = git(&self.worktree, &["update-ref", "-d", &fetched]);
        Ok(notes)
    }

    /// The host rewrote the branch (a rebase, an amend; DEV-1082): when the
    /// worktree here holds no commits the host lacks (its HEAD is in the
    /// history the job started from), it resets to the host's branch,
    /// keeping its uncommitted changes (`reset --keep`) and its old tip in
    /// `refs/lotar-replaced/<branch>` and the reflog. Returns the commit the
    /// host's own commits start from, to sign them here. Commits only here
    /// are a real divergence: it stops with why.
    fn take_rewritten(&self, fetched: &str, ff_err: &str, notes: &mut Vec<String>) -> AgentResult<String> {
        let cant = format!("the worktree {} on this machine can't fast-forward to {}'s {}", self.worktree.display(), self.name, self.branch);
        if git(&self.worktree, &["merge-base", "--is-ancestor", "HEAD", &self.head_before]).is_err() {
            return Err(
                format!("{cant}: it holds commits {} lacks ({}..HEAD); bring them together by hand: {ff_err}", self.name, short(&self.head_before)).into()
            );
        }
        // The host's own commits: on its branch, neither in what it started
        // from nor on another branch here (the main it rebased onto).
        let own = format!("--exclude={}", self.branch);
        let commits =
            git(&self.worktree, &["rev-list", "--reverse", "--topo-order", fetched, "--not", &self.head_before, &own, "--branches", "--tags", "--remotes"])
                .map_err(|err| format!("{cant}: listing its rewritten commits failed: {err}"))?;
        let base = match commits.lines().next() {
            Some(oldest) => {
                git(&self.worktree, &["rev-parse", &format!("{oldest}^")]).map_err(|err| format!("{cant}: its rewritten branch has no base here: {err}"))?
            }
            None => git(&self.worktree, &["rev-parse", fetched])?,
        };
        let old = git(&self.worktree, &["rev-parse", "HEAD"])?;
        let backup = format!("refs/lotar-replaced/{}", self.branch);
        git(&self.worktree, &["update-ref", &backup, &old]).map_err(|err| format!("{cant}: keeping its old tip in {backup} failed: {err}"))?;
        git(&self.worktree, &["reset", "--keep", "--quiet", fetched])
            .map_err(|err| format!("{cant}: resetting to {}'s rewritten branch failed: {err}", self.name))?;
        notes.push(format!(
            "{} rewrote {} (a rebase or an amend); the worktree here held nothing else, so it took the rewritten branch. The old tip `{}` stays in `{backup}`.",
            self.name,
            self.branch,
            short(&old)
        ));
        Ok(base)
    }

    /// Close the MCP connection; the host's worktree stays (an answer or a
    /// later job continues there).
    pub fn close(&mut self) {
        if let Some(mut bridge) = self.bridge.take() {
            // Also for a cancelled job, but without a wait, also while it
            // waits to bring its commits back (DEV-2493).
            let _once = crate::utils::spawn::stopped().then(crate::utils::spawn::NoStartPatience::new);
            bridge.close(&self.ssh);
        }
    }
}

impl Drop for Hosted {
    fn drop(&mut self) {
        self.close();
    }
}

/// The agent's command on the host: the table's command when it has no
/// pinned adapter (a profile's own `command`), else the adapter through npx,
/// which the host has no harnessmux to install.
pub(super) fn remote_agent_command(spec: &harnessmux::AgentSpec) -> Vec<String> {
    let rest = spec.command.iter().skip(1).cloned();
    match &spec.adapter {
        Some(adapter) => ["npx", "--yes"]
            .into_iter()
            .map(str::to_string)
            .chain([format!("--package={}@{}", adapter.npm, adapter.version), "--".to_string(), adapter.bin.clone()])
            .chain(rest)
            .collect(),
        None => spec.command.clone(),
    }
}

/// The programs a headless agent needs on the host: the guard's python3,
/// its command's program and, for the adapter, the agent's own CLI.
pub(super) fn remote_programs(spec: &harnessmux::AgentSpec) -> Vec<String> {
    let mut programs = vec!["python3".to_string()];
    programs.extend(remote_agent_command(spec).into_iter().next());
    if spec.adapter.is_some() {
        programs.extend(spec.requires.clone());
    }
    programs.dedup();
    programs
}

/// A commit's short form for a note.
fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

/// `git <args>` in `dir`: its trimmed stdout, or its error.
fn git(dir: &Path, args: &[&str]) -> AgentResult<String> {
    git_within(dir, args, crate::utils::git::GIT_TIMEOUT * 6, |err| format!("could not run git: {err}"))
}

/// [`git`] stopped after `limit`; `failed` says why git didn't run or finish.
fn git_within(dir: &Path, args: &[&str], limit: Duration, failed: impl FnOnce(std::io::Error) -> String) -> AgentResult<String> {
    use crate::utils::git::{GitError, GitOpts, git_out};
    match git_out(dir, args, GitOpts { timeout: Some(limit), ..GitOpts::default() }) {
        Ok(out) => Ok(out.trim().to_string()),
        Err(GitError::Run(err)) => Err(failed(err).into()),
        Err(GitError::Failed(text)) => Err(crate::services::agent_hosts::last_line(&text).unwrap_or("git failed").to_string().into()),
    }
}

/// The socket a host's thread reaches this machine's lotar MCP server through:
/// a listener here that starts the server per connection, and the ssh
/// connection that forwards the host's socket to it.
struct Bridge {
    remote: String,
    local: PathBuf,
    ssh: Arc<Mutex<Child>>,
    stop: Arc<AtomicBool>,
    lost: Arc<Mutex<Option<String>>>,
    servers: Arc<Mutex<Vec<Child>>>,
    /// The program and env of lotar's MCP server, for a reopen.
    server: (PathBuf, BTreeMap<String, String>),
}

impl Bridge {
    fn open(ssh: &Ssh, job_id: &str, server: McpServer) -> AgentResult<Self> {
        crate::storage::safety::check_no_storage_lock("ssh bridge");
        let short: String = job_id.chars().filter(char::is_ascii_alphanumeric).rev().take(24).collect::<String>().chars().rev().collect();
        let local = std::env::temp_dir().join(format!("lotar-mcp-{short}.sock"));
        Self::open_at(ssh, local, format!("/tmp/lotar-mcp-{short}.sock"), server)
    }

    /// Forward the host's socket `remote` to a listener at `local`.
    fn open_at(ssh: &Ssh, local: PathBuf, remote: String, server: McpServer) -> AgentResult<Self> {
        let _ = std::fs::remove_file(&local);
        let listener = listen(&local)?;
        if let Err(err) = ssh.run(&format!("rm -f {}", quote(&remote))) {
            let _ = std::fs::remove_file(&local);
            return Err(err);
        }
        let mut forward = Command::new(Ssh::program());
        forward
            .args(Ssh::options())
            .args(Ssh::own_connection())
            .args(["-N", "-o", "ExitOnForwardFailure=yes", "-o", "StreamLocalBindUnlink=yes", "-R"])
            .arg(format!("{remote}:{}", local.display()))
            .arg(&ssh.target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = crate::utils::spawn::spawn(&mut forward).map_err(|err| format!("could not run {}: {err}", Ssh::program().display()))?;
        let started = Instant::now();
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                let _ = std::fs::remove_file(&local);
                return Err(format!("the ssh forward for lotar's MCP server ended ({status})").into());
            }
            if ssh.run(&format!("test -S {}", quote(&remote))).is_ok() {
                break;
            }
            if started.elapsed() > Duration::from_secs(15) {
                stop_child(&mut child);
                let _ = std::fs::remove_file(&local);
                return Err("the ssh forward for lotar's MCP server didn't open".into());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let McpServer { program, env, on_lost } = server;
        let server = (program, env);
        let stop = Arc::new(AtomicBool::new(false));
        let servers = Arc::new(Mutex::new(Vec::new()));
        accept(listener, server.clone(), Arc::clone(&stop), Arc::clone(&servers));
        let child = Arc::new(Mutex::new(child));
        let lost = Arc::new(Mutex::new(None));
        let (watching, watched, noted, target) = (Arc::clone(&stop), Arc::clone(&child), Arc::clone(&lost), ssh.target.clone());
        // A connection that drops stays marked lost and calls `on_lost` once.
        std::thread::spawn(move || {
            while !watching.load(Ordering::SeqCst) {
                let ended = watched.lock().map_or(true, |mut child| !matches!(child.try_wait(), Ok(None)));
                if ended && !watching.load(Ordering::SeqCst) {
                    let why = format!("the ssh connection to {target} for lotar's MCP server broke");
                    if let Ok(mut lost) = noted.lock() {
                        *lost = Some(why.clone());
                    }
                    on_lost(&why);
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        Ok(Self { remote, local, ssh: child, stop, lost, servers, server })
    }

    fn lost(&self) -> Option<String> {
        self.lost.lock().ok()?.clone()
    }

    fn close(&mut self, ssh: &Ssh) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut child) = self.ssh.lock() {
            stop_child(&mut child);
        }
        if let Ok(mut servers) = self.servers.lock() {
            for server in servers.iter_mut() {
                stop_child(server);
            }
        }
        let _ = std::fs::remove_file(&self.local);
        let _ = ssh.run(&format!("rm -f {}", quote(&self.remote)));
    }
}

/// The listener for the host's socket. A job on an agent host needs Unix
/// sockets: none on Windows (DEV-938).
#[cfg(unix)]
fn listen(local: &Path) -> AgentResult<UnixListener> {
    let listener = UnixListener::bind(local).map_err(|err| format!("could not listen on {}: {err}", local.display()))?;
    listener.set_nonblocking(true).map_err(|err| err.to_string())?;
    Ok(listener)
}

#[cfg(not(unix))]
struct UnixListener;

#[cfg(not(unix))]
fn listen(_local: &Path) -> AgentResult<UnixListener> {
    Err("a job on an agent host needs Unix sockets, which this system lacks".into())
}

/// Start lotar's MCP server for each connection until `stop`; the servers
/// whose connection ended are reaped as it goes, not only at the close
/// (DEV-1198).
#[cfg(unix)]
fn accept(listener: UnixListener, server: (PathBuf, BTreeMap<String, String>), accepting: Arc<AtomicBool>, kept: Arc<Mutex<Vec<Child>>>) {
    std::thread::spawn(move || {
        while !accepting.load(Ordering::SeqCst) {
            if let Ok(mut kept) = kept.lock() {
                kept.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Some(child) = serve(stream, &server)
                        && let Ok(mut kept) = kept.lock()
                    {
                        kept.push(child);
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    });
}

#[cfg(not(unix))]
fn accept(_: UnixListener, _: (PathBuf, BTreeMap<String, String>), _: Arc<AtomicBool>, _: Arc<Mutex<Vec<Child>>>) {}

/// Run lotar's MCP server for one connection.
#[cfg(unix)]
fn serve(stream: std::os::unix::net::UnixStream, (program, env): &(PathBuf, BTreeMap<String, String>)) -> Option<Child> {
    use std::io::{Read as _, Write as _};
    let _ = stream.set_nonblocking(false);
    let mut mcp = Command::new(program);
    let mut child = crate::utils::spawn::spawn(mcp.arg("mcp").envs(env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())).ok()?;
    let (mut stdin, mut stdout) = (child.stdin.take()?, child.stdout.take()?);
    let mut reader = stream.try_clone().ok()?;
    let mut writer = stream;
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 65536];
        while let Ok(read) = reader.read(&mut buffer) {
            if read == 0 || stdin.write_all(&buffer[..read]).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 65536];
        while let Ok(read) = stdout.read(&mut buffer) {
            if read == 0 || writer.write_all(&buffer[..read]).is_err() {
                break;
            }
        }
        let _ = writer.shutdown(std::net::Shutdown::Both);
    });
    Some(child)
}

#[cfg(all(test, unix))]
mod tests;

/// What a thread on an agent host reads (DEV-901): the tickets stay on the
/// main machine, so it changes them through lotar's MCP tools; then the
/// host's own `note` from its config (DEV-1515).
pub(super) fn host_note(host: &str, lotar_mcp: bool, note: Option<&str>) -> String {
    let tickets = if lotar_mcp {
        "Read and change tickets only through the lotar MCP tools: the tickets live on the main machine, and the lotar CLI there sees none."
    } else {
        "The tickets live on the main machine, and the lotar CLI there sees none: report what you would change on the ticket in your last message."
    };
    let note = note.map(str::trim).filter(|note| !note.is_empty()).map(|note| format!("{note}\n")).unwrap_or_default();
    format!(
        "\nAgent host:\nThis thread runs on {host}, a second machine, in a worktree at the same path as on the main machine; lotar brings your commits back. {tickets} \
Checks you run there take {host}'s own check lock, not the main machine's: through the repository's scripts that take it, or `lotar agent check-lock -- <check>` \
with the lotar on {host}'s PATH.\n{note}"
    )
}
