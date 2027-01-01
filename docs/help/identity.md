# Identity & Users

Central reference for identity resolution and people fields.


## Sources and resolution order

In an [agent job](agent.md#job-identity-and-limits) the current user is the job's agent, by the identity the job got at its start, before every source below. A `command` job without a name of its own keeps the order below, unless its project sets `agent.job_limits`: then it writes under its profile's name.

Used for the current user: `@me`, `whoami`, a comment's author, a history entry's actor, and a new ticket's reporter when `--reporter` isn't given:
1) The merged config `default_reporter`, in the order every setting uses ([config.md](./config.md)): a `--config default.reporter=NAME` override, then `LOTAR_DEFAULT_REPORTER`, then project → home → global. So an agent that sets the variable is recorded as itself, also as the reporter of the tickets it creates, even where the project names a default reporter. An [agent job](agent.md#environment-variables) sets it to the agent's name (`claude`, `codex`) for its agent
2) Git user (user.name or user.email at repo root) — gated by `auto.identity_git`
3) System user ($USER or $USERNAME)
4) Project manifest author (package.json author, Cargo.toml authors, or .csproj `<Authors>`) — last resort only, since manifest authors are a static guess that may not be the current user

Automation toggles (under the `auto.*` namespace in config/env/CLI `config set`):
- `auto.identity` (default: true) — when false, the git and manifest detectors are disabled; only `default_reporter` and the system user ($USER/$USERNAME) are considered.
- `auto.identity_git` (default: true) — when false, git detectors are skipped but env and manifest fallbacks remain.

Use `lotar whoami --explain` to see the chosen source, confidence, and toggle states.
Use `--project <NAME_OR_PREFIX>` to inspect a specific project. Otherwise identity
uses configured `default.project`, or the base workspace configuration when no
default exists. Task operations and scoped queries use their own project.
Configuration identity details identify the winning tier; toggles are resolved
in that same project scope.

The special value `@me` resolves to the current user via the order above across CLI, REST, and MCP. When no identity is found, an assignee or reporter given as `@me` is refused and nothing is saved ([accepted formats](./assignee.md#accepted-assignee-formats)).
Notes:
- Project manifest detection is best-effort and reads only local files in your repo root (no external tools). For package.json it supports both string and object forms of `author`, and falls back to `contributors`. For Cargo.toml it reads the `authors` array, for .csproj the whole text of the `<Authors>` element.
- From an author written as text (`Jane Doe <jane@example.com>`, in package.json also with a `(url)` after it) the name is taken, or the email when there is no name: `<only@example.com>` gives `only@example.com`. An object in package.json gives its `name`, else its `email`. An author with neither (`""`, `"<>"`, only spaces) counts as none: the next author in the list is used, then the next manifest. Without any, no identity is found.
- Identity is cached per tasks directory and effective project. Configuration changes refresh identity on the next lookup, including in a running server: no restart or watcher delay is needed. This covers workspace/project/home configuration and active environment/CLI overrides, including reporter and detector-toggle changes. Content checks detect equal-length edits even when timestamps are preserved.
- Git identity reads the local configuration from the repository's shared Git directory, including linked worktrees with relative or absolute `gitdir`/`commondir` metadata. Branch details use the checkout's own `HEAD`; remote details use the same shared local config. Missing or unreadable routing metadata skips this detector rather than borrowing another repository. This remains local-file detection, not a complete expansion of Git's global config, includes, or worktree-specific overrides.
- The Git identity cache tracks resolved metadata paths and modification timestamps, so shared-config edits, worktree branch switches, and changed metadata targets refresh cached identity details.

## Inspecting the resolved identity

### CLI

```bash
lotar whoami
lotar whoami --project AUTH --explain
lotar whoami --explain --format=json
```

- Plain output prints the effective user string.
- `--explain` adds source, confidence, optional details (e.g., which manifest/gitrepo supplied the value), and confirms `auto.identity` / `auto.identity_git` states.
- JSON mode emits `{ "user": "..." }` by default, or `{ "user", "source", "confidence", "details", "auto_identity", "auto_identity_git" }` when `--explain` is present.

### REST / MCP

- `GET /api/whoami` returns `{ "data": "..." }` using the workspace's configured default project. MCP `whoami` uses that same default; neither endpoint accepts an explicit project parameter.
- MCP task operations and REST task mutations rely on the same helper, so `@me` aliases and default reporter fallbacks behave identically across interfaces.

## Reporter vs Assignee
- reporter: who created or owns reporting responsibility; can be auto-set if missing when `auto.set_reporter: true`. A new ticket without a reporter gets the merged `default.reporter` in the [configuration precedence](./config.md#configuration-precedence) (environment above project), and the current user only when none is configured. Comments and history entries record the current user from the order above.
- assignee: who should execute the task; can be set explicitly or inferred via first-change semantics (below).

## First-change auto-assign
- With `auto.assign_on_status: true`, the shared mutation service can assign the resolved current user on an effective status transition while the task is unassigned. A no-op transition does not gain an owner. The standalone CLI status handler additionally uses the configured default/first state and can prefer a CODEOWNERS default owner before identity; this is not part of the `@me` resolution chain.
- Explicit assignees are never overwritten.

Example (CLI):
```bash
# No assignee; first change from TODO to IN_PROGRESS
lotar status 1 in_progress  # assignee becomes @me
```

## Tips
- Use `lotar whoami --explain` to see your identity and source chain.
- Use `lotar whoami --explain --format=json` to inspect identity without mutating a task. Supported previews include `lotar status ID STATE --dry-run --explain` and `lotar task edit ID --assignee @me --dry-run`; consult each command's help rather than assuming `--dry-run` exists on every creation alias or person-field command.
- See also: [Resolution & Precedence](./precedence.md).
