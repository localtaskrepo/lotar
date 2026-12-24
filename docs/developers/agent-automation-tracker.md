# Agent Automation & Instrumentation — Feature Tracker

Status overview for the automation and agent orchestration feature.

## Implementation Status

All planned features are implemented. See `docs/help/agent.md` and `docs/help/automation.md` for user-facing docs, `docs/developers/harness-tool-design.md` for the runner design.

### Core

- [x] Agent runners — `claude`, `codex`, `copilot`, `gemini`, `cursor`, `amp`, `droid`, `opencode`, `kilo`, `antigravity`, `t3` as harnessmux (ACP) sessions, plus `command`
- [x] Agent profiles — Named profiles in config (short-form or detailed with args/env/tools/mcp/instructions)
- [x] Job lifecycle — Queued → Running → Completed/Failed/Cancelled, in-memory registry, log persistence
- [x] File-backed agent queue — Jobs enqueue to OS cache dir, background `lotar agent worker` dequeues
- [x] Orchestrator modes — Server (in-memory), Standalone (file queue), Worker (background dequeuer)
- [x] Git worktree isolation — Per-ticket worktrees with branch prefix, parallel limits, cleanup config
- [x] Agent context — Per-ticket `.context` files for resume/continue
- [x] Project templates — `agent-pipeline`, `agent-reviewed` and `agent-team` (default to Claude; init merges their statuses, profiles and worktree settings into the config)
- [x] `command` runner — Arbitrary commands as agent jobs with full lifecycle
- [x] Send message to running agents — Runner-specific stdin formatting
- [x] Agent skill template — Built-in instructions for agents using lotar

### Automation Engine

- [x] Rules engine — Field matching, change detection, regex, `all`/`any`/`not`, list operators, `exists`
- [x] Event-based `on` hooks — `created`, `updated`, `assigned`, `commented`, `sprint_changed`, `unblocked`, job lifecycle
- [x] Template variable expansion — `${{ticket.*}}`, `${{previous.*}}`, `${{agent.*}}`, `${{comment.*}}`, `${{project.*}}`
- [x] Actions — `set` fields, `add`/`remove` tags, `run` shell commands, `comment`, sprint actions, relationship actions
- [x] Async `run` actions — Background spawn by default, `wait: true` for blocking
- [x] Assignment strategies — `@round_robin`, `@random`, `@least_busy`
- [x] Max-iterations safety net — Per-ticket job count limit (default 10)
- [x] Cooldown / debounce — Per-rule `cooldown` duration
- [x] Date condition operators — `before`, `within`, `older_than`
- [x] Sprint conditions & actions — `sprint: { equals: "@active" }`, `add: { sprint: "@active" }`
- [x] Multi-phase pipelines — Job completion chaining via automation rules
- [x] LOTAR_* env vars — Injected into all spawned processes (agents, commands, `run` actions)

### Interfaces

- [x] CLI — `agent run`, `status`, `logs`, `cancel`, `check`, `list-running`, `list-jobs`, `worktree list/cleanup`, `worker`, `queue`
- [x] CLI — `automation simulate` / `dry-run`
- [x] REST API — Job create/list/get/logs/cancel/cancel-all/message (`crates/lotar-lib/src/routes/jobs.rs`), queue stats, automation inspect/set/simulate (`crates/lotar-lib/src/routes/automation.rs`)
- [x] SSE events — `agent_job_started`, `agent_job_progress`, `agent_job_message`, `agent_job_input`, `agent_job_completed`, `agent_job_failed`, `agent_job_cancelled` (payloads in `docs/developers/sse.md`).
- [x] MCP tools — Job creation and management (`agent_run`, `agent_status`, `agent_cancel`, `agent_list_jobs`, `agent_send_message`)
- [x] Web UI — Agent Jobs page with queue stats, job creation, profile picker, live log viewer, cancel/remove
- [x] Fix agent-in-members bug — `@`-prefixed agent profiles filtered from member lists

## Bugs

- [x] **Agent profile names added to member list** — Fixed in `missing_members_for_task` and Vue `preloadPeople`.
- [x] **CLI `add` missing automation trigger** — `AddHandler` bypassed `AutomationService`. Fixed: automation now fires after `storage.add()`.
- [x] **Home config interference in tests** — `~/.lotar` overriding workspace config. Fixed: `LOTAR_IGNORE_HOME_CONFIG=1` in smoke env.
- [x] **`lotar init --project` broken** — Fixed: project init writes the project config under the tasks root and `ensure_global_config_has_default` always sets `default.project` in the global config (`crates/lotar-lib/src/cli/handlers/config/init/mod.rs`).
- [x] **CLI single-field commands skip automation** — Fixed: `lotar priority`, `lotar status`, `lotar assignee`, `lotar due-date`, and `lotar effort` route through `TaskService::update` and fire automation; covered by `crates/lotar-lib/tests/cli_single_field_automation_test.rs`.

## Known Gotchas

- **Config format**: Custom statuses must use `issue: states: [...]`, not `statuses: [...]` at the top level. Same for `issue: priorities:` and `issue: types:`. See `crates/lotar-core/src/config/normalization.rs`.
- **`MatchMode::OnChange`**: For `updated` events, each field in `when` conditions must have actually changed in the update. Single-field CLI commands only include that one field in the changeset. For `created` events, all fields count as "new".
- **`default: project:`**: The config's default project is only used in certain code paths. `detect_project_name()` returns a value first (from env → project files → git repo → directory name → "default"). Use `-p <project>` to force prefix.
- **Wrapper process discovery is per tasks directory**: `running_job_for_ticket()` scans system processes for `lotar-agent-wrapper` (wrapper-based discovery lets `list-running` work without persistence; see `crates/lotar-agent/src/services/running_jobs.rs`) and counts only wrappers whose `--tasks-dir` is this tasks directory (DEV-349). A wrapper from an older build has no `--tasks-dir` and is not counted; its job's record still is (DEV-367). Ticket matching is alias-aware (DEV-56).

---

## Test Coverage

### Rust Unit/Integration Tests

This page carries no test counts or test lists, because they drift. The commands here count test attributes and `it(` calls in the source, not run results; git-gated tests are included.

- Unit and integration tests live in `crates/lotar-lib/src/` and `crates/lotar-lib/tests/`; count them with `git grep -hE '^[[:space:]]*#\[(tokio::)?test(\(|\])' -- crates/lotar-lib/src/ crates/lotar-lib/tests/ | wc -l`
- Agent automation integration tests (lifecycle, failure, cancel, multi-phase chaining) are in `crates/lotar-lib/tests/agent_automation_integration_test.rs`; the same command with that path counts them
- Related suites: `crates/lotar-lib/tests/agent_safety_test.rs`, `crates/lotar-lib/tests/cli_agent_check_test.rs`, `crates/lotar-lib/tests/cli_single_field_automation_test.rs`, `crates/lotar-agent/tests/dev59_automation_composition_test.rs`, `crates/lotar-lib/tests/dev102_automation_noop_test.rs`
- `on.commented` is implemented and covered: `AutomationEvent::Commented` exists in `crates/lotar-agent/src/services/automation_service.rs` and is dispatched by `TaskService::add_comment_with_context` (`crates/lotar-tasks/src/services/task_service.rs`); automation's own comment actions use `CommentContext::automation()` and never re-dispatch it (recursion guard). Tested in `crates/lotar-lib/tests/dev60_shared_mutation_test.rs` and the CLI comment tests.

### Smoke Tests

The specs are in `smoke/tests/`; [Key Files](#key-files) lists those for automation and agents.

- Count all smoke tests: `git grep -hE '^[[:space:]]*it(\.[[:alnum:]]+)*\(' -- smoke/tests | wc -l`
- List one spec's tests (`-A1` because some names are on the next line): `git grep -nA1 -E '^[[:space:]]*it(\.[[:alnum:]]+)*\(' -- smoke/tests/ui.automation.smoke.spec.ts`

**Wrapper isolation**: `api.agent-jobs.smoke.spec.ts` spawns `lotar-agent-wrapper` processes visible system-wide. Each wrapper names its tasks directory (`--tasks-dir`), and `running_job_for_ticket` counts only the wrappers of the caller's tasks directory, so concurrent suites in other workspaces or worktrees don't fail CLI tests with an "active agent job" error (DEV-349).

### Remaining Test Gaps

The following test scenarios are NOT yet covered. Most require complex setup (sprints, date conditions) or worktree infrastructure (agent worktree with completed job). `on.commented` is no longer a gap: it is implemented and covered (see Rust tests above).

#### Complex setup (deferred)

| Test | Category | Notes |
|------|----------|-------|
| Assignment strategy `@round_robin` | CLI automation | Need members config + multiple task creates; verify rotation |
| Date condition `older_than` | CLI automation | Need task with backdated `created` field |
| Sprint condition `equals: "@active"` | CLI automation | Need sprint create + task sprint membership + automation rule |
| `agent_send_message` to running job | MCP | Need slow `command` runner to keep job alive during message send |
| Agent worktree list/cleanup with real worktrees | CLI agent | Need git repo + completed worktree job to have something to list/clean |
| Project selector scopes rules in UI | WebUI automation | Need multi-project setup with separate automation files |

#### WebUI Config automation editor (not tested)

| Test | Notes |
|------|-------|
| Automation YAML editor shows current rules | Navigate to config page, verify automation YAML displays |
| Save valid YAML persists rules | Edit YAML, save, reload → verify persistence |
| Save invalid YAML shows validation error | Enter malformed YAML, save → error displayed |

#### REST API edge cases (not tested)

| Test | Notes |
|------|-------|
| `POST /api/automation/set` returns warnings for unknown fields | Valid YAML with typos returns warnings |

## Key Files

| Area | Files |
|------|-------|
| Runner adapters | `crates/lotar-agent/src/services/agent_runner.rs` (harnessmux sessions and command runner), `crates/lotar-agent-t3/src/` (T3 Code runner) |
| Job lifecycle | `crates/lotar-agent/src/services/agent_job_service.rs` and its modules in `agent_job_service/` (`run.rs`, `session.rs`, `finalize.rs`, `dispatch.rs`) |
| Job event logs | `crates/lotar-agent/src/services/agent_log_service.rs` |
| File-backed queue | `crates/lotar-agent/src/services/agent_queue_service.rs` |
| Automation engine | `crates/lotar-agent/src/services/automation_service.rs`, `crates/lotar-agent/src/services/automation_matching.rs` |
| Automation types | `crates/lotar-agent/src/automation/types.rs`, `crates/lotar-agent/src/automation/persistence.rs`, `crates/lotar-agent/src/automation/template.rs` |
| Config types | `crates/lotar-agent/src/agent_config/` (agent profiles, worktree config; registered as core's opaque `agent:` section) and `crates/lotar-core/src/config/types.rs` (automation config) |
| Config normalization | `crates/lotar-core/src/config/normalization.rs` (parses dotted aliases such as `issue.states/types/priorities` listed in `crates/lotar-core/src/config/fields.rs`) |
| CLI args/handlers | `crates/lotar-lib/src/cli/args/agent.rs`, `crates/lotar-lib/src/cli/handlers/agent/`, `crates/lotar-lib/src/cli/handlers/mod.rs` |
| REST routes | `crates/lotar-lib/src/routes/jobs.rs` (job endpoints), `crates/lotar-lib/src/routes/automation.rs` (automation endpoints) |
| API DTOs | `crates/lotar-agent/src/api_types.rs` (over the task types in `crates/lotar-core/src/api_types.rs`) |
| MCP handlers | `crates/lotar-lib/src/mcp/server/handlers/agent.rs` |
| UI page | `view/features/agents/AgentJobs.vue` |
| UI types | `view/api/agentTypes.ts` |
| Templates | `crates/lotar-lib/src/cli/handlers/config/init/templates/agent-pipeline.yml`, `crates/lotar-lib/src/cli/handlers/config/init/templates/agent-reviewed.yml`, `crates/lotar-lib/src/cli/handlers/config/init/templates/agent-team.yml` |
| Integration tests | `crates/lotar-lib/tests/agent_automation_integration_test.rs`, `crates/lotar-lib/tests/agent_safety_test.rs`, `crates/lotar-lib/tests/cli_agent_check_test.rs`, `crates/lotar-lib/tests/cli_single_field_automation_test.rs`, `crates/lotar-agent/tests/dev59_automation_composition_test.rs`, `crates/lotar-lib/tests/dev102_automation_noop_test.rs` |
| Smoke: CLI automation | `smoke/tests/cli.automation.smoke.spec.ts` |
| Smoke: CLI agent commands | `smoke/tests/cli.agent-commands.smoke.spec.ts` |
| Smoke: CLI config/agent | `smoke/tests/cli.config-agent.smoke.spec.ts` |
| Smoke: CLI relationships | `smoke/tests/cli.relationships.smoke.spec.ts` |
| Smoke: MCP agent tools | `smoke/tests/mcp.agent-tools.smoke.spec.ts` |
| Smoke: API agent jobs | `smoke/tests/api.agent-jobs.smoke.spec.ts` |
| Smoke: API automation | `smoke/tests/api.automation.smoke.spec.ts` |
| Smoke: UI agent jobs | `smoke/tests/ui.agent-jobs.smoke.spec.ts` |
| Smoke: UI automation | `smoke/tests/ui.automation.smoke.spec.ts` |
| User docs | `docs/help/agent.md`, `docs/help/automation.md` |
| Design doc | `docs/developers/harness-tool-design.md` |

## Known Bugs

| Bug | Severity | Details |
|-----|----------|---------|
| Cross-test visibility of wrapper processes | Low | `running_job_for_ticket()` scans system processes for `lotar-agent-wrapper` (`crates/lotar-agent/src/services/running_jobs.rs`) but counts only wrappers of its own tasks directory (DEV-349); wrappers from older builds without `--tasks-dir` are not counted (DEV-367). Ticket matching is alias-aware (DEV-56). |

## Fixed (formerly tracked here)

| Former bug | Resolution |
|-----|---------|
| `on.commented` not implemented | `AutomationEvent::Commented` exists and is dispatched by `TaskService::add_comment_with_context`; automation comment actions cannot recurse (`CommentContext::automation()`). |
| `TaskService::create` returned pre-automation DTO | `create()` re-fetches the task after `apply_task_update` and returns the post-automation state (`crates/lotar-tasks/src/services/task_service.rs`). |
| `lotar init --project` mis-placed configs / unset default project | Project config written under the tasks root; `ensure_global_config_has_default` always sets `default.project`. |
| CLI single-field commands bypassed automation | `priority`/`status`/`assignee`/`due-date`/`effort` route through `TaskService::update`; covered by `crates/lotar-lib/tests/cli_single_field_automation_test.rs`. |
