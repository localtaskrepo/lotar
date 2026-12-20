//! Agent job tool schemas.

use super::*;

pub(super) fn make_agent_run_tool() -> Value {
    json!({
        "name": "agent_run",
        "description": "Start an agent job for a ticket: in the running lotar serve instance, else queued for the queue worker, so it outlives this session. The agent will execute the prompt in a worktree (if enabled). Returns job details including the job ID for status tracking.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ticket_id": {"type": "string", "description": "The ticket ID to run the agent on (e.g. PROJ-1)"},
                "prompt": {"type": "string", "description": "Instructions for the agent"},
                "runner": {"type": ["string", "null"], "description": format!("Runner type: {}", crate::config::types::AgentRunnerKind::NAMES.join(", "))},
                "agent": {"type": ["string", "null"], "description": "Agent profile name from config"},
                "model": {"type": ["string", "null"], "description": "Model for this run, overriding the profile's (for example sonnet or gpt-5.5)"},
                "effort": {"type": ["string", "null"], "description": "Reasoning effort for this run, overriding the profile's (for example low or high)"},
                "provider": {"type": ["string", "null"], "description": "Provider for this run, overriding the profile's (t3 runner: a T3 Code provider instance such as claudeAgent or codex)"}
            },
            "required": ["ticket_id", "prompt"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_agent_status_tool() -> Value {
    json!({
        "name": "agent_status",
        "description": "Get the status of an agent job by ID. Returns job details including status, exit code, last message, and timing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "The job ID to check"}
            },
            "required": ["id"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_agent_list_jobs_tool() -> Value {
    json!({
        "name": "agent_list_jobs",
        "description": "List all agent jobs of the tasks folder, from every process, the queue and the job logs, with queue statistics. Jobs are sorted newest first. Returns running, queued, completed, failed, and cancelled jobs.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    })
}

pub(super) fn make_agent_cancel_tool() -> Value {
    json!({
        "name": "agent_cancel",
        "description": "Cancel a running or queued agent job. Returns whether the job was cancelled.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "The job ID to cancel"}
            },
            "required": ["id"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_agent_send_message_tool() -> Value {
    json!({
        "name": "agent_send_message",
        "description": "Send a follow-up message to a running agent job, as the next turn of its session. Works for a running job of every runner except `command`, which does not take messages; a job another process runs (the queue worker) gets it through its session. Returns updated job details.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "The running job ID"},
                "message": {"type": "string", "description": "The message to send to the agent"}
            },
            "required": ["id", "message"],
            "additionalProperties": false
        }
    })
}
