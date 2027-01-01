# Resolution & Precedence

This page explains how LoTaR resolves values for configuration, identity (for @me), and common paths, with a consistent, predictable order.


## Configuration precedence

Configuration layers merge in a fixed order (highest wins):
1. Command-line flags for the current invocation (e.g., `lotar config set --project`, `--tasks-dir`, `--format`) plus the global `--config KEY=VALUE` overrides. These are evaluated inside each command handler, apply only to the current process, and are never persisted.
2. Environment overrides (see `docs/help/environment.md` for the full table). The first set variable wins per key. They describe the running process (an agent job, CI, a one-off shell), so they override the committed project config; a variable exported in a shell profile applies to every project.
3. Project config (`.tasks/<PROJECT>/config.yml`) when a project context is resolved. Overrides home and global config.
4. Home config (`~/.lotar`, on Windows `%USERPROFILE%\.lotar`). User-wide defaults that sit above global config but below env/project.
5. Global config (`.tasks/config.yml` in the resolved workspace). Provides the shared baseline for every project.
6. Built-in defaults.

Commands that do not operate on a specific project simply skip step 3, so they evaluate CLI → env → home → global → defaults.

In a folder a `lotar serve` [hub](serve.md#hub) serves, the server folder's own included, the instance's `.tasks/config.yml` joins the chain and home drops to the bottom: CLI → env → project → global → instance → home → defaults. The instance config holds the settings the served repositories share; a value the repository's own files set, even to the default, wins over it, and it wins over home. Home still fills what no repository or instance file sets. The `agent.hosts` of the instance and repository configs are ignored: hosts come from home only. A folder no hub serves gets the same chain when its own `.tasks/config.yml` names an instance with `instance: <path>` ([a folder the hub doesn't serve](serve.md#a-folder-the-hub-doesnt-serve)); a hub that serves the folder wins over that setting.

Notes:
- The same chain powers CLI, REST, and MCP. Project-aware commands always resolve the project context first, so they inherit project-level overrides while env and CLI values still win. Use `--config KEY=VALUE` to temporarily override any field but `instance` without editing YAML (existing per-command flags stay available as shorthands).
- `members` comes whole from the highest layer that has a list; lists don't merge. A new assignee or reporter is written to the repository file that holds the list in use, the project's config or `.tasks/config.yml`. A list from `--config`, the environment, home or an instance is never copied or changed: see [where a new name is written](config.md#where-a-new-name-is-written).
- Automation toggles (`auto.set_reporter`, `auto.assign_on_status`, `auto.identity`, `auto.identity_git`, `auto.branch_infer_*`, etc.) default to true when unspecified and honor the same precedence chain.
- `agent.worktree` merges key by key: a layer that sets some of its keys keeps the lower layers' other keys (see [Config reference](./config-reference.md)).
- Fields that cannot be set per project skip the project layer. `tasks_folder` is a special case: only the home config can set it (see [Tasks directory resolution](#tasks-directory-resolution)).

- For [hub selection](serve.md#hub), `--config server.serve=...` wins over the server folder's value, which wins over the home value, including an explicit empty list. A `repos` entry in the server folder wins over a home entry of the same name. These settings are global-only. Routed project reads use the owning folder's normal configuration layers.

Automation rules (`automation.yml`) are resolved separately from config values. A folder's own rules come from the first file found:
1. Project automation file (`.tasks/<PROJECT>/automation.yml`)
2. Home automation file (`~/.lotar.automation.yml` or `~/.lotar/automation.yml` when the home config is a directory)
3. Global automation file (`.tasks/automation.yml`)
4. Built-in defaults

These files don't merge with each other. In a folder a hub serves, the own rules merge with the server folder's `.tasks/automation.yml`, the instance's shared rules: see [shared rules](automation.md#shared-rules-of-a-hub).

## Identity resolution and @me

Anywhere a person field is accepted (assignee, reporter, default_reporter), the special value @me is allowed. Detectors run in this order:
1) `default_reporter`, in the order every setting uses: CLI `--config default.reporter=NAME` → `LOTAR_DEFAULT_REPORTER` → selected project → home → global. This identity is a comment's author, a history entry's actor and the reporter of a new ticket without `--reporter`.
2) Git user (user.name or user.email at repo root) — gated by `auto.identity_git`
3) System user ($USER or $USERNAME)
4) Project manifest author (package.json author, Cargo.toml authors, or .csproj `<Authors>`) — last resort only, since manifest authors are a static guess that may not be the current user

A change that a CLI command or `lotar mcp` sends to a running `lotar serve` instance ([writes through the instance](serve.md#writes-through-the-instance)) keeps the identity the command resolved (an [agent job](agent.md#job-identity-and-limits) proves its own, which wins): it travels in the `X-Lotar-Actor` header and comes before every detector in the instance for that request.

Identity lookups are cached per workspace and effective project, so CLI/REST/MCP share the same answer for the same scope. Task operations use the task's project; unscoped lookups use configured `default.project` when present. Use `lotar whoami --project <NAME_OR_PREFIX> --explain` to inspect a specific project without creating one. Set `auto.identity=false` to disable the git/manifest detectors (config and system user remain); set `auto.identity_git=false` to skip git-based fallbacks while still honoring env and manifest values. Explain output includes project-resolved toggles and configuration-tier details.

## Tasks directory resolution

Tasks directory discovery follows these steps:
1. `--tasks-dir <PATH>` (highest priority). Commands that can start a workspace (`add`, `init`, `config init`, `config set`, `scan`, `sprint create`, `release create`, `serve`, `mcp`) create a missing directory; every other command that needs the workspace fails, names the path and creates nothing. When a ticket ID was given and this or a registered repository has its project, the error names that tasks folder.
2. `LOTAR_TASKS_DIR` environment variable (skipped when `LOTAR_TEST_MODE=1` or `LOTAR_IGNORE_ENV_TASKS_DIR=1`). Relative single-segment values first try to match parent directories, then name a path in the current directory. A missing path is handled as for `--tasks-dir`. When lotar set the variable itself, for an agent job or a `run` rule (`LOTAR_WORKSPACE_ROOT` is its parent folder), a command run in another git repository's checkout that has its own initialized tasks folder (step 4) uses that folder instead, so a finding filed with `lotar add` there lands in that repository. A worktree of the job's repository keeps the variable's folder, and so does a folder without an initialized tasks folder, also a worktree whose main checkout has one (step 5).
3. Home config `tasks_folder` setting (in `~/.lotar` unless overridden by `LOTAR_IGNORE_HOME_CONFIG=1`). This sets the folder name to look for, such as `.work` instead of `.tasks`. It is a personal setting; a repository cannot set it in `.tasks/config.yml`, because LoTaR reads that file only after it has found the folder.
4. Parent directory search for an initialized tasks folder (matching the configured name and containing `config.yml`). The resolver returns the parent path so status output can explain where it was found. The search stops at the root of the git repository the command runs in (a directory with `.git`), so a new or nested repository gets its own workspace, and a tasks folder directly in your home directory is only used when the command runs in the home directory itself.
5. In a linked git worktree, the main checkout's initialized tasks folder with the configured name. A worktree has none of its own when git ignores the folder. The search starts in the main checkout's folder that corresponds to the current one and goes up to its root; one directly in your home directory is not used. Tickets and settings are the main checkout's, for reads and writes. The code stays the worktree's: `scan`, `verify`, branch detection, CODEOWNERS and the git user read the worktree. `lotar init` stops there and names the main checkout's folder, unless `--tasks-dir` is given. Submodules, nested repositories and worktrees of a bare repository don't use this step.
6. Current directory + configured folder name (created on demand). Commands that only read (`list`, `show`, `stats`, `config show`, ...) never create it.

A relative path from `--tasks-dir` or `LOTAR_TASKS_DIR` counts from the folder the command runs in and is used as an absolute path, so `--tasks-dir .tasks` reaches the same agent queue and runs the same `run` rules as the full path.

These rules apply everywhere (CLI, REST server, MCP). To see which folder was picked, run `lotar config show`: its first line is the tasks directory.

## Project resolution (short guide)

Project context is determined in this order:
- Explicit `--project` flag (highest). Accepts either a prefix or the full project name; both are normalized via `resolve_project_input`. A blank name is refused, also as `--config default.project=`.
- Task ID prefix (e.g., AUTH-123 → AUTH) when present.
- Default project (`default.project`, or `LOTAR_PROJECT`) from merged configuration. Manifest names never override it.
- Without a default: the existing project (first alphabetically; a folder with a `config.yml` or task files), else a prefix from the nearest manifest, repo or folder name. `lotar add` warns before it creates a project this way; see [add](./add.md#project-resolution).

## Automation semantics

- `auto.set_reporter`: When true, reporter is auto-populated during task creation whenever an explicit value is absent. The service first honors the merged `default_reporter` in the configuration precedence above (`LOTAR_DEFAULT_REPORTER` over the project's `default.reporter`), then falls back to the identity detectors above.
- `auto.assign_on_status`: When true, the first time a task moves away from the default/first status and has no assignee, it is set to the resolved current user. The logic is shared across CLI, REST, and MCP updates.

Both settings honor the configuration precedence chain, and they can be toggled globally, per-project, or at runtime through `LOTAR_AUTO_SET_REPORTER` / `LOTAR_AUTO_ASSIGN_ON_STATUS`.

With a `lotar serve` instance on the folder, CLI and MCP task changes [go through the instance](serve.md#writes-through-the-instance): a new ticket carries the reporter the command resolved with its own settings, the instance applies `auto.assign_on_status` and fires its rules once; with none, the command does all of it itself.

## Tips

- Use `--explain` (where available) to see how values were chosen. Commands such as `lotar whoami --explain` and `lotar config show --explain` surface each layer in the order above.
- Use `lotar whoami` to see your resolved identity and source chain.
- Use `lotar config show` to see which tasks directory was picked.
