# SSE Events

`lotar serve` exposes a Server-Sent Events stream at `/api/events`. The handler lives in `crates/lotar-lib/src/web_server/sse.rs` and forwards everything emitted through `crate::api_events`, plus project-change signals from the filesystem watcher.

## Connect

```bash
curl -N "http://localhost:4183/api/events?kinds=task_created,task_updated"
```

The server responds with `text/event-stream`, sends an initial `retry: 1000` hint, and keeps the TCP connection open until the client disconnects. Heartbeat comments (`:heartbeat`) are emitted every ~15 seconds (2s when `LOTAR_TEST_FAST_IO=1`) so intermediaries know the stream is still alive.

## Query parameters

| Parameter | Details |
|-----------|---------|
| `debounce_ms` | Debounce window (default 100 ms). Left blank, the server falls back to `LOTAR_SSE_DEBOUNCE_MS`. In fast-IO mode the window is capped at 20 ms. |
| `kinds` / `topic` | Comma-separated, case-insensitive list of kinds to keep. Kinds: `task_created`, `task_updated`, `task_deleted`, `task_error`, `task_order_changed`, `sprint_changed`, `release_changed`, `config_updated`, `project_changed`, `automation_failed`, `automation_skipped`, `agent_queue_changed`, `agent_queue_stalled`, `sync_started`, `sync_progress`, `sync_completed`, `sync_failed`, and the `agent_job_*` kinds (`started`, `progress`, `message`, `input`, `init`, `thought`, `plan`, `tool`, `question`, `transcript`, `stalled`, `orphaned`, `completed`, `failed`, `cancelled`, `paused`). When omitted, all events flow through. `topic` is a legacy alias retained for compatibility. |
| `project` | Filter events to a specific project prefix. Task events match when the task ID (e.g., `TEST-42`) shares that prefix; filesystem events match on their `{ "name": "<PROJECT>" }` payload; sync events match their top-level `project` payload (`null` never matches). |
| `ready` | `true`/`1` requests a one-time `ready` event. Only honored when `LOTAR_SSE_READY=1` is set on the server. |

Combine filters freely: e.g., subscribe to only `task_created` from project `ENG` with a 50 ms debounce.

## Event kinds & payloads

- `task_created` / `task_updated` — Two shapes. Changes made through this server carry the full `TaskDTO` JSON (see `crates/lotar-core/src/api_types.rs`), plus `triggered_by` when identity resolution succeeds. Changes the file watcher sees carry only `{ "id": "<PROJECT-N>" }` (`emit_watched_task` in `crates/lotar-lib/src/web_server/watch.rs`).
- `task_deleted` — `{ "id": "<PROJECT-N>", "triggered_by"?: string }`.
- `config_updated` — `{ "triggered_by"?: string }`; emitted after `lotar config set`, REST config writes in `crates/lotar-lib/src/routes/config.rs`, and automation `set` in `crates/lotar-lib/src/routes/automation.rs`.
- `project_changed` — `{ "name": "<PROJECT>" }`; raised by the `.tasks` watcher whenever YAML files are created, modified, or removed under that project.
- `sync_started` — `{ "run_id": "sync-...", "direction": "pull|push", "provider": "jira|github", "remote": "<remote>", "project": "<PREFIX>", "dry_run": true|false, "started_at": "..." }`.
- `sync_progress` — `{ "run_id": "sync-...", "summary": {"created":0,"updated":0,"skipped":0,"failed":0}, "entry": {"status":"created|updated|skipped|failed", "task_id": "PREFIX-1", "reference": "owner/repo#123", "message": "...", "at": "..."}, "project": "<PREFIX>", "remote": "<remote>", "direction": "pull|push" }`.
- `sync_completed` — `{ "run_id": "sync-...", "project": "<PREFIX>"|null, "report": { "id": "...", "summary": {"created":0,"updated":0,"skipped":0,"failed":0}, "stored_path": "sync-...json", ... }, "finished_at": "..." }`. `project` mirrors the report's resolved execution project (runs without an explicit project fall back to the configured default project) and is `null` when none resolves; `null` never matches a `project` filter.
- `sync_failed` — `{ "run_id": "sync-...", "error": "...", "finished_at": "...", "project": "<PREFIX>", "remote": "<remote>", "direction": "pull|push" }`.
- `agent_queue_stalled` — `{ "ticket_id": "<PROJECT-N>", "queued": <N>, "running": <N> }`; emitted by the queue stall check (`check` in `crates/lotar-agent/src/services/queue_stall.rs`) at most once per stall, next to the `on.queue_stall` rules. `queued` counts the waiting jobs that could start, `running` the running ones; `ticket_id` is the first ticket that could start. A stream with a `project` filter doesn't get it.
- `agent_job_started` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "runner": "codex|claude|copilot|gemini|cursor|amp|droid|opencode|kilo|antigravity|t3|command", "status": "running", "created_at": "...", "started_at": "...", "sequence": 1, "at": "..." }`.
- `agent_job_progress` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "...", "sequence": 2, "at": "..." }`.
- `agent_job_message` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "...", "sequence": 3, "at": "..." }`.
- `agent_job_input` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "...", "sequence": 4, "at": "..." }`.
- `agent_job_completed` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "completed", "finished_at": "...", "exit_code": 0, "sequence": 7, "at": "..." }`.
- `agent_job_failed` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "failed", "finished_at": "...", "exit_code": 1, "sequence": 7, "at": "..." }`.
- `agent_job_cancelled` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "cancelled", "finished_at": "...", "sequence": 5, "at": "..." }`.
- `agent_job_paused` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "paused", "finished_at": "...", "message": "Paused, not failed: ...", "sequence": 7, "at": "..." }`: the job paused instead of failing: on its provider's usage limit, on commit signing or a full disk (the queue paused), or as a taken-over job that runs again in a new session (a taken-over `t3` job fails there instead and sends `agent_job_failed`; see `agent.md`: Usage limits, Paused queue, Jobs whose process died).

Every `agent_job_*` SSE event carries `sequence` and `at` taken from the exact
same log entry served by `GET /api/jobs/logs`: `sequence` is the stable per-job
identity (positive, starts at 1, strictly monotonic for the job's lifetime, and
never reused after in-memory log truncation), so a client can join its live SSE
cache with a REST snapshot losslessly by `(id, sequence)`.
- `ready` — `{}`; only emitted when both `LOTAR_SSE_READY=1` and `ready=1` are in effect.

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
