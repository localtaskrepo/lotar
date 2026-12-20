//! Config and schema discovery tool schemas.

use super::*;

pub(super) fn make_config_show_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "config_show",
        "description": "Show the resolved configuration (global or project scope) so callers can discover allowed enum values.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "global": {"type": ["boolean", "null"]},
                "project": {"type": ["string", "null"]}
            },
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

pub(super) fn make_config_set_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "config_set",
        "description": "Update configuration strings at the selected scope. Returns validation warnings/info alongside the outcome.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "global": {"type": ["boolean", "null"]},
                "project": {"type": ["string", "null"]},
                "values": {"type": "object", "additionalProperties": {"type": "string"}}
            },
            "required": ["values"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

pub(super) fn make_schema_discover_tool() -> Value {
    json!({
        "name": "schema_discover",
        "description": "Return MCP tool definitions (schemas plus hints). Provide an optional tool name to narrow the response.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool": {
                    "type": ["string", "null"],
                    "description": "Optional tool name to filter (case-insensitive)."
                }
            },
            "additionalProperties": false
        }
    })
}
