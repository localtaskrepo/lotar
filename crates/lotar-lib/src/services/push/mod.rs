//! Notifications on a person's devices (DEV-2515): every browser that turned them on in Preferences gets a message over
//! Web Push about what it asked for (DEV-2529): a ticket that starts waiting for the server's user, a followed ticket
//! that changed, and so on ([`PushOptions`]).
//!
//! The push key, the devices, the followed tickets and what was already announced are in `push.json` in
//! [`state_dir::push`], by server, so a restart announces what happened to tickets meanwhile and nothing twice.

mod message;
mod notice;
mod served;

use crate::api_types::{PushFollow, PushOptions, PushSubscribeRequest, StatusWaitingTicket};
use crate::output::{LogLevel, OutputFormat, OutputRenderer};
use crate::services::{agent_env, locked_file, state_dir};
use crate::{LoTaRError, LoTaRResult};
use message::{Browser, Vapid};
use notice::{Notice, Seen};
use serde::{Deserialize, Serialize};
pub use served::Served;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};
use ureq::http::Uri;

/// The push services of the browsers (Chrome, Safari, Firefox, Edge): lotar sends to no other host, so a made-up
/// subscription can't make it call an address in its own network.
const PUSH_HOSTS: [&str; 4] = ["fcm.googleapis.com", "push.apple.com", "push.services.mozilla.com", "notify.windows.com"];
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a push service keeps a message for a device that is off.
const KEEP_SECONDS: &str = "86400";
/// Failures a server keeps while it is down.
const MAX_KEPT_FAILURES: usize = 20;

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
    devices: Vec<Device>,
    /// The tickets waiting at the last look; only one missing here is announced.
    waiting: BTreeSet<String>,
    /// The tickets assigned to the user at the last look; `None` while no device asks for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assigned: Option<BTreeSet<String>>,
    /// The followed tickets, as they were at the last look.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    followed: BTreeMap<String, Seen>,
    /// The tasks folders this server serves.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    folders: BTreeSet<String>,
    /// Failed syncs and rules of any process, not yet sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    failures: Vec<Notice>,
}

impl Server {
    fn is_empty(&self) -> bool {
        self.devices.is_empty() && self.followed.is_empty()
    }

    fn asks(&self, level: impl Fn(&PushOptions) -> crate::api_types::PushLevel) -> bool {
        self.devices.iter().any(|device| level(&device.options) != crate::api_types::PushLevel::Off)
    }
}

/// A subscribed browser. One stored before the choices existed gets the defaults.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Device {
    #[serde(flatten)]
    subscription: PushSubscribeRequest,
    #[serde(default)]
    options: PushOptions,
}

/// What the web app's service worker (`view/public/sw.js`) shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
struct Message {
    title: String,
    body: String,
    /// The page a tap opens, on the server the browser subscribed to.
    url: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    silent: bool,
    /// Stays on screen until dismissed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    keep: bool,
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

/// The choices of a subscribed browser.
pub fn device_options(tasks_dir: &Path, endpoint: &str) -> LoTaRResult<Option<PushOptions>> {
    let state = state()?;
    let server = state.servers.get(&server_key(tasks_dir));
    Ok(server.and_then(|server| server.devices.iter().find(|device| device.subscription.endpoint == endpoint)).map(|device| device.options.clone()))
}

/// Notifies this browser from now on. What waits already isn't announced. A browser that was subscribed keeps its
/// choices.
pub fn subscribe(served: &Served, subscription: PushSubscribeRequest) -> LoTaRResult<PushOptions> {
    push_origin(&subscription.endpoint)?;
    Browser::parse(&subscription.keys)?;
    let key = server_key(served.primary());
    // Read before the lock: it can take a while in a large repository.
    let before = state()?;
    let entry = before.servers.get(&key);
    let first = entry.is_none_or(|server| server.devices.is_empty());
    // What happened to followed tickets while no device was on isn't announced either.
    let tickets = (first && entry.is_some_and(|server| !server.followed.is_empty())).then(|| served.tickets()).flatten();
    let waiting = first.then(|| served.waiting()).flatten().map(|tickets| ids(&tickets));
    let folders = served.folder_keys();
    change(|state| {
        let server = state.servers.entry(key).or_default();
        if server.devices.is_empty() {
            if let Some(waiting) = waiting {
                server.waiting = waiting;
            }
            server.assigned = None;
            server.failures.clear();
            for (id, seen) in &mut server.followed {
                if let Some(ticket) = tickets.as_ref().and_then(|tickets| tickets.get(id)) {
                    *seen = ticket.seen.clone();
                }
            }
        }
        server.folders = folders;
        let before = server.devices.iter().position(|device| device.subscription.endpoint == subscription.endpoint);
        let options = before.map(|at| server.devices.remove(at).options).unwrap_or_default();
        server.devices.push(Device { subscription, options: options.clone() });
        Ok(options)
    })
}

/// Stores the choices of a subscribed browser; `false` when it isn't subscribed.
pub fn set_options(served: &Served, endpoint: &str, options: PushOptions) -> LoTaRResult<bool> {
    let key = server_key(served.primary());
    // From now on: what is assigned already isn't announced.
    let first_assigned = options.assigned != crate::api_types::PushLevel::Off && state()?.servers.get(&key).is_some_and(|server| server.assigned.is_none());
    let assigned = first_assigned.then(|| served.tickets()).flatten().map(|tickets| notice::mine(&tickets));
    change(|state| {
        let Some(server) = state.servers.get_mut(&key) else {
            return Ok(false);
        };
        let Some(device) = server.devices.iter_mut().find(|device| device.subscription.endpoint == endpoint) else {
            return Ok(false);
        };
        device.options = options;
        if !server.asks(|options| options.assigned) {
            server.assigned = None;
        } else if server.assigned.is_none() {
            server.assigned = assigned;
        }
        Ok(true)
    })
}

/// Whether a ticket is followed.
pub fn following(tasks_dir: &Path, id: &str) -> LoTaRResult<PushFollow> {
    let state = state()?;
    let server = state.servers.get(&server_key(tasks_dir));
    Ok(PushFollow {
        following: server.is_some_and(|server| server.followed.contains_key(id)),
        devices: server.is_some_and(|server| !server.devices.is_empty()),
    })
}

/// Follows or unfollows a ticket, for every device of this server.
pub fn follow(served: &Served, id: &str, following: bool) -> LoTaRResult<PushFollow> {
    let key = server_key(served.primary());
    let seen = if following {
        let ticket = served.tickets().and_then(|mut tickets| tickets.remove(id));
        Some(ticket.ok_or_else(|| LoTaRError::TaskNotFound(id.to_string()))?.seen)
    } else {
        None
    };
    let folders = served.folder_keys();
    change(|state| {
        let server = state.servers.entry(key.clone()).or_default();
        server.folders = folders;
        match seen {
            Some(seen) => {
                server.followed.insert(id.to_string(), seen);
            }
            None => {
                server.followed.remove(id);
            }
        }
        let answer = PushFollow { following, devices: !server.devices.is_empty() };
        if server.is_empty() {
            state.servers.remove(&key);
        }
        Ok(answer)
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
        entry.devices.retain(|device| device.subscription.endpoint != endpoint);
        let removed = entry.devices.len() < before;
        if !entry.asks(|options| options.assigned) {
            entry.assigned = None;
        }
        if entry.is_empty() {
            state.servers.remove(server);
        }
        Ok(removed)
    })
}

/// Keeps a failed sync or rule of any process for the server that serves its folder, which sends it.
pub fn record_failure(tasks_dir: &Path, event: &crate::api_events::ApiEvent) {
    if let Err(err) = keep_failure(tasks_dir, event) {
        warn(format_args!("{err}"));
    }
}

fn keep_failure(tasks_dir: &Path, event: &crate::api_events::ApiEvent) -> LoTaRResult<()> {
    let Some(notice) = Notice::failure(event) else {
        return Ok(());
    };
    let folder = server_key(tasks_dir);
    let listens = |server: &Server| server.folders.contains(&folder) && server.asks(|options| options.failure);
    if !state_dir::push().is_some_and(|dir| dir.join("push.json").exists()) || !state()?.servers.values().any(listens) {
        return Ok(());
    }
    change(|state| {
        for server in state.servers.values_mut().filter(|server| listens(server)) {
            server.failures.push(notice.clone());
            let over = server.failures.len().saturating_sub(MAX_KEPT_FAILURES);
            server.failures.drain(..over);
        }
        Ok(())
    })
}

/// Sends one test message and says whether the push service took it: `None` when the browser isn't subscribed (any more).
pub fn send_test(tasks_dir: &Path, endpoint: &str) -> LoTaRResult<Option<PushOptions>> {
    let key = server_key(tasks_dir);
    let state = state()?;
    let device = state.servers.get(&key).and_then(|server| server.devices.iter().find(|device| device.subscription.endpoint == endpoint));
    let (Some(device), Some(vapid)) = (device, &state.key) else {
        return Ok(None);
    };
    let message = Message {
        title: "Notifications are on".into(),
        body: "This device gets LoTaR's notifications.".into(),
        url: "/preferences".into(),
        // As silent as the waiting tickets it gets, so the choice can be tried.
        silent: device.options.waiting == crate::api_types::PushLevel::Silent,
        keep: device.options.keep_on_screen,
    };
    match send(vapid, &device.subscription, &message) {
        Sent::Taken => Ok(Some(device.options.clone())),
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

/// Sends each device its messages, each device on its own thread, so one push service that hangs holds up no other
/// device.
fn deliver(server: &str, vapid: &Vapid, devices: &[Device], notices: &[Notice]) {
    for device in devices {
        let messages = notice::messages(notices, &device.options);
        if messages.is_empty() {
            continue;
        }
        let (server, vapid, subscription) = (server.to_string(), vapid.clone(), device.subscription.clone());
        let spawned = std::thread::Builder::new().name("lotar-push".into()).spawn(move || {
            for message in &messages {
                if !deliver_one(&server, &vapid, &subscription, message) {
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

/// Announces what this server's last look didn't have, and what `events` since then say happened.
fn look(server: &str, served: &Served, events: Vec<Notice>) -> LoTaRResult<()> {
    let before = state()?;
    let Some(entry) = before.servers.get(server).filter(|entry| !entry.devices.is_empty()) else {
        return Ok(());
    };
    // Read before the lock: it can take a while in a large repository.
    let waiting = served.waiting();
    let wants_tickets = !entry.followed.is_empty() || entry.asks(|options| options.assigned) || !events.is_empty();
    let tickets = if wants_tickets { served.tickets() } else { None };
    let folders = served.folder_keys();
    let announced = change(|state| {
        let State { key: Some(vapid), servers } = state else {
            return Ok(None);
        };
        // The last device can have gone since the check above.
        let Some(entry) = servers.get_mut(server).filter(|entry| !entry.devices.is_empty()) else {
            return Ok(None);
        };
        entry.folders = folders;
        let mut notices = Vec::new();
        if let Some(waiting) = &waiting {
            let new = waiting.iter().filter(|ticket| !entry.waiting.contains(&ticket.ticket_id));
            notices.extend(new.map(Notice::waiting));
            entry.waiting = ids(waiting);
        }
        if let Some(tickets) = &tickets {
            if entry.asks(|options| options.assigned) {
                let mine = notice::mine(tickets);
                if let Some(before) = &entry.assigned {
                    notices.extend(mine.difference(before).filter_map(|id| tickets.get(id).map(|ticket| Notice::assigned(id, ticket))));
                }
                entry.assigned = Some(mine);
            }
            for (id, seen) in &mut entry.followed {
                if let Some(ticket) = tickets.get(id) {
                    notices.extend(Notice::changed(id, seen, ticket));
                    *seen = ticket.seen.clone();
                }
            }
        }
        for mut notice in events {
            notice.describe(tickets.as_ref(), &entry.followed);
            notices.push(notice);
        }
        notices.append(&mut entry.failures);
        Ok(Some((vapid.clone(), entry.devices.clone(), notices)))
    })?;
    if let Some((vapid, devices, notices)) = announced
        && !notices.is_empty()
    {
        deliver(server, &vapid, &devices, &notices);
    }
    Ok(())
}

fn has_failures(server: &str) -> bool {
    state().is_ok_and(|state| state.servers.get(server).is_some_and(|server| !server.failures.is_empty()))
}

/// Watches what happens on `served` for as long as the server runs.
pub fn start(served: Served) {
    let server = server_key(served.primary());
    let events = crate::api_events::subscribe();
    // One change often comes as several events.
    let settle = if is_fast_test() { Duration::from_millis(100) } else { Duration::from_secs(1) };
    // Failures of other processes come through the state file only.
    let poll = if is_fast_test() { Duration::from_millis(100) } else { Duration::from_secs(5) };
    let spawned = std::thread::Builder::new().name("lotar-push-watch".into()).spawn(move || {
        let mut happened = Vec::new();
        loop {
            if let Err(err) = look(&server, &served, std::mem::take(&mut happened)) {
                warn(format_args!("{err}"));
            }
            loop {
                match events.recv_timeout(poll) {
                    Ok(event) => {
                        let notice = Notice::event(&event);
                        let wakes = !notice.is_empty()
                            || matches!(
                                event.kind.as_str(),
                                "task_created" | "task_updated" | "task_deleted" | "config_updated" | "sync_failed" | "automation_failed"
                            );
                        happened.extend(notice);
                        if wakes {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) if has_failures(&server) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            let deadline = Instant::now() + settle;
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                match events.recv_timeout(left) {
                    Ok(event) => happened.extend(Notice::event(&event)),
                    Err(_) => break,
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
    fn a_device_stored_before_the_choices_gets_the_defaults() {
        let device: Device = serde_json::from_str(r#"{"endpoint":"https://push.example/x","keys":{"p256dh":"p","auth":"a"}}"#).unwrap();
        assert_eq!((device.subscription.endpoint.as_str(), device.options), ("https://push.example/x", PushOptions::default()));
    }
}
