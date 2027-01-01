//! Tests of the T3 Code runner that moved here from lotar-agent's job
//! service tests with the runner (DEV-1516).

use super::*;
use crate::config::types::GlobalConfig;
use lotar_agent::services::agent_job_service::test_support::{sample_task, unit_job_state};

/// DEV-853: a t3 job's reporter is the agent its provider names in T3 Code.
#[test]
fn a_t3_job_reporter_is_its_providers_agent() {
    let reporter = |provider: Option<&str>| {
        let profile = AgentProfileDetail { runner: "t3".to_string(), provider: provider.map(str::to_string), ..Default::default() };
        T3.reporter(AgentRunnerKind::T3, &crate::services::provider_registry::ProviderRegistry::builtin(), &profile)
    };
    assert_eq!(reporter(Some("claudeAgent")).as_deref(), Some("claude"));
    assert_eq!(reporter(Some("codex")).as_deref(), Some("codex"));
    assert_eq!(reporter(Some("Cursor")).as_deref(), Some("cursor"));
    assert_eq!(reporter(None), None);
}

/// DEV-1871: what harnessmux says when T3 Code's server is away, and not
/// what the server or the provider refuses.
#[test]
fn a_stopped_t3_code_server_is_told_from_other_failures() {
    for down in [
        "the T3 Code server doesn't run (/h/.t3/userdata/server-runtime.json: No such file or directory (os error 2))",
        "Could not reach the T3 Code server at http://127.0.0.1:3773: Connection refused (os error 61)",
        "the T3 Code server didn't answer for 60 minutes; the thread t1 may still run",
    ] {
        assert!(T3.server_down(down), "{down}");
    }
    for other in ["T3 Code refused t3_thread_launch: no such project", "API Error: Can't reach the API server (ENOTFOUND)"] {
        assert!(!T3.server_down(other), "{other}");
    }
}

/// DEV-966: T3 Code knows Claude only as `claudeAgent`.
#[test]
fn a_t3_jobs_claude_provider_is_t3s_claude_agent() {
    let providers = crate::services::provider_registry::ProviderRegistry::builtin();
    assert_eq!(T3.provider_instance(&providers, "claude".to_string()), "claudeAgent");
    assert_eq!(T3.provider_instance(&providers, "codex".to_string()), "codex");
}

#[test]
fn t3_thread_notes_tell_the_agent_its_reporter() {
    let dir = tempfile::tempdir().unwrap();
    let config = ResolvedConfig::from_global(GlobalConfig::default());
    let notes = |reporter| t3_thread_notes(dir.path(), &config, "NONE-1", true, reporter);
    assert!(notes(Some("claude")).contains("Put `LOTAR_DEFAULT_REPORTER=claude` in front of every lotar command"), "{}", notes(Some("claude")));
    assert!(notes(Some("Jane O'Doe")).contains("`LOTAR_DEFAULT_REPORTER='Jane O'\\''Doe'`"), "{}", notes(Some("Jane O'Doe")));
    assert!(notes(None).contains("`LOTAR_DEFAULT_REPORTER=<your agent name>` (`claude`, `codex`)"), "{}", notes(None));
    assert!(!notes(Some("")).contains(REPORTER_VAR), "{}", notes(Some("")));
}

/// DEV-2518: the folder goes on commands for this ticket's repo only; on
/// another repo's ticket it filed strays here.
#[test]
fn t3_thread_notes_name_the_tasks_folder_for_this_ticket() {
    let dir = tempfile::tempdir().unwrap();
    let config = ResolvedConfig::from_global(GlobalConfig::default());
    let notes = t3_thread_notes(dir.path(), &config, "NONE-1", true, Some(""));
    let folder = fs::canonicalize(dir.path()).unwrap();
    let flag = format!("for this ticket and others in its repo, add `--tasks-dir \"{}\"` to the lotar command", folder.display());
    assert!(notes.contains(&flag), "{notes}");
    assert!(notes.contains("For a ticket in another repo, pass that repo's tasks folder instead"), "{notes}");
    assert!(!notes.contains("every lotar command"), "{notes}");
}

/// DEV-1021: an agent command with arguments (`env t3`) keeps them
/// before the subcommand when lotar reads a thread.
#[cfg(unix)]
#[test]
fn thread_show_runs_the_t3_command_with_its_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let t3 = dir.path().join("t3.sh");
    fs::write(&t3, "[ \"$1 $2 $3\" = 'thread show mcp:abc' ] || exit 1\necho '{\"thread\":{\"status\":\"running\"}}'\n").unwrap();
    let cli = T3Cli { program: "/bin/sh".into(), args: vec![t3.to_string_lossy().to_string()], env: Vec::new(), cwd: dir.path().to_path_buf() };
    assert_eq!(t3_thread_show(&cli, "mcp:abc"), Some(serde_json::json!({"status": "running"})));
}

/// DEV-1197: `t3 thread show` that hangs, on a host or here, ends at its
/// limit: the queue worker and a job's start and end wait on it.
#[cfg(unix)]
#[cfg(feature = "machine")]
#[test]
fn a_hung_t3_thread_show_ends_at_its_limit() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let hang = dir.path().join("hang");
    fs::write(&hang, "#!/bin/sh\nexec sleep 600\n").unwrap();
    fs::set_permissions(&hang, fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_SSH", &hang);
        std::env::set_var("LOTAR_TEST_T3_LIMIT_MS", "300");
    }
    let cli = T3Cli { program: hang.clone(), args: Vec::new(), env: Vec::new(), cwd: dir.path().to_path_buf() };
    host::route_thread("thr-host", &crate::services::agent_hosts::Ssh::new("fakehost"));
    let started = std::time::Instant::now();
    assert_eq!(t3_thread_show(&cli, "thr-host"), None);
    assert_eq!(t3_thread_show(&cli, "thr-here"), None);
    assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
}

/// DEV-929: the stop of a thread on an agent host goes over ssh to the
/// host's T3 Code server, as T3 Code's Stop button sends it; a host whose
/// T3 Code doesn't run refuses it and says so.
#[cfg(unix)]
#[cfg(feature = "machine")]
#[test]
fn a_thread_on_a_host_is_stopped_through_its_t3_code_server() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let script = |path: &std::path::Path, text: &str| {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    // The fake ssh: `-L` forwards a local port as ssh does; a command runs
    // here, with the host's T3 Code home and `t3`.
    script(
        &root.join("ssh"),
        &format!(
            r#"#!/bin/sh
local=
while [ $# -gt 0 ]; do
  case "$1" in
    -L) local="$2"; shift 2 ;;
    -o) shift 2 ;;
    -N|-T) shift ;;
    *) break ;;
  esac
done
shift
[ "$1" = "--" ] && shift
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
cmd="$*"
case "$cmd" in "sh -lc "*) cmd="sh -c ${{cmd#sh -lc }}" ;; esac
T3CODE_HOME="{root}/host-t3" PATH="{root}/host-bin:$PATH" exec sh -c "$cmd"
"#,
            root = root.display()
        ),
    );
    fs::create_dir_all(root.join("host-bin")).unwrap();
    script(&root.join("host-bin/t3"), "#!/bin/sh\ncase \"$1 $2 $3\" in 'auth session issue') echo '{\"sessionId\":\"s1\",\"token\":\"secret\"}' ;; esac\n");
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var("LOTAR_SSH", root.join("ssh")) };
    host::route_thread("thread-asked", &crate::services::agent_hosts::Ssh::new("dyson"));

    let refused = T3.stop_host_thread("thread-asked", "a new job of the ticket").expect_err("no T3 Code there").to_string();
    assert!(refused.starts_with("T3 Code's server on dyson isn't running"), "{refused}");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    fs::create_dir_all(root.join("host-t3/userdata")).unwrap();
    fs::write(root.join("host-t3/userdata/server-runtime.json"), serde_json::json!({ "origin": origin }).to_string()).unwrap();
    let server = std::thread::spawn(move || {
        // The forward's own check connects first and sends nothing.
        let mut socket = loop {
            let (stream, _) = listener.accept().unwrap();
            if let Ok(socket) = tungstenite::accept(stream) {
                break socket;
            }
        };
        let request: serde_json::Value = loop {
            if let tungstenite::Message::Text(text) = socket.read().unwrap()
                && text.contains("Request")
            {
                break serde_json::from_str(text.as_str()).unwrap();
            }
        };
        let answer = serde_json::json!({"_tag": "Exit", "requestId": request["id"], "exit": {"_tag": "Success", "value": {}}});
        socket.send(tungstenite::Message::text(answer.to_string())).unwrap();
        let _ = socket.read();
        request
    });
    assert!(T3.stop_host_thread("thread-asked", "a new job of the ticket").is_ok());
    let request = server.join().expect("the stop reached T3 Code on the host");
    assert_eq!((request["payload"]["type"].as_str(), request["payload"]["threadId"].as_str()), (Some("thread.stop"), Some("thread-asked")));
}

/// DEV-710: a t3 job whose thread can't be settled says why in its log instead of ending silently.
#[test]
fn a_t3_job_that_cannot_settle_its_thread_says_why() {
    let config = ResolvedConfig::from_global(GlobalConfig::default());
    let notes = |id: &str, session: Option<&str>| {
        let mut state = unit_job_state(id);
        state.record.runner = AgentRunnerKind::T3.as_str().to_string();
        state.record.session_id = session.map(str::to_string);
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
        settle_t3_thread(id, &config);
        let state = JOB_REGISTRY.lock().unwrap().jobs.remove(id).unwrap();
        state.events.into_iter().filter_map(|event| event.message).collect::<Vec<_>>()
    };
    assert_eq!(notes("job-dev710-no-session", None), vec!["The T3 Code thread was not settled: the job has no harnessmux session.".to_string()]);
    let unreadable = notes("job-dev710-bad-session", Some("bad/name"));
    assert_eq!(unreadable.len(), 1, "{unreadable:?}");
    assert!(unreadable[0].starts_with("The T3 Code thread was not settled: session bad/name can't be read: "), "{unreadable:?}");
}

/// DEV-619: the thread name fills in the ticket's templates once (a title that holds `${{` stays as written);
/// unset or empty, it is `<ID> <title>`.
#[test]
fn a_t3_threads_title_comes_from_thread_name_or_the_ticket() {
    let task = crate::api_types::TaskDTO { title: "Fix ${{ticket.id}}".to_string(), ..sample_task() };
    assert_eq!(t3_thread_title("TEST-1", Some(&task), Some("${{ticket.id}} fix: ${{ticket.title}}")), "TEST-1 fix: Fix ${{ticket.id}}");
    assert_eq!(t3_thread_title("TEST-1", Some(&task), None), "TEST-1 Fix ${{ticket.id}}");
    assert_eq!(t3_thread_title("TEST-1", Some(&task), Some("${{ticket.field:missing}}")), "TEST-1 Fix ${{ticket.id}}");
    assert_eq!(t3_thread_title("TEST-1", None, Some("${{ticket.id}} fix")), "TEST-1");
}
