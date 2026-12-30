# Error Model

LoTaR surfaces consistent error envelopes across the REST API, CLI, and MCP stdio server so that automation can react the same way everywhere.


## REST API

Every REST response is either `{"data": ...}` (success) or `{"error": { ... }}`.

```json
HTTP/1.1 404 Not Found
{
	"error": {
		"code": "NOT_FOUND",
		"message": "Task not found: DEV-404",
		"details": {"reason": "task_not_found", "id": "DEV-404"}
	}
}
```

| HTTP status | `error.code` | When it is returned | Source |
| --- | --- | --- | --- |
| `400` | `INVALID_ARGUMENT` | Request validation failures: missing parameters, malformed JSON bodies, invalid filters, priority/type parsing errors, invalid task IDs, or git preconditions. |
| `404` | `NOT_FOUND` | Task or sprint lookups that miss (e.g., comment edits, sprint lifecycle updates). |
| `405` | `METHOD_NOT_ALLOWED` | The path exists but not for this method; the `Allow` header lists the methods. |
| `409` | `CONFLICT` | The task changed since it was loaded (`expected_modified` on a task update), a comment changed since (`expected_text` on `/api/tasks/comment/update`), the config or the automation rules changed since they were loaded (`expected_version` on `/api/config/set` and `/api/automation/set`), or a hub serves two folders with the same prefix. |
| `413` | `FILE_TOO_LARGE` | The repository file viewer was asked for a file above its size limit. |
| `500` | `INTERNAL` | Anything that bubbles up from storage/config IO, YAML parsing, or service errors. The message mirrors the underlying error for easier debugging. |
| `500` | `SERIALIZE` | Only emitted when the server fails to encode the JSON payload. Indicates a bug; retrying usually succeeds once the underlying issue is fixed. |

`details` is optional; it appears when a service reported the failure. Match on `details.reason`, not on the message text: `validation`, `invalid_task_id`, `task_not_found`, `sprint_not_found`, `release_not_found`, `job_not_found`, `job_ended`, `project_not_found`, `conflict`, `serialization`, `index`, `config`, `io`, `message`, `sprint_cleanup_failed` or `partly_changed`. The other fields depend on the reason: `id`, `sprint`, `release` or `project` names what was missing, `job_ended` names a job that ended before the request (`id`, and how in `status`), `message` is the error's own text, and `busy: true` on `io` means another writer holds the storage lock, so the same request can succeed later. `partly_changed` means that a change to several tickets failed at the ticket `id` after it had changed the tickets in `changed`; `source` holds the failure.

## CLI

- Commands exit with `0` on success and `1` on errors. `lotar verify` exits `1` for blocking findings and `2` when it could not verify; `lotar agent check-lock -- <command>` exits with the command's exit code.
- Errors are rendered through the same output renderer used by the rest of the CLI:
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

Standard JSON-RPC codes used by the MCP server:

| Code | Meaning |
| --- | --- |
| `-32700` | Parse error while reading the request stream.
| `-32600` | Invalid request (malformed JSON-RPC envelope).
| `-32601` | Method/tool not found.
| `-32602` | Invalid or missing params (used extensively across handlers).
| `-32603` | Internal error (resolver/storage failures, serialization issues).

Tool failures that are not protocol errors (validation, not found, conflicts, failed task, config, sprint or job operations) do not come back as JSON-RPC errors. The response is a successful result with `result.isError: true` and the message plus its details as text in `result.content`; under `tools/call` it also carries `result.functionResponse.response` (`isError`, `message`, `data`). Only the reserved codes -32700 to -32600 above stay JSON-RPC errors.

See also: [API Quick Reference](./api-quick-reference.md) for endpoint-specific success payloads.
