//! The whoami tool schema.

use super::*;

pub(super) fn make_whoami_tool() -> Value {
    json!({
        "name": "whoami",
        "description": "Resolve the current user identity used for '@me' (default_reporter -> git config -> system username).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "explain": {
                    "type": ["boolean", "null"],
                    "description": "When true, include detection details (sources checked, chosen value)."
                }
            },
            "additionalProperties": false
        }
    })
}
