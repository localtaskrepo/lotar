//! Renames, settles and stops T3 Code threads through the T3 Code server's
//! internal WebSocket API, since the `t3` CLI can't (DEV-619, DEV-836), and
//! lists a project's unsettled threads (DEV-941) and reads its model catalog there. T3 Code
//! doesn't document this API and can change it in any release: the owner chose
//! it anyway and checks it after each T3 Code update (2026-11-17, "Implement
//! with the internal API").
//!
//! The route is the one T3 Code's own app takes: a short-lived bearer session
//! from `t3 auth session issue`, a WebSocket to `/ws`, and the RPC
//! `orchestration.dispatchCommand` with a `thread.metadata.update`,
//! `thread.settle` or `thread.stop` command. A list subscribes to
//! `orchestration.subscribeShell` with `omitOlderSettled` and reads its first
//! snapshot: every unsettled thread and the recently settled ones, where
//! `t3 thread list` pages through every thread the project ever had and starts
//! T3 Code's Electron binary each time. The catalog comes from
//! `server.getConfig`, and what started a thread's run from the turn items of
//! `orchestration.getThreadProjection` (DEV-2222). These reads reuse a local
//! read-only session.
//!
//! A thread of a job on an agent host (DEV-901) is on that host's T3 Code:
//! its runtime state is read, and the session issued and revoked, over ssh,
//! and the WebSocket goes through an ssh forward that lasts the command.

use crate::errors::{AgentError, AgentResult};
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::local::CLI_TIMEOUT;
use crate::services::agent_env::t3_limit;
use lotar_agent::services::agent_job_service::ModelSelection;
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::HandshakeError;
use tungstenite::{Message, http::HeaderValue};

/// How long connecting and waiting for the server's answer may take.
const TIMEOUT: Duration = Duration::from_secs(10);

/// T3's CLI as the agent table's command runs it: `program` with `args`
/// before each `t3` subcommand (`env t3`, DEV-1021), its environment, and
/// the directory to run it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct T3Cli {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
}

impl T3Cli {
    /// The `t3` CLI a thread on an agent host is reached with: its commands go over ssh.
    #[cfg(any(feature = "machine", test))]
    pub(crate) fn routed() -> Self {
        Self { program: PathBuf::from("t3"), args: Vec::new(), env: Vec::new(), cwd: PathBuf::from("/") }
    }

    /// The same CLI, run in `cwd`.
    pub(crate) fn in_dir(&self, cwd: &Path) -> Self {
        Self { cwd: cwd.to_path_buf(), ..self.clone() }
    }

    /// A `t3` command, without its subcommand yet, that reads no input.
    pub(crate) fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args).envs(self.env.iter().map(|(key, value)| (key, value))).current_dir(&self.cwd).stdin(Stdio::null());
        command
    }
}

/// Rename `thread` to `title`; the error says which step failed.
pub(crate) fn rename_thread(cli: &T3Cli, thread: &str, title: &str) -> AgentResult<()> {
    send(cli, &rename_command(thread, title))
}

/// Move `thread` to T3 Code's Settled group. T3 Code never resumes a settled
/// thread at a usage limit's reset: settling turns its auto-resume off.
pub(crate) fn settle_thread(cli: &T3Cli, thread: &str) -> AgentResult<()> {
    send(cli, &command("thread.settle", thread))
}

/// Stop the run `thread` is running, as T3 Code's Stop button does.
pub(crate) fn stop_thread(cli: &T3Cli, thread: &str, reason: &str) -> AgentResult<()> {
    let mut stop = command("thread.stop", thread);
    stop["reason"] = serde_json::Value::from(reason);
    send(cli, &stop)
}

fn send(cli: &T3Cli, command: &serde_json::Value) -> AgentResult<()> {
    #[cfg(feature = "machine")]
    let thread = command.get("threadId").and_then(serde_json::Value::as_str).unwrap_or_default();
    #[cfg(feature = "machine")]
    if let Some(ssh) = super::host::thread_route(thread) {
        return with_remote_session(&ssh, "orchestration:operate", |origin, token| dispatch(origin, token, command));
    }
    let origin = server_origin(&cli.env)?;
    let (session_id, token) = issue_session(cli)?;
    let sent = dispatch(&origin, &token, command);
    revoke_session(cli, &session_id);
    sent
}

/// Run a request against the T3 Code server of the agent host.
#[cfg(feature = "machine")]
fn with_remote_session<T>(ssh: &crate::services::agent_hosts::Ssh, scope: &str, request: impl FnOnce(&str, &str) -> AgentResult<T>) -> AgentResult<T> {
    let limit = t3_limit(CLI_TIMEOUT);
    crate::storage::safety::check_no_storage_lock("remote t3 session");
    let runtime = ssh
        .run_within(r#"cat "${T3CODE_HOME:-$HOME/.t3}/userdata/server-runtime.json""#, limit)
        .map_err(|err| format!("T3 Code's server on {} isn't running: {err}", ssh.target))?;
    let state: serde_json::Value =
        serde_json::from_str(runtime.trim()).map_err(|err| format!("T3 Code's runtime state on {} isn't JSON: {err}", ssh.target))?;
    let origin = state.get("origin").and_then(serde_json::Value::as_str).ok_or_else(|| format!("T3 Code's runtime state on {} names no origin", ssh.target))?;
    let uri: tungstenite::http::Uri = origin.parse().map_err(|err| format!("bad T3 Code server address {origin} on {}: {err}", ssh.target))?;
    let (host, port) = (uri.host().unwrap_or("127.0.0.1").to_string(), uri.port_u16().unwrap_or(80));
    let issued = ssh.run_within(&format!("t3 auth session issue --scope {scope} --ttl 2m --label 'lotar thread command' --json"), limit)?;
    let issued: serde_json::Value =
        serde_json::from_str(issued.trim()).map_err(|err| format!("`t3 auth session issue` on {} printed no JSON: {err}", ssh.target))?;
    let field = |name: &str| issued.get(name).and_then(serde_json::Value::as_str).map(str::to_string);
    let (session_id, token) = field("sessionId").zip(field("token")).ok_or("`t3 auth session issue` printed no sessionId and token")?;
    let sent = super::host::Forward::open(ssh, &host, port).and_then(|forward| request(&format!("http://127.0.0.1:{}", forward.port), &token));
    let _ = ssh.run_within(&format!("t3 auth session revoke {}", crate::services::agent_hosts::quote(&session_id)), limit);
    sent
}

/// A command of `kind` on `thread`, with an id no other command has.
fn command(kind: &str, thread: &str) -> serde_json::Value {
    let millis = jiff::Timestamp::now().as_millisecond();
    serde_json::json!({"type": kind, "commandId": format!("lotar:{kind}:{thread}:{millis}"), "threadId": thread})
}

/// The command T3 Code's app sends when someone renames a thread.
fn rename_command(thread: &str, title: &str) -> serde_json::Value {
    let millis = jiff::Timestamp::now().as_millisecond();
    serde_json::json!({
        "type": "thread.metadata.update",
        "commandId": format!("lotar:thread-rename:{thread}:{millis}"),
        "threadId": thread,
        "title": title,
    })
}

/// T3 Code's data directory: `T3CODE_HOME` of `env` or the process, else `~/.t3`.
fn t3_home(env: &[(String, String)]) -> AgentResult<PathBuf> {
    env.iter()
        .rev()
        .find(|(key, _)| key == "T3CODE_HOME")
        .map(|(_, value)| PathBuf::from(value))
        .or_else(|| std::env::var_os("T3CODE_HOME").map(PathBuf::from))
        .or_else(|| dirs::home_dir().map(|home| home.join(".t3")))
        .ok_or_else(|| "no home directory to find T3 Code's data in".into())
}

/// The running server's origin, from `<T3CODE_HOME>/userdata/server-runtime.json`.
fn server_origin(env: &[(String, String)]) -> AgentResult<String> {
    let path = t3_home(env)?.join("userdata").join("server-runtime.json");
    let text = std::fs::read_to_string(&path).map_err(|err| format!("T3 Code's server isn't running ({}: {err})", path.display()))?;
    let state: serde_json::Value = serde_json::from_str(&text).map_err(|err| format!("{} isn't JSON: {err}", path.display()))?;
    state.get("origin").and_then(serde_json::Value::as_str).map(str::to_string).ok_or_else(|| format!("{} names no origin", path.display()).into())
}

/// A bearer session that may only operate threads, for two minutes.
fn issue_session(cli: &T3Cli) -> AgentResult<(String, String)> {
    let args = ["auth", "session", "issue", "--scope", "orchestration:operate", "--ttl", "2m", "--label", "lotar thread command", "--json"];
    let output = t3(cli, &args)?;
    let issued: serde_json::Value = serde_json::from_slice(&output).map_err(|err| format!("`t3 auth session issue` printed no JSON: {err}"))?;
    let field = |name: &str| issued.get(name).and_then(serde_json::Value::as_str).map(str::to_string);
    field("sessionId").zip(field("token")).ok_or_else(|| "`t3 auth session issue` printed no sessionId and token".into())
}

/// How long the session a list reuses lasts, and how long before its end a new one is issued.
const LIST_SESSION_TTL: Duration = Duration::from_secs(60 * 60);
const LIST_SESSION_MARGIN: Duration = Duration::from_secs(5 * 60);

/// The read-only session lists reuse, by T3 Code data directory: its token and when it is replaced.
static LIST_SESSIONS: LazyLock<Mutex<std::collections::HashMap<PathBuf, (String, Instant)>>> = LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// The token of the reused read-only session, issued when there is none or it ends soon.
fn list_session(cli: &T3Cli, home: &Path) -> AgentResult<String> {
    if let Some((token, _)) = LIST_SESSIONS.lock().ok().and_then(|sessions| sessions.get(home).filter(|(_, until)| Instant::now() < *until).cloned()) {
        return Ok(token);
    }
    let ttl = format!("{}m", LIST_SESSION_TTL.as_secs() / 60);
    let args = ["auth", "session", "issue", "--scope", "orchestration:read", "--ttl", &ttl, "--label", "lotar thread list", "--json"];
    let output = t3(cli, &args)?;
    let issued: serde_json::Value = serde_json::from_slice(&output).map_err(|err| format!("`t3 auth session issue` printed no JSON: {err}"))?;
    let token = issued.get("token").and_then(serde_json::Value::as_str).ok_or("`t3 auth session issue` printed no token")?.to_string();
    if let Ok(mut sessions) = LIST_SESSIONS.lock() {
        sessions.insert(home.to_path_buf(), (token.clone(), Instant::now() + LIST_SESSION_TTL - LIST_SESSION_MARGIN));
    }
    Ok(token)
}

/// The unsettled threads, and the recently settled ones, of the T3 Code project at `project` (the deepest one whose
/// folder holds it), as `t3 thread list --json` prints them: `threadId`, `status`, `latestRunId`, `link`,
/// `settled`, `title` and `runtimeMode`. Subagents are left out, as the CLI leaves them out.
pub(crate) fn list_threads(cli: &T3Cli, project: &Path) -> AgentResult<Vec<serde_json::Value>> {
    let home = t3_home(&cli.env)?;
    let origin = server_origin(&cli.env)?;
    let token = list_session(cli, &home)?;
    let socket = connect(&origin, &token).inspect_err(|_| {
        // A refused session (revoked, expired early) is issued again at the next list.
        if let Ok(mut sessions) = LIST_SESSIONS.lock() {
            sessions.remove(&home);
        }
    })?;
    let snapshot = shell_snapshot(socket)?;
    let environment = std::fs::read_to_string(home.join("userdata").join("environment-id")).ok().map(|id| id.trim().to_string()).filter(|id| !id.is_empty());
    project_threads(&snapshot, project, environment.as_deref())
}

/// The model T3 Code inherits for new threads in this project; `t3` runs there.
pub(super) fn project_default(cli: &T3Cli, project: &Path) -> AgentResult<ModelSelection> {
    let home = t3_home(&cli.env)?;
    let key = (home, project.canonicalize().unwrap_or_else(|_| project.to_path_buf()));
    if let Some(result) =
        PROJECT_DEFAULTS.lock().ok().and_then(|cache| cache.get(&key).filter(|(at, _)| at.elapsed() < PROJECT_DEFAULT_TTL).map(|(_, result)| result.clone()))
    {
        return result.map_err(Into::into);
    }
    let result = read_project_default(&cli.in_dir(project), &key.0, &key.1);
    if let Ok(mut cache) = PROJECT_DEFAULTS.lock() {
        cache.insert(key, (Instant::now(), result.as_ref().map(Clone::clone).map_err(ToString::to_string)));
    }
    result
}

type ProjectDefaults = std::collections::HashMap<(PathBuf, PathBuf), (Instant, Result<ModelSelection, String>)>;
/// How long a project's default is reused: the provider gate reads it for
/// every T3 job that names no provider on each queue-worker tick (DEV-987).
const PROJECT_DEFAULT_TTL: Duration = Duration::from_secs(30);
// Several tickets can share this selection on each queue-worker tick.
static PROJECT_DEFAULTS: LazyLock<Mutex<ProjectDefaults>> = LazyLock::new(|| Mutex::new(ProjectDefaults::new()));

fn read_project_default(cli: &T3Cli, home: &Path, project: &Path) -> AgentResult<ModelSelection> {
    let origin = server_origin(&cli.env)?;
    let token = list_session(cli, home)?;
    let socket = connect(&origin, &token).inspect_err(|_| {
        if let Ok(mut sessions) = LIST_SESSIONS.lock() {
            sessions.remove(home);
        }
    })?;
    let snapshot = shell_snapshot(socket)?;
    let project = snapshot["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|candidate| {
            candidate["workspaceRoot"].as_str().is_some_and(|root| {
                let candidate = Path::new(root);
                candidate == project || candidate.canonicalize().is_ok_and(|candidate| candidate == project)
            })
        })
        .ok_or_else(|| format!("no T3 Code project in the snapshot matches {}", project.display()))?;
    let config = request_value(&origin, &token, "server.getConfig", &serde_json::json!({}))?;
    let settings = &config["settings"];
    let overrides = project["id"].as_str().and_then(|id| settings["projectSettingsOverrides"].get(id));
    let selection = overrides
        .and_then(|overrides| overrides.get("defaultModelSelection"))
        .or_else(|| project.get("defaultModelSelection").filter(|value| !value.is_null() && settings["projectSettingsFolded"] != true))
        .unwrap_or(&settings["defaultModelSelection"]);
    serde_json::from_value(selection.clone()).map_err(|err| format!("could not read T3 Code's default model: {err}").into())
}

/// The reasoning option advertised by the T3 Code server that will launch the thread.
/// A thread on an agent host asks the host's server, with feature `machine`.
pub(crate) fn effort_option(
    cli: &T3Cli,
    #[cfg(feature = "machine")] ssh: Option<&crate::services::agent_hosts::Ssh>,
    provider: &str,
    model: &str,
) -> AgentResult<Option<String>> {
    let catalog = read_value(
        cli,
        #[cfg(feature = "machine")]
        ssh,
        "server.getConfig",
        &serde_json::json!({}),
    )?;
    model_effort_option(&catalog, provider, model).map(|option| option.map(str::to_string))
}

/// The answer to a read of the T3 Code server: this machine's, or with
/// feature `machine` the agent host's behind `ssh`.
fn read_value(
    cli: &T3Cli,
    #[cfg(feature = "machine")] ssh: Option<&crate::services::agent_hosts::Ssh>,
    tag: &str,
    payload: &serde_json::Value,
) -> AgentResult<serde_json::Value> {
    let read = |origin: &str, token: &str| request_on(connect_retrying(origin, token, TIMEOUT)?, tag, payload);
    #[cfg(feature = "machine")]
    if let Some(ssh) = ssh {
        return with_remote_session(ssh, "orchestration:read", read);
    }
    let home = t3_home(&cli.env)?;
    let origin = server_origin(&cli.env)?;
    let token = list_session(cli, &home)?;
    read(&origin, &token).inspect_err(|_| {
        if let Ok(mut sessions) = LIST_SESSIONS.lock() {
            sessions.remove(&home);
        }
    })
}

/// Whether a background task started the run `run` of `thread` and no person
/// wrote in it since.
pub(crate) fn woken_by_task(cli: &T3Cli, thread: &str, run: &str) -> AgentResult<bool> {
    let projection = read_value(
        cli,
        #[cfg(feature = "machine")]
        super::host::thread_route(thread).as_ref(),
        "orchestration.getThreadProjection",
        &serde_json::json!({"threadId": thread, "fields": ["turnItems"]}),
    )?;
    run_woken_by_task(&projection, run)
}

/// The run's first turn item says what started it: a person's
/// `user_message`, or a `notification` from a background task, or from the
/// `system` when T3 Code resumes a turn itself.
fn run_woken_by_task(projection: &serde_json::Value, run: &str) -> AgentResult<bool> {
    let items = projection["turnItems"].as_array().ok_or("T3 Code's thread projection has no turn items")?;
    let of_run = || items.iter().filter(|item| item["runId"].as_str() == Some(run));
    let first =
        of_run().min_by_key(|item| item["ordinal"].as_u64().unwrap_or(u64::MAX)).ok_or_else(|| format!("T3 Code's thread has no items of run {run}"))?;
    let by_task = first["type"].as_str() == Some("notification") && first.pointer("/source/kind").is_some_and(|kind| kind.as_str() != Some("system"));
    Ok(by_task && !of_run().any(|item| item["type"].as_str() == Some("user_message")))
}

fn model_effort_option<'a>(catalog: &'a serde_json::Value, provider: &str, model: &str) -> AgentResult<Option<&'a str>> {
    let provider = catalog["providers"]
        .as_array()
        .and_then(|providers| providers.iter().find(|candidate| candidate["instanceId"].as_str() == Some(provider)))
        .ok_or_else(|| format!("T3 Code's catalog has no provider {provider}"))?;
    let models = provider["models"].as_array().ok_or("T3 Code's provider lists no models")?;
    let selected = models
        .iter()
        .find(|candidate| candidate["slug"].as_str() == Some(model))
        .or_else(|| {
            models.iter().find(|candidate| {
                candidate["aliases"].as_array().into_iter().flatten().any(|alias| alias.as_str().is_some_and(|alias| alias.eq_ignore_ascii_case(model)))
            })
        })
        .ok_or_else(|| format!("T3 Code's catalog has no model {model} for this provider"))?;
    let descriptors = selected.pointer("/capabilities/optionDescriptors").and_then(serde_json::Value::as_array).into_iter().flatten();
    // ACP descriptors carry a role. T3's built-in Codex and Claude descriptors use the label "Reasoning".
    let mut select = descriptors.filter(|descriptor| descriptor["type"].as_str() == Some("select"));
    Ok(select
        .clone()
        .find(|descriptor| descriptor["role"].as_str() == Some("reasoning"))
        .or_else(|| {
            select.find(|descriptor| {
                descriptor.get("role").is_none() && descriptor["label"].as_str().is_some_and(|label| label.eq_ignore_ascii_case("Reasoning"))
            })
        })
        .and_then(|descriptor| descriptor["id"].as_str()))
}

/// The first snapshot `orchestration.subscribeShell` sends, without older settled threads and idle subagents.
fn shell_snapshot(mut socket: Socket) -> AgentResult<serde_json::Value> {
    const WHAT: &str = "orchestration.subscribeShell";
    let payload = serde_json::json!({"omitOlderSettled": true, "omitIdleSubagents": true});
    let request = serde_json::json!({"_tag": "Request", "id": "1", "tag": "orchestration.subscribeShell", "payload": payload, "headers": []});
    socket.send(Message::text(request.to_string())).map_err(|err| format!("could not ask for T3 Code's threads: {err}"))?;
    let started = Instant::now();
    let answer = loop {
        if started.elapsed() > TIMEOUT {
            break Err(format!("T3 Code's server didn't answer {WHAT}").into());
        }
        let message = match read_message(&mut socket, WHAT) {
            Ok(Some(message)) => message,
            Ok(None) => continue,
            Err(err) => break Err(err),
        };
        match message.get("_tag").and_then(serde_json::Value::as_str) {
            Some("Chunk") => {
                let values = message.get("values").and_then(serde_json::Value::as_array).into_iter().flatten();
                if let Some(snapshot) =
                    values.filter(|value| value.get("kind").and_then(serde_json::Value::as_str) == Some("snapshot")).find_map(|value| value.get("snapshot"))
                {
                    break Ok(snapshot.clone());
                }
            }
            Some("Exit") => break exit_result(WHAT, &message).and(Err(format!("T3 Code's server ended {WHAT} without a snapshot").into())),
            _ => {}
        }
    };
    let _ = socket.close(None);
    answer
}

/// The threads of the snapshot's project at `project`, shaped as `t3 thread list --json` prints them. No project
/// holding `project` is an error: T3 Code's CLI also finds a project through the repo's other git checkouts, so the
/// caller falls back to it (DEV-942).
fn project_threads(snapshot: &serde_json::Value, project: &Path, environment: Option<&str>) -> AgentResult<Vec<serde_json::Value>> {
    let text = |value: &serde_json::Value, key: &str| value.get(key).and_then(serde_json::Value::as_str).map(str::to_string);
    let real = |path: &str| std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    let target = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let projects = snapshot.get("projects").and_then(serde_json::Value::as_array).into_iter().flatten();
    let Some(project_id) = projects
        .filter_map(|shown| Some((text(shown, "id")?, real(&text(shown, "workspaceRoot")?))))
        .filter(|(_, root)| target.starts_with(root))
        .max_by_key(|(_, root)| root.as_os_str().len())
        .map(|(id, _)| id)
    else {
        return Err(format!("no T3 Code project in the snapshot holds {}", project.display()).into());
    };
    let threads = snapshot.get("threads").and_then(serde_json::Value::as_array).into_iter().flatten();
    Ok(threads
        .filter(|thread| text(thread, "projectId").as_deref() == Some(project_id.as_str()))
        .filter(|thread| thread.pointer("/lineage/relationshipToParent").and_then(serde_json::Value::as_str) != Some("subagent"))
        .filter_map(|thread| {
            let id = text(thread, "id")?;
            let link = environment.map(|environment| format!("https://app.t3.codes/threads/{}/{}", hosted_segment(environment), hosted_segment(&id)));
            Some(serde_json::json!({
                "threadId": id,
                "status": listed_status(thread),
                "latestRunId": thread.get("latestRunId").cloned().unwrap_or(serde_json::Value::Null),
                "link": link,
                "settled": text(thread, "settledOverride").as_deref() == Some("settled"),
                "title": text(thread, "title").unwrap_or_default(),
                "runtimeMode": text(thread, "runtimeMode").unwrap_or_default(),
            }))
        })
        .collect())
}

/// A thread's status as T3 Code's thread list derives it: the active run's, else `failed`, else `waiting` while
/// background work that holds completion (a subagent, an awaited or background task) is open, else the shell's.
fn listed_status(thread: &serde_json::Value) -> String {
    let text = |key: &str| thread.get(key).and_then(serde_json::Value::as_str);
    if let Some(active) = text("activityRunStatus") {
        return active.to_string();
    }
    let status = text("status").unwrap_or_default();
    let holds = thread.get("pendingBackgroundTasks").and_then(serde_json::Value::as_array).into_iter().flatten().any(|task| {
        task.get("awaited").and_then(serde_json::Value::as_bool) == Some(true)
            || matches!(task.get("kind").and_then(serde_json::Value::as_str), Some("subagent" | "background_task"))
    });
    if status != "failed" && holds { "waiting".to_string() } else { status.to_string() }
}

/// A path segment of T3 Code's hosted thread link: URI-encoded, also `.!~*'()`.
fn hosted_segment(id: &str) -> String {
    let mut segment = String::new();
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            segment.push(char::from(byte));
        } else {
            segment.push_str(&format!("%{byte:02X}"));
        }
    }
    segment
}

/// Revoke the session; it expires within two minutes if this fails.
fn revoke_session(cli: &T3Cli, session_id: &str) {
    let _ = t3(cli, &["auth", "session", "revoke", session_id]);
}

fn t3(cli: &T3Cli, args: &[&str]) -> AgentResult<Vec<u8>> {
    t3_within(cli, args, t3_limit(CLI_TIMEOUT))
}

fn t3_within(cli: &T3Cli, args: &[&str], timeout: Duration) -> AgentResult<Vec<u8>> {
    crate::storage::safety::check_no_storage_lock("t3");
    let output = crate::utils::git::output_within(cli.command().args(args), timeout).map_err(|err| match err.kind() {
        ErrorKind::TimedOut => format!("`t3 {}` did not finish within {}s and was stopped", args.join(" "), timeout.as_secs()),
        _ => format!("could not run `t3 {}`: {err}", args.join(" ")),
    })?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("`t3 {}` failed: {}", args[..3.min(args.len())].join(" "), failure_text(&output)).into())
    }
}

/// What a failed `t3` call said: stderr without Electron's node_main.cc
/// warning, printed on every call, else stdout, else the exit status (DEV-1235).
fn failure_text(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr: Vec<&str> = stderr.lines().filter(|line| !line.trim().is_empty() && !is_electron_warning(line)).collect();
    if !stderr.is_empty() {
        return stderr.join("\n").trim().to_string();
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if stdout.is_empty() { format!("{}, no output", output.status) } else { stdout }
}

/// Electron's note that the t3 launcher runs Node with app defaults
/// (ELECTRON_RUN_AS_NODE), printed on every `t3` call: not its error.
fn is_electron_warning(line: &str) -> bool {
    line.contains(":ERROR:electron/") && line.contains("Node.js environment variables are disabled")
}

type Socket = tungstenite::WebSocket<TcpStream>;

/// A WebSocket to the server's `/ws`, signed in with `token`.
fn connect(origin: &str, token: &str) -> AgentResult<Socket> {
    connect_within(origin, token, TIMEOUT)?.ok_or_else(|| handshake_timeout(TIMEOUT))
}

/// [`connect`], tried a second time when the server accepts the connection but doesn't answer the handshake within
/// `timeout`: a busy server often answers the next one (DEV-2233).
fn connect_retrying(origin: &str, token: &str, timeout: Duration) -> AgentResult<Socket> {
    if let Some(socket) = connect_within(origin, token, timeout)? {
        return Ok(socket);
    }
    connect_within(origin, token, timeout)?.ok_or_else(|| handshake_timeout(timeout))
}

fn handshake_timeout(timeout: Duration) -> AgentError {
    format!("T3 Code's server didn't answer the WebSocket handshake within {}", crate::services::text::duration_text(timeout)).into()
}

/// The WebSocket, or `None` when the server didn't answer the handshake within `timeout`.
fn connect_within(origin: &str, token: &str, timeout: Duration) -> AgentResult<Option<Socket>> {
    let url = format!("{}/ws?orchestrationProtocol=2", origin.trim_end_matches('/').replacen("http", "ws", 1));
    let mut request = url.as_str().into_client_request().map_err(|err| format!("bad T3 Code server address {url}: {err}"))?;
    let bearer = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|err| format!("unusable session token: {err}"))?;
    request.headers_mut().insert("Authorization", bearer);
    let uri = request.uri();
    if uri.scheme_str() != Some("ws") {
        return Err(format!("T3 Code's server at {origin} isn't plain http, which lotar can't reach").into());
    }
    let host = uri.host().unwrap_or("127.0.0.1").to_string();
    let port = uri.port_u16().unwrap_or(80);
    let address = (host.as_str(), port).to_socket_addrs().ok().and_then(|mut addresses| addresses.next()).ok_or_else(|| format!("can't resolve {host}"))?;
    let stream = TcpStream::connect_timeout(&address, timeout).map_err(|err| format!("can't reach T3 Code's server at {origin}: {err}"))?;
    stream.set_read_timeout(Some(timeout)).and_then(|()| stream.set_write_timeout(Some(timeout))).map_err(|err| err.to_string())?;
    match tungstenite::client(request, stream) {
        Ok((socket, _)) => Ok(Some(socket)),
        // The read timeout: `WouldBlock` on Unix, which tungstenite calls interrupted, `TimedOut` on Windows.
        Err(HandshakeError::Interrupted(_)) => Ok(None),
        Err(HandshakeError::Failure(tungstenite::Error::Io(err))) if err.kind() == ErrorKind::TimedOut => Ok(None),
        Err(err) => Err(format!("T3 Code's server refused the WebSocket: {err}").into()),
    }
}

/// The next JSON message, `None` for a ping (answered) or other frame; a `Defect`, a close or a timeout is an error,
/// which names the request `what` waits for.
fn read_message(socket: &mut Socket, what: &str) -> AgentResult<Option<serde_json::Value>> {
    let text = match socket.read() {
        Ok(Message::Text(text)) => text,
        Ok(Message::Close(_)) => return Err("T3 Code's server closed the WebSocket before it answered".into()),
        Ok(_) => return Ok(None),
        Err(tungstenite::Error::Io(err)) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            return Err(format!("T3 Code's server didn't answer {what}").into());
        }
        Err(err) => return Err(format!("the WebSocket to T3 Code's server failed: {err}").into()),
    };
    let Ok(message) = serde_json::from_str::<serde_json::Value>(text.as_str()) else { return Ok(None) };
    match message.get("_tag").and_then(serde_json::Value::as_str) {
        Some("Ping") => {
            let _ = socket.send(Message::text(r#"{"_tag":"Pong"}"#));
            Ok(None)
        }
        Some("Defect") => Err(format!("T3 Code's server failed: {}", message.get("defect").unwrap_or(&serde_json::Value::Null)).into()),
        _ => Ok(Some(message)),
    }
}

/// Send `command` as `orchestration.dispatchCommand` and wait for its answer.
fn dispatch(origin: &str, token: &str, command: &serde_json::Value) -> AgentResult<()> {
    request_value(origin, token, "orchestration.dispatchCommand", command).map(drop)
}

fn request_value(origin: &str, token: &str, tag: &str, payload: &serde_json::Value) -> AgentResult<serde_json::Value> {
    request_on(connect(origin, token)?, tag, payload)
}

fn request_on(mut socket: Socket, tag: &str, payload: &serde_json::Value) -> AgentResult<serde_json::Value> {
    let kind = payload.get("type").and_then(serde_json::Value::as_str).unwrap_or(tag);
    let request = serde_json::json!({"_tag": "Request", "id": "1", "tag": tag, "payload": payload, "headers": []});
    socket.send(Message::text(request.to_string())).map_err(|err| format!("could not send {kind}: {err}"))?;
    let started = Instant::now();
    let answer = loop {
        if started.elapsed() > TIMEOUT {
            break Err(format!("T3 Code's server didn't answer {kind}").into());
        }
        match read_message(&mut socket, kind) {
            Ok(Some(message))
                if message.get("_tag").and_then(serde_json::Value::as_str) == Some("Exit")
                    && message.get("requestId").and_then(serde_json::Value::as_str) == Some("1") =>
            {
                break exit_result(kind, &message);
            }
            Ok(_) => {}
            Err(err) => break Err(err),
        }
    };
    let _ = socket.close(None);
    answer
}

/// The value of a successful exit, else the failure T3 Code gave.
fn exit_result(kind: &str, message: &serde_json::Value) -> AgentResult<serde_json::Value> {
    let exit = message.get("exit").unwrap_or(&serde_json::Value::Null);
    if exit.get("_tag").and_then(serde_json::Value::as_str) == Some("Success") {
        return Ok(exit["value"].clone());
    }
    let cause = exit.get("cause").unwrap_or(exit);
    let message = cause.as_array().and_then(|causes| causes.iter().find_map(|cause| cause.pointer("/error/message")?.as_str()));
    Err(format!("T3 Code refused {kind}: {}", message.map_or_else(|| cause.to_string(), str::to_string)).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_success_exit_renamed_the_thread_and_a_failure_says_why() {
        let success = serde_json::json!({"_tag": "Exit", "requestId": "1", "exit": {"_tag": "Success", "value": {"sequence": 7}}});
        assert_eq!(exit_result("thread.settle", &success).unwrap(), serde_json::json!({"sequence": 7}));
        let failure = serde_json::json!({"_tag": "Exit", "requestId": "1", "exit": {"_tag": "Failure", "cause": [
            {"_tag": "Fail", "error": {"_tag": "OrchestrationV2DispatchCommandError", "message": "No orchestration projection exists for thread t9."}}
        ]}});
        assert_eq!(
            exit_result("thread.settle", &failure).unwrap_err().to_string(),
            "T3 Code refused thread.settle: No orchestration projection exists for thread t9."
        );
        let unknown = serde_json::json!({"_tag": "Exit", "requestId": "1", "exit": {"_tag": "Failure", "cause": {"_tag": "Die"}}});
        assert!(exit_result("thread.stop", &unknown).is_err_and(|err| err.to_string().contains("Die")));
    }

    /// DEV-969: a job's end work waits on `t3` calls, so one that never ends is stopped.
    #[cfg(unix)]
    #[test]
    fn a_t3_call_that_hangs_is_stopped_at_its_timeout() {
        let started = Instant::now();
        let err = t3_within(&T3Cli { program: PathBuf::from("/bin/sleep"), ..T3Cli::routed() }, &["30"], Duration::from_millis(300))
            .expect_err("a hanging call times out")
            .to_string();
        assert!(err.contains("did not finish within"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(20), "stopped long before the command ends: {:?}", started.elapsed());
    }

    /// DEV-1235: Electron prints its node_main.cc warning on every `t3` call;
    /// a failure shows the real error, from stdout when stderr has only that.
    #[cfg(unix)]
    #[test]
    fn a_failed_t3_call_shows_its_error_not_electrons_warning() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let warning = "[1208/173400.1:ERROR:electron/shell/app/node_main.cc:154] Node.js environment variables are disabled because this process is invoked by other apps.";
        let t3 = dir.path().join("t3");
        std::fs::write(&t3, format!("#!/bin/sh\necho '{warning}' >&2\n[ \"$1\" = stderr ] && echo 'unknown scope bogus:scope' >&2\n[ \"$1\" = stdout ] && echo '{{\"error\": \"unknown scope\"}}'\nexit 1\n"))
            .expect("t3");
        std::fs::set_permissions(&t3, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let cli = T3Cli { program: t3, ..T3Cli::routed() };
        let failed = |arg: &str| t3_within(&cli, &[arg, "session", "issue"], Duration::from_secs(20)).expect_err("t3 exits 1").to_string();
        assert_eq!(failed("stderr"), "`t3 stderr session issue` failed: unknown scope bogus:scope");
        assert_eq!(failed("stdout"), "`t3 stdout session issue` failed: {\"error\": \"unknown scope\"}");
        assert_eq!(failed("none"), "`t3 none session issue` failed: exit status: 1, no output");
    }

    /// DEV-969: a thread on an agent host is settled over ssh; a host that
    /// takes the connection and never answers is given up on at the limit.
    #[cfg(feature = "machine")]
    #[cfg(unix)]
    #[test]
    fn a_hosted_call_that_hangs_is_stopped_at_its_timeout() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let ssh = dir.path().join("ssh");
        std::fs::write(&ssh, "#!/bin/sh\nexec sleep 30\n").expect("ssh");
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_SSH", &ssh);
            std::env::set_var("LOTAR_TEST_T3_LIMIT_MS", "300");
        }
        super::super::host::route_thread("t-hosted", &crate::services::agent_hosts::Ssh::new("dyson"));
        let started = Instant::now();
        let err = settle_thread(&T3Cli::routed(), "t-hosted").expect_err("a host that never answers fails the settle").to_string();
        assert!(err.contains("dyson doesn't answer over ssh: nothing within 300 ms"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(20), "stopped long before ssh ends: {:?}", started.elapsed());
    }

    #[test]
    fn the_rename_command_names_the_thread_and_title() {
        let command = rename_command("mcp:abc", "TEST-1 merge: Title");
        assert_eq!(command["type"], "thread.metadata.update");
        assert_eq!(command["threadId"], "mcp:abc");
        assert_eq!(command["title"], "TEST-1 merge: Title");
        assert!(command["commandId"].as_str().is_some_and(|id| id.starts_with("lotar:thread-rename:mcp:abc:")));
    }

    /// A server that checks the request the way T3 Code's `/ws` does and answers with `exit`.
    fn fake_server(exit: serde_json::Value) -> (String, std::thread::JoinHandle<serde_json::Value>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let check = |request: &tungstenite::handshake::server::Request, response| {
                assert_eq!(request.uri().query(), Some("orchestrationProtocol=2"));
                assert_eq!(request.headers().get("Authorization").and_then(|value| value.to_str().ok()), Some("Bearer secret"));
                Ok(response)
            };
            let mut socket = tungstenite::accept_hdr(stream, check).unwrap();
            socket.send(Message::text(r#"{"_tag":"Ping"}"#)).unwrap();
            let request: serde_json::Value = loop {
                if let Message::Text(text) = socket.read().unwrap()
                    && text.contains("Request")
                {
                    break serde_json::from_str(text.as_str()).unwrap();
                }
            };
            let answer = serde_json::json!({"_tag": "Exit", "requestId": request["id"], "exit": exit});
            socket.send(Message::text(answer.to_string())).unwrap();
            let _ = socket.read();
            request
        });
        (origin, server)
    }

    #[test]
    fn a_rename_is_dispatched_as_thread_metadata_update() {
        let (origin, server) = fake_server(serde_json::json!({"_tag": "Success", "value": {"sequence": 7}}));
        assert!(dispatch(&origin, "secret", &rename_command("mcp:abc", "TEST-1 merge: Title")).is_ok());
        let request = server.join().unwrap();
        assert_eq!(request["tag"], "orchestration.dispatchCommand");
        assert_eq!(request["payload"]["title"], "TEST-1 merge: Title");
    }

    #[test]
    fn settle_and_stop_are_dispatched_as_the_commands_t3s_app_sends() {
        let settle = command("thread.settle", "mcp:abc");
        assert_eq!(settle["type"], "thread.settle");
        assert_eq!(settle["threadId"], "mcp:abc");
        assert!(settle["commandId"].as_str().is_some_and(|id| id.starts_with("lotar:thread.settle:mcp:abc:")));
        let (origin, server) = fake_server(serde_json::json!({"_tag": "Success", "value": {"sequence": 8}}));
        assert!(dispatch(&origin, "secret", &settle).is_ok());
        assert_eq!(server.join().unwrap()["payload"]["type"], "thread.settle");
        let (origin, server) =
            fake_server(serde_json::json!({"_tag": "Failure", "cause": [{"_tag": "Fail", "error": {"message": "Thread mcp:abc is archived."}}]}));
        let refused = dispatch(&origin, "secret", &command("thread.stop", "mcp:abc"));
        assert_eq!(refused.unwrap_err().to_string(), "T3 Code refused thread.stop: Thread mcp:abc is archived.");
        server.join().unwrap();
    }

    /// DEV-963: a `t3` command that needs its arguments (`/bin/sh t3.sh`, as `env t3`) gets them before each
    /// subcommand, so the thread is settled.
    #[cfg(unix)]
    #[test]
    fn settle_runs_the_t3_command_with_its_arguments() {
        let (origin, server) = fake_server(serde_json::json!({"_tag": "Success", "value": {"sequence": 9}}));
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("userdata")).unwrap();
        std::fs::write(home.path().join("userdata/server-runtime.json"), format!(r#"{{"origin":"{origin}"}}"#)).unwrap();
        let t3 = home.path().join("t3.sh");
        std::fs::write(&t3, "case \"$1 $2 $3\" in\n  'auth session issue') echo '{\"sessionId\":\"s1\",\"token\":\"secret\"}' ;;\n  'auth session revoke') ;;\n  *) exit 1 ;;\nesac\n").unwrap();
        let env = vec![("T3CODE_HOME".to_string(), home.path().to_string_lossy().to_string())];
        let cli = T3Cli { program: PathBuf::from("/bin/sh"), args: vec![t3.to_string_lossy().to_string()], env, cwd: home.path().to_path_buf() };
        assert!(settle_thread(&cli, "mcp:abc").is_ok());
        assert_eq!(server.join().unwrap()["payload"]["type"], "thread.settle");
    }

    #[test]
    fn a_refused_or_unreachable_rename_says_so() {
        let (origin, server) = fake_server(serde_json::json!({"_tag": "Failure", "cause": [{"_tag": "Fail", "error": {"message": "no such thread"}}]}));
        assert!(dispatch(&origin, "secret", &rename_command("mcp:abc", "Title")).is_err_and(|err| err.to_string().contains("no such thread")));
        server.join().unwrap();
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(dispatch(&format!("http://{closed}"), "secret", &rename_command("mcp:abc", "Title")).is_err_and(|err| err.to_string().contains("can't reach")));
    }

    /// DEV-2233: a server that takes the connection but leaves the handshake unanswered is asked once more.
    #[test]
    fn a_handshake_that_times_out_once_is_retried() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let _unanswered = listener.accept().unwrap();
            let (stream, _) = listener.accept().unwrap();
            tungstenite::accept(stream).map(drop).map_err(|err| err.to_string())
        });
        let connected = connect_retrying(&origin, "secret", Duration::from_secs(2)).map(drop).map_err(|err| err.to_string());
        assert_eq!(connected, Ok(()));
        assert_eq!(server.join().unwrap(), Ok(()));
    }

    #[test]
    fn a_handshake_that_times_out_twice_is_called_a_timeout() {
        // The backlog takes the connections; nobody answers them.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let failed = connect_retrying(&origin, "secret", Duration::from_secs(1)).map(drop).unwrap_err().to_string();
        assert!(failed.contains("didn't answer the WebSocket handshake within"), "{failed}");
    }

    #[test]
    fn the_server_origin_comes_from_t3codes_runtime_state() {
        let home = tempfile::tempdir().unwrap();
        let env = vec![("T3CODE_HOME".to_string(), home.path().to_string_lossy().to_string())];
        assert!(server_origin(&env).is_err_and(|err| err.to_string().contains("isn't running")));
        std::fs::create_dir_all(home.path().join("userdata")).unwrap();
        std::fs::write(home.path().join("userdata/server-runtime.json"), r#"{"origin":"http://127.0.0.1:3773","port":3773}"#).unwrap();
        assert_eq!(server_origin(&env).unwrap(), "http://127.0.0.1:3773");
    }

    #[test]
    fn a_runs_first_item_says_whether_a_background_task_started_it() {
        let item = |run: &str, ordinal: u64, kind: &str, source: Option<&str>| {
            let mut item = serde_json::json!({"type": kind, "runId": run, "ordinal": ordinal});
            if let Some(source) = source {
                item["source"] = serde_json::json!({"kind": source});
            }
            item
        };
        let projection = serde_json::json!({"turnItems": [
            item("woken", 7, "assistant_message", None),
            item("woken", 6, "notification", Some("background_task")),
            item("person", 1, "user_message", None),
            item("person", 2, "notification", Some("background_task")),
            item("restart", 3, "notification", Some("system")),
            item("joined", 4, "notification", Some("background_task")),
            item("joined", 5, "user_message", None),
        ]});
        for (run, woken) in [("woken", true), ("person", false), ("restart", false), ("joined", false)] {
            assert_eq!(run_woken_by_task(&projection, run).unwrap(), woken, "{run}");
        }
        assert!(run_woken_by_task(&projection, "other").is_err());
        assert!(run_woken_by_task(&serde_json::json!({}), "woken").is_err());
    }

    /// A shell snapshot with a project, one nested in it, and threads of both: settled, running, a subagent, and one
    /// whose completed run still has a subagent open.
    fn snapshot(root: &Path) -> serde_json::Value {
        let nested = root.join("nested");
        std::fs::create_dir_all(nested.join("src")).unwrap();
        let thread = |id: &str, project: &str, extra: serde_json::Value| {
            let mut thread = serde_json::json!({"id": id, "projectId": project, "title": format!("TEST-1 {id}"), "status": "completed",
                "activityRunStatus": null, "latestRunId": "r1", "settledOverride": null, "runtimeMode": "full-access",
                "pendingBackgroundTasks": [], "lineage": {"relationshipToParent": null}});
            for (key, value) in extra.as_object().unwrap() {
                thread[key] = value.clone();
            }
            thread
        };
        serde_json::json!({
            "projects": [{"id": "p1", "workspaceRoot": root}, {"id": "p2", "workspaceRoot": nested}],
            "threads": [
                thread("settled", "p1", serde_json::json!({"settledOverride": "settled"})),
                thread("mcp:running", "p1", serde_json::json!({"status": "running", "activityRunStatus": "waiting", "latestRunId": "r2"})),
                thread("child", "p1", serde_json::json!({"lineage": {"relationshipToParent": "subagent"}})),
                thread("holds", "p1", serde_json::json!({"pendingBackgroundTasks": [{"taskId": "a", "kind": "subagent"}]})),
                thread("failed", "p1", serde_json::json!({"status": "failed", "pendingBackgroundTasks": [{"taskId": "a", "kind": "subagent"}]})),
                thread("monitor", "p1", serde_json::json!({"pendingBackgroundTasks": [{"taskId": "a", "kind": "monitor"}]})),
                thread("elsewhere", "p2", serde_json::json!({})),
            ],
        })
    }

    #[test]
    fn a_projects_threads_come_from_the_shell_snapshot_as_the_cli_lists_them() {
        let root = tempfile::tempdir().unwrap();
        let snapshot = snapshot(root.path());
        let threads = project_threads(&snapshot, root.path(), Some("env-1")).unwrap();
        let by_id: std::collections::HashMap<&str, &serde_json::Value> = threads.iter().map(|thread| (thread["threadId"].as_str().unwrap(), thread)).collect();
        let mut ids: Vec<&str> = by_id.keys().copied().collect();
        ids.sort_unstable();
        assert_eq!(ids, ["failed", "holds", "mcp:running", "monitor", "settled"], "no subagent, no thread of the nested project");
        assert_eq!(by_id["settled"]["settled"], true);
        assert_eq!(by_id["mcp:running"]["settled"], false);
        assert_eq!(by_id["mcp:running"]["status"], "waiting", "the active run's status wins");
        assert_eq!(by_id["mcp:running"]["latestRunId"], "r2");
        assert_eq!(by_id["mcp:running"]["link"], "https://app.t3.codes/threads/env-1/mcp%3Arunning");
        assert_eq!(by_id["mcp:running"]["runtimeMode"], "full-access");
        assert_eq!(by_id["mcp:running"]["title"], "TEST-1 mcp:running");
        assert_eq!(by_id["holds"]["status"], "waiting", "an open subagent holds completion");
        assert_eq!(by_id["failed"]["status"], "failed");
        assert_eq!(by_id["monitor"]["status"], "completed", "a monitor doesn't hold completion");
        let nested = project_threads(&snapshot, &root.path().join("nested/src"), None).unwrap();
        assert_eq!(nested.len(), 1, "the deepest project holding the path");
        assert_eq!(nested[0]["threadId"], "elsewhere");
        assert_eq!(nested[0]["link"], serde_json::Value::Null);
    }

    #[test]
    fn no_project_holding_the_path_is_an_error_so_the_cli_lists_the_threads() {
        let root = tempfile::tempdir().unwrap();
        let snapshot = snapshot(&root.path().join("repo"));
        let elsewhere = root.path().join("other-checkout");
        assert_eq!(
            project_threads(&snapshot, &elsewhere, None).unwrap_err().to_string(),
            format!("no T3 Code project in the snapshot holds {}", elsewhere.display())
        );
    }

    #[test]
    fn a_hosted_link_segment_is_encoded_as_t3_code_encodes_it() {
        assert_eq!(hosted_segment("mcp:launch:ab.c(1)"), "mcp%3Alaunch%3Aab%2Ec%281%29");
        assert_eq!(hosted_segment("d834978d-9e75_x"), "d834978d-9e75_x");
    }

    #[test]
    fn the_shell_snapshot_is_the_first_one_the_subscription_sends() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            let request: serde_json::Value = loop {
                if let Message::Text(text) = socket.read().unwrap() {
                    break serde_json::from_str(text.as_str()).unwrap();
                }
            };
            socket.send(Message::text(r#"{"_tag":"Ping"}"#)).unwrap();
            let chunk = |values: serde_json::Value| serde_json::json!({"_tag": "Chunk", "requestId": "1", "values": values}).to_string();
            socket.send(Message::text(chunk(serde_json::json!([{"kind": "snapshot", "snapshot": {"threads": [], "projects": [{"id": "p1"}]}}])))).unwrap();
            socket.send(Message::text(chunk(serde_json::json!([{"kind": "synchronized"}])))).unwrap();
            let _ = socket.read();
            request
        });
        let snapshot = shell_snapshot(connect(&origin, "secret").unwrap()).unwrap();
        assert_eq!(snapshot["projects"][0]["id"], "p1");
        let request = server.join().unwrap();
        assert_eq!(request["tag"], "orchestration.subscribeShell");
        assert_eq!(request["payload"]["omitOlderSettled"], true);
    }

    #[test]
    fn a_subscription_that_ends_without_a_snapshot_says_so() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            let _ = socket.read();
            let exit = serde_json::json!({"_tag": "Exit", "requestId": "1", "exit": {"_tag": "Failure", "cause": [{"_tag": "Fail", "error": {"message": "unknown method"}}]}});
            socket.send(Message::text(exit.to_string())).unwrap();
            let _ = socket.read();
        });
        let refused = shell_snapshot(connect(&origin, "secret").unwrap());
        assert!(refused.is_err_and(|err| err.to_string().contains("unknown method")));
        server.join().unwrap();
    }
}
