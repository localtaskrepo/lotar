//! Notifications of the web app over Web Push (DEV-2515).

use serde::{Deserialize, Serialize};

/// `POST /api/push/key`: the key a browser subscribes with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushKey {
    /// The server's VAPID public key: an uncompressed P-256 point, base64url.
    pub public_key: String,
}

/// Whether this server notifies one browser: the answer of the other `/api/push/` endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushDevice {
    pub subscribed: bool,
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
