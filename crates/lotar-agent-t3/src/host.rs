//! T3 Code on an agent host (DEV-901), with feature `machine`: the probe
//! that compares this machine's `t3` CLI with the host's, the ssh forward
//! to the host's T3 Code server, and the routes of host jobs' threads.

use super::local::{CLI_TIMEOUT, LocalT3};
use crate::config::AgentConfigExt;
use crate::config::types::AgentHostConfig;
use crate::errors::{AgentError, AgentResult};
use crate::services::agent_env::t3_limit;
use crate::services::agent_hosts::{Probe, Ssh, ThreadHost, last_line, stop_child};
use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

impl LocalT3 {
    fn run(&self, args: &[&str]) -> AgentResult<String> {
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
            Err(format!("`t3 {}` failed: {}", args.join(" "), last_line(&String::from_utf8_lossy(&output.stderr)).unwrap_or("no error output")).into())
        }
    }
}

impl ThreadHost for LocalT3 {
    fn probe(&self, host: &AgentHostConfig) -> Probe {
        probe(host, self)
    }
}

/// Ask the host: ssh gets through, its `t3 --version` is this machine's, and
/// this machine's T3 Code reaches its environment.
pub(crate) fn probe(host: &AgentHostConfig, local: &LocalT3) -> Probe {
    let ssh = Ssh::new(&host.ssh);
    let remote = match ssh.run("t3 --version") {
        Ok(output) => last_line(&output).unwrap_or_default().to_string(),
        Err(AgentError::HostDown(why)) => return Probe::Down(why),
        Err(err) => return Probe::Refused(format!("`t3 --version` failed there: {err}")),
    };
    let here = match local.run(&["--version"]) {
        Ok(output) => last_line(&output).unwrap_or_default().to_string(),
        Err(err) => return Probe::Refused(err.to_string()),
    };
    if remote != here {
        return Probe::Refused(format!("it runs t3 {remote}, this machine {here}"));
    }
    match local.run(&["environment", "list", "--json"]) {
        Ok(listed) => environment_status(&listed, &host.t3_environment).map_or(Probe::Ready, Probe::Refused),
        Err(err) => Probe::Refused(err.to_string()),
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

/// An ssh local forward to `host:port` on the remote machine, on a free port
/// here, for as long as it lives.
pub(crate) struct Forward {
    pub port: u16,
    child: std::process::Child,
}

impl Forward {
    pub fn open(ssh: &Ssh, host: &str, port: u16) -> AgentResult<Self> {
        crate::storage::safety::check_no_storage_lock("ssh forward");
        let local =
            std::net::TcpListener::bind("127.0.0.1:0").and_then(|listener| listener.local_addr()).map_err(|err| format!("no free local port: {err}"))?.port();
        let mut forward = Command::new(Ssh::program());
        forward
            .args(Ssh::options())
            .args(Ssh::own_connection())
            .args(["-N", "-o", "ExitOnForwardFailure=yes", "-L"])
            .arg(format!("127.0.0.1:{local}:{host}:{port}"))
            .arg(&ssh.target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = crate::utils::spawn::spawn(&mut forward).map_err(|err| format!("could not run {}: {err}", Ssh::program().display()))?;
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(15) {
            if let Ok(Some(_)) = child.try_wait() {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    use std::io::Read as _;
                    let _ = pipe.read_to_string(&mut stderr);
                }
                return Err(format!("the ssh forward to {} failed: {}", ssh.target, last_line(&stderr).unwrap_or("no error output")).into());
            }
            if std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], local)), Duration::from_millis(200)).is_ok() {
                return Ok(Self { port: local, child });
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        stop_child(&mut child);
        Err(format!("the ssh forward to {} didn't open", ssh.target).into())
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        stop_child(&mut self.child);
    }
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
pub(crate) fn thread_route(thread: &str) -> Option<Ssh> {
    THREAD_ROUTES.lock().ok()?.get(thread).cloned()
}

/// Learn the threads of saved host jobs, so a later process routes them too.
pub(crate) fn route_saved(tasks_dir: &Path, jobs: &[std::sync::Arc<crate::services::agent_log_service::SavedJob>]) {
    let hosted: Vec<_> = jobs.iter().filter_map(|job| Some((job.header.host.clone()?, job.status.as_ref()?.agent_session.clone()?))).collect();
    if hosted.is_empty() {
        return;
    }
    let Ok(config) = crate::config::resolution::config_for_project(tasks_dir, None) else {
        return;
    };
    for (host, thread) in hosted {
        if let Some(host) = config.agent().agent_hosts.get(&host) {
            route_thread(&thread, &Ssh::new(&host.ssh));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> AgentHostConfig {
        AgentHostConfig {
            ssh: "dyson".to_string(),
            t3_environment: "dyson".to_string(),
            max_jobs: 2,
            hours: None,
            timezone: None,
            wake: None,
            repos: Vec::new(),
            note: None,
        }
    }

    #[test]
    fn the_environment_must_be_reachable() {
        let listed = r#"[{"environmentId":"df0b","label":"dyson","status":"unreachable"},{"environmentId":"aa","label":"other","status":"reachable"}]"#;
        assert_eq!(environment_status(listed, "dyson"), Some("its T3 Code environment dyson is unreachable".to_string()));
        assert_eq!(environment_status(listed, "aa"), None);
        assert_eq!(environment_status(listed, "nope"), Some("T3 Code has no linked environment nope".to_string()));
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
        assert_eq!(probe(&host(), &local), Probe::Ready);
        let local = fake_ssh(dir.path(), Some("0.1.12"));
        assert_eq!(probe(&host(), &local), Probe::Refused("it runs t3 0.1.12, this machine 0.1.13".to_string()));
        let local = fake_ssh(dir.path(), None);
        assert_eq!(probe(&host(), &local), Probe::Down("dyson doesn't answer over ssh: connect: down".to_string()));
    }

    #[cfg(unix)]
    /// DEV-1556: a host that ran the command is not down, whatever the
    /// command's own error says.
    #[test]
    fn a_failed_command_on_the_host_is_refused_whatever_its_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        let local = fake_ssh(dir.path(), Some("0.1.13"));
        std::fs::write(dir.path().join("ssh"), "#!/bin/sh\necho \"the T3 Code server doesn't answer\" >&2; exit 1\n").expect("script");
        let refused = Probe::Refused("`t3 --version` failed there: the T3 Code server doesn't answer".to_string());
        assert_eq!(probe(&host(), &local), refused);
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
        let err = Ssh::new("dyson").run("t3 thread list").expect_err("stopped").to_string();
        assert!(err.starts_with("dyson doesn't answer over ssh: nothing within"), "{err}");
        let local = fake_ssh(dir.path(), Some("0.1.13"));
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_SSH", &hang) };
        let down = probe(&host(), &local);
        assert!(matches!(&down, Probe::Down(why) if why.contains("nothing within")), "{down:?}");
        let hung_t3 = LocalT3 { program: hang.clone(), ..fake_ssh(dir.path(), Some("0.1.13")) };
        // Here the fake ssh must answer within the limit before `t3` hangs, and
        // a busy Mac can take over 300 ms to start a new script (DEV-2071).
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_TEST_T3_LIMIT_MS", "5000") };
        let refused = probe(&host(), &hung_t3);
        assert!(matches!(&refused, Probe::Refused(why) if why.contains("did not finish within")), "{refused:?}");
        assert!(started.elapsed() < Duration::from_secs(20), "took {:?}", started.elapsed());
    }
}
