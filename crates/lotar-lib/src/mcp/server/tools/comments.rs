//! Task comment tool schemas.

use super::*;

pub(super) fn make_task_comment_add_tool(_enum_hints: Option<&EnumHints>) -> Value {
    json!({
        "name": "task_comment_add",
        "description": "Append a comment to a task and record a history entry. With `question`, `text` is a question the owner answers by choosing an option; with `answer`, the comment answers a question (default: the last open one) and applies the chosen options' `set`; with `review`, the comment reports a review's verdict and findings and `text` is its summary. With `report`, a plain comment carries commits, checks and its next step; reports cannot accompany question, answer or review. Returns {task}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "text": {"type": "string", "description": "The comment; with `question` the question itself, with `answer` an optional note, with `review` an optional summary."},
                "question": {
                    "type": ["object", "null"],
                    "description": "Ask a question with options.",
                    "properties": {
                        "options": {
                            "type": "array",
                            "description": "At least one option.",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "key": {"type": "string", "description": "Short key: letters, digits, '-' or '_'."},
                                    "label": {"type": "string"},
                                    "set": {
                                        "type": ["object", "null"],
                                        "description": "Fields choosing this option sets, as an automation `set:`. null or an empty value clears assignee, reporter, due_date, effort and tags; status, priority and type can't be cleared.",
                                        "properties": {
                                            "status": {"type": "string"},
                                            "assignee": {"type": ["string", "null"], "description": super::tasks::PERSON_VALUES},
                                            "reporter": {"type": ["string", "null"], "description": super::tasks::PERSON_VALUES},
                                            "priority": {"type": "string"},
                                            "type": {"type": "string"},
                                            "due_date": {"type": ["string", "null"], "description": format!("{} A relative date counts from the day of the answer.", super::tasks::DUE_DATE_VALUES)},
                                            "effort": {"type": ["string", "null"]},
                                            "tags": {"type": ["array", "null"], "items": {"type": "string"}}
                                        },
                                        "additionalProperties": false
                                    }
                                },
                                "required": ["key", "label"],
                                "additionalProperties": false
                            }
                        },
                        "recommended": {"type": ["string", "null"], "description": "Key of the recommended option."},
                        "multiple": {"type": ["boolean", "null"], "description": "Several options may be chosen (default false)."},
                        "other": {"type": ["boolean", "null"], "description": "A free-text answer is allowed (default true)."}
                    },
                    "required": ["options"],
                    "additionalProperties": false
                },
                "answer": {
                    "type": ["object", "null"],
                    "description": "Answer a question comment.",
                    "properties": {
                        "to": {"type": ["string", "null"], "description": "The question comment's date (or a unique start of it); default: the last open question."},
                        "choice": {"type": ["string", "array", "null"], "items": {"type": "string"}, "description": "Chosen option key(s); omit for a free-text answer in `text`."},
                        "note": {"type": ["string", "null"]},
                        "via": {"type": ["string", "null"], "description": "A relayed answer: where the answerer gave it, e.g. an inbox ticket or thread."},
                        "relayed_by": {"type": ["string", "null"], "description": "A relayed answer: who passed it on, e.g. the agent posting it."}
                    },
                    "additionalProperties": false
                },
                "review": {
                    "type": ["object", "null"],
                    "description": "Report a review: `text` is the summary.",
                    "properties": {
                        "verdict": {"type": "string", "enum": ["pass", "block"]},
                        "commit": {"type": ["string", "null"], "description": "The commit reviewed."},
                        "findings": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "summary": {"type": "string"},
                                    "file": {"type": ["string", "null"]},
                                    "line": {"type": ["integer", "null"], "minimum": 1, "description": "Line in `file`."},
                                    "blocking": {"type": "boolean", "description": "Must be fixed before the work goes on (default false); a `pass` review has none."}
                                },
                                "required": ["summary"],
                                "additionalProperties": false
                            }
                        }
                    },
                    "required": ["verdict"],
                    "additionalProperties": false
                },
                "report": {
                    "type": ["object", "null"],
                    "description": "A hand-off report with a plain comment; `text` stays the prose summary.",
                    "properties": {
                        "commits": {"type": "array", "items": {"type": "object", "properties": {"hash": {"type": "string"}, "what": {"type": "string"}}, "required": ["hash"], "additionalProperties": false}},
                        "checks": {"type": "array", "items": {"type": "object", "properties": {"command": {"type": "string"}, "result": {"type": "string", "enum": ["passed", "failed", "not_run"]}, "reason": {"type": "string", "description": "Why it failed or did not run."}}, "required": ["command", "result"], "additionalProperties": false}},
                        "next": {"type": "string", "description": "The next step."}
                    },
                    "additionalProperties": false
                }
            },
            "required": ["id"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_task_comment_update_tool(_enum_hints: Option<&EnumHints>) -> Value {
    json!({
        "name": "task_comment_update",
        "description": "Update an existing task comment by 0-based index and record a history entry. Returns {task}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "index": {"type": "integer", "minimum": 0, "description": "0-based comment index."},
                "text": {"type": "string"}
            },
            "required": ["id", "index", "text"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_task_comment_delete_tool(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "index": {"type": "integer", "minimum": 0, "description": "0-based comment index, counting deleted comments."}
            },
            "required": ["id", "index"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_task_bulk_comment_add_tool(_enum_hints: Option<&EnumHints>) -> Value {
    json!({
        "name": "task_bulk_comment_add",
        "description": "Append the same comment to multiple tasks. Returns {updated, failed}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ids": {"type": "array", "items": {"type": "string"}},
                "text": {"type": "string"},
                "stop_on_error": {"type": ["boolean", "null"]}
            },
            "required": ["ids", "text"],
            "additionalProperties": false
        }
    })
}
