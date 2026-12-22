//! The errors of agent jobs, beside those of the task layer they build on.

use std::fmt;

use crate::config::ConfigError;
pub use lotar_tasks::errors::*;

/// Why something about agent jobs failed: what went wrong as text, or the
/// error of the task service it came from.
#[derive(Debug)]
pub enum AgentError {
    /// Says what failed, in full. An `io::Error` becomes one only with
    /// its context, so there is no conversion from it.
    Message(String),
    /// An agent host doesn't answer over ssh; says so in full.
    HostDown(String),
    Service(LoTaRError),
}

pub type AgentResult<T> = Result<T, AgentError>;

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(message) | Self::HostDown(message) => f.write_str(message),
            Self::Service(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for AgentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Message(_) | Self::HostDown(_) => None,
            Self::Service(error) => error.source(),
        }
    }
}

impl From<String> for AgentError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for AgentError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_string())
    }
}

impl From<LoTaRError> for AgentError {
    fn from(error: LoTaRError) -> Self {
        Self::Service(error)
    }
}

impl From<ConfigError> for AgentError {
    fn from(error: ConfigError) -> Self {
        Self::Service(error.into())
    }
}

impl From<AgentError> for LoTaRError {
    fn from(error: AgentError) -> Self {
        match error {
            AgentError::Message(message) | AgentError::HostDown(message) => Self::Message(message),
            AgentError::Service(error) => error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converting_keeps_the_text_and_the_kind() {
        let plain = LoTaRError::from(AgentError::from("no worktree"));
        assert!(matches!(plain, LoTaRError::Message(_)));
        assert_eq!(plain.to_string(), "no worktree");

        let down = LoTaRError::from(AgentError::HostDown("dyson doesn't answer".to_string()));
        assert!(matches!(&down, LoTaRError::Message(text) if text == "dyson doesn't answer"), "{down:?}");

        let error = AgentError::from(LoTaRError::TaskNotFound("DEV-1".to_string()));
        let text = error.to_string();
        let kept = LoTaRError::from(error);
        assert!(matches!(kept, LoTaRError::TaskNotFound(_)));
        assert_eq!(kept.to_string(), text);
    }
}
