//! Project tool schemas.

use super::*;

pub(super) fn make_project_list_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut properties = JsonMap::new();
    properties.insert(
        "limit".into(),
        json!({
            "type": ["number", "null"],
            "minimum": 1,
            "maximum": 200,
            "description": "Maximum number of projects to return per page (1-200). Defaults to 50."
        }),
    );
    properties.insert(
        "cursor".into(),
        json!({
            "type": ["string", "number", "null"],
            "description": "Opaque cursor string returned via nextCursor. Use null/omit for the first page."
        }),
    );
    properties.insert(
        "offset".into(),
        json!({
            "type": ["number", "null"],
            "description": "Alias for cursor (0-based)."
        }),
    );

    let mut tool = json!({
        "name": "project_list",
        "description": "List known projects and their prefixes for the current workspace root.",
        "inputSchema": {
            "type": "object",
            "properties": Value::Object(properties),
            "additionalProperties": false
        }
    });

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

pub(super) fn make_project_stats_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "project_stats",
        "description": "Return aggregate counts for a project (open/done, recent modified timestamp, top tags).",
        "inputSchema": {
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("name", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}
