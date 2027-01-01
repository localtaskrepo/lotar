//! Notifications on a person's devices (DEV-2515): when a ticket starts waiting for the server's user, every browser
//! that turned them on in Preferences gets one message over Web Push.
//!
//! The push key, the devices and the tickets already announced are in `push.json` in [`state_dir::push`], by server, so
//! a restart announces what began waiting meanwhile and nothing twice.

mod message;

use crate::api_types::{PushSubscribeRequest, StatusWaitingTicket};
use crate::output::{LogLevel, OutputFormat, OutputRenderer};
use crate::services::{agent_env, locked_file, state_dir};
use crate::{LoTaRError, LoTaRResult};
use message::{Browser, Vapid};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};
use ureq::http::Uri;

/// The push services of the browsers (Chrome, Safari, Firefox, Edge): lotar sends to no other host, so a made-up
/// subscription can't make it call an address in its own network.
const PUSH_HOSTS: [&str; 4] = ["fcm.googleapis.com", "push.apple.com", "push.services.mozilla.com", "notify.windows.com"];
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a push service keeps a message for a device that is off.
const KEEP_SECONDS: &str = "86400";
/// More tickets than this at once come as one message.
const MAX_SINGLE_MESSAGES: usize = 3;
const MAX_TITLE_CHARS: usize = 300;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct State {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    key: Option<Vapid>,
    /// By the server's own tasks folder.
    #[serde(default)]
    servers: BTreeMap<String, Server>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Server {
    devices: Vec<PushSubscribeRequest>,
    /// The tickets waiting at the last look; only one missing here is announced.
    waiting: BTreeSet<String>,
}

/// What the web app's service worker (`view/public/sw.js`) shows.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Message {
    title: String,
    body: String,
    /// The page a tap opens, on the server the browser subscribed to.
    url: String,
}

fn state_error(what: &str, path: &Path, err: impl std::fmt::Display) -> LoTaRError {
    LoTaRError::Message(format!("Can't {what} the notifications' state {}: {err}", path.display()))
}

fn read_state(path: &Path) -> LoTaRResult<State> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.is_empty() => Ok(State::default()),
        Ok(text) => serde_json::from_str(&text).map_err(|err| state_error("read", path, err)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(err) => Err(state_error("read", path, err)),
    }
}

fn state_file() -> LoTaRResult<std::path::PathBuf> {
    Ok(state_dir::push().ok_or_else(|| LoTaRError::Message("No user data folder to keep the notifications' state in".into()))?.join("push.json"))
}

fn state() -> LoTaRResult<State> {
    read_state(&state_file()?)
}

/// Changes the state under its lock and replaces the file, which only its owner can read, when something changed.
fn change<R>(change: impl FnOnce(&mut State) -> LoTaRResult<R>) -> LoTaRResult<R> {
    let path = state_file()?;
    let _lock = locked_file::lock_file(&path.with_extension("lock"), Some(locked_file::STATE_LOCK_WAIT)).map_err(|err| state_error("lock", &path, err))?;
    let before = read_state(&path)?;
    let mut state = before.clone();
    let result = change(&mut state)?;
    if state != before {
        write_private(&path, &state).map_err(|err| state_error("write", &path, err))?;
    }
    Ok(result)
}

fn write_private(path: &Path, state: &State) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // The atomic write keeps the permissions of the file it replaces.
    drop(options.open(path)?);
    crate::storage::safety::atomic_write_bytes(path, &serde_json::to_vec_pretty(state)?)
}

fn server_key(tasks_dir: &Path) -> String {
    tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf()).display().to_string()
}

/// The key browsers subscribe with, made on first use.
pub fn public_key() -> LoTaRResult<String> {
    change(|state| {
        let key = match state.key.take() {
            Some(key) => key,
            None => Vapid::generate()?,
        };
        Ok(state.key.insert(key).public_key.clone())
    })
}

pub fn is_subscribed(tasks_dir: &Path, endpoint: &str) -> LoTaRResult<bool> {
    Ok(state()?.servers.get(&server_key(tasks_dir)).is_some_and(|server| server.devices.iter().any(|device| device.endpoint == endpoint)))
}

/// Notifies this browser from now on. `waiting` are the tickets that wait already, which aren't announced.
pub fn subscribe(tasks_dir: &Path, subscription: PushSubscribeRequest, waiting: impl FnOnce() -> Vec<StatusWaitingTicket>) -> LoTaRResult<()> {
    push_origin(&subscription.endpoint)?;
    Browser::parse(&subscription.keys)?;
    let key = server_key(tasks_dir);
    // Read before the lock: it can take a while in a large repository.
    let first = state()?.servers.get(&key).is_none_or(|server| server.devices.is_empty());
    let waiting = first.then(|| ids(&waiting()));
    change(|state| {
        let server = state.servers.entry(key).or_default();
        if server.devices.is_empty()
            && let Some(waiting) = waiting
        {
            server.waiting = waiting;
        }
        server.devices.retain(|device| device.endpoint != subscription.endpoint);
        server.devices.push(subscription);
        Ok(())
    })
}

/// Whether the browser was subscribed.
pub fn unsubscribe(tasks_dir: &Path, endpoint: &str) -> LoTaRResult<bool> {
    remove_device(&server_key(tasks_dir), endpoint)
}

fn remove_device(server: &str, endpoint: &str) -> LoTaRResult<bool> {
    change(|state| {
        let Some(entry) = state.servers.get_mut(server) else {
            return Ok(false);
        };
        let before = entry.devices.len();
        entry.devices.retain(|device| device.endpoint != endpoint);
        let removed = entry.devices.len() < before;
        if entry.devices.is_empty() {
            state.servers.remove(server);
        }
        Ok(removed)
    })
}

/// Sends one test message and says whether the push service took it: `None` when the browser isn't subscribed (any more).
pub fn send_test(tasks_dir: &Path, endpoint: &str) -> LoTaRResult<Option<()>> {
    let key = server_key(tasks_dir);
    let state = state()?;
    let device = state.servers.get(&key).and_then(|server| server.devices.iter().find(|device| device.endpoint == endpoint));
    let (Some(device), Some(vapid)) = (device, &state.key) else {
        return Ok(None);
    };
    let message =
        Message { title: "Notifications are on".into(), body: "You hear from LoTaR when a ticket starts waiting for you.".into(), url: "/preferences".into() };
    match send(vapid, device, &message) {
        Sent::Taken => Ok(Some(())),
        Sent::Gone => remove_device(&key, endpoint).map(|_| None),
        Sent::Failed(problem) | Sent::Refused(problem) => Err(LoTaRError::Message(problem)),
    }
}

/// The scheme and host of a push service's endpoint, when it is one lotar sends to.
fn push_origin(endpoint: &str) -> LoTaRResult<String> {
    let refused = || LoTaRError::ValidationError("Invalid endpoint: it is no address of a known browser push service".into());
    let uri: Uri = endpoint.parse().map_err(|_| refused())?;
    let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
        return Err(refused());
    };
    let origin = format!("{scheme}://{authority}");
    let known = |host: &str| PUSH_HOSTS.iter().any(|known| host.strip_suffix(known).is_some_and(|sub| sub.is_empty() || sub.ends_with('.')));
    // The authority as a whole: a port or a user name isn't part of any browser's endpoint.
    if (scheme == "https" && known(authority.as_str())) || std::env::var(agent_env::TEST_PUSH_ORIGIN).is_ok_and(|test| test == origin) {
        Ok(origin)
    } else {
        Err(refused())
    }
}

enum Sent {
    Taken,
    /// The browser unsubscribed or was removed.
    Gone,
    /// Worth another try.
    Failed(String),
    Refused(String),
}

fn send(vapid: &Vapid, subscription: &PushSubscribeRequest, message: &Message) -> Sent {
    let prepared = push_origin(&subscription.endpoint).and_then(|origin| {
        let body = Browser::parse(&subscription.keys)?.encrypt(&serde_json::to_vec(message).map_err(|err| LoTaRError::SerializationError(err.to_string()))?)?;
        Ok((vapid.authorization(&origin, jiff::Timestamp::now().as_second())?, body, origin))
    });
    let (authorization, body, origin) = match prepared {
        Ok(prepared) => prepared,
        Err(err) => return Sent::Refused(err.to_string()),
    };
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(SEND_TIMEOUT)).http_status_as_error(false).max_redirects(0).build().into();
    let answer = agent
        .post(&subscription.endpoint)
        .header("authorization", authorization)
        .header("content-encoding", "aes128gcm")
        .header("content-type", "application/octet-stream")
        .header("ttl", KEEP_SECONDS)
        .header("urgency", "high")
        .send(&body[..]);
    // The endpoint is a secret address, so problems name only its origin.
    match answer.map(|answer| answer.status().as_u16()) {
        Ok(200..=299) => Sent::Taken,
        Ok(404 | 410) => Sent::Gone,
        Ok(status @ (429 | 500..=599)) => Sent::Failed(format!("The push service {origin} answered {status}")),
        Ok(status) => Sent::Refused(format!("The push service {origin} refused the message ({status})")),
        Err(err) => Sent::Failed(format!("The push service {origin} can't be reached: {err}")),
    }
}

fn is_fast_test() -> bool {
    std::env::var("LOTAR_TEST_FAST_IO").is_ok_and(|value| value == "1")
}

/// Sends `messages` to a server's devices, each device on its own thread, so one push service that hangs holds up no
/// other device.
fn deliver(server: &str, vapid: &Vapid, devices: Vec<PushSubscribeRequest>, messages: &[Message]) {
    for device in devices {
        let (server, vapid, messages) = (server.to_string(), vapid.clone(), messages.to_vec());
        let spawned = std::thread::Builder::new().name("lotar-push".into()).spawn(move || {
            for message in &messages {
                if !deliver_one(&server, &vapid, &device, message) {
                    return;
                }
            }
        });
        if let Err(err) = spawned {
            warn(format_args!("Notification not sent: {err}"));
        }
    }
}

/// Whether the device is still there for the next message.
fn deliver_one(server: &str, vapid: &Vapid, subscription: &PushSubscribeRequest, message: &Message) -> bool {
    let mut pauses = if is_fast_test() { [Duration::from_millis(20); 3] } else { [5, 30, 300].map(Duration::from_secs) }.into_iter();
    loop {
        match send(vapid, subscription, message) {
            Sent::Taken => return true,
            Sent::Gone => {
                if let Err(err) = remove_device(server, &subscription.endpoint) {
                    warn(format_args!("{err}"));
                }
                return false;
            }
            Sent::Refused(problem) => {
                warn(format_args!("Notification not sent: {problem}"));
                return true;
            }
            Sent::Failed(problem) => match pauses.next() {
                Some(pause) => std::thread::sleep(pause),
                None => {
                    warn(format_args!("Notification not sent: {problem}"));
                    return true;
                }
            },
        }
    }
}

fn warn(message: std::fmt::Arguments<'_>) {
    OutputRenderer::new(OutputFormat::Text, LogLevel::Warn).log_warn(message);
}

fn ids(tickets: &[StatusWaitingTicket]) -> BTreeSet<String> {
    tickets.iter().map(|ticket| ticket.ticket_id.clone()).collect()
}

/// The messages about tickets that just started waiting.
fn messages(tickets: &[&StatusWaitingTicket]) -> Vec<Message> {
    if tickets.len() > MAX_SINGLE_MESSAGES {
        let body = tickets.iter().map(|ticket| ticket.ticket_id.as_str()).collect::<Vec<_>>().join(", ");
        return vec![Message {
            title: format!("{} tickets are waiting for you", tickets.len()),
            body: body.chars().take(MAX_TITLE_CHARS).collect(),
            url: "/boards?assignee=%40me&has=waiting".into(),
        }];
    }
    tickets
        .iter()
        .map(|ticket| Message {
            title: format!("{} is waiting for you", ticket.ticket_id),
            body: ticket.title.chars().take(MAX_TITLE_CHARS).collect(),
            url: format!("/task/{}", ticket.ticket_id),
        })
        .collect()
}

/// Announces the tickets of `waiting` that this server's last look didn't have.
fn look(server: &str, waiting: &impl Fn() -> Option<Vec<StatusWaitingTicket>>) -> LoTaRResult<()> {
    if state()?.servers.get(server).is_none_or(|server| server.devices.is_empty()) {
        return Ok(());
    }
    let Some(tickets) = waiting() else {
        return Ok(());
    };
    let announced = change(|state| {
        let State { key: Some(vapid), servers } = state else {
            return Ok(None);
        };
        // The last device can have gone since the check above.
        let Some(entry) = servers.get_mut(server) else {
            return Ok(None);
        };
        let new: Vec<&StatusWaitingTicket> = tickets.iter().filter(|ticket| !entry.waiting.contains(&ticket.ticket_id)).collect();
        entry.waiting = ids(&tickets);
        Ok(Some((vapid.clone(), entry.devices.clone(), messages(&new))))
    })?;
    if let Some((vapid, devices, messages)) = announced
        && !messages.is_empty()
    {
        deliver(server, &vapid, devices, &messages);
    }
    Ok(())
}

/// Watches the tickets of the server of `tasks_dir` for as long as it runs. `waiting` reads the tickets that wait for
/// its user; `None` when they can't be told now.
pub fn start(tasks_dir: &Path, waiting: impl Fn() -> Option<Vec<StatusWaitingTicket>> + Send + 'static) {
    let server = server_key(tasks_dir);
    let events = crate::api_events::subscribe();
    // One change often comes as several events.
    let settle = if is_fast_test() { Duration::from_millis(100) } else { Duration::from_secs(1) };
    let spawned = std::thread::Builder::new().name("lotar-push-watch".into()).spawn(move || {
        loop {
            if let Err(err) = look(&server, &waiting) {
                warn(format_args!("{err}"));
            }
            loop {
                let Ok(event) = events.recv() else { return };
                if matches!(event.kind.as_str(), "task_created" | "task_updated" | "task_deleted" | "config_updated") {
                    break;
                }
            }
            let deadline = Instant::now() + settle;
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                if events.recv_timeout(left).is_err() {
                    break;
                }
            }
        }
    });
    if let Err(err) = spawned {
        warn(format_args!("No notifications: {err}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(id: &str) -> StatusWaitingTicket {
        StatusWaitingTicket {
            ticket_id: id.into(),
            title: format!("Title of {id}"),
            status: "Waiting".into(),
            assignee: Some("ada".into()),
            since: "2026-01-01T00:00:00Z".into(),
            ticket_url: String::new(),
        }
    }

    #[test]
    fn only_the_browsers_push_services_are_sent_to() {
        for endpoint in [
            "https://fcm.googleapis.com/fcm/send/a:b",
            "https://web.push.apple.com/abc",
            "https://updates.push.services.mozilla.com/wpush/v2/abc",
            "https://wns2-par02p.notify.windows.com/w/?token=abc",
        ] {
            assert!(push_origin(endpoint).is_ok(), "{endpoint}");
        }
        for endpoint in [
            "http://fcm.googleapis.com/fcm/send/a",
            "https://evilfcm.googleapis.com.example/a",
            "https://notpush.apple.com/a",
            "https://push.apple.com@127.0.0.1/a",
            "https://push.apple.com:8443/a",
            "https://user@push.apple.com/a",
            "https://127.0.0.1/a",
            "/fcm/send/a",
            "",
        ] {
            assert!(push_origin(endpoint).is_err(), "{endpoint}");
        }
    }

    #[test]
    fn a_few_tickets_come_one_by_one_and_many_as_one_message() {
        let tickets: Vec<_> = (1..=4).map(|n| ticket(&format!("DEMO-{n}"))).collect();
        let tickets: Vec<_> = tickets.iter().collect();
        let few = messages(&tickets[..3]);
        assert_eq!(few.len(), 3);
        assert_eq!(few[0], Message { title: "DEMO-1 is waiting for you".into(), body: "Title of DEMO-1".into(), url: "/task/DEMO-1".into() });
        let many = messages(&tickets);
        assert_eq!(many.len(), 1);
        assert_eq!((many[0].title.as_str(), many[0].body.as_str()), ("4 tickets are waiting for you", "DEMO-1, DEMO-2, DEMO-3, DEMO-4"));
    }
}
