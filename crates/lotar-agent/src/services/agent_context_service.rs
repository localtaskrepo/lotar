use crate::config::AgentConfigExt;
use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::utils::time;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Component, Path, PathBuf};

const CONTEXT_LIMIT_DEFAULT: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentContextMessage {
    pub role: String,
    pub content: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentContextFile {
    pub ticket_id: String,
    pub updated_at: String,
    pub messages: Vec<AgentContextMessage>,
}

pub struct AgentContextService;

impl AgentContextService {
    pub fn load(tasks_dir: &Path, config: &ResolvedConfig, ticket_id: &str) -> LoTaRResult<Option<AgentContextFile>> {
        if !config.agent().agent_context_enabled {
            return Ok(None);
        }

        let mut path = resolve_context_path(tasks_dir, ticket_id, &config.agent().agent_context_extension)?;
        if !path.exists() {
            // Actual-root-aware read: a task stored in a sibling workspace
            // keeps its context next to its own task file.
            if let Some(actual) = actual_context_root(tasks_dir, ticket_id) {
                path = resolve_context_path(&actual, ticket_id, &config.agent().agent_context_extension)?;
            }
        }
        if !path.exists() {
            return Ok(None);
        }
        let payload = fs::read_to_string(&path)?;
        let parsed =
            serde_json::from_str::<AgentContextFile>(&payload).map_err(|err| LoTaRError::SerializationError(format!("Invalid context payload: {}", err)))?;
        Ok(Some(parsed))
    }

    pub fn append_messages(
        tasks_dir: &Path,
        config: &ResolvedConfig,
        ticket_id: &str,
        mut messages: Vec<AgentContextMessage>,
        limit: Option<usize>,
    ) -> LoTaRResult<()> {
        if !config.agent().agent_context_enabled {
            return Ok(());
        }

        let limit = limit.unwrap_or(CONTEXT_LIMIT_DEFAULT);
        let mut context = Self::load(tasks_dir, config, ticket_id)?.unwrap_or(AgentContextFile {
            ticket_id: ticket_id.to_string(),
            updated_at: time::now_rfc3339(),
            messages: Vec::new(),
        });

        context.messages.append(&mut messages);
        if context.messages.len() > limit {
            let start = context.messages.len().saturating_sub(limit);
            context.messages = context.messages[start..].to_vec();
        }
        context.updated_at = time::now_rfc3339();

        // Refuse cross-root writes BEFORE creating anything: the context file
        // must land inside the workspace root that actually holds the ticket,
        // next to its task file — never inside an unrelated primary root.
        if let Some(actual) = actual_context_root(tasks_dir, ticket_id) {
            return Err(LoTaRError::ValidationError(format!(
                "Ticket '{}' is stored in workspace tasks root {} and its context cannot be written from {}; run the command inside that workspace",
                ticket_id.trim(),
                actual.display(),
                tasks_dir.display()
            )));
        }

        let path = resolve_context_path(tasks_dir, ticket_id, &config.agent().agent_context_extension)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let payload = serde_json::to_string_pretty(&context).map_err(|err| LoTaRError::SerializationError(format!("Failed to serialize context: {}", err)))?;
        // A job starting on the ticket meanwhile reads the whole file or the old one.
        crate::storage::safety::atomic_write_file(&path, &payload)?;
        Ok(())
    }
}

impl AgentContextService {
    /// A ticket moved from `from` to `to` (DEV-1209): its context file is
    /// named after the ID, so it is renamed and the agent's conversation
    /// stays with the ticket. A failure leaves the move done and warns.
    pub fn carry_on_move(tasks_dir: &Path, from: &str, to: &str, source: &ResolvedConfig, target: &ResolvedConfig) {
        let (Ok(src), Ok(dst)) = (
            resolve_context_path(tasks_dir, from, &source.agent().agent_context_extension),
            resolve_context_path(tasks_dir, to, &target.agent().agent_context_extension),
        ) else {
            return;
        };
        if src.is_file()
            && !dst.exists()
            && let Err(err) = fs::rename(&src, &dst)
        {
            eprintln!("Warning: could not move agent context {} to {}: {err}", src.display(), dst.display());
        }
    }
}

pub fn build_user_message(content: &str) -> AgentContextMessage {
    AgentContextMessage { role: "user".to_string(), content: content.to_string(), at: time::now_rfc3339() }
}

pub fn build_assistant_message(content: &str) -> AgentContextMessage {
    AgentContextMessage { role: "assistant".to_string(), content: content.to_string(), at: time::now_rfc3339() }
}

/// The tasks root that actually holds `ticket_id`, when it differs from
/// `tasks_dir`. Returns `None` when the ticket lives in `tasks_dir` itself,
/// cannot be found, or is ambiguous (no root is guessed).
fn actual_context_root(tasks_dir: &Path, ticket_id: &str) -> Option<PathBuf> {
    let location = crate::storage::identity::resolve(tasks_dir, ticket_id.trim()).ok()?;
    if location.is_in_root(tasks_dir) { None } else { Some(location.root) }
}

/// Resolve the context file path.
/// Context files are stored at `<tasks_dir>/<PROJECT>/<TICKET_ID><extension>`,
/// right next to the task file itself. This makes the relationship clear
/// and allows easy filtering via gitignore.
fn resolve_context_path(tasks_dir: &Path, ticket_id: &str, extension: &str) -> LoTaRResult<PathBuf> {
    let trimmed = ticket_id.trim();
    if trimmed.is_empty() {
        return Err(LoTaRError::ValidationError("Missing ticket id".to_string()));
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err(LoTaRError::ValidationError("Invalid ticket id".to_string()));
    }
    if trimmed.chars().any(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')) {
        return Err(LoTaRError::ValidationError("Invalid ticket id".to_string()));
    }

    // Extract the project prefix from the canonical ID parse (e.g.,
    // "DICE-1" -> "DICE", "abc-ops-12" -> "abc-ops"). Prefixes are exact
    // case: no upper-case folding, so context files land in the project
    // directory that actually exists on disk.
    let project_prefix = crate::storage::TaskId::parse(trimmed).map_err(|err| LoTaRError::ValidationError(format!("Invalid ticket id: {err}")))?.project;

    // Build path: <tasks_dir>/<PROJECT>/<TICKET_ID><extension>
    let project_dir = tasks_dir.join(&project_prefix);
    let filename = format!("{}{}", trimmed, extension);
    let path = project_dir.join(&filename);

    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(LoTaRError::ValidationError("Invalid context path".to_string()));
    }

    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::GlobalConfig;

    // DEV-387: a job reading the context while another job appends to it saw
    // an empty file.
    #[test]
    fn readers_never_see_a_partly_written_context() {
        let dir = tempfile::tempdir().unwrap();
        let tasks_dir = dir.path().to_path_buf();
        let config = ResolvedConfig::from_global(GlobalConfig::default());
        let message = || vec![build_user_message(&"x".repeat(4096))];
        AgentContextService::append_messages(&tasks_dir, &config, "CTX-1", message(), None).unwrap();
        let writer = {
            let (tasks_dir, config) = (tasks_dir.clone(), config.clone());
            std::thread::spawn(move || {
                for _ in 0..30 {
                    AgentContextService::append_messages(&tasks_dir, &config, "CTX-1", message(), None).unwrap();
                }
            })
        };
        while !writer.is_finished() {
            AgentContextService::load(&tasks_dir, &config, "CTX-1").unwrap();
        }
        writer.join().unwrap();
    }
}
