use serde::de::Deserializer;
use serde::{Deserialize, Serialize};

mod insights;
mod project;
mod reference;
mod relationship;
mod release;
mod scan;
mod sprint;
mod sync;
mod task;
mod task_body;

pub use insights::*;
pub use project::*;
pub use reference::*;
pub use relationship::*;
pub use release::*;
pub use scan::*;
pub use sprint::*;
pub use sync::*;
pub use task::*;
pub use task_body::{TASK_CREATE_KEYS, TASK_UPDATE_KEYS};

/// Configuration endpoints serialize this shared resolved contract, including
/// project-only `review_reviewers` (empty for global resolution).
pub type ResolvedConfigDTO = crate::config::types::ResolvedConfig;

// Single lifecycle-visibility enum shared by the storage filter and the API
// list filter (DEV-92). Defined in the storage layer next to `TaskFilter`.
pub use crate::storage::filter::DeletionFilter;

/// The `error` object of every REST error response: `{"error": ApiErrorPayload}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiErrorPayload {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let inner = Option::<T>::deserialize(deserializer)?;
    Ok(Some(inner))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn api_error_payload_leaves_out_missing_details() {
        let body = serde_json::to_value(ApiErrorPayload { code: "NOT_FOUND".into(), message: "gone".into(), details: None }).unwrap();
        assert_eq!(body, json!({"code": "NOT_FOUND", "message": "gone"}));
    }
}
