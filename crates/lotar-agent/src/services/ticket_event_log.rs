//! A ticket's event log (DEV-1027): lotar's status notes on a ticket (a job
//! waits for its prerequisites, a rule skipped its run), kept beside the job
//! logs outside git instead of as
//! comments in the ticket file. One JSON-lines file per ticket, `<logs dir>/ticket-<ID>.jsonl`; the
//! task timeline shows its events next to the comments.

use crate::config::AgentConfigExt;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::agent_log_service::{effective_logs_dir, prepare_logs_dir, resolve_logs_dir};
use crate::services::jsonl;
use crate::services::task_service::{CommentContext, TaskService};
use crate::storage::manager::Storage;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TicketEvent {
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub actor: Option<String>,
    pub text: String,
}

/// A ticket's event log file: `ticket-<ID>.jsonl`.
pub fn is_ticket_event_log(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "jsonl") && path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("ticket-"))
}

/// Where the ticket's events go: its project's job log folder. `None` when
/// that project turned job logs off.
fn log_path(tasks_dir: &Path, ticket_id: &str) -> LoTaRResult<Option<PathBuf>> {
    let id = ticket_id.trim();
    if id.is_empty() || id.contains(['/', '\\']) || id.starts_with('.') {
        return Err(LoTaRError::ValidationError(format!("Invalid ticket id '{ticket_id}'")));
    }
    let project = crate::storage::TaskId::parse(id).map(|parsed| parsed.project).ok();
    let configured = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok().and_then(|config| config.agent().agent_logs_dir.clone());
    let Some(dir) = effective_logs_dir(tasks_dir, configured.as_deref()) else {
        return Ok(None);
    };
    let root = tasks_dir.parent().unwrap_or(tasks_dir);
    Ok(Some(resolve_logs_dir(root, &dir).join(format!("ticket-{id}.jsonl"))))
}

/// Append an `automation` event to the ticket's log. `Err` when the log is
/// off or can't be written.
pub fn append(tasks_dir: &Path, ticket_id: &str, text: &str) -> LoTaRResult<()> {
    let Some(path) = log_path(tasks_dir, ticket_id)? else {
        return Err(LoTaRError::ValidationError("job logs are off (agent_logs_dir)".to_string()));
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        prepare_logs_dir(parent);
    }
    let event = TicketEvent { at: crate::utils::time::now_rfc3339(), actor: Some("automation".to_string()), text: text.to_string() };
    let line = serde_json::to_string(&event).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
    jsonl::append(&path, true, &line)?;
    Ok(())
}

/// The ticket's events, oldest first; none when there is no log. Lines that
/// don't parse are skipped.
pub fn load(tasks_dir: &Path, ticket_id: &str) -> Vec<TicketEvent> {
    let Ok(Some(path)) = log_path(tasks_dir, ticket_id) else {
        return Vec::new();
    };
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    jsonl::lines(BufReader::new(file)).map_while(Result::ok).filter_map(|line| serde_json::from_str(&line).ok()).collect()
}

/// A status note of lotar's on the ticket: an event in its log, or, when the
/// log can't take it, an `automation` comment, so the note isn't lost.
pub fn note(storage: &mut Storage, ticket_id: &str, text: &str) -> LoTaRResult<()> {
    let Err(err) = append(&storage.root_path, ticket_id, text) else {
        return Ok(());
    };
    eprintln!("[lotar][warn] {ticket_id}: the event log took no note ({err}); it goes to a comment");
    TaskService::add_comment_with_context(storage, ticket_id, text, CommentContext::automation()).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let tasks = dir.path().join(".tasks");
        fs::create_dir_all(&tasks).unwrap();
        (dir, tasks)
    }

    #[test]
    fn events_go_beside_the_job_logs_and_read_back_in_order() {
        let (_dir, tasks) = workspace();
        append(&tasks, "PX-1", "first").unwrap();
        append(&tasks, "PX-1", "second").unwrap();
        append(&tasks, "PX-2", "other").unwrap();
        let logs = tasks.join("@agent-logs");
        assert!(logs.join("ticket-PX-1.jsonl").exists());
        assert!(fs::read_to_string(logs.join(".gitignore")).unwrap().contains('*'), "the folder stays out of git");
        let texts: Vec<_> = load(&tasks, "PX-1").into_iter().map(|event| (event.actor, event.text)).collect();
        let automation = Some("automation".to_string());
        assert_eq!(texts, vec![(automation.clone(), "first".to_string()), (automation, "second".to_string())]);
        assert!(load(&tasks, "PX-3").is_empty());
    }

    #[test]
    fn a_line_cut_inside_a_character_hides_only_itself() {
        let (_dir, tasks) = workspace();
        append(&tasks, "PX-1", "first").unwrap();
        let path = tasks.join("@agent-logs/ticket-PX-1.jsonl");
        let mut log = fs::read(&path).unwrap();
        log.extend_from_slice(b"{\"text\":\"caf\xc3");
        fs::write(&path, log).unwrap();
        append(&tasks, "PX-1", "second").unwrap();
        assert_eq!(load(&tasks, "PX-1").into_iter().map(|event| event.text).collect::<Vec<_>>(), ["first", "second"]);
    }

    #[test]
    fn a_path_in_the_id_is_refused() {
        let (_dir, tasks) = workspace();
        assert!(append(&tasks, "../PX-1", "x").is_err());
        assert!(load(&tasks, "../PX-1").is_empty());
    }

    #[test]
    fn logs_off_refuses_the_event() {
        let (_dir, tasks) = workspace();
        fs::write(tasks.join("config.yml"), "agent_logs_dir: off\n").unwrap();
        assert!(append(&tasks, "PX-1", "x").is_err());
    }
}
