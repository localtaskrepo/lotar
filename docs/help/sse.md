# SSE Events

`lotar serve` exposes a Server-Sent Events stream at `/api/events`. It forwards everything emitted by the task/config event bus plus project-change signals from the filesystem watcher.


## Connect

```bash
curl -N "http://localhost:8080/api/events?kinds=task_created,task_updated"
```

The server responds with `text/event-stream`, sends an initial `retry: 1000` hint, and keeps the TCP connection open until the client disconnects. Heartbeat comments (`:heartbeat`) are emitted every ~15 seconds (2s when `LOTAR_TEST_FAST_IO=1`) so intermediaries know the stream is still alive.

## Browser tabs

A browser opens at most six connections to one server over plain HTTP, and each event stream holds one. The web UI therefore shares one stream between all its tabs in a browser, through a [shared worker](https://developer.mozilla.org/en-US/docs/Web/API/SharedWorker): any number of tabs can stay open, and closing one doesn't stop live updates in the others. Where the browser has no shared workers (Chrome on Android, for example), blocks them, or doesn't start the worker within 5 seconds, each tab opens its own stream; the sixth open tab then waits until another closes. Your own pages and scripts count too: each `EventSource` on the same address in the same browser takes a connection.

## Query parameters

| Parameter | Details |
|-----------|---------|
| `debounce_ms` | Debounce window (default 100 ms). Left blank, the server falls back to `LOTAR_SSE_DEBOUNCE_MS`. With `LOTAR_TEST_FAST_IO=1`, values above 20 ms are lowered to 20 ms. |
| `kinds` / `topic` | Comma-separated, case-insensitive list of kinds to keep. Valid kinds: `task_created`, `task_updated`, `task_deleted`, `task_error`, `task_order_changed`, `sprint_changed`, `release_changed`, `automation_failed`, `automation_skipped`, `config_updated`, `project_changed`, `sync_started`, `sync_progress`, `sync_completed`, `sync_failed`, `agent_queue_changed`, `agent_queue_stalled`, `agent_job_started`, `agent_job_progress`, `agent_job_message`, `agent_job_thought`, `agent_job_tool`, `agent_job_plan`, `agent_job_input`, `agent_job_completed`, `agent_job_failed`, `agent_job_stalled`, `agent_job_orphaned`, `agent_job_cancelled`, `agent_job_paused`, `agent_job_transcript`, `agent_job_question`, `agent_job_init`, `usage_changed`, `waiting_for_you`. When omitted, all events flow through. `topic` is a legacy alias retained for compatibility. |
| `project` | Filter events to a specific project prefix, in any letter case (`ab` for `AB`); if two projects differ only in case, the one spelled as typed is meant. Task events match when the task ID (e.g., `TEST-42`) shares that prefix; `project_changed` matches its `name`; sync events match their top-level `project` (`null` never matches); `agent_job_*` events match their `ticket_id`; `config_updated` passes when it names that project or no project (workspace-wide config); `task_order_changed`, `sprint_changed`, `release_changed`, `agent_queue_changed` and `usage_changed` always pass, since sprints, releases, agent queues and provider usage span projects. A stream with a `project` filter gets no `waiting_for_you` and no `agent_queue_stalled`. |
| `ready` | `true`/`1` requests a one-time `ready` event. Only honored when `LOTAR_SSE_READY=1` is set on the server. |

Combine filters freely: e.g., subscribe to only `task_created` from project `ENG` with a 50 ms debounce.

## Event kinds & payloads

- `task_created` / `task_updated` — Two shapes. Changes made through this server carry the full `TaskDTO` (with `id`, `title`, `status`, ..., plus `triggered_by` when identity resolution succeeds). Changes the file watcher sees (CLI in another process, an editor, `git pull`, sprint membership changes) carry only `{ "id": "<PROJECT-N>" }`; fetch the task if you need its fields. The watcher does not repeat changes this server announces itself; a change by another process right after one is still sent.
- `task_deleted` — `{ "id": "<PROJECT-N>", "moved_to"?: "<NEW-ID>", "triggered_by"?: string }`; `moved_to` is set when the task moved to another project.
- `task_error` — `{ "id": "<PROJECT-N>", "message": "..." }`; a task file changed but no longer parses. A `task_updated` with the same id follows so views refresh.
- `automation_failed` — `{ "id": "<PROJECT-N>", "rule": "<rule name>", "message": "..." }`; an automation rule action failed (later rules still ran).
- `automation_skipped` — `{ "id": "<PROJECT-N>", "rule": "<rule name>", "message": "..." }`; a repository rule's `run` command was skipped because the repository isn't [trusted](./trust.md) (or changed since); the rule's other actions applied, and the ticket gets a comment saying so.
- `task_order_changed` — `{ "sprint_id": <N>|null, "tasks": ["<PROJECT-N>", ...] }`; the backlog (`null`) or a sprint was reordered or changed membership.
- `sprint_changed` — `{ "id": <N>, "deleted": true|false }`; a sprint file was created, edited or deleted. Tasks that joined or left the sprint also get an id-only `task_updated`, except a task created in the sprint or deleted for good through this server: its own event says so.
- `release_changed` — `{ "id": <N>, "deleted": true|false }`; a [release](./releases.md) file was created, edited or deleted. Tickets joining or leaving a release change their own files, so they come as `task_updated`.
- `config_updated` — `{ "project"?: "<PREFIX>", "triggered_by"?: string }`; emitted after REST config writes, and by the watcher when `config.yml` or `automation.yml` changes (workspace-wide without `project`, or in a project folder with it), so `lotar config set` from another terminal is seen too.
- `project_changed` — `{ "name": "<PROJECT>" }`; raised by the watcher once per batch of changes inside a project folder. Root files, `@` folders and dot-files (locks, temp files, transaction journals) never produce it.
- `sync_started` — `{ "run_id": "sync-...", "direction": "pull|push", "provider": "jira|github", "remote": "<remote>", "project": "<PREFIX>", "dry_run": true|false, "started_at": "..." }`.
- `sync_progress` — `{ "run_id": "sync-...", "summary": {"created":0,"updated":0,"skipped":0,"failed":0}, "entry": {"status":"created|updated|skipped|failed", "task_id": "PREFIX-1", "reference": "owner/repo#123", "message": "...", "at": "..."}, "project": "<PREFIX>", "remote": "<remote>", "direction": "pull|push" }`.
- `sync_completed` — `{ "run_id": "sync-...", "project": "<PREFIX>"|null, "report": { "id": "...", "summary": {"created":0,"updated":0,"skipped":0,"failed":0}, "stored_path": "sync-...json", ... }, "finished_at": "..." }`. `project` mirrors the report's resolved execution project (runs without an explicit project fall back to the configured default project) and is `null` when none resolves; `null` never matches a `project` filter.
- `sync_failed` — `{ "run_id": "sync-...", "error": "...", "finished_at": "...", "project": "<PREFIX>", "remote": "<remote>", "direction": "pull|push" }`.
- `agent_queue_changed` — `{ "repo": "<key>" }`; a served folder's agent queue changed: an entry was queued, moved, taken to start, parked or removed, or a provider hold, quota function hold, provider gate hold or memory hold opened, changed, lifted or ran out (also one another hold hides in the queue's summary). `repo` is the queue's key in `GET /api/jobs` `queues` (`.` for the server's own folder; a standalone server only sends `.`), never a path. Fetch `GET /api/jobs` again: the event says the snapshot is stale, not what changed. The server reads each queue about once a second (100 ms with `LOTAR_TEST_FAST_IO=1`), so changes by any process count. The memory hold counts as saved by the worker's last memory reading, plus once when no process has read memory again for 60 s, not each time memory is measured; a queue it can't read keeps its last reading until it reads again. Several changes within one debounce window arrive as one event per `repo`.
- `agent_queue_stalled` — `{ "ticket_id": "<PROJECT-N>", "queued": <N>, "running": <N> }`; the served folders' agent queues [stalled](agent.md#queue-stalls): `queued` jobs could start, but only `running` run. `ticket_id` is the first ticket that could start. Sent at most once per stall, when it has lasted `agent.stall.minutes`, with or without an `on.queue_stall` rule; no event says that the queue moves again.
- `usage_changed` — `{}`; the machine-wide provider usage readings (`usage.json`, [lotar usage](usage.md)) changed, so `GET /api/usage` is stale. Any server, job or CLI on the machine may have written them; the server checks the file's size and modification time about once a second (100 ms with `LOTAR_TEST_FAST_IO=1`). Several changes within one debounce window can arrive as several events.
- `waiting_for_you` — `{ "assignee"?: "<user>", "count": <N>, "statuses": ["<status>", …] }`; how many tickets in every folder the server serves, in every project, are in a status their project's [`issue.waiting_states`](config.md#waiting-states) lists and assigned to the server's user. `statuses` lists every project's waiting statuses once; it is empty, with `count` 0, when no project sets them (`assignee`, as `@me` resolves; absent with `count` 0 when it can't be found). Sent once when the stream opens and again after task or config changes that alter it, whoever made them (the file watcher's too). The web UI's question-mark button shows it. Streams with a `project` filter, or a `kinds` filter without it, don't get it.
- `agent_job_started` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "project": "<PROJECT>", "runner": "codex|claude|copilot|gemini|cursor|amp|droid|opencode|kilo|antigravity|t3|command", "status": "running", "created_at": "...", "started_at": "...", "sequence": 1, "at": "..." }`.
- `agent_job_progress` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "...", "sequence": 2, "at": "..." }`.
- `agent_job_message` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "...", "sequence": 3, "at": "..." }`.
- `agent_job_thought` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "...", "sequence": 3, "at": "..." }`: one paragraph of the agent's thinking.
- `agent_job_tool` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "cargo test", "tool": { "id": "toolu_...", "kind": "execute", "title": "cargo test", "status": "running|completed|failed", "input": "cargo test", "raw_input"?: "{...}", "paths"?: ["src/lib.rs"], "output"?: "...", "output_bytes"?: 20000, "started_at": "...", "finished_at"?: "..." }, "sequence": 3, "at": "..." }`: one at a tool call's start (`running`) and one at its end, with the same `tool.id`. `message` is the tool's `title`, or `<title>: <input>` when the call has an input (else a first path) that differs from the title, cut at the input's first line; a failed call's message starts with `Failed: `. `output` is the first 4 KB of the call's output, ANSI escapes removed; `output_bytes` is set when it was cut and holds the full size. A call whose command or path comes later (Claude) gets another `running` event with the same `tool.id`; each event holds all that came before.
- `agent_job_plan` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "- [x] Read the diff\n- [ ] Run the tests (in progress)", "plan": [{ "content": "Read the diff", "status": "pending|in_progress|completed", "priority": "high|medium|low|" }], "sequence": 4, "at": "..." }`: the agent's whole plan each time it changes; an empty `plan` when it cleared it.
- `agent_job_input` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "...", "sequence": 4, "at": "..." }`.
- `agent_job_transcript` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "running", "message": "Turn 2 of the harnessmux session <name>.", "transcript": { "source": "harnessmux", "session": "<name>", "agent": "claude", "agent_session"?: "...", "turn": 2, "format": 1, "link"?: "https://..." }, "sequence": 3, "at": "..." }`: the turn the job sent to its harnessmux session, whose conversation `GET /api/jobs/transcript` reads ([agent.md](agent.md#a-jobs-conversation)).
- `agent_job_completed` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "completed", "finished_at": "...", "exit_code": 0, "sequence": 7, "at": "..." }`.
- `agent_job_failed` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "failed", "finished_at": "...", "exit_code": 1, "sequence": 7, "at": "..." }`.
- `agent_job_stalled` — emitted when the profile's inactivity timeout fires, before the job ends. Its `at` is the job's `stalled_since`.
- `agent_job_orphaned` — emitted when a worker takes over a job whose LoTaR process died. Its `at` is the time of takeover. Read `GET /api/jobs` for jobs still awaiting takeover.
- `agent_job_cancelled` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "cancelled", "finished_at": "...", "sequence": 5, "at": "..." }`.
- `agent_job_paused` — `{ "id": "job-...", "ticket_id": "<PROJECT-N>", "status": "paused", "finished_at": "...", "message": "Paused, not failed: ...", "sequence": 7, "at": "..." }`: the job paused instead of failing: on its provider's usage limit, on a failed login, a provider API it can't reach, a T3 Code server that doesn't run, commit signing or a full disk (the queue paused), or as a taken-over job that runs again in a new session (a taken-over `t3` job fails there instead and sends `agent_job_failed`; see `agent.md`: Usage limits, Paused queue, Jobs whose process died).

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

Handlers such as `task add`, `task update`, and config endpoints pass the resolved actor into `api_events::emit_*`. Identity is derived in this order: the agent job of the `X-Lotar-Job-Identity` header → the `X-Lotar-Actor` header of a forwarded write → config `default_reporter` → git user.name/email → USER/USERNAME → project manifest author. When resolution fails, `triggered_by` is omitted, so clients should treat it as optional.

## Debounce & delivery guarantees

The connection buffers events and flushes them at most `debounce_ms` after the first buffered event, however many events follow, so a steady stream is still delivered every window. Repeated `task_updated` events for the same task, `project_changed` events for the same project and `agent_queue_changed` events for the same `repo` within one window are merged (an id-only event never replaces a full DTO that is waiting); other events are delivered once each, in order. A buffer that reaches 500 events is flushed at once. Use `debounce_ms=0` if you prefer immediate delivery.

## Filesystem watcher & snapshots

- The embedded watcher starts automatically when `lotar serve` finds a `.tasks` directory near the working directory. It is read-only and best-effort; failures merely disable project-change events.
- The watcher collects changes for a short moment (up to 250 ms) and then announces each changed task, project, sprint and config file once. A file whose content did not change since it was last announced is skipped.
- Set `LOTAR_SSE_READY=1` and pass `ready=1` on the connection to receive a synthetic `ready` event. If you also include `project=<PREFIX>` and request `project_changed` in `kinds`, the server immediately emits a snapshot `{ "name": "<PREFIX>" }` with the project's real prefix (if that project directory already exists) to avoid watcher races. The snapshot is written inline and also forwarded through the normal event bus for other subscribers.

## Environment toggles

- `LOTAR_SSE_DEBOUNCE_MS` — Default debounce window when clients omit `debounce_ms`.
- `LOTAR_SSE_READY` — Enables the opt-in `ready`/snapshot behavior for test harnesses and automation.
- `LOTAR_TEST_FAST_IO` — Shortens debounce/heartbeat intervals; used by the integration suite to keep runs snappy.

## Related references

- [OpenAPI spec](../openapi.json) — `/api/events` parameters and response docs.
- [serve.md](serve.md) — broader server configuration (host/port/env vars).
