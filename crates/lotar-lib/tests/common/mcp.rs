//! Call the MCP server in process, as one JSON-RPC line (DEV-1219).

use serde_json::{Value, json};

/// The JSON-RPC response to `method` with `params`.
pub fn request(id: u64, method: &str, params: Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
    serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).expect("MCP response is JSON")
}

/// The JSON-RPC response to a `tools/call` of tool `name`.
pub fn tool_call(id: u64, name: &str, arguments: &Value) -> Value {
    request(id, "tools/call", json!({"name": name, "arguments": arguments}))
}

/// The JSON a successful `tools/call` of `name` returns in its text content;
/// panics with the response when the call failed, also as an `isError` result.
pub fn tool_result(id: u64, name: &str, arguments: &Value) -> Value {
    let resp = tool_call(id, name, arguments);
    assert!(resp.get("error").is_none(), "{name}: {resp}");
    let text = resp["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name}: {resp}"));
    assert_ne!(resp["result"]["isError"], true, "{name}: {text}");
    serde_json::from_str(text).unwrap_or_else(|err| panic!("{name}: {err}: {text}"))
}
