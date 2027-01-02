//! DEV-2515: a browser that turned notifications on gets one Web Push message
//! when a ticket starts waiting for the server's user. A real `lotar serve`
//! sends to a push service of the test, which reads the messages as the
//! browser would.

use super::cli_serve_features_test::{
    HUB_ARGS, HUB_CONFIG, RESPONSE_TIMEOUT, ServeChild, ServeStart, await_event, hub_json, hub_workspace, try_spawn_serve_with, write_assigned_task,
};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::{PublicKey, SecretKey};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// The browser of RFC 8291's example.
const BROWSER_PRIVATE: &str = "q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94";
const BROWSER_PUBLIC: &str = "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";

const CONFIG: &str = "default.reporter: ada\nauto.identity: false\nissue:\n  states: [Todo, NeedsAnswer, Done]\n  waiting_states: [NeedsAnswer]\n";

struct Push {
    path: String,
    headers: HashMap<String, String>,
    message: Value,
}

struct PushService {
    origin: String,
    received: Receiver<Push>,
    /// What the next requests are answered; 201 once it is empty.
    answers: Arc<Mutex<Vec<u16>>>,
}

impl PushService {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (sender, received) = channel();
        let answers = Arc::new(Mutex::new(Vec::<u16>::new()));
        let queue = Arc::clone(&answers);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut reader = BufReader::new(stream.unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split(' ').nth(1).unwrap().to_string();
                let mut headers = HashMap::new();
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    let Some((name, value)) = line.trim_end().split_once(": ") else { break };
                    headers.insert(name.to_ascii_lowercase(), value.to_string());
                }
                let mut body = vec![0; headers["content-length"].parse().unwrap()];
                reader.read_exact(&mut body).unwrap();
                let mut answers = queue.lock().unwrap();
                let status = if answers.is_empty() { 201 } else { answers.remove(0) };
                drop(answers);
                write!(reader.get_mut(), "HTTP/1.1 {status} Answer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                if sender.send(Push { path, headers, message: serde_json::from_slice(&decrypt(&body)).unwrap() }).is_err() {
                    return;
                }
            }
        });
        Self { origin, received, answers }
    }

    fn next(&self) -> Push {
        self.received.recv_timeout(RESPONSE_TIMEOUT).expect("a push message")
    }

    fn answer(&self, statuses: &[u16]) {
        self.answers.lock().unwrap().extend(statuses);
    }

    fn device(&self, name: &str) -> String {
        format!("{}/{name}", self.origin)
    }
}

/// The browser's side of RFC 8291.
fn decrypt(body: &[u8]) -> Vec<u8> {
    let browser = SecretKey::from_slice(&URL_SAFE_NO_PAD.decode(BROWSER_PRIVATE).unwrap()).unwrap();
    let sender = &body[21..86];
    let shared = p256::ecdh::diffie_hellman(browser.to_nonzero_scalar(), PublicKey::from_sec1_bytes(sender).unwrap().as_affine());
    let info = [b"WebPush: info\0", &URL_SAFE_NO_PAD.decode(BROWSER_PUBLIC).unwrap()[..], sender].concat();
    let mut input = [0; 32];
    shared.extract::<sha2::Sha256>(Some(&URL_SAFE_NO_PAD.decode(AUTH).unwrap())).expand(&info, &mut input).unwrap();
    let hkdf = hkdf::Hkdf::<sha2::Sha256>::new(Some(&body[..16]), &input);
    let (mut key, mut nonce) = ([0; 16], [0; 12]);
    hkdf.expand(b"Content-Encoding: aes128gcm\0", &mut key).unwrap();
    hkdf.expand(b"Content-Encoding: nonce\0", &mut nonce).unwrap();
    let mut plain = Aes128Gcm::new_from_slice(&key).unwrap().decrypt(&Nonce::from(nonce), &body[86..]).unwrap();
    assert_eq!(plain.pop(), Some(2), "the delimiter of the last record");
    plain
}

struct Fixture {
    _temp: tempfile::TempDir,
    repo: PathBuf,
    state: PathBuf,
    service: PushService,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join(".tasks/DEMO")).unwrap();
        std::fs::write(repo.join(".tasks/config.yml"), CONFIG).unwrap();
        let state = temp.path().join("state");
        Self { _temp: temp, repo, state, service: PushService::start() }
    }

    fn serve(&self) -> ServeChild {
        serve(&self.repo, &self.state, &self.service)
    }

    fn write(&self, number: u32, title: &str, status: &str, assignee: &str) {
        write_assigned_task(&self.repo.join(format!(".tasks/DEMO/{number}.yml")), title, status, assignee);
    }
}

/// A server that already watches its files: a change from before would never be an event.
fn serve(repo: &Path, state: &Path, service: &PushService) -> ServeChild {
    serve_with(repo, state, service, |_| {})
}

fn serve_with(repo: &Path, state: &Path, service: &PushService, configure: impl FnOnce(&mut std::process::Command)) -> ServeChild {
    let ServeStart::Ready(serve) = try_spawn_serve_with(repo, HUB_ARGS, |cmd| {
        cmd.env("LOTAR_SSE_READY", "1").env("LOTAR_TEST_FAST_IO", "1").env("LOTAR_PUSH_STATE_DIR", state).env("LOTAR_TEST_PUSH_ORIGIN", &service.origin);
        configure(cmd);
    }) else {
        panic!("serve did not start");
    };
    let mut socket = serve.connect();
    socket.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
    write!(socket, "GET /api/events?ready=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    await_event(&mut BufReader::new(socket), "ready");
    serve
}

fn post(serve: &ServeChild, action: &str, payload: &Value, expected: u16) -> Value {
    hub_json(serve, "POST", &format!("/api/push/{action}"), Some(&payload.to_string()), expected)
}

fn subscribe(serve: &ServeChild, endpoint: &str) {
    post(serve, "key", &json!({}), 200);
    let answer = post(serve, "subscribe", &json!({ "endpoint": endpoint, "keys": { "p256dh": BROWSER_PUBLIC, "auth": AUTH } }), 200);
    assert_eq!(answer["data"]["subscribed"], true);
}

fn is_subscribed(serve: &ServeChild, endpoint: &str) -> bool {
    hub_json(serve, "GET", &format!("/api/push/device?endpoint={endpoint}"), None, 200)["data"]["subscribed"].as_bool().unwrap()
}

fn await_condition(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + RESPONSE_TIMEOUT;
    while !condition() {
        assert!(Instant::now() < deadline, "not within {RESPONSE_TIMEOUT:?}: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_ticket_that_starts_waiting_for_the_user_is_announced_once() {
    let fixture = Fixture::new();
    fixture.write(1, "Waited before", "NeedsAnswer", "ada");
    fixture.write(2, "Which colour?", "Todo", "ada");
    let mut serve = fixture.serve();
    let device = fixture.service.device("phone");
    assert!(!is_subscribed(&serve, &device));
    subscribe(&serve, &device);
    assert!(is_subscribed(&serve, &device));

    // No message for the one that waited already, a new title, or someone else's; each would come before DEMO-2's.
    fixture.write(1, "Waited before, renamed", "NeedsAnswer", "ada");
    fixture.write(3, "Theirs", "NeedsAnswer", "ben");
    fixture.write(2, "Which colour?", "NeedsAnswer", "ada");
    let push = fixture.service.next();
    assert_eq!(push.message, json!({ "title": "DEMO-2 is waiting for you", "body": "Which colour?", "url": "/task/DEMO-2" }));
    assert_eq!(push.path, "/phone");
    assert_eq!(push.headers["content-encoding"], "aes128gcm");
    let key = post(&serve, "key", &json!({}), 200)["data"]["public_key"].as_str().unwrap().to_string();
    assert!(push.headers["authorization"].ends_with(&format!(", k={key}")), "signed with the key the browser subscribed with");

    // Nothing more about DEMO-2 until it waits again, also over a restart, which finds what began meanwhile.
    fixture.write(2, "Which colour, really?", "NeedsAnswer", "ada");
    assert!(serve.stop().success());
    fixture.write(4, "While it was down", "NeedsAnswer", "ada");
    let mut serve = fixture.serve();
    assert_eq!(fixture.service.next().message["url"], "/task/DEMO-4");

    // Turned off, then on again: what began in between isn't announced.
    assert_eq!(post(&serve, "unsubscribe", &json!({ "endpoint": device }), 200)["data"]["subscribed"], false);
    fixture.write(5, "While it was off", "NeedsAnswer", "ada");
    await_condition("the server sees DEMO-5", || hub_json(&serve, "GET", "/api/waiting-for-you", None, 200)["data"]["count"] == 4);
    subscribe(&serve, &device);
    fixture.write(6, "Afterwards", "NeedsAnswer", "ada");
    assert_eq!(fixture.service.next().message["url"], "/task/DEMO-6");
    assert!(serve.stop().success());
}

#[test]
fn a_device_that_is_gone_is_removed_and_a_failed_send_is_tried_again() {
    let fixture = Fixture::new();
    fixture.write(1, "First", "Todo", "ada");
    let mut serve = fixture.serve();
    let device = fixture.service.device("phone");
    subscribe(&serve, &device);

    fixture.service.answer(&[503, 201]);
    fixture.write(1, "First", "NeedsAnswer", "ada");
    for _ in 0..2 {
        assert_eq!(fixture.service.next().message["url"], "/task/DEMO-1");
    }

    fixture.service.answer(&[410]);
    fixture.write(2, "Second", "NeedsAnswer", "ada");
    fixture.service.next();
    await_condition("the device is removed", || !is_subscribed(&serve, &device));
    assert_eq!(post(&serve, "test", &json!({ "endpoint": device }), 404)["error"]["code"], "NOT_FOUND");
    assert!(serve.stop().success());
}

#[test]
fn a_test_message_answers_whether_the_push_service_took_it() {
    let fixture = Fixture::new();
    let mut serve = fixture.serve();
    let device = fixture.service.device("laptop");
    subscribe(&serve, &device);
    post(&serve, "test", &json!({ "endpoint": device }), 200);
    assert_eq!(fixture.service.next().message["title"], "Notifications are on");
    fixture.service.answer(&[403]);
    let error = post(&serve, "test", &json!({ "endpoint": device }), 502)["error"].clone();
    assert_eq!(error["code"], "PUSH_FAILED");
    assert!(!error["message"].as_str().unwrap().contains("laptop"), "the endpoint is secret: {error}");

    // Another address is refused, so nobody can make the server call one.
    let keys = json!({ "p256dh": BROWSER_PUBLIC, "auth": AUTH });
    for endpoint in ["http://127.0.0.1:1/x", "https://example.com/x"] {
        assert_eq!(post(&serve, "subscribe", &json!({ "endpoint": endpoint, "keys": keys }), 400)["error"]["code"], "INVALID_ARGUMENT");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(fixture.state.join("push.json")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "it holds the private key");
    }
    assert!(serve.stop().success());
}

#[test]
fn a_hub_announces_the_tickets_of_every_served_folder() {
    let (temp, primary, second) = hub_workspace();
    std::fs::write(primary.join(".tasks/config.yml"), format!("{HUB_CONFIG}{CONFIG}")).unwrap();
    std::fs::write(second.join(".tasks/config.yml"), CONFIG).unwrap();
    std::fs::write(second.join(".tasks/SECOND/config.yml"), "issue:\n  states: [Todo, AskAda, Done]\n  waiting_states: [AskAda]\n").unwrap();
    write_assigned_task(&second.join(".tasks/SECOND/1.yml"), "Over there", "Todo", "ada");
    let service = PushService::start();
    let mut serve = serve(&primary, &temp.path().join("state"), &service);
    subscribe(&serve, &service.device("phone"));
    write_assigned_task(&second.join(".tasks/SECOND/1.yml"), "Over there", "AskAda", "ada");
    assert_eq!(service.next().message, json!({ "title": "SECOND-1 is waiting for you", "body": "Over there", "url": "/task/SECOND-1" }));
    assert!(serve.stop().success());
}

/// A ticket with `question`, the time its open question was asked, and a tag unless it is empty.
fn write_question(path: &Path, title: &str, assignee: &str, tag: &str, question: &str) {
    write_assigned_task(path, title, "NeedsAnswer", assignee);
    let mut task = std::fs::read_to_string(path).unwrap();
    if !tag.is_empty() {
        task.push_str(&format!("tags: [{tag}]\n"));
    }
    if !question.is_empty() {
        task.push_str(&format!("comments:\n  - {{ date: {question}, author: bot, text: Which one?, question: {{ options: [{{ key: red, label: Red }}, {{ key: blue, label: Blue }}] }} }}\n"));
    }
    // In one step: a half written task would be read as another one.
    let whole = path.with_extension("tmp");
    std::fs::write(&whole, task).unwrap();
    std::fs::rename(whole, path).unwrap();
}

const FILTERED: &str = "notifications:\n  waiting_filter: tag:triaged\nagents:\n  helper: { runner: command, command: 'true' }\n";

/// DEV-2571: only what matches `notifications.waiting_filter` is announced, once for each question.
#[test]
fn a_waiting_ticket_is_announced_when_it_matches_the_filter_once_per_question() {
    let fixture = Fixture::new();
    std::fs::write(fixture.repo.join(".tasks/config.yml"), format!("{CONFIG}{FILTERED}")).unwrap();
    // A project with a filter of its own.
    std::fs::create_dir_all(fixture.repo.join(".tasks/ALL")).unwrap();
    std::fs::write(fixture.repo.join(".tasks/ALL/config.yml"), "notifications:\n  waiting_filter: has:waiting\n").unwrap();
    fixture.write(1, "Which colour?", "Todo", "ada");
    let mut serve = fixture.serve();
    subscribe(&serve, &fixture.service.device("phone"));
    let count = |expected: u64| {
        await_condition("the waiting count", || hub_json(&serve, "GET", "/api/waiting-for-you", None, 200)["data"]["count"] == expected);
    };
    let ask = |assignee: &str, tag: &str, question: &str| write_question(&fixture.repo.join(".tasks/DEMO/1.yml"), "Which colour?", assignee, tag, question);
    // Announces a ticket of the other project, which comes after every message the changes before it made.
    let marker = |number: u32| {
        write_assigned_task(&fixture.repo.join(format!(".tasks/ALL/{number}.yml")), "Marker", "NeedsAnswer", "ada");
        assert_eq!(fixture.service.next().message["url"], format!("/task/ALL-{number}"));
    };

    // Without the tag: counted, not announced; neither while an agent has it, who adds the tag.
    ask("ada", "", "2026-01-01T10:00:00Z");
    count(1);
    marker(1);
    ask("'@helper'", "triaged", "2026-01-01T10:00:00Z");
    count(1);
    marker(2);
    ask("ada", "triaged", "2026-01-01T10:00:00Z");
    assert_eq!(fixture.service.next().message["title"], "DEMO-1 is waiting for you");

    // To the agent and back in the same status: nothing more, until there is a newer question.
    ask("'@helper'", "triaged", "2026-01-01T10:00:00Z");
    count(2);
    marker(3);
    ask("ada", "triaged", "2026-01-01T10:00:00Z");
    count(4);
    marker(4);
    ask("ada", "triaged", "2026-01-01T11:00:00Z");
    assert_eq!(fixture.service.next().message["url"], "/task/DEMO-1");

    // A changed setting announces nothing that waits already, but what starts waiting then.
    write_assigned_task(&fixture.repo.join(".tasks/DEMO/2.yml"), "Quiet", "NeedsAnswer", "ada");
    count(6);
    marker(5);
    std::fs::write(fixture.repo.join(".tasks/config.yml"), CONFIG).unwrap();
    marker(6);
    fixture.write(3, "After the change", "NeedsAnswer", "ada");
    assert_eq!(fixture.service.next().message["url"], "/task/DEMO-3");
    assert!(serve.stop().success());
}

/// DEV-2571: a filter that can't be used keeps nothing new quiet, and the server's log says so.
#[test]
fn a_filter_that_cannot_be_used_announces_every_waiting_ticket_and_is_logged() {
    let fixture = Fixture::new();
    std::fs::write(fixture.repo.join(".tasks/config.yml"), format!("{CONFIG}notifications:\n  waiting_filter: 'tagg:triaged'\n")).unwrap();
    fixture.write(1, "Which colour?", "Todo", "ada");
    let mut serve = serve_with(&fixture.repo, &fixture.state, &fixture.service, |cmd| {
        cmd.env_remove("LOTAR_TEST_SILENT");
    });
    subscribe(&serve, &fixture.service.device("phone"));
    for number in 1..=2 {
        fixture.write(number, "Which colour?", "NeedsAnswer", "ada");
        assert_eq!(fixture.service.next().message["url"], format!("/task/DEMO-{number}"));
    }
    assert!(serve.stop().success());
    let log = serve.stderr_snapshot();
    assert_eq!(log.matches("notifications.waiting_filter 'tagg:triaged' can't be used in DEMO").count(), 1, "{log}");
}

/// DEV-2574: a ticket the filter kept quiet is still announced once it matches, after a typo in the filter was fixed.
#[test]
fn a_ticket_kept_quiet_outlasts_a_filter_that_cannot_be_used() {
    let fixture = Fixture::new();
    let config =
        |filter: &str| std::fs::write(fixture.repo.join(".tasks/config.yml"), format!("{CONFIG}notifications:\n  waiting_filter: '{filter}'\n")).unwrap();
    config("tag:triaged");
    fixture.write(1, "Which colour?", "Todo", "ada");
    let mut serve = fixture.serve();
    subscribe(&serve, &fixture.service.device("phone"));
    let write = |number: u32, tag: &str| write_question(&fixture.repo.join(format!(".tasks/DEMO/{number}.yml")), "Which colour?", "ada", tag, "");
    let announces = |number: u32| assert_eq!(fixture.service.next().message["url"], format!("/task/DEMO-{number}"));

    write(1, "");
    write(2, "triaged");
    announces(2);
    // What starts waiting while the filter can't be used is announced, what was quiet is not.
    config("tagg:triaged");
    write(3, "");
    announces(3);
    config("tag:triaged");
    write(4, "triaged");
    announces(4);
    write(1, "triaged");
    announces(1);
    // Once: the tag on the ticket announced meanwhile sends nothing before the next one.
    write(3, "triaged");
    write(5, "triaged");
    announces(5);
    assert!(serve.stop().success());
}

/// DEV-2571: `config validate` and `verify` report it, in the configuration that holds it.
#[test]
fn a_filter_that_cannot_be_used_is_a_configuration_error() {
    let fixture = Fixture::new();
    let tasks = fixture.repo.join(".tasks");
    std::fs::create_dir_all(tasks.join("OTHER")).unwrap();
    fixture.write(1, "Which colour?", "Todo", "ada");
    write_assigned_task(&tasks.join("OTHER/1.yml"), "Other", "Todo", "ada");
    let run = |args: &[&str]| {
        let output = crate::common::lotar_cmd().unwrap().current_dir(&fixture.repo).args(args).output().unwrap();
        (output.status.success(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
    };
    let set = |path: &str, base: &str, filter: &str| {
        std::fs::write(tasks.join(path), format!("{base}notifications:\n  waiting_filter: '{filter}'\n")).unwrap();
    };
    for bad in ["tagg:triaged", "tag:", "status:Nowhere", "tag:a OR tag:b", "tag:a AND priority:Medium", "(tag:a or tag:b)"] {
        set("config.yml", CONFIG, bad);
        for args in [&["config", "validate", "--global"][..], &["verify"][..]] {
            let (success, text) = run(args);
            assert!(!success, "{bad} {args:?}: {text}");
            assert_eq!(text.matches(&format!("'{bad}' can't be used")).count(), 1, "{args:?}: {text}");
            let advised = (text.contains("between filters is search text. Filters are combined already") || text.contains("Parentheses don't group filters"))
                && text.contains("tag:a,b.");
            assert_eq!(advised, bad.contains(' '), "{bad} {args:?}: {text}");
        }
    }
    for good in
        ["tag:triaged", "has:waiting", "-tag:later priority:Medium", "tag:a,b", "tag:a or tag:b", "tag:a \"OR\" tag:b", "login OR oauth", "(login oauth)"]
    {
        set("config.yml", CONFIG, good);
        for args in [&["config", "validate", "--global"][..], &["verify"][..]] {
            let (success, text) = run(args);
            assert!(success && !text.contains("can't be used"), "{good} {args:?}: {text}");
        }
    }
    // A status that only one project has: an error for the other, which inherits the filter.
    set("config.yml", CONFIG, "status:AskAda");
    std::fs::write(tasks.join("DEMO/config.yml"), "issue:\n  states: [Todo, AskAda, Done]\n  waiting_states: [AskAda]\n").unwrap();
    assert!(run(&["config", "validate", "--global"]).0);
    assert!(run(&["config", "validate", "--project=DEMO"]).0);
    let (success, text) = run(&["verify"]);
    assert!(!success && text.contains("OTHER") && text.matches("can't be used").count() == 1, "{text}");
    // The project's own filter.
    set("config.yml", CONFIG, "tag:triaged");
    set("DEMO/config.yml", "", "tagg:x");
    for args in [&["config", "validate", "--project=DEMO"][..], &["verify"][..]] {
        let (success, text) = run(args);
        assert!(!success && text.contains("'tagg:x' can't be used"), "{args:?}: {text}");
    }
}

/// The choices of a new device (DEV-2529).
fn defaults() -> Value {
    json!({ "waiting": "sound", "followed": "silent", "assigned": "off", "job_failed": "off", "queue_stalled": "off", "failure": "off", "automation": "sound", "keep_on_screen": false })
}

fn choose(serve: &ServeChild, endpoint: &str, changes: &[(&str, Value)]) {
    let mut options = defaults();
    for (key, value) in changes {
        options[*key] = value.clone();
    }
    let answer = post(serve, "options", &json!({ "endpoint": endpoint, "options": options }), 200);
    assert_eq!(answer["data"]["options"], options);
}

fn options(serve: &ServeChild, endpoint: &str) -> Value {
    hub_json(serve, "GET", &format!("/api/push/device?endpoint={endpoint}"), None, 200)["data"]["options"].clone()
}

#[test]
fn a_followed_ticket_is_announced_silently_until_unfollowed() {
    let fixture = Fixture::new();
    fixture.write(1, "Theirs", "Todo", "ben");
    let mut serve = fixture.serve();
    let device = fixture.service.device("phone");
    // Following works before any device is on, and says that nothing would tell.
    let follow = |following: bool| post(&serve, "follow", &json!({ "id": "DEMO-1", "following": following }), 200)["data"].clone();
    assert_eq!(follow(true), json!({ "following": true, "devices": false }));
    assert_eq!(post(&serve, "follow", &json!({ "id": "DEMO-9", "following": true }), 404)["error"]["code"], "NOT_FOUND");
    assert_eq!(post(&serve, "options", &json!({ "endpoint": device, "options": {} }), 404)["error"]["code"], "NOT_FOUND");
    assert_eq!(options(&serve, &device), defaults());
    subscribe(&serve, &device);
    assert_eq!(hub_json(&serve, "GET", "/api/push/follow?id=DEMO-1", None, 200)["data"], json!({ "following": true, "devices": true }));

    fixture.write(1, "Theirs", "Done", "ben");
    let push = fixture.service.next();
    assert_eq!(push.message, json!({ "title": "DEMO-1: Status Done", "body": "Theirs", "url": "/task/DEMO-1", "silent": true }));

    // Followed and waiting at once: one message, with the sound of the louder kind.
    fixture.write(1, "Theirs", "NeedsAnswer", "ada");
    let push = fixture.service.next();
    assert_eq!(push.message, json!({ "title": "DEMO-1 is waiting for you", "body": "Theirs", "url": "/task/DEMO-1" }));

    assert_eq!(follow(false), json!({ "following": false, "devices": true }));
    // Nothing about DEMO-1 any more; that message would come before DEMO-2's.
    fixture.write(1, "Theirs", "Done", "ben");
    fixture.write(2, "Next", "NeedsAnswer", "ada");
    assert_eq!(fixture.service.next().message["url"], "/task/DEMO-2");
    assert!(serve.stop().success());
}

#[test]
fn a_device_chooses_what_it_is_told_and_keeps_the_choice() {
    let fixture = Fixture::new();
    fixture.write(1, "Mine already", "Todo", "ada");
    let mut serve = fixture.serve();
    let device = fixture.service.device("phone");
    subscribe(&serve, &device);
    let choices = [("waiting", json!("off")), ("assigned", json!("silent")), ("keep_on_screen", json!(true))];
    choose(&serve, &device, &choices);
    // Subscribing again, as a browser does, changes no choice.
    subscribe(&serve, &device);
    assert_eq!(options(&serve, &device)["assigned"], "silent");

    // Nothing for what is assigned already, or for waiting (off).
    fixture.write(2, "Question", "NeedsAnswer", "ben");
    fixture.write(3, "For you", "Todo", "ada");
    let push = fixture.service.next();
    assert_eq!(push.message, json!({ "title": "DEMO-3 is assigned to you", "body": "For you", "url": "/task/DEMO-3", "silent": true, "keep": true }));

    assert!(serve.stop().success());
    let mut serve = self::serve(&fixture.repo, &fixture.state, &fixture.service);
    assert_eq!(options(&serve, &device)["keep_on_screen"], true);
    assert!(serve.stop().success());
}

/// DEV-2538: the end of a job another process runs, which the server reads from the job's log.
#[test]
fn a_jobs_end_is_announced_to_followers_and_its_failure_to_all_who_want_it() {
    let fixture = Fixture::new();
    for (number, title) in [(1, "Followed"), (2, "Not followed"), (3, "Not followed either")] {
        fixture.write(number, title, "Todo", "ben");
    }
    let logs = fixture.repo.join(".tasks/@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let mut serve = fixture.serve();
    let device = fixture.service.device("phone");
    subscribe(&serve, &device);
    choose(&serve, &device, &[("job_failed", json!("sound"))]);
    post(&serve, "follow", &json!({ "id": "DEMO-1", "following": true }), 200);

    let end_job = |job: &str, ticket: &str, status: &str| {
        let at = "2026-11-21T10:00:00Z";
        let lines = [
            json!({ "type": "header", "job_id": job, "ticket_id": ticket, "runner": "claude", "created_at": at }),
            json!({ "type": "status", "status": status, "at": at }),
            json!({ "type": "event", "kind": format!("agent_job_{status}"), "at": at, "message": "", "sequence": 1 }),
        ];
        std::fs::write(logs.join(format!("{job}.jsonl")), lines.map(|line| format!("{line}\n")).concat()).unwrap();
    };
    let message = |title: &str, body: &str, url: &str| json!({ "title": title, "body": body, "url": url });
    let mut finished = message("DEMO-1: agent job finished", "Followed", "/task/DEMO-1");
    finished["silent"] = json!(true);

    // Nothing for DEMO-3: its message would come first, or before the next one.
    end_job("job-1", "DEMO-3", "completed");
    end_job("job-2", "DEMO-1", "completed");
    assert_eq!(fixture.service.next().message, finished);

    end_job("job-3", "DEMO-2", "failed");
    assert_eq!(fixture.service.next().message, message("DEMO-2: agent job failed", "Not followed", "/task/DEMO-2"));
    // One message, though it is of two kinds.
    end_job("job-4", "DEMO-1", "failed");
    assert_eq!(fixture.service.next().message, message("DEMO-1: agent job failed", "Followed", "/task/DEMO-1"));

    // Without failed jobs, a follower still hears of them, as of any change.
    choose(&serve, &device, &[]);
    end_job("job-5", "DEMO-2", "failed");
    end_job("job-6", "DEMO-1", "failed");
    let mut failed = message("DEMO-1: agent job failed", "Followed", "/task/DEMO-1");
    failed["silent"] = json!(true);
    assert_eq!(fixture.service.next().message, failed);
    assert!(serve.stop().success());
}

/// DEV-2538: a sync that could not run, started in another process.
#[cfg(unix)]
#[test]
fn a_sync_that_fails_in_another_process_is_announced_unless_it_is_a_dry_run() {
    let fixture = Fixture::new();
    let home = fixture.repo.parent().unwrap();
    let remotes = "  origin: { provider: github, repo: acme/demo, auth_profile: fixture, mapping: { title: title } }\n";
    let preview = remotes.replace("origin", "preview");
    std::fs::write(fixture.repo.join(".tasks/config.yml"), format!("{CONFIG}default.project: DEMO\nremotes:\n{remotes}{preview}")).unwrap();
    let api = super::dev300_cli_sync_followups_test::failing_server();
    let profile = format!("auth_profiles:\n  fixture: {{ provider: github, method: token, token_env: dev2538-fake-token, api_url: '{api}' }}\n");
    std::fs::write(home.join(".lotar"), profile).unwrap();
    std::fs::set_permissions(home.join(".lotar"), std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let mut serve = fixture.serve();
    let device = fixture.service.device("phone");
    subscribe(&serve, &device);
    choose(&serve, &device, &[("failure", json!("sound"))]);

    let pull = |args: &[&str]| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(&fixture.repo)
            .env("LOTAR_PUSH_STATE_DIR", &fixture.state)
            .env("LOTAR_TEST_FAST_IO", "1")
            .env("HOME", home)
            .env("LOTAR_IGNORE_HOME_CONFIG", "0");
        let out = cmd.arg("pull").args(args).output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && text.contains("500"), "{args:?}: {text}");
    };
    // Not announced: its message would come before the next one.
    pull(&["preview", "--dry-run"]);
    pull(&["origin"]);
    let message = fixture.service.next().message;
    assert_eq!((&message["title"], &message["url"]), (&json!("Sync of origin failed"), &json!("/")));
    assert!(message["body"].as_str().unwrap().contains("500"), "{message}");

    // It came once: the next message is about something else.
    fixture.write(1, "Next", "NeedsAnswer", "ada");
    assert_eq!(fixture.service.next().message["url"], "/task/DEMO-1");
    assert!(serve.stop().success());
}

#[test]
fn a_rule_that_fails_in_another_process_is_announced() {
    let fixture = Fixture::new();
    fixture.write(1, "Breaks", "Todo", "ada");
    std::fs::write(
        fixture.repo.join(".tasks/automation.yml"),
        "automation:\n  rules:\n    - { name: broken, on: { updated: { run: { command: lotar-test-no-such-program } } } }\n",
    )
    .unwrap();
    let mut serve = fixture.serve();
    let device = fixture.service.device("phone");
    subscribe(&serve, &device);
    choose(&serve, &device, &[("failure", json!("sound"))]);

    let mut status = crate::common::lotar_cmd().unwrap();
    status
        .current_dir(&fixture.repo)
        .env("LOTAR_PUSH_STATE_DIR", &fixture.state)
        .env("LOTAR_TEST_FAST_IO", "1")
        .args(["status", "DEMO-1", "Done"])
        .assert()
        .success();
    let push = fixture.service.next();
    assert_eq!(push.message["title"], "Automation rule 'broken' failed on DEMO-1");
    assert_eq!(push.message["url"], "/task/DEMO-1");
    assert!(serve.stop().success());
}

/// DEV-2536: a sync of any process that ends with failed items, not one without.
#[cfg(unix)]
#[test]
fn a_sync_that_ends_with_failed_items_is_announced_once() {
    let fixture = Fixture::new();
    let home = fixture.repo.parent().unwrap();
    std::fs::write(
        fixture.repo.join(".tasks/config.yml"),
        format!(
            "{CONFIG}default.project: DEMO\nremotes:\n  origin: {{ provider: github, repo: acme/demo, auth_profile: fixture, mapping: {{ title: title }} }}\n"
        ),
    )
    .unwrap();
    let api = super::dev300_cli_sync_followups_test::failing_server();
    std::fs::write(
        home.join(".lotar"),
        format!("auth_profiles:\n  fixture: {{ provider: github, method: token, token_env: dev2536-fake-token, api_url: '{api}' }}\n"),
    )
    .unwrap();
    std::fs::set_permissions(home.join(".lotar"), std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let mut serve = serve_with(&fixture.repo, &fixture.state, &fixture.service, |cmd| {
        cmd.env("HOME", home).env("LOTAR_IGNORE_HOME_CONFIG", "0");
    });
    let device = fixture.service.device("phone");
    subscribe(&serve, &device);
    choose(&serve, &device, &[("failure", json!("sound"))]);

    let push = |failed: u64| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(&fixture.repo)
            .env("LOTAR_PUSH_STATE_DIR", &fixture.state)
            .env("LOTAR_TEST_FAST_IO", "1")
            .env("HOME", home)
            .env("LOTAR_IGNORE_HOME_CONFIG", "0");
        let out = cmd.args(["push", "origin", "--format", "json"]).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout.lines().find(|line| line.contains("\"summary\"")).unwrap_or_else(|| panic!("{stdout}{}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(serde_json::from_str::<Value>(line).unwrap()["summary"]["failed"], failed, "{line}");
    };
    // Not announced: it would come before the next one.
    push(0);
    for number in [1, 2] {
        fixture.write(number, "Linked", "Todo", "ben");
        let path = fixture.repo.join(format!(".tasks/DEMO/{number}.yml"));
        let ticket = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{ticket}references:\n  - github: acme/demo#{number}\n")).unwrap();
    }
    push(2);
    let message = json!({ "title": "Sync of origin: 2 items failed", "body": "Push: 0 created, 0 updated, 0 skipped.", "url": "/" });
    assert_eq!(fixture.service.next().message, message);

    // The server's own sync.
    let answer = hub_json(&serve, "POST", "/api/sync/push", Some(r#"{"remote":"origin","task_id":"DEMO-1"}"#), 200);
    assert_eq!(answer["data"]["summary"]["failed"], 1, "{answer}");
    assert_eq!(fixture.service.next().message["title"], "Sync of origin: 1 item failed");

    // Each came once: the next message is about something else.
    fixture.write(3, "Next", "NeedsAnswer", "ada");
    assert_eq!(fixture.service.next().message["url"], "/task/DEMO-3");
    assert!(serve.stop().success());
}

/// DEV-2572: a rule's `notify` reaches the devices from any process, once in a while.
#[test]
fn a_rule_notifies_the_devices_that_want_it_from_another_process() {
    let fixture = Fixture::new();
    fixture.write(1, "Ship it", "Todo", "ben");
    std::fs::write(
        fixture.repo.join(".tasks/automation.yml"),
        "automation:\n  rules:\n    - { name: done, when: { status: Done }, on: { updated: { notify: 'Was ${{previous.status}}' } } }\n    - { name: by hand, on: { manual: { notify: { title: 'Look at ${{ticket.id}}', body: Now } } } }\n",
    )
    .unwrap();
    let mut serve = fixture.serve();
    let (loud, quiet, off) = (fixture.service.device("loud"), fixture.service.device("quiet"), fixture.service.device("off"));
    for (device, level) in [(&loud, "sound"), (&quiet, "silent"), (&off, "off")] {
        subscribe(&serve, device);
        choose(&serve, device, &[("automation", json!(level))]);
    }
    let lotar = |args: &[&str]| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(&fixture.repo).env("LOTAR_PUSH_STATE_DIR", &fixture.state).env("LOTAR_TEST_FAST_IO", "1").args(args).assert().success();
    };
    // One for each of the two devices, in any order.
    let next_two = || {
        let mut pushes = [fixture.service.next(), fixture.service.next()].map(|push| (push.path, push.message));
        pushes.sort_by(|a, b| a.0.cmp(&b.0));
        pushes
    };

    lotar(&["status", "DEMO-1", "Done"]);
    let message = json!({ "title": "DEMO-1: Ship it", "body": "Was Todo", "url": "/task/DEMO-1" });
    let mut silent = message.clone();
    silent["silent"] = json!(true);
    assert_eq!(next_two(), [("/loud".to_string(), message), ("/quiet".to_string(), silent)]);

    // The same again is not sent; it would come before the manual rule's.
    lotar(&["status", "DEMO-1", "Todo"]);
    lotar(&["status", "DEMO-1", "Done"]);
    await_condition("the server took what the rule said", || {
        let state: Value = serde_json::from_str(&std::fs::read_to_string(fixture.state.join("push.json")).unwrap()).unwrap();
        state["servers"]
            .as_object()
            .unwrap()
            .values()
            .all(|server| server["from_rules"].as_array().is_some_and(|said| said.iter().all(|said| said["sent"] == true)))
    });
    lotar(&["automation", "run", "by hand", "--select", "id:DEMO-1"]);
    for (_, message) in next_two() {
        assert_eq!((&message["title"], &message["body"]), (&json!("Look at DEMO-1"), &json!("Now")));
    }
    assert!(serve.stop().success());
}
