//! Notifications of the web app over Web Push (DEV-2515).

use serde::{Deserialize, Serialize};

/// `POST /api/push/key`: the key a browser subscribes with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushKey {
    /// The server's VAPID public key: an uncompressed P-256 point, base64url.
    pub public_key: String,
}

/// How one device is told about a kind of event (DEV-2529).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PushLevel {
    #[default]
    Off,
    Silent,
    Sound,
}

/// What one device is told about. The default is what a device turned on before these choices gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PushOptions {
    /// A ticket starts waiting for you.
    pub waiting: PushLevel,
    /// A ticket you follow changes.
    pub followed: PushLevel,
    /// A ticket is assigned to you.
    pub assigned: PushLevel,
    /// An agent job fails.
    pub job_failed: PushLevel,
    /// The agent queue stalls.
    pub queue_stalled: PushLevel,
    /// A sync or automation rule fails.
    pub failure: PushLevel,
    /// An automation rule's `notify` action (DEV-2572).
    pub automation: PushLevel,
    /// Notifications stay on screen until dismissed, where the browser can do it.
    pub keep_on_screen: bool,
}

impl Default for PushOptions {
    fn default() -> Self {
        Self {
            waiting: PushLevel::Sound,
            followed: PushLevel::Silent,
            assigned: PushLevel::Off,
            job_failed: PushLevel::Off,
            queue_stalled: PushLevel::Off,
            failure: PushLevel::Off,
            automation: PushLevel::Sound,
            keep_on_screen: false,
        }
    }
}

/// Whether this server notifies one browser, and of what: the answer of the other `/api/push/` endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushDevice {
    pub subscribed: bool,
    /// The defaults for a browser that isn't subscribed.
    pub options: PushOptions,
}

/// `POST /api/push/options`: what a subscribed browser is told about from now on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushOptionsRequest {
    pub endpoint: String,
    pub options: PushOptions,
}

/// `POST /api/push/follow`: follow or unfollow a ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushFollowRequest {
    pub id: String,
    pub following: bool,
}

/// `GET` and `POST /api/push/follow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushFollow {
    pub following: bool,
    /// Whether any device has notifications on, so that following tells somebody.
    pub devices: bool,
}

/// `POST /api/push/subscribe`: a browser's `PushSubscription.toJSON()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSubscribeRequest {
    pub endpoint: String,
    pub keys: PushKeys,
}

/// The browser's keys, base64url: its P-256 public key and its authentication secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushKeys {
    pub p256dh: String,
    pub auth: String,
}

/// `POST /api/push/unsubscribe` and `POST /api/push/test`: the subscription they are for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushEndpointRequest {
    pub endpoint: String,
}
