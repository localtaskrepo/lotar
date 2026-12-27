//! DEV-584: a job that stops on a provider's usage limit pauses until the
//! reset instead of failing: no failure rule runs, its `job_paused` rules
//! do, the ticket keeps its status and assignee, and the job runs again on
//! the same profile after the reset. A shell script stands in for T3's CLI
//! and prints the provider's message as Codex and Claude do; another for
//! claude-agent-acp fails the turn with typed error data (DEV-711).
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use common::fake_t3_code::FakeT3Code;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp, ToSpan, tz::TimeZone};
use lotar::config::types::AgentSession;
use lotar::services::agent_queue_service::AgentQueueService;

const CODEX_LIMIT_2099: &str = "You've hit your usage limit. Upgrade to Pro or try again at Nov 20th, 2099 7:43 PM.";
const CLAUDE_LIMIT: &str = "Claude API rate limit reached. Try again later.";
const NO_NETWORK: &str = "API Error: Can't reach the API server — check your internet or DNS (ENOTFOUND)";

/// `t3 thread start`, which the fake T3 Code server runs for `t3_thread_launch`
/// ([`FakeT3Code`]), counts its runs in `starts`; while that count is at most
/// `limited`'s, it prints `message` to stderr and exits 1, so T3 Code refuses
/// the launch with the provider's message. Otherwise the thread t1 starts and
/// completes, or with a `fail` file the launch fails with it. `thread show`
/// prints `show.json`, or a failed run while `failed` is there, whose error
/// `thread activity` gives: `message`. `auth pairing create` prints a code.
const FAKE_T3: &str = r#"#!/bin/sh
dir=$(dirname "$0")
case "$1 $2" in
  "thread start")
    cat > /dev/null
    echo x >> "$dir/starts"
    if [ "$(wc -l < "$dir/starts")" -le "$(cat "$dir/limited")" ]; then cat "$dir/message" >&2; exit 1; fi
    if [ -f "$dir/fail" ]; then cat "$dir/fail" >&2; exit 1; fi
    echo "Thread t1" >&2 ;;
  "thread send") cat > /dev/null; rm -f "$dir/failed"; echo "Sent." ;;
  "thread show") if [ -f "$dir/failed" ]; then sed 's/"completed"/"failed"/; s/"r1"/"r0"/g' "$dir/show.json"; else cat "$dir/show.json"; fi ;;
  "thread activity") printf '{"items":[{"type":"error","runId":"r0","text":"%s"}]}' "$(cat "$dir/message")" ;;
  "auth pairing") echo '{"credential":"pair-1"}' ;;
  "thread list") echo "[]" ;;
  "auth session") if [ "$3" = issue ]; then echo '{"sessionId":"s1","token":"secret"}'; else echo "Revoked session $4."; fi ;;
esac
"#;

/// An ACP agent on stdio that fails every prompt as claude-agent-acp does on
/// a usage limit: an internal error whose data names the kind and, in
/// `$dir/resets_at` (Unix seconds), the reset. The text names no limit, so
/// only the typed data can pause the job. Each prompt adds a line to
/// `$dir/starts`.
const FAKE_ACP: &str = r#"#!/bin/sh
dir=$(dirname "$0")
respond() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      respond "$id" '{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"agentInfo":{"name":"fake-acp","version":"1.0.0"},"authMethods":[]}' ;;
    *'"method":"session/new"'*) respond "$id" '{"sessionId":"fake-1"}' ;;
    *'"method":"session/prompt"'*)
      echo x >> "$dir/starts"
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"Internal error","data":{"message":"Claude stopped the turn","errorKind":"rate_limit","rateLimit":{"resetsAt":%s}}}}\n' "$id" "$(cat "$dir/resets_at")" ;;
    *'"method":'*) if [ -n "$id" ]; then respond "$id" '{}'; fi ;;
  esac
done
"#;

struct Workspace {
    _fixtures: TestFixtures,
    root: PathBuf,
    t3: PathBuf,
}

impl Drop for Workspace {
    /// Clear the queue and let the worker finish before the fixture goes.
    fn drop(&mut self) {
        let _ = lotar(self).args(["agent", "queue", "flush"]).output();
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            let out = lotar(self).args(["--format", "json", "agent", "queue"]).output().ok();
            let json: serde_json::Value = out.and_then(|out| serde_json::from_slice(&out.stdout).ok()).unwrap_or_default();
            if json["worker_state"] != "active" && json["running_jobs"] == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Ticket TEST-1, assigned to `fixer`, whose t3 turns stop on `message`
/// `limited` times. Rules comment on the job's pause and failure and close
/// the ticket when the job completes.
fn workspace(message: &str, limited: u32) -> Workspace {
    let ws = workspace_on(FAKE_T3, "[agents.t3]\nkind = \"t3\"\n", "    runner: t3\n    provider: codex\n    model: gpt-5.5\n");
    std::fs::write(ws.t3.join("message"), format!("{message}\n")).unwrap();
    std::fs::write(ws.t3.join("limited"), limited.to_string()).unwrap();
    ws
}

/// `fake` as the harnessmux agent `agent` names (its `agents.toml` lines but
/// the command), for the `fixer` profile's `runner` lines.
fn workspace_on(fake: &str, agent: &str, runner: &str) -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let t3 = root.join("t3");
    std::fs::create_dir_all(&t3).unwrap();
    let script = t3.join("t3");
    std::fs::write(&script, fake).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        t3.join("show.json"),
        r#"{"thread":{"threadId":"t1","link":"https://app.t3.codes/threads/env/t1","status":"completed","activeRunId":null,"latestRunId":"r1","pendingRequestCount":0},"messages":[{"role":"assistant","runId":"r1","text":"Fixed."}]}"#,
    )
    .unwrap();
    FakeT3Code::start(&script, &root.join("t3home"), &root);
    let home = root.join("harnessmux");
    std::fs::create_dir_all(home.join("config")).unwrap();
    std::fs::write(home.join("config/agents.toml"), format!("{agent}command = [\"{}\"]\n", script.display())).unwrap();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!("default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, HelpNeeded, Done]\nagents:\n  fixer:\n{runner}"),
    )
    .unwrap();
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Paused\n      on:\n        job_paused:\n          comment: \"paused: ${{agent.runner}}\"\n    - name: Failed\n      on:\n        job_failed:\n          set:\n            status: HelpNeeded\n            assignee: owner\n          comment: \"failed\"\n    - name: Completed\n      on:\n        job_completed:\n          set:\n            status: Done\n",
    )
    .unwrap();
    let ws = Workspace { _fixtures: fixtures, root, t3 };
    assert!(lotar(&ws).args(["add", "Limited job", "--assignee", "fixer"]).status().unwrap().success());
    ws
}

fn lotar(ws: &Workspace) -> Command {
    let mut cmd = queue_lotar(&ws.root, ws.root.join("queue"));
    cmd.env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER")
        .env_remove("LOTAR_AGENT_JOB_ID")
        .env("LOTAR_AGENT_USAGE_LIMIT_WAIT_SECONDS", "2")
        .env("LOTAR_AGENT_PAUSE_RETRY_SECONDS", "1")
        .env("HARNESSMUX_HOME", ws.root.join("harnessmux"))
        .env("T3CODE_HOME", ws.root.join("t3home"));
    cmd
}

fn json(ws: &Workspace, args: &[&str]) -> serde_json::Value {
    let out = lotar(ws).arg("--format").arg("json").args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Start fixer's job on TEST-1.
fn start_job(ws: &Workspace) {
    lotar(ws).succeeds(&["agent", "run", "TEST-1", "Fix it", "--agent", "fixer"]);
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn jobs(ws: &Workspace, status: &str) -> Vec<serde_json::Value> {
    let list = json(ws, &["agent", "list-jobs"]);
    list["jobs"].as_array().unwrap().iter().filter(|job| job["status"] == status).cloned().collect()
}

fn comments(ws: &Workspace) -> Vec<String> {
    let show = json(ws, &["show", "TEST-1"]);
    show["comments"].as_array().map(|comments| comments.iter().filter_map(|c| c["text"].as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn starts(t3: &Path) -> usize {
    std::fs::read_to_string(t3.join("starts")).unwrap_or_default().lines().count()
}

/// A reset 3 days from now, to the minute: the time and Codex's message
/// naming it in the machine's time zone, as Codex prints it.
fn codex_limit_in_3_days() -> (Timestamp, String) {
    let zone = TimeZone::system();
    let at = zone.to_datetime(Timestamp::now()).checked_add(3.days()).unwrap().with().second(0).subsec_nanosecond(0).build().unwrap();
    let message = format!("You've hit your usage limit. Upgrade to Pro or try again at {}.", at.strftime("%b %-d, %Y %-I:%M %p"));
    (zone.to_timestamp(at).unwrap(), message)
}

#[test]
fn codexs_usage_limit_pauses_the_job_until_the_reset_it_names() {
    let (reset, message) = codex_limit_in_3_days();
    let ws = workspace(&message, 1);
    start_job(&ws);
    wait_for("the job to pause", || !jobs(&ws, "paused").is_empty());
    let paused = jobs(&ws, "paused").remove(0);
    let resumes_at = paused["resumes_at"].as_str().unwrap_or_default().to_string();
    assert_eq!(resumes_at.parse::<Timestamp>().ok(), Some(reset), "it runs again at the reset Codex names: {paused}");
    let summary = paused["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("Paused, not failed: codex hit its usage limit") && summary.contains("@fixer"), "{summary}");
    assert!(jobs(&ws, "failed").is_empty(), "no job failed");

    let show = json(&ws, &["show", "TEST-1"]);
    assert_eq!((&show["status"], &show["assignee"]), (&"Todo".into(), &"fixer".into()), "the ticket keeps its status and assignee: {show}");
    wait_for("the job_paused rule's comment", || comments(&ws).iter().any(|text| text == "paused: t3"));
    assert!(!comments(&ws).iter().any(|text| text == "failed"), "no failure rule ran: {:?}", comments(&ws));

    let queue = json(&ws, &["agent", "queue"]);
    let entry = &queue["pending"][0];
    assert_eq!((&entry["ticket_id"], &entry["agent"]), (&"TEST-1".into(), &"fixer".into()), "its retry is queued on the same profile: {queue}");
    assert_eq!(entry["not_before"].as_str(), Some(resumes_at.as_str()), "{queue}");
    assert!(queue["reason"].as_str().is_some_and(|reason| reason.contains("usage limit")), "{queue}");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(starts(&ws.t3), 1, "the retry waits for the reset");

    let text = lotar(&ws).args(["agent", "list-jobs"]).output().unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains(&format!("paused (until {resumes_at})")), "{text}");

    // `lotar usage` has the limit as Codex's reading (DEV-862): T3 Code reports no windows.
    let usage = json(&ws, &["usage"]);
    let reading = &usage["readings"][0];
    assert_eq!((&reading["provider"], &reading["status"], &reading["window"]), (&"codex".into(), &"rejected".into(), &serde_json::Value::Null), "{usage}");
    assert_eq!(reading["resets_at"].as_str().and_then(|at| at.parse::<Timestamp>().ok()), Some(reset), "{usage}");
    assert_eq!(usage["readings"].as_array().map(Vec::len), Some(1), "{usage}");
}

/// `lotar usage` needs no tasks directory: no file is an empty list, a
/// broken one an error that names it (DEV-862).
#[test]
fn lotar_usage_lists_the_readings_from_any_directory() {
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue");
    let usage = |args: &[&str]| Command::new(common::lotar_bin()).current_dir(dir.path()).env("LOTAR_AGENT_QUEUE_DIR", &queue).args(args).output().unwrap();
    let empty = usage(&["--format", "json", "usage"]);
    assert!(empty.status.success(), "{empty:?}");
    let empty: serde_json::Value = serde_json::from_slice(&empty.stdout).unwrap();
    assert_eq!(empty["readings"], serde_json::json!([]), "{empty}");
    assert!(!dir.path().join(".tasks").exists(), "it creates no tasks directory");

    std::fs::create_dir_all(&queue).unwrap();
    std::fs::write(
        queue.join("usage.json"),
        r#"{"readings":[{"provider":"claude","account":null,"window":"seven_day","status":"allowed_warning","used_percent":26.0,"resets_at":"2099-12-01T16:00:00.000Z","read_at":"2026-11-25T12:00:00Z","job_id":"j1"}]}"#,
    )
    .unwrap();
    let text = usage(&["usage"]);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("PROVIDER") && text.contains("seven_day  26%   allowed_warning  2099-12-01T16:00:00.000Z"), "{text}");

    std::fs::write(queue.join("usage.json"), "not json").unwrap();
    let broken = usage(&["usage"]);
    assert!(!broken.status.success() && String::from_utf8_lossy(&broken.stderr).contains("usage.json"), "{broken:?}");
}

/// A reading whose reset has passed says nothing about the window now: the
/// table shows it as not read, while JSON and `--history` keep what was read
/// (DEV-2008).
#[test]
fn dev2008_lotar_usage_shows_a_window_that_reset_as_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue");
    std::fs::create_dir_all(&queue).unwrap();
    let usage = |args: &[&str]| {
        let out = Command::new(common::lotar_bin()).current_dir(dir.path()).env("LOTAR_AGENT_QUEUE_DIR", &queue).args(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let (passed, ahead, read) = ("2026-12-04T02:24:33Z", "2099-12-04T02:24:33Z", "2026-12-04T01:59:33Z");
    // Provider, status, used %, reset; then the used % and status the table shows.
    let cases = [
        ("a-rejected", "rejected", Some(100.0), Some(passed), "-", "not read"),
        ("b-allowed", "allowed", Some(40.0), Some(passed), "-", "not read"),
        ("c-warning", "allowed_warning", None, Some(passed), "-", "not read"),
        ("d-ahead", "rejected", Some(100.0), Some(ahead), "100%", "rejected"),
        ("e-no-reset", "rejected", Some(100.0), None, "100%", "rejected"),
        ("f-no-date", "allowed", Some(40.0), Some("soon"), "40%", "allowed"),
    ];
    let readings = cases.map(|(provider, status, used, resets_at, ..)| {
        serde_json::json!({
            "provider": provider, "account": null, "window": "five_hour", "status": status,
            "used_percent": used, "resets_at": resets_at, "read_at": read, "job_id": null
        })
    });
    std::fs::write(queue.join("usage.json"), serde_json::json!({ "readings": readings }).to_string()).unwrap();
    std::fs::write(queue.join("usage-readings.jsonl"), readings.each_ref().map(|reading| format!("{reading}\n")).concat()).unwrap();

    // Each line's cells, apart by the two spaces between columns.
    let rows = |text: &str| -> Vec<Vec<String>> {
        text.lines().skip(1).map(|line| line.split("  ").map(str::trim).filter(|cell| !cell.is_empty()).map(str::to_string).collect()).collect()
    };
    let shown = cases.map(|(provider, _, _, resets_at, used, status)| [provider, "-", "five_hour", used, status, resets_at.unwrap_or("-"), read]);
    assert_eq!(rows(&usage(&["usage"])), shown);

    let stored = cases.map(|(provider, status, used, resets_at, ..)| {
        let used = used.map_or_else(|| "-".to_string(), |used| format!("{used}%"));
        [provider, "-", "five_hour", &used, status, resets_at.unwrap_or("-"), read].map(str::to_string)
    });
    assert_eq!(rows(&usage(&["usage", "--history"])), stored);
    for args in [&["usage", "--format", "json"][..], &["usage", "--history", "--format", "json"]] {
        let json: serde_json::Value = serde_json::from_str(&usage(args)).unwrap();
        assert_eq!(json["readings"], serde_json::json!(readings), "{args:?}");
    }
}

/// `lotar usage --history` lists each stored change, filtered by provider
/// and time (DEV-1456).
#[test]
fn dev1456_lotar_usage_history_filters_the_stored_readings() {
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue");
    let usage = |args: &[&str]| Command::new(common::lotar_bin()).current_dir(dir.path()).env("LOTAR_AGENT_QUEUE_DIR", &queue).args(args).output().unwrap();
    let empty = usage(&["usage", "--history", "--format", "json"]);
    assert!(empty.status.success(), "{empty:?}");
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&empty.stdout).unwrap()["readings"], serde_json::json!([]));

    std::fs::create_dir_all(&queue).unwrap();
    let line = |provider: &str, used: u32, read_at: &str| {
        format!(
            r#"{{"provider":"{provider}","account":null,"window":"seven_day","status":"allowed","used_percent":{used}.0,"resets_at":"2026-12-20T00:00:00Z","read_at":"{read_at}","job_id":null}}"#
        )
    };
    let lines = [line("antigravity", 4, "2026-12-17T10:00:00Z"), line("codex", 30, "2026-12-18T09:00:00Z"), line("antigravity", 5, "2026-12-18T11:00:00Z")];
    std::fs::write(queue.join("usage-readings.jsonl"), lines.join("\n") + "\n").unwrap();

    let out = usage(&["usage", "--history", "--provider", "antigravity", "--since", "2026-12-18", "--format", "json"]);
    assert!(out.status.success(), "{out:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let readings = parsed["readings"].as_array().unwrap();
    assert_eq!(readings.len(), 1, "{parsed}");
    assert_eq!((&readings[0]["provider"], &readings[0]["used_percent"]), (&"antigravity".into(), &serde_json::json!(5.0)), "{parsed}");
    assert!(parsed["file"].as_str().is_some_and(|file| file.ends_with("usage-readings.jsonl")), "{parsed}");

    let text = usage(&["usage", "--history"]);
    let text = String::from_utf8_lossy(&text.stdout);
    assert_eq!(text.lines().count(), 4, "a header and three readings, oldest first: {text}");

    let bad = usage(&["usage", "--history", "--since", "yesterday"]);
    assert!(!bad.status.success() && String::from_utf8_lossy(&bad.stderr).contains("yesterday"), "{bad:?}");
    let without = usage(&["usage", "--provider", "codex"]);
    assert!(!without.status.success(), "--provider needs --history: {without:?}");
}

#[cfg(unix)]
#[test]
fn lotar_usage_refresh_records_antigravity_windows_from_agy_json() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue");
    let fake_agy = dir.path().join("fake-agy");
    std::fs::write(
        &fake_agy,
        r#"#!/bin/sh
cat <<'JSON'
{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.95,"reset_time":"2026-12-10T20:20:12Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-04T01:20:12Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}
JSON
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

    let out = Command::new(common::lotar_bin())
        .current_dir(dir.path())
        .env("LOTAR_AGENT_QUEUE_DIR", &queue)
        .env("LOTAR_AGY_BIN", &fake_agy)
        .args(["--format", "json", "usage", "--refresh"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let readings = parsed["readings"].as_array().unwrap();
    assert_eq!(readings.len(), 2, "{parsed}");
    assert_eq!(
        (&readings[0]["provider"], &readings[0]["window"], &readings[0]["used_percent"]),
        (&"antigravity".into(), &"five_hour".into(), &serde_json::json!(20.0))
    );
    assert_eq!(
        (&readings[1]["provider"], &readings[1]["window"], &readings[1]["used_percent"]),
        (&"antigravity".into(), &"seven_day".into(), &serde_json::json!(5.0))
    );
}

#[cfg(unix)]
#[test]
fn lotar_usage_refresh_prints_error_and_shows_rest_when_agy_fails() {
    let dir = tempfile::tempdir().unwrap();
    let queue = dir.path().join("queue");
    std::fs::create_dir_all(&queue).unwrap();
    std::fs::write(
        queue.join("usage.json"),
        r#"{"readings":[{"provider":"claude","account":null,"window":"seven_day","status":"allowed_warning","used_percent":26.0,"resets_at":"2099-12-01T16:00:00.000Z","read_at":"2026-11-25T12:00:00Z","job_id":"j1"}]}"#,
    )
    .unwrap();
    let fake_agy = dir.path().join("fake-agy-fail");
    std::fs::write(&fake_agy, "#!/bin/sh\necho 'agy backend offline' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

    let text = Command::new(common::lotar_bin())
        .current_dir(dir.path())
        .env("LOTAR_AGENT_QUEUE_DIR", &queue)
        .env("LOTAR_AGY_BIN", &fake_agy)
        .args(["usage", "--refresh"])
        .output()
        .unwrap();
    assert!(text.status.success(), "{text:?}");
    let stdout = String::from_utf8_lossy(&text.stdout);
    let stderr = String::from_utf8_lossy(&text.stderr);
    assert!(stderr.contains("agy backend offline"), "expected refresh error on stderr: {stderr}");
    assert!(stdout.contains("PROVIDER") && stdout.contains("claude") && stdout.contains("26%"), "expected saved table on stdout: {stdout}");

    let json_out = Command::new(common::lotar_bin())
        .current_dir(dir.path())
        .env("LOTAR_AGENT_QUEUE_DIR", &queue)
        .env("LOTAR_AGY_BIN", &fake_agy)
        .args(["--format", "json", "usage", "--refresh"])
        .output()
        .unwrap();
    assert!(json_out.status.success(), "{json_out:?}");
    let parsed: serde_json::Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(parsed["readings"][0]["provider"], "claude", "{parsed}");
}

#[cfg(unix)]
#[test]
fn antigravity_pause_probes_agy_once_and_picks_latest_rejected_reset_in_its_group() {
    const FAKE_AGY_ACP: &str = r#"#!/bin/sh
dir=$(dirname "$0")
respond() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      respond "$id" '{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"agentInfo":{"name":"fake-agy","version":"1.0.0"},"authMethods":[]}' ;;
    *'"method":"session/new"'*) respond "$id" '{"sessionId":"agy-1"}' ;;
    *'"method":"session/prompt"'*)
      echo x >> "$dir/starts"
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"RESOURCE_EXHAUSTED: Model quota exhausted."}}\n' "$id" ;;
    *'"method":'*) if [ -n "$id" ]; then respond "$id" '{}'; fi ;;
  esac
done
"#;
    let ws = workspace_on(FAKE_AGY_ACP, "[agents.antigravity]\n", "    runner: antigravity\n    model: gemini-4-neon-high\n");
    let now = Timestamp::now().as_second();
    let in_1h = Timestamp::from_second(now + 3600).unwrap();
    let in_4h = Timestamp::from_second(now + 4 * 3600).unwrap();
    let in_6h = Timestamp::from_second(now + 6 * 3600).unwrap();
    let fake_agy = ws.root.join("fake-agy-usage");
    let probes = ws.root.join("agy-probes");
    std::fs::write(
        &fake_agy,
        format!(
            r#"#!/bin/sh
echo x >> "{probes}"
cat <<'JSON'
{{"status":"SUCCESS","command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","buckets":[{{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.09,"reset_time":"{in_1h}"}},{{"id":"gemini-5h","window":"5h","remaining_fraction":0.0,"reset_time":"{in_4h}"}}]}},{{"name":"Claude and GPT models","buckets":[{{"id":"3p-5h","window":"5h","remaining_fraction":0.0,"reset_time":"{in_6h}"}}]}}]}}}}}}
JSON
"#,
            probes = probes.display(),
            in_1h = in_1h,
            in_4h = in_4h,
            in_6h = in_6h,
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

    let status = lotar(&ws).env("LOTAR_AGY_BIN", &fake_agy).args(["agent", "run", "TEST-1", "Fix it", "--agent", "fixer"]).status().unwrap();
    assert!(status.success());
    wait_for("the job to pause", || !jobs(&ws, "paused").is_empty());
    let paused = jobs(&ws, "paused").remove(0);
    let resumes_at = paused["resumes_at"].as_str().unwrap_or_default().parse::<Timestamp>().ok();
    assert_eq!(resumes_at, Some(in_4h), "must pick rejected gemini-5h (4h), not 91% weekly (1h) or 3p-5h (6h): {paused}");
    let probe_count = std::fs::read_to_string(&probes).unwrap_or_default().lines().count();
    assert_eq!(probe_count, 1, "agy usage --json must be probed once per paused job, not twice");
}

/// DEV-1032: agy 1.5.23 sends a third-party quota limit as an ordinary reply with `stopReason: end_turn`.
/// harnessmux turns it into a `rate_limited` failure with `resets_at` from `Resets in 3h51m10s.`, and lotar
/// pauses the job until then under provider `antigravity-3p` (summary, usage reading, and `${{agent.provider}}`).
#[test]
fn antigravity_recorded_third_party_quota_reply_pauses_under_antigravity_3p() {
    const FAKE_AGY_3P_LIMIT: &str = r#"#!/bin/sh
respond() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      respond "$id" '{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.23"},"authMethods":[]}' ;;
    *'"method":"session/new"'*)
      respond "$id" '{"sessionId":"agy-3p-1","configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"claude-sonnet-5-5","options":[{"value":"claude-sonnet-5-5","name":"Claude Sonnet 5.5"}]},{"id":"thought_level","name":"Thinking Level","category":"thought_level","type":"select","currentValue":"low","options":[{"value":"low","name":"Low"}]},{"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"default","options":[{"value":"default","name":"Default"}]}]}' ;;
    *'"method":"session/set_config_option"'*)
      respond "$id" '{"configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"claude-sonnet-5-5","options":[{"value":"claude-sonnet-5-5","name":"Claude Sonnet 5.5"}]},{"id":"thought_level","name":"Thinking Level","category":"thought_level","type":"select","currentValue":"low","options":[{"value":"low","name":"Low"}]},{"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"default","options":[{"value":"default","name":"Default"}]}]}' ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-3p-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"\\n⚠ Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 3h51m10s.\\n"}}}}\n'
      respond "$id" '{"stopReason":"end_turn"}' ;;
    *'"method":'*) if [ -n "$id" ]; then respond "$id" '{}'; fi ;;
  esac
done
"#;
    let ws = workspace_on(FAKE_AGY_3P_LIMIT, "[agents.antigravity]\n", "    runner: antigravity\n    model: claude-sonnet-5-5-low\n");
    std::fs::write(
        ws._fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Paused\n      on:\n        job_paused:\n          comment: \"paused: ${{agent.provider}}\"\n    - name: Failed\n      on:\n        job_failed:\n          set:\n            status: HelpNeeded\n          comment: \"failed\"\n",
    )
    .unwrap();
    let before = Timestamp::now().as_second();
    // Point LOTAR_AGY_BIN at /usr/bin/false so the reset time must come from the reply text, not `agy usage --json`.
    let status = lotar(&ws).env("LOTAR_AGY_BIN", "/usr/bin/false").args(["agent", "run", "TEST-1", "Fix it", "--agent", "fixer"]).status().unwrap();
    assert!(status.success());
    wait_for("the job to pause", || !jobs(&ws, "paused").is_empty());
    let after = Timestamp::now().as_second();
    let paused = jobs(&ws, "paused").remove(0);
    let resumes_at = paused["resumes_at"].as_str().unwrap_or_default().parse::<Timestamp>().expect("resumes_at");
    let delta = 3 * 3600 + 51 * 60 + 10;
    assert!(
        (before + delta..=after + delta + 2).contains(&resumes_at.as_second()),
        "resumes_at {resumes_at} should be ~3h51m10s from now ({before}..{after}): {paused}"
    );
    let summary = paused["summary"].as_str().unwrap_or_default();
    assert!(
        summary.contains("antigravity-3p hit its usage limit") && summary.contains("Third-party quota reached") && summary.contains("after the reset"),
        "{summary}"
    );
    assert!(jobs(&ws, "failed").is_empty(), "no job failed");
    wait_for("the job_paused rule's comment", || comments(&ws).iter().any(|text| text == "paused: antigravity-3p"));
    let usage = json(&ws, &["usage"]);
    let readings = usage["readings"].as_array().expect("usage readings");
    let rejected = readings.iter().find(|r| r["provider"] == "antigravity-3p" && r["status"] == "rejected").expect("antigravity-3p rejected reading");
    let recorded_reset = rejected["resets_at"].as_str().unwrap_or_default().parse::<Timestamp>().expect("recorded resets_at");
    assert_eq!(recorded_reset, resumes_at, "{rejected}");
}

/// A reset more than 7 days away isn't believed (DEV-770): the job waits the
/// default, its note names the ignored time, and its retry completes.
#[test]
fn a_reset_more_than_7_days_away_waits_the_default_and_says_so() {
    let ws = workspace(CODEX_LIMIT_2099, 1);
    start_job(&ws);
    wait_for("the job to pause", || !jobs(&ws, "paused").is_empty());
    let paused = jobs(&ws, "paused").remove(0);
    let resumes_at = paused["resumes_at"].as_str().unwrap_or_default().parse::<Timestamp>().unwrap();
    assert!(resumes_at < Timestamp::now().saturating_add(1.hour()).unwrap(), "it waits the default, not until 2099: {paused}");
    let summary = paused["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("after the default wait (ignored the named reset 2099-11-2") && summary.contains("more than 7 days away)"), "{summary}");
    wait_for("the retry to complete", || !jobs(&ws, "completed").is_empty());
    assert_eq!(starts(&ws.t3), 2);
}

/// A limit with no reset time waits the default; a retry that hits it again
/// pauses again, and the one after the reset completes as the job would have.
#[test]
fn claudes_rate_limit_waits_the_default_and_pauses_again_until_a_retry_completes() {
    let ws = workspace(CLAUDE_LIMIT, 2);
    start_job(&ws);
    wait_for("the job to complete", || !jobs(&ws, "completed").is_empty());
    assert_eq!(jobs(&ws, "paused").len(), 2, "both limited runs paused");
    assert!(jobs(&ws, "failed").is_empty(), "no job failed");
    assert_eq!(starts(&ws.t3), 3);
    let comments = comments(&ws);
    assert_eq!(
        comments.iter().filter(|text| *text == "paused: t3").count(),
        1,
        "the second pause repeats the rule's comment, which is written once a day (DEV-1025): {comments:?}"
    );
    assert!(!comments.iter().any(|text| text == "failed"), "{comments:?}");
    wait_for("the completed job's rule", || json(&ws, &["show", "TEST-1"])["status"] == "Done");
}

/// Only the runner's failure report names a limit: a job that fails for
/// another reason while its agent talked about a rate limit fails, and its
/// failure rules run.
#[test]
fn an_agent_that_only_talks_about_a_rate_limit_fails() {
    let ws = workspace(CLAUDE_LIMIT, 0);
    std::fs::write(
        ws.t3.join("show.json"),
        r#"{"thread":{"threadId":"t1","link":"https://app.t3.codes/threads/env/t1","status":"failed","activeRunId":null,"latestRunId":"r1","pendingRequestCount":0},"messages":[{"role":"assistant","runId":"r1","text":"I checked the rate limit code: too many requests, try again at 5pm."}]}"#,
    )
    .unwrap();
    std::fs::write(ws.t3.join("fail"), "error: the tests fail\n").unwrap();
    start_job(&ws);
    wait_for("the job to fail", || !jobs(&ws, "failed").is_empty());
    assert!(jobs(&ws, "paused").is_empty(), "nothing paused");
    wait_for("the job_failed rule", || json(&ws, &["show", "TEST-1"])["status"] == "HelpNeeded");
    wait_for("the job_failed rule's comment", || comments(&ws).iter().any(|text| text == "failed"));
    assert!(!comments(&ws).iter().any(|text| text.starts_with("paused")), "{:?}", comments(&ws));
}

/// harnessmux 0.2.0 types the failure (DEV-711): a rate limit the agent's
/// error data names pauses the job until its `resetsAt`, though the text
/// names no limit.
#[test]
fn a_typed_rate_limit_pauses_the_job_until_its_resets_at() {
    let ws = workspace_on(FAKE_ACP, "[agents.claude]\n", "    runner: claude\n");
    let reset = Timestamp::from_second(Timestamp::now().as_second() + 3 * 24 * 3600).unwrap();
    std::fs::write(ws.t3.join("resets_at"), reset.as_second().to_string()).unwrap();
    start_job(&ws);
    wait_for("the job to pause", || !jobs(&ws, "paused").is_empty());
    let paused = jobs(&ws, "paused").remove(0);
    let resumes_at = paused["resumes_at"].as_str().unwrap_or_default().to_string();
    assert_eq!(resumes_at.parse::<Timestamp>().ok(), Some(reset), "it runs again at the reset the error data names: {paused}");
    let summary = paused["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("hit its usage limit (Claude stopped the turn)") && summary.contains("after the reset"), "{summary}");
    assert!(jobs(&ws, "failed").is_empty(), "no job failed");
    let queue = json(&ws, &["agent", "queue"]);
    assert_eq!(queue["pending"][0]["not_before"].as_str(), Some(resumes_at.as_str()), "{queue}");
    wait_for("the job_paused rule's comment", || comments(&ws).iter().any(|text| text == "paused: claude"));
    assert!(!comments(&ws).iter().any(|text| text == "failed"), "no failure rule ran: {:?}", comments(&ws));
    assert_eq!(starts(&ws.t3), 1, "the retry waits for the reset");
    // DEV-1451: the paused job's process lets go of its session, so its usage fallback, started by another process
    // (`lotar serve` and the queue worker), doesn't fail with "the session ... is in use by process".
    let sessions = ws.root.join("harnessmux/state/sessions");
    let records: Vec<serde_json::Value> = std::fs::read_dir(&sessions)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap())
        .collect();
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(records[0]["owner_pid"].is_null(), "no process owns the paused job's session: {}", records[0]);
}

/// DEV-986 with DEV-963: a headless codex review held for a week runs on its claude fallback; when claude's limit
/// stops it, the retry takes the profile's usual codex route, with no `not_before`, and keeps off claude until claude's
/// reset. Under the week's codex hold it waits rather than start codex or claude again.
#[test]
fn a_headless_reviews_fallback_that_hits_its_limit_retries_on_the_usual_route() {
    let ws = workspace_on(
        FAKE_ACP,
        "[agents.claude]\n",
        "    runner: codex\n    model: gpt-5.5\n  reviewer:\n    runner: codex\n    model: gpt-5.5\n    usage_fallback:\n      provider: claude\n      model: opus\n",
    );
    let week = Timestamp::now().saturating_add(SignedDuration::from_hours(24 * 7)).unwrap().to_string();
    assert!(lotar(&ws).args(["agent", "queue", "hold", "codex", "--until", &week]).status().unwrap().success());
    let reset = Timestamp::from_second(Timestamp::now().as_second() + 3 * 3600).unwrap();
    std::fs::write(ws.t3.join("resets_at"), reset.as_second().to_string()).unwrap();
    let out = lotar(&ws).args(["agent", "run", "TEST-1", "Review it", "--agent", "reviewer"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    wait_for("the fallback job to pause", || !jobs(&ws, "paused").is_empty());
    let paused = jobs(&ws, "paused").remove(0);
    assert_eq!(paused["runner"].as_str(), Some("claude"), "it ran on the claude fallback: {paused}");

    let _queue = common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", ws.root.join("queue").to_str().unwrap());
    let retry = AgentQueueService::list_pending(&ws.root.join(".tasks")).unwrap().remove(0);
    assert_eq!((retry.provider.as_deref(), retry.model.as_deref()), (None, None), "the retry takes the usual route, not claude: {retry:?}");
    assert_eq!(retry.session, Some(AgentSession::Fresh), "{retry:?}");
    assert!(retry.not_before.is_none(), "it waits for codex's hold, not claude's reset: {retry:?}");
    assert_eq!(retry.fallback_not_before.as_deref().and_then(|at| at.parse::<Timestamp>().ok()), Some(reset), "{retry:?}");
    let queue = json(&ws, &["agent", "queue"]);
    assert!(queue["pending"][0]["waits_for"].as_str().is_some_and(|reason| reason.contains("codex usage hold")), "{queue}");
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(starts(&ws.t3), 1, "neither codex nor claude starts while both wait");
}

/// DEV-1839: a headless review of a Codex fix runs on Claude, its usage fallback (`avoid_author`), whose limit stops it:
/// the reading, the note and the retry's wait are Claude's, none Codex's, and the retry doesn't go to Codex.
#[test]
fn a_limit_on_the_avoid_author_fallback_is_not_the_authors() {
    let ws = workspace_on(
        FAKE_ACP,
        "[agents.claude]\n",
        "    runner: codex\n    model: gpt-5.5\n  reviewer:\n    runner: codex\n    model: gpt-5.5\n    avoid_author: [codex]\n    usage_fallback:\n      provider: claude\n      model: opus\n",
    );
    let ticket = ws.root.join(".tasks/TEST/1.yml");
    std::fs::write(&ticket, format!("{}\nfix_provider: codex\n", std::fs::read_to_string(&ticket).unwrap().trim_end())).unwrap();
    let reset = Timestamp::from_second(Timestamp::now().as_second() + 3 * 3600).unwrap();
    std::fs::write(ws.t3.join("resets_at"), reset.as_second().to_string()).unwrap();
    lotar(&ws).succeeds(&["agent", "run", "TEST-1", "Review it", "--agent", "reviewer"]);
    wait_for("the review to pause", || !jobs(&ws, "paused").is_empty());
    let paused = jobs(&ws, "paused").remove(0);
    assert_eq!(paused["runner"].as_str(), Some("claude"), "{paused}");
    assert!(paused["summary"].as_str().is_some_and(|note| note.contains("claude, this job's usage fallback, hit its usage limit")), "{paused}");
    let usage = json(&ws, &["usage"]);
    let limited: Vec<_> =
        usage["readings"].as_array().unwrap().iter().filter(|reading| reading["status"] == "rejected").map(|reading| &reading["provider"]).collect();
    assert_eq!(limited, ["claude"], "{usage}");

    let entry = json(&ws, &["agent", "queue"])["pending"][0].clone();
    assert_eq!(entry["not_before"].as_str().and_then(|at| at.parse::<Timestamp>().ok()), Some(reset), "{entry}");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(starts(&ws.t3), 1, "the retry waits for Claude's reset");
}

/// DEV-832: T3 Code resumes each thread it paused on a usage limit after the
/// reset, so a retry that started its own thread ran beside the paused one
/// in the same worktree. A t3 job's retry continues the paused job's thread,
/// also past `continue_within_minutes`: no second thread starts.
#[test]
fn a_t3_jobs_retry_after_a_usage_limit_continues_the_paused_thread() {
    // The limited run fails in its thread t1.
    let limited_thread = FAKE_T3.replace(r#"cat "$dir/message" >&2; exit 1; fi"#, r#"touch "$dir/failed"; echo "Thread t1" >&2; exit 0; fi"#);
    let ws = workspace_on(
        &limited_thread,
        "[agents.t3]\nkind = \"t3\"\n",
        "    runner: t3\n    provider: codex\n    model: gpt-5.5\n    session: continue\n    continue_within_minutes: 0\n",
    );
    std::fs::write(ws.t3.join("message"), format!("{CLAUDE_LIMIT}\n")).unwrap();
    std::fs::write(ws.t3.join("limited"), "1").unwrap();
    start_job(&ws);
    wait_for("the retry to end", || {
        let list = json(&ws, &["agent", "list-jobs"]);
        list["jobs"].as_array().unwrap().iter().any(|job| job["status"] == "completed" || job["status"] == "failed")
    });
    assert_eq!(jobs(&ws, "paused").len(), 1, "the first run paused");
    assert_eq!(starts(&ws.t3), 1, "the retry started no second thread");
    let retry = json(&ws, &["agent", "list-jobs"])["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["status"] != "paused")
        .and_then(|job| job["id"].as_str().map(str::to_string))
        .unwrap();
    let log = lotar(&ws).args(["agent", "logs", &retry]).output().unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    assert!(log.contains("this job retries one paused on a usage limit, in the same T3 Code thread"), "{log}");
}

/// An expired login (DEV-835): T3's turn fails on "Claude could not
/// authenticate" twice. Each job pauses instead of failing, no failure rule
/// runs, the ticket keeps its status and assignee, and only the job that
/// opened the login pause matches `job: { pause: auth }`, the owner's one
/// notice. The retry after the pause's interval completes and ends it.
#[test]
fn an_expired_login_pauses_the_job_with_one_notice_until_a_retry_completes() {
    let ws = workspace_on(FAKE_T3, "[agents.t3]\nkind = \"t3\"\n", "    runner: t3\n    provider: claude\n    model: opus\n");
    std::fs::write(ws.t3.join("message"), "Provider error: Claude could not authenticate. Run claude auth login.\n").unwrap();
    std::fs::write(ws.t3.join("limited"), "2").unwrap();
    std::fs::write(
        ws._fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Paused\n      on:\n        job_paused:\n          comment: \"paused: ${{agent.runner}}\"\n    - name: Sign in\n      when:\n        job: { pause: auth }\n      on:\n        job_paused:\n          comment: \"sign in to ${{agent.provider}}\"\n    - name: Failed\n      on:\n        job_failed:\n          set:\n            status: HelpNeeded\n            assignee: owner\n          comment: \"failed\"\n    - name: Completed\n      on:\n        job_completed:\n          set:\n            status: Done\n",
    )
    .unwrap();
    start_job(&ws);
    wait_for("the job to pause", || !jobs(&ws, "paused").is_empty());
    let paused = jobs(&ws, "paused").remove(0);
    let summary = paused["summary"].as_str().unwrap_or_default();
    assert!(summary.starts_with("Paused, not failed: the claude login fails (") && summary.contains("Claude could not authenticate"), "{summary}");
    let show = json(&ws, &["show", "TEST-1"]);
    assert_eq!((&show["status"], &show["assignee"]), (&"Todo".into(), &"fixer".into()), "the ticket keeps its status and assignee: {show}");

    wait_for("the job to complete", || !jobs(&ws, "completed").is_empty());
    assert_eq!(jobs(&ws, "paused").len(), 2, "both runs on the expired login paused");
    assert!(jobs(&ws, "failed").is_empty(), "no job failed");
    assert_eq!(starts(&ws.t3), 3);
    wait_for("the completed job's rule", || json(&ws, &["show", "TEST-1"])["status"] == "Done");
    let comments = comments(&ws);
    assert_eq!(
        comments.iter().filter(|text| *text == "paused: t3").count(),
        1,
        "the second pause repeats the rule's comment, which is written once a day (DEV-1025): {comments:?}"
    );
    assert_eq!(comments.iter().filter(|text| *text == "sign in to claude").count(), 1, "one notice, from the job that opened the pause: {comments:?}");
    assert!(!comments.iter().any(|text| text == "failed"), "no failure rule ran: {comments:?}");
    let queue = json(&ws, &["agent", "queue"]);
    assert_eq!(queue["pauses"], serde_json::json!([]), "the retry that completed ended the pause: {queue}");
}

/// A network outage (DEV-1862): T3's turns can't reach the provider's API. A
/// fix and a triage job pause instead of failing, no failure rule runs, and
/// their tickets keep their status, assignee and tags. A job started during
/// the outage waits. Once a try gets through, all run on their own profiles.
#[test]
fn a_network_outage_pauses_fix_and_triage_jobs_until_a_try_reaches_the_provider() {
    let provider = "    provider: claude\n    model: opus\n";
    let ws = workspace_on(
        FAKE_T3,
        "[agents.t3]\nkind = \"t3\"\n",
        &format!("    runner: t3\n{provider}  triage:\n    runner: t3\n{provider}    permissions: read-only\n"),
    );
    // The failed tries also count for the provider's health hold (DEV-1860), which would hold the last jobs for its own time.
    lotar(&ws).succeeds(&["config", "set", "agent.provider_health.failures", "0"]);
    lotar(&ws).succeeds(&["add", "Triage job", "--assignee", "triage", "--tag", "question"]);
    lotar(&ws).succeeds(&["add", "Later job", "--assignee", "fixer"]);
    std::fs::write(ws.t3.join("message"), format!("{NO_NETWORK}\n")).unwrap();
    std::fs::write(ws.t3.join("limited"), "1000").unwrap();

    // Each job meets the outage by itself: the first opens the pause, and a try of it lets the second run into it.
    lotar(&ws).succeeds(&["agent", "run", "TEST-2", "Triage it", "--agent", "triage"]);
    wait_for("the triage job to pause", || !jobs(&ws, "paused").is_empty());
    start_job(&ws);
    let paused_on = |ticket: &str| jobs(&ws, "paused").into_iter().find(|job| job["ticket_id"] == ticket);
    let summary = paused_on("TEST-2").unwrap()["summary"].as_str().unwrap_or_default().to_string();
    assert!(summary.starts_with("Paused, not failed: the claude API can't be reached (") && summary.contains(NO_NETWORK), "{summary}");
    let queue = json(&ws, &["agent", "queue"]);
    assert_eq!((&queue["pauses"][0]["reason"], &queue["pauses"][0]["provider"]), (&"network".into(), &"claude".into()), "{queue}");
    lotar(&ws).succeeds(&["agent", "run", "TEST-3", "Fix it", "--agent", "fixer"]);
    let tried = starts(&ws.t3);
    wait_for("two more tries", || starts(&ws.t3) >= tried + 2);
    assert!(paused_on("TEST-3").is_none(), "a new start waits behind the paused jobs' retries");
    assert!(jobs(&ws, "failed").is_empty() && jobs(&ws, "completed").is_empty(), "no job failed");
    for (ticket, assignee) in [("TEST-1", "fixer"), ("TEST-2", "triage")] {
        let show = json(&ws, &["show", ticket]);
        assert_eq!((&show["status"], &show["assignee"]), (&"Todo".into(), &assignee.into()), "the ticket keeps its status and assignee: {show}");
    }
    assert_eq!(json(&ws, &["show", "TEST-2"])["tags"], serde_json::json!(["question"]));

    // The network is back: the next try completes, which starts the rest.
    std::fs::write(ws.t3.join("limited"), "0").unwrap();
    wait_for("every job to complete", || jobs(&ws, "completed").len() == 3);
    let mut done: Vec<(String, String)> = jobs(&ws, "completed")
        .iter()
        .map(|job| (job["ticket_id"].as_str().unwrap_or_default().to_string(), job["round_kind"].as_str().unwrap_or_default().to_string()))
        .collect();
    done.sort();
    let on = |ticket: &str, kind: &str| (ticket.to_string(), kind.to_string());
    assert_eq!(done, [on("TEST-1", "fix"), on("TEST-2", "triage"), on("TEST-3", "fix")], "each on its own profile");
    assert!(jobs(&ws, "failed").is_empty());
    for ticket in ["TEST-1", "TEST-2", "TEST-3"] {
        wait_for("the completed job's rule", || json(&ws, &["show", ticket])["status"] == "Done");
        let show = json(&ws, &["show", ticket]).to_string();
        assert!(!show.contains("\"failed\""), "no failure rule ran: {show}");
    }
    assert_eq!(json(&ws, &["agent", "queue"])["pauses"], serde_json::json!([]));
}

/// A network pause ends when a try's agent calls its first tool (DEV-1862),
/// not only when that job completes, which can take an hour.
#[test]
fn a_network_pause_ends_at_the_first_tool_call_of_a_try() {
    let fake = FAKE_ACP.replace(
        FAKE_ACP.lines().find(|line| line.contains("rateLimit")).unwrap(),
        r#"      if [ "$(wc -l < "$dir/starts")" -le 1 ]; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"%s"}}\n' "$id" "$(cat "$dir/message")"
      else
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-1","update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"Read notes.md","kind":"read","status":"pending"}}}\n'
        while [ ! -f "$dir/release" ]; do sleep 0.1; done
        respond "$id" '{"stopReason":"end_turn"}'
      fi ;;"#,
    );
    let ws = workspace_on(&fake, "[agents.claude]\n", "    runner: claude\n    model: opus\n");
    std::fs::write(ws.t3.join("message"), NO_NETWORK).unwrap();
    start_job(&ws);
    wait_for("the job to pause", || !jobs(&ws, "paused").is_empty());
    wait_for("the try to call a tool and end the pause", || starts(&ws.t3) == 2 && json(&ws, &["agent", "queue"])["pauses"] == serde_json::json!([]));
    assert_eq!((jobs(&ws, "running").len(), jobs(&ws, "completed").len()), (1, 0), "the try still runs");
    std::fs::write(ws.t3.join("release"), "").unwrap();
    wait_for("the try to complete", || !jobs(&ws, "completed").is_empty());
    assert!(jobs(&ws, "failed").is_empty());
}

/// T3 Code's server doesn't run (DEV-1871): a t3 job pauses instead of
/// failing, no failure rule runs, and its ticket keeps its status, assignee
/// and tags. Later t3 jobs wait, while a job on another runner, with the same
/// provider, runs and leaves the pause open. Once the server runs again, the
/// t3 jobs run.
#[test]
fn a_stopped_t3_code_server_pauses_the_t3_jobs_until_it_runs_again() {
    let provider = "    provider: claude\n    model: opus\n";
    let ws = workspace_on(FAKE_T3, "[agents.t3]\nkind = \"t3\"\n", &format!("    runner: t3\n{provider}  headless:\n    runner: claude\n    model: opus\n"));
    std::fs::write(ws.t3.join("limited"), "0").unwrap();
    // An agent that calls a tool and completes.
    let acp = ws.root.join("acp");
    std::fs::create_dir_all(&acp).unwrap();
    let completes = FAKE_ACP.replace(
        FAKE_ACP.lines().find(|line| line.contains("rateLimit")).unwrap(),
        r#"      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-1","update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"Read notes.md","kind":"read","status":"pending"}}}\n'
      respond "$id" '{"stopReason":"end_turn"}' ;;"#,
    );
    std::fs::write(acp.join("claude"), completes).unwrap();
    std::fs::set_permissions(acp.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let agents = ws.root.join("harnessmux/config/agents.toml");
    let t3 = std::fs::read_to_string(&agents).unwrap();
    std::fs::write(&agents, format!("{t3}\n[agents.claude]\ncommand = [\"{}\"]\n", acp.join("claude").display())).unwrap();
    lotar(&ws).succeeds(&["add", "Later job", "--assignee", "fixer", "--tag", "question"]);
    lotar(&ws).succeeds(&["add", "Headless job", "--assignee", "headless"]);

    // T3 Code removes this file when it quits.
    let runtime = ws.root.join("t3home/userdata/server-runtime.json");
    let running = std::fs::read(&runtime).unwrap();
    std::fs::remove_file(&runtime).unwrap();
    start_job(&ws);
    wait_for("the t3 job to end", || !jobs(&ws, "paused").is_empty() || !jobs(&ws, "failed").is_empty());
    assert!(jobs(&ws, "failed").is_empty(), "it doesn't fail: {:?}", jobs(&ws, "failed"));
    let summary = jobs(&ws, "paused")[0]["summary"].as_str().unwrap_or_default().to_string();
    assert!(summary.starts_with("Paused, not failed: the t3 runner's server doesn't run ("), "{summary}");
    lotar(&ws).succeeds(&["agent", "run", "TEST-2", "Fix it", "--agent", "fixer"]);
    lotar(&ws).succeeds(&["agent", "run", "TEST-3", "Fix it", "--agent", "headless"]);
    wait_for("the other runner's job to complete", || jobs(&ws, "completed").iter().any(|job| job["ticket_id"] == "TEST-3"));

    let queue = json(&ws, &["agent", "queue"]);
    let pause = &queue["pauses"][0];
    assert_eq!((&pause["reason"], &pause["runner"], &pause["provider"]), (&"runner".into(), &"t3".into(), &serde_json::Value::Null), "{queue}");
    let tried = jobs(&ws, "paused").len();
    wait_for("another try", || jobs(&ws, "paused").len() > tried);
    assert!(jobs(&ws, "failed").is_empty(), "no job failed");
    for ticket in ["TEST-1", "TEST-2"] {
        let show = json(&ws, &["show", ticket]);
        assert_eq!((&show["status"], &show["assignee"]), (&"Todo".into(), &"fixer".into()), "the ticket keeps its status and assignee: {show}");
    }
    assert_eq!(json(&ws, &["show", "TEST-2"])["tags"], serde_json::json!(["question"]));
    assert!(!comments(&ws).iter().any(|text| text == "failed"), "no failure rule ran: {:?}", comments(&ws));

    std::fs::write(&runtime, running).unwrap();
    wait_for("the t3 jobs to complete", || jobs(&ws, "completed").len() == 3);
    assert!(jobs(&ws, "failed").is_empty());
    wait_for("the pause to end", || json(&ws, &["agent", "queue"])["pauses"] == serde_json::json!([]));
}
