# Identity & Users

Central reference for identity resolution and people fields.

## Sources and resolution order

Used wherever a person is needed (assignee, reporter, default_reporter):
1) Effective config `default_reporter` (same precedence chain described in [config.md](./config.md): CLI overrides → env vars like `LOTAR_DEFAULT_REPORTER` → selected project → home → global → defaults)
2) Git user (user.name or user.email at repo root) — gated by `auto.identity_git`
3) System user ($USER or $USERNAME)
4) Project manifest author (package.json author, Cargo.toml authors, or .csproj `<Authors>`) — last resort only, since manifest authors are a static guess that may not be the current user

Automation toggles (under the `auto.*` namespace in config/env/CLI `config set`):
- `auto.identity` (default: true) — when false, the git and manifest detectors are disabled; only `default_reporter` and the system user ($USER/$USERNAME) are considered.
- `auto.identity_git` (default: true) — when false, git detectors are skipped but env and manifest fallbacks remain.

Use `lotar whoami --project <NAME_OR_PREFIX> --explain` to see the chosen source,
configuration tier, confidence, and project-resolved toggle states. Without an
explicit project, identity uses `default.project` when configured, or the base
workspace configuration otherwise. Task operations use the task's project,
even when it differs from the configured default.

The special value `@me` resolves to the current user via the order above across CLI, REST, and MCP.
Notes:
- Project manifest detection is best-effort and reads only local files in your repo root (no external tools). For package.json it supports both string and object forms of `author`, and falls back to `contributors`. For Cargo.toml it reads the `authors` array, for .csproj the whole text of the `<Authors>` element.
- From an author written as text (`Jane Doe <jane@example.com>`, in package.json also with a `(url)` after it) the name is taken, or the email when there is no name: `<only@example.com>` gives `only@example.com`. An object in package.json gives its `name`, else its `email`. An author with neither (`""`, `"<>"`, only spaces) counts as none: the next author in the list is used, then the next manifest. Without any, no identity is found.
- Identity is cached per tasks directory and effective project. Cache keys include workspace/project/home configuration contents and active environment/CLI override layers. The next lookup after a completed configuration edit refreshes identity, explain details, and cached unresolved results without restarting the process or waiting for a watcher. Content fingerprints also detect equal-length edits with preserved timestamps; unchanged configuration reuses the resolved-YAML cache.

## Inspecting the resolved identity

### CLI

```bash
lotar whoami
lotar whoami --project AUTH --explain
lotar whoami --explain --format=json
```

- Plain output prints the effective user string.
- `--explain` adds source, confidence, optional details (e.g., which manifest/gitrepo supplied the value), and confirms `auto.identity` / `auto.identity_git` states (see `src/main.rs`).
- JSON mode emits `{ "user": "..." }` by default, or `{ "user", "source", "confidence", "details", "auto_identity", "auto_identity_git" }` when `--explain` is present.

### REST / MCP

- `GET /api/whoami` returns `{ "data": "..." }` using the same resolver and the workspace's default project (`crates/lotar-lib/src/routes/whoami.rs`). MCP `whoami` also uses that default project; neither endpoint adds an explicit project parameter.
- MCP task operations (`crates/lotar-lib/src/mcp/server/handlers/tasks.rs`) and REST task mutations rely on the same helper, so `@me` aliases and default reporter fallbacks behave identically across interfaces.

## Reporter vs Assignee
- reporter: who created or owns reporting responsibility; can be auto-set if missing when `auto.set_reporter: true`.
- assignee: who should execute the task; can be set explicitly or inferred via first-change semantics (below).

## First-change auto-assign
- If `auto.assign_on_status: true`, when a task moves away from the default/first status for the first time and has no assignee, LoTaR sets `assignee = resolved current user`.
- Explicit assignees are never overwritten.

Example (CLI):
```bash
# No assignee; first change from TODO to IN_PROGRESS
lotar status 1 in_progress  # assignee becomes @me
```

## Tips
- Use `lotar whoami --explain` to see your identity and source chain.
- Use `--dry-run --format=json` to preview identity effects on create/status/edit.
- See also: [Resolution & Precedence](./precedence.md).
