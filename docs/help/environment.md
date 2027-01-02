# Environment Variables

LoTaR reads environment variables for workspace discovery, configuration overrides, runtime toggles, and diagnostics. Unless noted otherwise each variable is evaluated once when the CLI or server process starts.


## Resolution & Precedence

- CLI flags → environment variables → project config (when applicable) → home config (`~/.lotar`) → global config (`.tasks/config.yml`) → built-in defaults. Commands without a project context skip the project step. See [Configuration Reference](./config-reference.md) and [Resolution & Precedence](./precedence.md) for resolver details.
- Override variables feed directly into the configuration system; provide values in the same shape used in YAML (simple scalars) or JSON/YAML strings for lists and maps. Lists also take comma-separated text.
- A [config override](#config-overrides-global-config-replacements) LoTaR can't read, such as `LOTAR_AUTO_IDENTITY=0` (only `true` and `false` count), a set but empty true/false variable, or a list of names that starts with `[` or `{` but isn't a readable list (`LOTAR_ISSUE_STATES='[Todo, Done'`), is ignored: the command prints one warning per variable on stderr, with the value and what is accepted, and runs with the value of the next layer. `lotar serve` and `lotar mcp` print it once at start. When a setting has two variables, the first one set decides, also when it is unreadable: the second isn't used. A blank `LOTAR_PROJECT` or `LOTAR_DEFAULT_PROJECT` (empty or only spaces) counts as not set, without a warning: the other one applies, else the next layer's `default.project`. `lotar serve` without `--port` refuses to start on an unreadable `LOTAR_PORT` or `LOTAR_SERVER_PORT`. `--log-level error` hides the warnings.
- Changes require restarting the CLI/server so the fresh environment is read.

## Tasks Directory & Config Discovery

| Variable | Values | Behavior/Source |
| --- | --- | --- |
| `LOTAR_TASKS_DIR` | Absolute path or simple folder name | Highest-priority location for the `.tasks` workspace. When a simple relative name is provided the resolver searches parent directories. Only commands that can start a workspace, such as `add` and `init`, create a missing path; the others fail and name it. In an agent job or `run` rule, another repository's own initialized `.tasks` wins (see [precedence](precedence.md#tasks-directory-resolution)). |
| `LOTAR_INSTANCE_DIR` | Path to a hub's tasks folder | The instance: a folder this [hub](serve.md#hub) serves resolves its `config.yml` below its own and merges its `automation.yml` rules. `lotar serve` sets it for the queue workers, agent jobs and `run` actions it starts. Unset, a folder a hub serves finds its instance from the record the hub leaves for it, also after the hub stopped (see [how the CLI finds the hub](serve.md#hub)); a folder without a record, or one the instance doesn't serve, resolves alone. |
| `LOTAR_IGNORE_ENV_TASKS_DIR` | `1` | Test helper that forces the resolver to ignore `LOTAR_TASKS_DIR` even when set, preventing cross-test bleed. |
| `LOTAR_IGNORE_HOME_CONFIG` | `1` or `0` | `1` skips loading `~/.lotar`. Useful for hermetic CI runs. Under a test runner (`NEXTEST` or `RUST_TEST_THREADS` set) it is skipped unless this is `0`. |
| `LOTAR_TEST_MODE` | `1` | Enables the test heuristics: disables `LOTAR_TASKS_DIR`, ignores home config, and constrains parent-directory discovery boundaries. |
| `LOTAR_PROJECT` | Project name/prefix | Overrides project auto-detection and acts as an alias when overriding `default_project`. |

## Config Overrides (global config replacements)

All rows below are defined inside the same override table and map directly to the indicated key within `config.yml`.

### Server defaults & identity

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `server_port` | `LOTAR_PORT`, `LOTAR_SERVER_PORT` | Integer | Forces the HTTP/SSE server to a specific port. |
| `default_project` | `LOTAR_PROJECT`, `LOTAR_DEFAULT_PROJECT` | Project prefix/slug | Sets the fallback project for CLI commands that omit `-p/--project`. |
| `default_assignee` | `LOTAR_DEFAULT_ASSIGNEE` | username / `@me` | Auto-populates the assignee on new tasks. |
| `default_reporter` | `LOTAR_DEFAULT_REPORTER` | username / email | Names the current user (`@me`, comment author, history actor) and the reporter of new tickets created without one; wins over a project's `default.reporter`. |
| `default_tags` | `LOTAR_DEFAULT_TAGS` | JSON/YAML list or comma string | Extra tags added to every new task. |
| `default_priority` | `LOTAR_DEFAULT_PRIORITY` | Priority slug | Sets the initial priority when not provided, in the spelling of `issue.priorities` whatever its letter case. |
| `default_status` | `LOTAR_DEFAULT_STATUS` | Status slug | Sets the initial workflow status, in the spelling of `issue.states` whatever its letter case. |
| `members` | `LOTAR_MEMBERS` | JSON/YAML list or comma string | Replaces the members directory used by mention auto-complete. |
| `strict_members` | `LOTAR_STRICT_MEMBERS` | `true`/`false` | When true, limits assignments to the declared members list. |
| `auto_populate_members` | `LOTAR_AUTO_POPULATE_MEMBERS` | `true`/`false` | Add new assignees/reporters to the members list in use, unless it comes from outside the repository's files, such as `LOTAR_MEMBERS`. |
| `auto_identity` | `LOTAR_AUTO_IDENTITY` | `true`/`false` | Enables identity guessing from local config when reporter/assignee is omitted. |
| `auto_identity_git` | `LOTAR_AUTO_IDENTITY_GIT` | `true`/`false` | Extends identity detection with git config (name/email). |

### Issue metadata & custom fields

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `issue_states` | `LOTAR_ISSUE_STATES` | JSON/YAML list | Overrides the allowed workflow states. |
| `issue_done_states` | `LOTAR_ISSUE_DONE_STATES` | JSON/YAML list | Names the states that count as finished. |
| `issue_waiting_states` | `LOTAR_ISSUE_WAITING_STATES` | JSON/YAML list or comma string; `[]` for none | Names the states in which a ticket waits for its assignee ([waiting states](config.md#waiting-states)). |
| `issue_blocked_states` | `LOTAR_ISSUE_BLOCKED_STATES` | JSON/YAML list or comma string; `[]` for none | Names the states in which a ticket waits for something other than a person: another ticket or a date ([waiting states](config.md#waiting-states)). |
| `notifications_waiting_filter` | `LOTAR_NOTIFICATIONS_WAITING_FILTER` | `lotar list` query | Announces only the waiting tickets that match ([which waiting tickets are announced](config.md#which-waiting-tickets-are-announced)). |
| `issue_work_states` | `LOTAR_ISSUE_WORK_STATES` | JSON/YAML list or comma string; `[]` for none | Names the states an agent works in ([status roles](config.md#status-roles)). |
| `issue_review_states` | `LOTAR_ISSUE_REVIEW_STATES` | JSON/YAML list or comma string; `[]` for none | Names the states an agent reviews in ([status roles](config.md#status-roles)). |
| `issue_merging_states` | `LOTAR_ISSUE_MERGING_STATES` | JSON/YAML list or comma string; `[]` for none | Names the states an agent merges in ([status roles](config.md#status-roles)). |
| `issue_wont_do_states` | `LOTAR_ISSUE_WONT_DO_STATES` | JSON/YAML list or comma string; `[]` for none | Names the states of a ticket closed without the work ([won't-do states](config.md#wont-do-states)). |
| `review_states` | `LOTAR_REVIEW_STATES` | JSON/YAML list or comma string; `[]` for none | Names the states in which only the reporter and named reviewers change status or assignee ([review states](config.md#review-states)). |
| `issue_types` | `LOTAR_ISSUE_TYPES` | JSON/YAML list | Replaces the list of type options. |
| `issue_bug_types` | `LOTAR_ISSUE_BUG_TYPES` | JSON/YAML list or comma string; `[]` for none | Names the types that count as bugs in Insights ([bug types](config.md#bug-types)). |
| `issue_priorities` | `LOTAR_ISSUE_PRIORITIES` | JSON/YAML list | Replaces the priority scale shown in CLI/UI. |
| `tags` | `LOTAR_ISSUE_TAGS` | JSON/YAML list | Provides the canonical tag whitelist. |
| `custom_fields` | `LOTAR_CUSTOM_FIELDS` | JSON/YAML list or comma string | Declares additional per-task fields. |

### Attachments

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `attachments_dir` | `LOTAR_ATTACHMENTS_DIR` | Path string | Root directory for storing attachments. Relative paths resolve under the tasks directory; one with `..` is ignored with the warning above. |
| `attachments_max_upload_mb` | `LOTAR_ATTACHMENTS_MAX_UPLOAD_MB` | Integer MiB (`-1`, `0`, or positive) | Maximum upload size for attachments. `0` disables uploads; `-1` allows unlimited uploads; positive values are MiB. Another negative number is ignored with the warning above. |

### Sync reports

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `sync_reports_dir` | `LOTAR_SYNC_REPORTS_DIR` | Path string | Directory for sync report files. Relative paths resolve under the tasks directory; one with `..` is ignored with the warning above. |
| `sync_write_reports` | `LOTAR_SYNC_WRITE_REPORTS` | `true`/`false` | Toggle writing sync reports to disk. |

### Agent integration

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `agent.context_enabled` | `LOTAR_AGENT_CONTEXT_ENABLED` | `true`/`false` | Stores a context file next to each ticket so agent jobs can resume (default `true`). |
| `agent.context_extension` | `LOTAR_AGENT_CONTEXT_EXTENSION` | Extension string | File extension for context files stored next to tickets (default `.context`). |
| `agent.logs_dir` | `LOTAR_AGENT_LOGS_DIR` | Path string or `off` | Folder for job logs (`<logs_dir>/<JOB_ID>.jsonl`); default `<tasks dir>/@agent-logs`. Relative paths resolve from the workspace root. `off` turns logging off. |

| Variable | Values | Effect |
| --- | --- | --- |
| `LOTAR_AGENT_WRAPPER` | Absolute path | Overrides the wrapper binary that runs `command` runner programs and session jobs' ACP agents (and that `list-running` looks for). |
| `LOTAR_DEFAULT_REPORTER` (set for jobs) | Agent name | A job's agent gets it set to its runner's name (`claude`, `codex`, …), unless its profile's `env` sets it; `command` runners and T3 Code threads don't (a thread's instructions name the value). See [agent jobs](agent.md#environment-variables). |
| `LOTAR_JOB_IDENTITY` (set for jobs) | File path | Names the file with the job's [identity](agent.md#job-identity-and-limits), which decides the author of its changes. |
| `LOTAR_SERVICE_KEY_FILE` | File path | Set by a [trusted service](automation.md#trusted-services) for its `lotar` commands: the file with its key, which verifies the writes under the names it may speak for. |
| `HARNESSMUX_HOME` | Directory | Puts harnessmux's sessions, adapters and `agents.toml` under one directory (read by the harnessmux crate that runs agent jobs; for tests and sandboxes). |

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
| `scan_enable_ticket_words` | `LOTAR_SCAN_ENABLE_TICKET_WORDS` | `true`/`false` | Treats task type words (and `BUG`) as signal words when followed by `:`, `(`, `[`, a space-preceded dash, or in ALL CAPS (never directly before `-` or `!(`). |
| `scan_enable_mentions` | `LOTAR_SCAN_ENABLE_MENTIONS` | `true`/`false` | Enables mention parsing inside scanned files. |
| `scan_strip_attributes` | `LOTAR_SCAN_STRIP_ATTRIBUTES` | `true`/`false` | Removes inline `[key=value]` blocks from the comment after LoTaR inserts the task ID. |

### Sprint defaults

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `sprints.defaults.capacity_points` | `LOTAR_SPRINTS_DEFAULT_CAPACITY_POINTS` | Integer | Default story point capacity per sprint. |
| `sprints.defaults.capacity_hours` | `LOTAR_SPRINTS_DEFAULT_CAPACITY_HOURS` | Integer | Default hour capacity per sprint. |
| `sprints.defaults.length` | `LOTAR_SPRINTS_DEFAULT_LENGTH` | Duration (`14d`, `2w`) | Default planned sprint length: a positive number of days or weeks. Another value, such as `0d` or `-1d`, is ignored with the warning above. |
| `sprints.defaults.overdue_after` | `LOTAR_SPRINTS_DEFAULT_OVERDUE_AFTER` | Duration (`12h`, `1d`) | Default overdue grace period recorded on new sprints: zero or more hours, days or weeks. Another value is ignored with the warning above. |
| `sprints.notifications.enabled` | `LOTAR_SPRINTS_NOTIFICATIONS_ENABLED` | `true`/`false` | Toggles sprint reminder notifications. |

### Web server

| Config key | Env var(s) | Accepted values | Purpose |
| --- | --- | --- | --- |
| `web_ui_path` | `LOTAR_WEB_UI_PATH` | Path string | Directory containing custom web UI assets. When set and the directory exists, files are served from here before falling back to embedded assets. |
| _(CLI only)_ | `LOTAR_WEB_UI_EMBEDDED` | `1` | Forces serving only embedded UI assets, ignoring any `web_ui_path`. Useful for CI testing. |
| _(CLI only)_ | `LOTAR_ENABLE_POLL_WATCH` | `1` (any value except `0`) | Also checks the tasks folder for changes on a timer. Turn it on when live updates in the browser miss file changes, for example in Docker or on a network drive. |
| _(CLI only)_ | `LOTAR_POLL_WATCH_INTERVAL_MS` | Integer milliseconds (minimum 50, default 200) | How often the timer check runs when `LOTAR_ENABLE_POLL_WATCH` is on. |
| _(CLI only)_ | `LOTAR_SERVE_EXIT_ON_UPGRADE` | `1` | Same as `lotar serve --exit-on-upgrade`: stop when the `lotar` binary is replaced, so a service manager starts the new version. |
| _(CLI only)_ | `LOTAR_ALLOWED_HOSTS` | Comma-separated host names, or `*` | Extra names accepted in the `Host` header (same as `lotar serve --allow-host`). Loopback names and IP addresses are always accepted. |

## Runtime Toggles & Services

| Variable | Values | Effect |
| --- | --- | --- |
| `LOTAR_SSE_DEBOUNCE_MS` | Integer milliseconds | Default debounce for `/api/events` when clients omit `?debounce_ms=`. |
| `LOTAR_SSE_READY` | `1` | Allows clients to request an immediate `ready` SSE event; primarily used by integration tests. |
| `LOTAR_STATS_EFFORT_CAP` | Integer | Caps how many tasks `lotar stats effort` aggregates (default 20000). |
| `LOTAR_MCP_AUTORELOAD` | `0`/`1` (default `1`) | When the binary changes, the MCP stdio server exits (status 0) for the host to relaunch it; `0` turns that off. It watches the path `lotar` was started from, so an upgrade behind the same symlink (Homebrew) counts. |
| `LOTAR_BINARY_WATCH_INTERVAL_MS` | Integer milliseconds (default 2000) | How often `lotar mcp` and `lotar serve --exit-on-upgrade` check whether the `lotar` binary was replaced. |
| `LOTAR_STORAGE_LOCK_WAIT_MS` | Integer milliseconds (default 30000 for a command, 2000 for the web UI, REST, MCP and the queue worker) | How long a change waits in total for a task, sprint or attachment lock another process holds before it fails with "still busy". Through a running instance, a command sends the refused change again until its own wait is over; each try takes as long as the instance waits. |
| `LOTAR_MCP_WATCH_INTERVAL_MS` | Integer milliseconds (default 2000) | How often `lotar mcp` checks the tasks folder for changes that alter its tool list, when file-system events don't arrive. |
| `LOTAR_MCP_TOOLS` | comma-separated tool names | Limits which tools the MCP server lists and runs; unset means all. Agent jobs with `mcp.lotar` use it. |
| `LOTAR_DOCS_BASE_URL` | URL | Overrides the base used when rendering hyperlinks inside `lotar help`. |
| `LOTAR_HELP_STYLE` | `ansi`/`plain` | Forces colored (`ansi`) or plain-text help output regardless of TTY detection. |
| `LOTAR_TRUST_ALL` | `1`/`true` | Trust every repository's automation `run` commands and agent profiles without `lotar trust` (CI, containers). See [Trust](trust.md). |
| `LOTAR_PUSH_STATE_DIR` | Path | Where `lotar serve` keeps `push.json`: its push key, the devices with [notifications](./serve.md#notifications) on and the tickets already announced (default `lotar` in the user data directory, such as `~/Library/Application Support` on macOS). |
| `LOTAR_TASK_INDEX_DIR` | Path | Where lotar keeps its task index (default `lotar/task-index` in the user cache directory, such as `~/Library/Caches` on macOS): one file per project folder with each task's title, status, priority, type, tags, links and latest activity time, so `lotar show`, filtered listings and project stats parse only the tasks they return. A task file whose inode, size, modification or change time differs is read again; the index is rebuilt when missing or unreadable, and files unused for 14 days are removed. Deleting the folder is always safe. |
| `LOTAR_TRUST_FILE` | Path | Where `lotar trust` records trusted repositories (default `~/.lotar.trust.yml`, or `~/.lotar/trust.yml` when `~/.lotar` is a directory). |

## Diagnostics & Test Helpers

| Variable | Values | Effect |
| --- | --- | --- |
| `LOTAR_TEST_SILENT` | `1` | Suppresses most warnings during automated tests. |
| `LOTAR_DEBUG` | Any non-empty | Prints a message when mentioned task IDs could not be linked. For `lotar stats effort --transitions` internals, use `--log-level debug`. |
| `LOTAR_TEST_FAST_IO` | `1` | Shortens SSE debounce timers and heartbeats for local tests. |
| `LOTAR_TEST_MOVED_ON_GRACE_MS` | Integer milliseconds | Shortens the 120 s an agent job may still run after its ticket went Done or to a person. |
| `LOTAR_TEST_T3_THREAD_LOOKUP_MS` | Integer milliseconds | Shortens the 30 s a resumed T3 Code job waits for harnessmux to find the thread its last turn may have made. |

Related docs: [Configuration Reference](./config-reference.md), [Precedence](./precedence.md), [serve](./serve.md), and [sse](./sse.md).
