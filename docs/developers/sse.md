# SSE Events

`lotar serve` exposes a Server-Sent Events stream at `/api/events`. The handler lives in `crates/lotar-lib/src/web_server/sse.rs` and forwards everything emitted through `crate::api_events`, plus project-change signals from the filesystem watcher.

## Connect

```bash
curl -N "http://localhost:8080/api/events?kinds=task_created,task_updated"
```

The server responds with `text/event-stream`, sends an initial `retry: 1000` hint, and keeps the TCP connection open until the client disconnects. Heartbeat comments (`:heartbeat`) are emitted every ~15 seconds (2s when `LOTAR_TEST_FAST_IO=1`) so intermediaries know the stream is still alive.

## Query parameters

| Parameter | Details |
|-----------|---------|
| `debounce_ms` | Debounce window (default 100 ms). Left blank, the server falls back to `LOTAR_SSE_DEBOUNCE_MS`. In fast-IO mode the window is capped at 20 ms. |
| `kinds` / `topic` | Comma-separated, case-insensitive list of kinds to keep; all kinds are listed in the [help page](../help/sse.md#query-parameters). When omitted, all events flow through. `topic` is a legacy alias retained for compatibility. |
| `project` | Keep the events of one project prefix. The [help page](../help/sse.md#query-parameters) says what each kind matches on; the code is the `matches_project` match in `handle_sse_connection`. |
| `ready` | `true`/`1` requests a one-time `ready` event. Only honored when `LOTAR_SSE_READY=1` is set on the server. |

Combine filters freely: e.g., subscribe to only `task_created` from project `ENG` with a 50 ms debounce.

## Event kinds & payloads

Every kind and its payload is described in the [help page](../help/sse.md#event-kinds--payloads); add a new kind there, not here. Where the payloads are built:

- Task, config and error events: `crates/lotar-core/src/api_events.rs` (`TaskDTO` in `crates/lotar-core/src/api_types.rs`).
- Changes the file watcher sees, such as ID-only task events and `project_changed`: `crates/lotar-lib/src/web_server/watch.rs`.
- `sync_*`: `mod.rs` and, for `sync_progress`, `report.rs` in `crates/lotar-lib/src/services/sync_service/`.
- `automation_failed` and `automation_skipped`: `crates/lotar-agent/src/services/automation_service.rs`; the epic-close failure: `crates/lotar-tasks/src/services/epic.rs`.
- `agent_queue_changed` and `usage_changed`: `crates/lotar-agent/src/api_events.rs`; `agent_queue_stalled`: `check` in `crates/lotar-agent/src/services/queue_stall.rs`.
- `waiting_for_you`: `handle_sse_connection` counts it per stream, so it doesn't pass through `crate::api_events`.
- `agent_job_*`: `job_event_payload` in `crates/lotar-agent/src/services/agent_job_service/events.rs`. Every kind, also `agent_job_init` and `agent_job_question`, carries the same fields, `null` when unset; the help page shows the ones that matter per kind.

A kind that the `matches_project` match doesn't name is matched on the project of its `id`. Without a task ID in `id`, a stream with a `project` filter drops it (as `agent_queue_stalled`), so a new kind that spans projects needs its own arm there.

Every event is written as:

```
event: <kind>
data: <JSON payload>

```

## Attribution (`triggered_by`)

Handlers such as `task add`, `task update`, and config endpoints pass the resolved actor into `api_events::emit_*`. Identity is derived in this order: the agent job a write proves with `X-Lotar-Job-Identity` (`IdentitySource::AgentJob`) → the caller a forwarded write names in its `X-Lotar-Actor` header (`IdentitySource::Caller`) → config `default.reporter` → git user → system user → project manifest author. When resolution fails, `triggered_by` is omitted, so clients should treat it as optional.

## Debounce & delivery guarantees

`handle_sse_connection` buffers events and flushes them after the configured debounce window or when the connection has been idle long enough for a heartbeat. This reduces chatty bursts (e.g., bulk edits) without losing a change: `coalesce_into` (`crates/lotar-lib/src/web_server/sse.rs`) merges repeated `task_updated`, `project_changed` and `agent_queue_changed` events for the same task, project or queue within one window into one, where an ID-only `task_updated` never replaces a full one. Every other event is delivered as it came, and the buffer drains on timeout or disconnect. Use `debounce_ms=0` if you prefer immediate delivery.

## Filesystem watcher & snapshots

- The embedded watcher starts automatically when `lotar serve` finds a `.tasks` directory near the working directory. It is read-only and best-effort; failures merely disable project-change events.
- A `project_changed` event is emitted for each project that has a file created, modified, or removed under `.tasks/<PROJECT>/...`.
- Set `LOTAR_SSE_READY=1` and pass `ready=1` on the connection to receive a synthetic `ready` event. If you also include `project=<PREFIX>` and request `project_changed` in `kinds`, the server immediately emits a snapshot `{ "name": "<PREFIX>" }` (if that project directory already exists) to avoid watcher races. The snapshot is written inline and also forwarded through the normal event bus for other subscribers.

## Environment toggles

- `LOTAR_SSE_DEBOUNCE_MS` — Default debounce window when clients omit `debounce_ms`.
- `LOTAR_SSE_READY` — Enables the opt-in `ready`/snapshot behavior for test harnesses and automation.
- `LOTAR_TEST_FAST_IO` — Shortens debounce/heartbeat intervals; used by the integration suite to keep runs snappy.

## Related references

- [OpenAPI spec](../openapi.json) — `/api/events` parameters and response docs.
- [serve.md](serve.md) — broader server configuration (host/port/env vars).
