use crate::errors::LoTaRError;
use serde::de::Deserializer;
use serde::{Deserialize, Serialize};

mod insights;
mod project;
mod push;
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
pub use push::*;
pub use reference::*;
pub use relationship::*;
pub use release::*;
pub use scan::*;
pub use sprint::*;
pub use sync::*;
pub use task::*;
pub use task_body::{TASK_CREATE_KEYS, TASK_UPDATE_KEYS, reject_unknown_keys};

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
    pub details: Option<ApiErrorDetails>,
}

/// `error.details`: which service error the answer names, so a client reads
/// `reason` instead of the message text (DEV-1218). A `message` here is the
/// error's own text, without the prefix `error.message` may carry.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum ApiErrorDetails {
    Validation {
        message: String,
    },
    InvalidTaskId {
        id: String,
    },
    TaskNotFound {
        id: String,
    },
    SprintNotFound {
        sprint: u32,
    },
    ReleaseNotFound {
        release: u32,
    },
    JobNotFound {
        id: String,
    },
    JobEnded {
        id: String,
        status: String,
    },
    ProjectNotFound {
        project: String,
    },
    Conflict {
        message: String,
    },
    Serialization {
        message: String,
    },
    Index {
        message: String,
    },
    Config {
        message: String,
    },
    /// `busy`: another writer holds the storage lock; the same request can
    /// succeed later.
    Io {
        message: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        busy: bool,
    },
    Message {
        message: String,
    },
    SprintCleanupFailed {
        sprint: u32,
        source: Box<ApiErrorDetails>,
    },
    /// Some of several tickets were changed before `id` failed.
    PartlyChanged {
        changed: Vec<String>,
        id: String,
        source: Box<ApiErrorDetails>,
    },
}

impl From<&LoTaRError> for ApiErrorDetails {
    fn from(error: &LoTaRError) -> Self {
        match error {
            LoTaRError::ValidationError(message) => Self::Validation { message: message.clone() },
            LoTaRError::TicketBusy(busy) => Self::Validation { message: busy.to_string() },
            LoTaRError::InvalidTaskId(id) => Self::InvalidTaskId { id: id.clone() },
            LoTaRError::TaskNotFound(id) => Self::TaskNotFound { id: id.clone() },
            LoTaRError::SprintNotFound(sprint) => Self::SprintNotFound { sprint: *sprint },
            LoTaRError::ReleaseNotFound(release) => Self::ReleaseNotFound { release: *release },
            LoTaRError::JobNotFound(id) => Self::JobNotFound { id: id.clone() },
            LoTaRError::JobEnded { id, status } => Self::JobEnded { id: id.clone(), status: status.clone() },
            LoTaRError::ProjectNotFound(project) => Self::ProjectNotFound { project: project.clone() },
            LoTaRError::Conflict(message) => Self::Conflict { message: message.clone() },
            LoTaRError::SerializationError(message) => Self::Serialization { message: message.clone() },
            LoTaRError::IndexError(message) => Self::Index { message: message.clone() },
            LoTaRError::Config(err) => Self::Config { message: err.to_string() },
            LoTaRError::IoError(err) => Self::Io { message: err.to_string(), busy: err.kind() == std::io::ErrorKind::WouldBlock },
            LoTaRError::Message(message) => Self::Message { message: message.clone() },
            LoTaRError::SprintCleanupFailed { sprint, source } => Self::SprintCleanupFailed { sprint: *sprint, source: Box::new(Self::from(source.as_ref())) },
            LoTaRError::PartlyChanged { changed, failed, source } => {
                Self::PartlyChanged { changed: changed.clone(), id: failed.clone(), source: Box::new(Self::from(source.as_ref())) }
            }
        }
    }
}

impl From<ApiErrorDetails> for LoTaRError {
    fn from(details: ApiErrorDetails) -> Self {
        use std::io::{Error, ErrorKind};
        match details {
            ApiErrorDetails::Validation { message } => Self::ValidationError(message),
            ApiErrorDetails::InvalidTaskId { id } => Self::InvalidTaskId(id),
            ApiErrorDetails::TaskNotFound { id } => Self::TaskNotFound(id),
            ApiErrorDetails::SprintNotFound { sprint } => Self::SprintNotFound(sprint),
            ApiErrorDetails::ReleaseNotFound { release } => Self::ReleaseNotFound(release),
            ApiErrorDetails::JobNotFound { id } => Self::JobNotFound(id),
            ApiErrorDetails::JobEnded { id, status } => Self::JobEnded { id, status },
            ApiErrorDetails::ProjectNotFound { project } => Self::ProjectNotFound(project),
            ApiErrorDetails::Conflict { message } => Self::Conflict(message),
            ApiErrorDetails::Serialization { message } => Self::SerializationError(message),
            ApiErrorDetails::Index { message } => Self::IndexError(message),
            ApiErrorDetails::Io { message, busy } => Self::IoError(Error::new(if busy { ErrorKind::WouldBlock } else { ErrorKind::Other }, message)),
            ApiErrorDetails::Config { message } | ApiErrorDetails::Message { message } => Self::Message(message),
            ApiErrorDetails::SprintCleanupFailed { sprint, source } => Self::SprintCleanupFailed { sprint, source: Box::new((*source).into()) },
            ApiErrorDetails::PartlyChanged { changed, id, source } => Self::PartlyChanged { changed, failed: id, source: Box::new((*source).into()) },
        }
    }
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
    use crate::errors::TicketBusy;
    use serde_json::json;

    #[test]
    fn api_error_payload_leaves_out_missing_details() {
        let body = serde_json::to_value(ApiErrorPayload { code: "NOT_FOUND".into(), message: "gone".into(), details: None }).unwrap();
        assert_eq!(body, json!({"code": "NOT_FOUND", "message": "gone"}));
    }

    /// Every service error reads back from its REST details with the same
    /// text and the same details.
    #[test]
    fn api_error_details_read_back_as_the_same_error() {
        use std::io::{Error, ErrorKind};
        let errors = [
            LoTaRError::ValidationError("bad enum".into()),
            LoTaRError::TicketBusy(TicketBusy { ticket: "DEV-9".into(), held_by: Some("the thread t1".into()) }),
            LoTaRError::InvalidTaskId("x: nope".into()),
            LoTaRError::TaskNotFound("DEV-9".into()),
            LoTaRError::SprintNotFound(4),
            LoTaRError::ReleaseNotFound(5),
            LoTaRError::JobNotFound("job-9".into()),
            LoTaRError::JobEnded { id: "job-9".into(), status: "completed".into() },
            LoTaRError::ProjectNotFound("NOPE".into()),
            LoTaRError::Conflict("changed".into()),
            LoTaRError::SerializationError("bad yaml".into()),
            LoTaRError::IndexError("stale".into()),
            LoTaRError::Config(crate::config::types::ConfigError::ParseError("line 3".into())),
            LoTaRError::IoError(Error::other("disk full")),
            LoTaRError::IoError(Error::new(ErrorKind::WouldBlock, "lock busy")),
            LoTaRError::Message("No sprints found.".into()),
            LoTaRError::SprintCleanupFailed { sprint: 3, source: Box::new(LoTaRError::IoError(Error::other("read-only"))) },
            LoTaRError::PartlyChanged {
                changed: vec!["DEV-1".into(), "DEV-2".into()],
                failed: "DEV-3".into(),
                source: Box::new(LoTaRError::IoError(Error::other("disk full"))),
            },
            LoTaRError::PartlyChanged { changed: Vec::new(), failed: "DEV-3".into(), source: Box::new(LoTaRError::SprintNotFound(4)) },
        ];
        for error in errors {
            let wire = serde_json::to_value(ApiErrorDetails::from(&error)).unwrap();
            let read: LoTaRError = serde_json::from_value::<ApiErrorDetails>(wire.clone()).unwrap().into();
            assert_eq!(read.to_string(), error.to_string(), "{wire}");
            if let (LoTaRError::IoError(read), LoTaRError::IoError(sent)) = (&read, &error) {
                assert_eq!(read.kind(), sent.kind());
            }
        }
        let busy = LoTaRError::TicketBusy(TicketBusy { ticket: "DEV-9".into(), held_by: None });
        assert_eq!(
            serde_json::to_value(ApiErrorDetails::from(&busy)).unwrap(),
            json!({"reason": "validation", "message": "Ticket 'DEV-9' already has an active job"})
        );
        let missing = serde_json::to_value(ApiErrorDetails::from(&LoTaRError::SprintNotFound(4))).unwrap();
        assert_eq!(missing, json!({"reason": "sprint_not_found", "sprint": 4}));
    }
}
