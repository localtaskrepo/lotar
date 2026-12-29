# Environment Variables

LoTaR reads environment variables for workspace discovery, configuration overrides, runtime toggles, and diagnostics. Unless noted otherwise each variable is evaluated once when the CLI or server process starts.

## Resolution & Precedence

- CLI flags → environment variables → project config (when applicable) → home config (`~/.lotar`) → global config (`.tasks/config.yml`) → built-in defaults; in a folder a hub serves: CLI → env → project → global → instance → home → defaults. Commands without a project context skip the project step. See [Configuration Reference](../help/config-reference.md) and [Resolution & Precedence](./precedence.md) for resolver details.
- Override variables feed directly into `crates/lotar-core/src/config/env_overrides.rs`; provide values in the same shape used in YAML (simple scalars) or JSON/YAML strings for lists and maps.
- Changes require restarting the CLI/server so the fresh environment is read.

## Tasks Directory & Config Discovery

| Variable | Values | Behavior/Source |
| --- | --- | --- |
| `LOTAR_TASKS_DIR` | Absolute path or simple folder name | Highest-priority location for the `.tasks` workspace (`crates/lotar-core/src/workspace.rs`). When a simple relative name is provided the resolver searches parent directories; only commands that can start a workspace create a missing path (see [precedence](precedence.md#tasks-directory-resolution)). |
| `LOTAR_IGNORE_ENV_TASKS_DIR` | `1` | Test helper that forces the resolver to ignore `LOTAR_TASKS_DIR` even when set, preventing cross-test bleed. |
| `LOTAR_IGNORE_HOME_CONFIG` | `1` or `0` | `1` skips loading `~/.lotar` (`home_config_honored()` in `crates/lotar-core/src/config/persistence.rs`). Useful for hermetic CI runs. Under a test runner (`NEXTEST` or `RUST_TEST_THREADS` set) it is skipped anyway (DEV-1073); a test that reads a fake home sets `0`. |
| `LOTAR_TEST_MODE` | `1` | Enables the test heuristics: disables `LOTAR_TASKS_DIR`, ignores home config, and constrains parent-directory discovery boundaries. |
| `LOTAR_PROJECT` | Project name/prefix | Overrides project auto-detection (`crates/lotar-core/src/project.rs`) and acts as an alias when overriding `default_project`. |

## Config Overrides (global config replacements)

All rows below are defined in `crates/lotar-core/src/config/env_overrides.rs`. Each variable maps to the indicated key within `config.yml`.

### Server defaults & identity

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `server_port` | `LOTAR_PORT`, `LOTAR_SERVER_PORT` | Integer | Locks the HTTP/SSE server to a specific port when `serve` runs without `--port` (`--config server.port` and `--port` win). A busy configured port fails rather than moving; only the untouched built-in default (8080) falls back to an OS-assigned port (`crates/lotar-lib/src/cli/handlers/serve_handler.rs`). |
| `default_project` | `LOTAR_PROJECT`, `LOTAR_DEFAULT_PROJECT` | Project prefix/slug | Sets the fallback project for CLI commands that omit `-p/--project`. |
| `default_assignee` | `LOTAR_DEFAULT_ASSIGNEE` | username / `@me` | Auto-populates the assignee on new tasks. |
| `default_reporter` | `LOTAR_DEFAULT_REPORTER` | username / email | Sets the reporter used when resolving `@me` (`crates/lotar-core/src/utils/identity.rs`). |
| `default_tags` | `LOTAR_DEFAULT_TAGS` | JSON/YAML list or comma string | Extra tags added to every new task. |
| `default_priority` | `LOTAR_DEFAULT_PRIORITY` | Priority slug | Sets the initial priority when not provided. |
| `default_status` | `LOTAR_DEFAULT_STATUS` | Status slug | Sets the initial workflow status. |
| `members` | `LOTAR_MEMBERS` | JSON/YAML list or comma string | Replaces the members directory used by mention auto-complete. |
| `strict_members` | `LOTAR_STRICT_MEMBERS` | `true`/`false` | When true, limits assignments to the declared members list. |
| `auto_populate_members` | `LOTAR_AUTO_POPULATE_MEMBERS` | `true`/`false` | Add new assignees/reporters to the members list in use, unless it comes from outside the repository's files, such as `LOTAR_MEMBERS`. |
| `auto_identity` | `LOTAR_AUTO_IDENTITY` | `true`/`false` | Enables identity guessing from local config when reporter/assignee is omitted. |
| `auto_identity_git` | `LOTAR_AUTO_IDENTITY_GIT` | `true`/`false` | Extends identity detection with git config (name/email). |

### Issue metadata & custom fields

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `issue_states` | `LOTAR_ISSUE_STATES` | JSON/YAML list | Overrides the allowed workflow states. |
| `issue_done_states` | `LOTAR_ISSUE_DONE_STATES` | JSON/YAML list or comma string | Names the states that count as finished (`issue.done_states`). |
| `issue_types` | `LOTAR_ISSUE_TYPES` | JSON/YAML list | Replaces the list of type options. |
| `issue_priorities` | `LOTAR_ISSUE_PRIORITIES` | JSON/YAML list | Replaces the priority scale shown in CLI/UI. |
| `tags` | `LOTAR_ISSUE_TAGS` | JSON/YAML list | Provides the canonical tag whitelist. |
| `custom_fields` | `LOTAR_CUSTOM_FIELDS` | JSON/YAML list or comma string | Declares additional per-task fields. |

### Automation & branching behavior

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `auto_set_reporter` | `LOTAR_AUTO_SET_REPORTER` | `true`/`false` | Automatically set the reporter to the caller when missing. |
| `auto_reciprocal_relationships` | `LOTAR_AUTO_RECIPROCAL_RELATIONSHIPS` | `true`/`false` | Write the other side of relationships. |
| `auto_link_mentions` | `LOTAR_AUTO_LINK_MENTIONS` | `true`/`false` | Mentioned ticket IDs add related links. |
| `auto_assign_on_status` | `LOTAR_AUTO_ASSIGN_ON_STATUS` | `true`/`false` | Toggles first-change auto-assignment. |
| `auto_codeowners_assign` | `LOTAR_AUTO_CODEOWNERS_ASSIGN` | `true`/`false` | Assign tasks based on CODEOWNERS matches. |
| `auto_tags_from_path` | `LOTAR_AUTO_TAGS_FROM_PATH` | `true`/`false` | Adds tags inferred from filesystem paths. |
| `auto_branch_infer_type` | `LOTAR_AUTO_BRANCH_INFER_TYPE` | `true`/`false` | Infers issue type from git branches. |
| `auto_branch_infer_status` | `LOTAR_AUTO_BRANCH_INFER_STATUS` | `true`/`false` | Infers status from branch prefixes. |
| `auto_branch_infer_priority` | `LOTAR_AUTO_BRANCH_INFER_PRIORITY` | `true`/`false` | Infers priority from branch prefixes. |
| `branch_type_aliases` | `LOTAR_BRANCH_TYPE_ALIASES` | JSON/YAML map | Custom branch-to-type mapping. |
| `branch_status_aliases` | `LOTAR_BRANCH_STATUS_ALIASES` | JSON/YAML map | Custom branch-to-status mapping. |
| `branch_priority_aliases` | `LOTAR_BRANCH_PRIORITY_ALIASES` | JSON/YAML map | Custom branch-to-priority mapping. |

### Source scanning

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `scan_signal_words` | `LOTAR_SCAN_SIGNAL_WORDS` | JSON/YAML list | Additional keywords that trigger TODO/scan detection. |
| `scan_ticket_patterns` | `LOTAR_SCAN_TICKET_PATTERNS` | JSON/YAML list | Regex patterns for ticket detection. |
| `scan_enable_ticket_words` | `LOTAR_SCAN_ENABLE_TICKET_WORDS` | `true`/`false` | When true, issue-type words (Feature/Bug/Chore) act as signal words next to TODO/FIXME. |
| `scan_enable_mentions` | `LOTAR_SCAN_ENABLE_MENTIONS` | `true`/`false` | Enables mention parsing inside scanned files. |
| `scan_strip_attributes` | `LOTAR_SCAN_STRIP_ATTRIBUTES` | `true`/`false` | Removes inline `[key=value]` attribute blocks from the source line after inserting the ticket key. |

### Attachments, sync, agent and web UI

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `attachments_dir` | `LOTAR_ATTACHMENTS_DIR` | Path | Attachments store (`attachments.dir`, default `@attachments`). |
| `attachments_max_upload_mb` | `LOTAR_ATTACHMENTS_MAX_UPLOAD_MB` | Integer | Upload limit in MiB (`0` disables uploads, `-1` is unlimited). |
| `sync_reports_dir` | `LOTAR_SYNC_REPORTS_DIR` | Path | Where sync reports are written (default `@reports`). |
| `sync_write_reports` | `LOTAR_SYNC_WRITE_REPORTS` | `true`/`false` | Whether sync writes reports. |
| `agent_context_enabled` | `LOTAR_AGENT_CONTEXT_ENABLED` | `true`/`false` | Store per-ticket `.context` files for agent resume. |
| `agent_context_extension` | `LOTAR_AGENT_CONTEXT_EXTENSION` | String | Extension of those context files (default `.context`). |
| `agent_logs_dir` | `LOTAR_AGENT_LOGS_DIR` | Path or `off` | Folder for agent job event logs (default `<tasks dir>/@agent-logs`). |
| `web_ui_path` | `LOTAR_WEB_UI_PATH` | Path | Serve an external web bundle instead of the embedded UI. |

### Sprint defaults

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `sprints.defaults.capacity_points` | `LOTAR_SPRINTS_DEFAULT_CAPACITY_POINTS` | Integer | Default story point capacity per sprint. |
| `sprints.defaults.capacity_hours` | `LOTAR_SPRINTS_DEFAULT_CAPACITY_HOURS` | Integer | Default hour capacity per sprint. |
| `sprints.defaults.length` | `LOTAR_SPRINTS_DEFAULT_LENGTH` | Duration (`14d`, `2w`) | Default planned sprint length: a positive number of days or weeks. |
| `sprints.defaults.overdue_after` | `LOTAR_SPRINTS_DEFAULT_OVERDUE_AFTER` | Duration (`12h`, `1d`) | Default overdue grace period recorded on new sprints: zero or more hours, days or weeks. |
| `sprints.notifications.enabled` | `LOTAR_SPRINTS_NOTIFICATIONS_ENABLED` | `true`/`false` | Toggles sprint reminder notifications. |

## Runtime Toggles & Services

| Variable | Values | Effect |
| --- | --- | --- |
| `LOTAR_SSE_DEBOUNCE_MS` | Integer milliseconds | Default debounce for `/api/events` when clients omit `?debounce_ms=` (`crates/lotar-lib/src/web_server/sse.rs`, watchers in `web_server/watch.rs`). |
| `LOTAR_SSE_READY` | `1` | Allows clients to request an immediate `ready` SSE event; primarily used by integration tests. |
| `LOTAR_STATS_EFFORT_CAP` | Integer | Caps the rolling window size used by `lotar stats effort` (`crates/lotar-lib/src/cli/handlers/stats/effort.rs`). |
| `LOTAR_MCP_AUTORELOAD` | `0`/`1` (default `1`) | Controls whether the MCP stdio server exits (status 0, for the host to relaunch it) when the binary changes (`crates/lotar-lib/src/mcp/server.rs`). |
| `LOTAR_DOCS_BASE_URL` | URL | Overrides the base used when rendering hyperlinks inside `lotar help` (`crates/lotar-lib/src/help/mod.rs`). |
| `LOTAR_HELP_STYLE` | `ansi`/`plain` | Forces colored (`ansi`) or plain-text help output regardless of TTY detection. |

## Diagnostics & Test Helpers

| Variable | Values | Effect |
| --- | --- | --- |
| `LOTAR_TEST_SILENT` | `1` | Suppresses most warnings during automated tests (`crates/lotar-core/src/output/mod.rs`, CLI handlers). |
| `LOTAR_VERBOSE` | `1` | Re-enables informational logs (such as config creation) even when tests are silenced. |
| `LOTAR_DEBUG` | Any non-empty | Prints mention-linking failures to stderr (`crates/lotar-tasks/src/services/task_service.rs`). `stats effort --transitions` internals go to the renderer's debug output instead (`--log-level debug`, `crates/lotar-lib/src/cli/handlers/stats/effort.rs`). |
| `LOTAR_TEST_FAST_IO` | `1` | Shortens SSE debounce timers and heartbeats for local tests (`crates/lotar-lib/src/web_server/sse.rs`, watchers in `web_server/watch.rs`). |
| `LOTAR_TEST_MOVED_ON_GRACE_MS` | Integer milliseconds | Shortens the 120 s an agent job may still run after its ticket went Done or to a person, and looks at the ticket that often when it is under 5 s (`crates/lotar-agent/src/services/agent_job_service/watch.rs`). |
| `LOTAR_TEST_T3_THREAD_LOOKUP_MS` | Integer milliseconds | Shortens the 30 s a resumed T3 Code job waits for harnessmux to find the thread its last turn may have made (`crates/lotar-agent/src/services/agent_runner.rs`). |
| `LOTAR_TEST_FAST_NET` | `1` | Integration-test helper that shrinks HTTP client timeouts (`crates/lotar-lib/tests/web_api_integration_test.rs`). |

Related docs: [Configuration Reference](../help/config-reference.md), [Precedence](./precedence.md), [serve](./serve.md), and [sse](./sse.md).
