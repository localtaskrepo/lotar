# Error Model

LoTaR surfaces consistent error envelopes across the REST API, CLI, and MCP stdio server so that automation can react the same way everywhere.

## REST API

Every REST response is either `{"data": ...}` (success) or `{"error": { ... }}`.

```http
HTTP/1.1 400 Bad Request
{
	"error": {
		"code": "INVALID_ARGUMENT",
		"message": "priority must exist in config",
		"details": {"field": "priority"}
	}
}
```

| HTTP status | `error.code` | When it is returned | Source |
| --- | --- | --- | --- |
| `400` | `INVALID_ARGUMENT` | Request validation failures: missing parameters, malformed JSON bodies, invalid filters, priority/type parsing errors, invalid task IDs, or git preconditions. Raised through `bad_request(..)` in `crates/lotar-lib/src/routes/mod.rs`. |
| `405` | `METHOD_NOT_ALLOWED` | The path exists but not for this method; the `Allow` header lists the methods (`crates/lotar-lib/src/api_server.rs`). |
| `404` | `NOT_FOUND` | Task or sprint lookups that miss (e.g., comment edits, sprint lifecycle updates). Uses `not_found(..)` in `crates/lotar-lib/src/routes/mod.rs`. |
| `409` | `CONFLICT` | The task changed since the caller read it (`expected_modified`), a comment did (`expected_text`), the config or the automation rules did (`expected_version`), or a hub folder conflict. `conflict(..)` in `crates/lotar-lib/src/routes/mod.rs`. |
| `413` | `FILE_TOO_LARGE` | The repository file viewer was asked for a file above its size limit (`crates/lotar-lib/src/routes/files.rs`). |
| `500` | `INTERNAL` | Storage/config IO, YAML parsing, or service errors mapped as internal failures. Sourced via `internal(..)` and the domain mapper in `crates/lotar-lib/src/routes/mod.rs`. |
| `500` | `SERIALIZE` | Server JSON encoding failure (`json_serialize_error` in `crates/lotar-lib/src/routes/mod.rs`); an implementation error, not a promised transient retry condition. |

`details` is optional; it appears when a handler adds structured context to the `internal(..)` payload.

## CLI

- Commands exit with `0` on success and `1` on an error. Exceptions: `lotar verify` exits `1` for blocking findings and `2` when it could not verify, and `lotar agent check-lock` exits with its command's code.
- Errors are rendered through `OutputRenderer::emit_error` (`crates/lotar-core/src/output/mod.rs`):
	- Text mode writes `❌ message` to `stderr`.
	- `--format=json` still writes to `stderr`, but the payload becomes `{"status":"error","message":"..."}` so scripts can parse it. Standard output stays clean for successful JSON payloads.
- Warnings and validation hints also go to `stderr`, so automation should treat `stdout` as the canonical data channel.

## MCP (Model Context Protocol)

The MCP server implements JSON-RPC 2.0 and mirrors the spec’s error structure:

```json
{
	"jsonrpc": "2.0",
	"id": 42,
	"error": {
		"code": -32602,
		"message": "Missing id",
		"data": {"field": "id"}
	}
}
```

Standard JSON-RPC codes used in `crates/lotar-lib/src/mcp/server.rs`:

| Code | Meaning |
| --- | --- |
| `-32700` | Parse error while reading the request stream.
| `-32600` | Invalid Request (valid JSON that is not a request envelope).
| `-32002` | Server not initialized (request before `notifications/initialized`).
| `-32601` | Method/tool not found.
| `-32602` | Invalid or missing params (used extensively across handlers).
| `-32603` | Internal error (resolver/storage failures, serialization issues).

Domain-specific codes introduced in `crates/lotar-lib/src/mcp/server/handlers/*`:

| Code | Meaning |
| --- | --- |
| `-32000` | Task creation failed (`TaskService::create`).
| `-32001` | Config read/show error.
| `-32002` | Config write/set failure, or an unresolvable `@me` (also the protocol's Server not initialized, above).
| `-32004` | Resource missing (tasks or sprints not found).
| `-32005` | Task update failed.
| `-32006` | Task delete failed.
| `-32007` | Task restore, archive/unarchive or move failed.

Each handler populates `error.data.message` with the underlying `TaskService` or `SprintService` error string so the client can present the exact cause.

See also: [API Quick Reference](./api-quick-reference.md) for endpoint-specific success payloads.
