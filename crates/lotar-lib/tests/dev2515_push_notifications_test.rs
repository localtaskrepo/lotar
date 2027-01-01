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
    let ServeStart::Ready(serve) = try_spawn_serve_with(repo, HUB_ARGS, |cmd| {
        cmd.env("LOTAR_SSE_READY", "1").env("LOTAR_TEST_FAST_IO", "1").env("LOTAR_PUSH_STATE_DIR", state).env("LOTAR_TEST_PUSH_ORIGIN", &service.origin);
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
    assert_eq!(answer, json!({ "data": { "subscribed": true } }));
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
