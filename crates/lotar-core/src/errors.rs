use crate::config::types::ConfigError;
use std::error::Error;
use std::fmt;

/// Why a job can't start on a ticket now: another one has it. Its text is
/// the whole message, without [`LoTaRError`]'s prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketBusy {
    pub ticket: String,
    /// What an ended job left running that holds the ticket; `None` when a
    /// job itself is active.
    pub held_by: Option<String>,
}

impl fmt::Display for TicketBusy {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Ticket '{}' already has an active job", self.ticket)?;
        self.held_by.as_ref().map_or(Ok(()), |held_by| write!(f, ": {held_by}"))
    }
}

/// Error types for LoTaR operations
#[derive(Debug)]
pub enum LoTaRError {
    IoError(std::io::Error),
    SerializationError(String),
    TaskNotFound(String),
    SprintNotFound(u32),
    ReleaseNotFound(u32),
    /// No agent job has this id.
    JobNotFound(String),
    /// The agent job ended before, with this status: nothing was changed.
    JobEnded {
        id: String,
        status: String,
    },
    InvalidTaskId(String),
    ProjectNotFound(String),
    ValidationError(String),
    /// A validation error to its readers; the queue worker waits on it
    /// instead of counting a failed start.
    TicketBusy(TicketBusy),
    IndexError(String),
    /// The configuration could not be read, parsed or resolved.
    Config(ConfigError),
    /// A complete message for the reader, shown without a prefix.
    Message(String),
    /// What the caller read changed since: a task (`expected_modified`,
    /// DEV-301), a comment (`expected_text`, DEV-2310), the automation
    /// rules or a config (`expected_version`, DEV-2266 and DEV-2271).
    /// Nothing was written.
    Conflict(String),
    /// The sprint file is gone but the task reference check or cleanup
    /// after it failed (DEV-1253): a retry finds no sprint, so callers name
    /// the cleanup, not the delete. `source` classifies the failure.
    SprintCleanupFailed {
        sprint: u32,
        source: Box<LoTaRError>,
    },
    /// A change to several tickets stopped at `failed` after it had changed
    /// `changed` (DEV-1721). `source` classifies the failure.
    PartlyChanged {
        changed: Vec<String>,
        failed: String,
        source: Box<LoTaRError>,
    },
}

impl fmt::Display for LoTaRError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            LoTaRError::IoError(err) => write!(f, "IO error: {}", err),
            LoTaRError::SerializationError(msg) => write!(f, "Serialization error: {}", msg),
            LoTaRError::TaskNotFound(id) => write!(f, "Task not found: {}", id),
            LoTaRError::SprintNotFound(id) => write!(f, "Sprint not found: {}", id),
            LoTaRError::ReleaseNotFound(id) => write!(f, "Release not found: #{}", id),
            LoTaRError::JobNotFound(id) => write!(f, "Job '{}' not found", id),
            LoTaRError::JobEnded { id, status } => write!(f, "Job '{id}' already ended: {status}"),
            LoTaRError::InvalidTaskId(id) => write!(f, "Invalid task ID: {}", id),
            LoTaRError::ProjectNotFound(name) => write!(f, "Project not found: {}", name),
            LoTaRError::ValidationError(msg) => write!(f, "Validation error: {}", msg),
            LoTaRError::TicketBusy(busy) => write!(f, "Validation error: {}", busy),
            LoTaRError::IndexError(msg) => write!(f, "Index error: {}", msg),
            LoTaRError::Config(err) => write!(f, "{}", err),
            LoTaRError::Message(msg) => f.write_str(msg),
            LoTaRError::Conflict(msg) => write!(f, "Conflict: {}", msg),
            LoTaRError::SprintCleanupFailed { sprint, source } => {
                write!(f, "Sprint #{sprint} deleted, but cleaning task references failed: {source}")
            }
            LoTaRError::PartlyChanged { changed, failed, source } if changed.is_empty() => write!(f, "Stopped at {failed}: {source}"),
            LoTaRError::PartlyChanged { changed, failed, source } => {
                write!(f, "Stopped at {failed} after changing {}: {source}", changed.join(", "))
            }
        }
    }
}

impl Error for LoTaRError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            LoTaRError::SprintCleanupFailed { source, .. } | LoTaRError::PartlyChanged { source, .. } => Some(source.as_ref()),
            LoTaRError::IoError(err) => Some(err),
            LoTaRError::Config(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for LoTaRError {
    fn from(error: std::io::Error) -> Self {
        LoTaRError::IoError(error)
    }
}

impl From<ConfigError> for LoTaRError {
    fn from(error: ConfigError) -> Self {
        LoTaRError::Config(error)
    }
}

impl From<String> for LoTaRError {
    fn from(message: String) -> Self {
        LoTaRError::Message(message)
    }
}

impl From<&str> for LoTaRError {
    fn from(message: &str) -> Self {
        LoTaRError::Message(message.to_string())
    }
}

impl From<serde_yaml_ng::Error> for LoTaRError {
    fn from(error: serde_yaml_ng::Error) -> Self {
        LoTaRError::SerializationError(error.to_string())
    }
}

pub type LoTaRResult<T> = Result<T, LoTaRError>;
