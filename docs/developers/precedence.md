# Resolution & Precedence

This page explains how LoTaR resolves values for configuration, identity (for @me), and common paths, with a consistent, predictable order.

## Configuration precedence

`crates/lotar-core/src/config/resolution.rs` is the single merge engine for configuration layers (`ConfigManager` delegates to its cached resolver) in a fixed order (highest wins):
1. Command-line flags for the current invocation (e.g., `lotar config set --project`, `--tasks-dir`, `--format`) plus the global `--config KEY=VALUE` overrides. These are evaluated inside each command handler, scoped to the running process, and never persisted.
2. Environment overrides defined in `crates/lotar-core/src/config/env_overrides.rs` (see `docs/help/environment.md` for the full table). The first set variable wins per key. `get_project_config` overlays them after the project file, so the running process (an agent job, CI) wins over committed project config (DEV-404).
3. Project config (`.tasks/<PROJECT>/config.yml`) when a project has been resolved. Overrides home and global config.
4. Home config (`~/.lotar`, on Windows `%USERPROFILE%\.lotar`). Read via `ConfigManager::load_home_config*` and allowed to override the workspace-global config.
5. Global config (`.tasks/config.yml` in the resolved workspace). Provides the shared baseline for every project.
6. Built-in defaults from `crates/lotar-core/src/config/types.rs`.

Commands that do not operate on a project simply skip step 3, so they evaluate CLI → env → home → global → defaults. In a folder a `lotar serve` hub serves, the instance's `.tasks/config.yml` joins the chain and home drops to the bottom: CLI → env → project → global → instance → home → defaults (DEV-1031).

Notes:
- The same chain powers CLI, REST, and MCP. Project-aware commands always call `ProjectResolver::resolve_project` and then `ConfigManager::get_project_config`, so they inherit project-level overrides while env and CLI values still win. `--config KEY=VALUE` is implemented via `configure_cli_overrides` in `crates/lotar-core/src/config/resolution.rs` and sits above everything else, while existing per-command flags remain available as shorthands.
- Automation toggles (`auto.set_reporter`, `auto.assign_on_status`, `auto.identity`, `auto.identity_git`, `auto.branch_infer_*`, etc.) default to true when unspecified (see `crates/lotar-core/src/config/types.rs`) and honor the same precedence chain.
- Fields that cannot be set per project skip the project layer. `tasks_folder` is read only from the home config.

## Identity resolution and @me

Anywhere a person field is accepted (assignee, reporter, default_reporter), the special value @me is allowed. `crates/lotar-core/src/utils/identity_detectors.rs` runs detectors in this order:
1) Effective config `default_reporter` (same precedence chain described in [config.md](./config.md): CLI overrides → env vars like `LOTAR_DEFAULT_REPORTER` → selected project → home → global → defaults)
2) Git user (user.name or user.email at repo root) — gated by `auto.identity_git`
3) System user ($USER or $USERNAME)
4) Project manifest author (package.json author, Cargo.toml authors, or .csproj `<Authors>`) — last resort only, since manifest authors are a static guess that may not be the current user

`crates/lotar-core/src/utils/identity.rs` caches these results per workspace and effective project, so CLI/REST/MCP share the same answer for the same scope. Task operations use the task's project; unscoped identity lookups use configured `default.project` when present. Explicit CLI `whoami --project` accepts a name or prefix without initializing a project. Set `auto.identity=false` to disable the git/manifest detectors (config and system user remain); set `auto.identity_git=false` to skip git-based fallbacks while still honoring env and manifest values. `lotar whoami --explain` surfaces the same project-resolved toggles and configuration-tier details.

## Tasks directory resolution

`crates/lotar-core/src/workspace.rs` (`TasksDirectoryResolver`) discovers the workspace root using these steps:
1. `--tasks-dir <PATH>` (highest priority). `Commands::missing_tasks_dir` (`crates/lotar-lib/src/cli/mod.rs`) says what a missing directory means for a command: those that can start a workspace create it, previews and commands that don't use the folder leave it missing, and all others refuse it.
2. `LOTAR_TASKS_DIR` environment variable (skipped when `LOTAR_TEST_MODE=1`, `RUST_TEST_THREADS` is set, or `LOTAR_IGNORE_ENV_TASKS_DIR=1`). Relative single-segment values first try to match parent directories, then name a path in the current directory. A missing path is handled as for `--tasks-dir`; the REST and MCP handlers (`TasksDirectoryResolver::resolve`) create it.
3. Home config `tasks_folder` setting (in `~/.lotar` unless overridden by `LOTAR_IGNORE_HOME_CONFIG=1`). There is no workspace-level `tasks_folder`: `main.rs` passes `None` as the global folder name, and the setting could not work there anyway because `.tasks/config.yml` lives inside the folder being searched for.
4. Parent directory search for an initialized tasks folder (matching the configured name and containing `config.yml`). The resolver returns the parent path so status output can explain where it was found.
5. Current directory + configured folder name (created on demand).

These rules apply everywhere (CLI, REST server, MCP). `lotar config show` prints the resolved tasks directory on its first line.

## Project resolution (short guide)

Project context is determined by `crates/lotar-lib/src/cli/project.rs`/`ProjectResolver`:
- Explicit `--project` flag (highest). Accepts either a prefix or the full project name; both are normalized via `resolve_project_input`.
- Task ID prefix (e.g., AUTH-123 → AUTH) when present.
- Auto-detection from the current `.tasks/<PREFIX>` directory name when the repo has a single initialized project.
- Default project (`default_project`) from merged configuration. `ConfigManager::ensure_default_project` will generate one from the repo name when no project yet exists.

## Automation semantics

- `auto.set_reporter`: When true, reporter is auto-populated during `TaskService::create` whenever an explicit value is absent. The service first honors `default_reporter`, then falls back to the identity detectors above.
- `auto.assign_on_status`: When true, the first time a task moves away from the default/first status and has no assignee, it is set to the resolved current user. The logic lives inside `TaskService::update` and is also exposed through the `lotar status` CLI handler.

Both settings honor the configuration precedence chain, and they can be toggled globally, per-project, or at runtime through `LOTAR_AUTO_SET_REPORTER` / `LOTAR_AUTO_ASSIGN_ON_STATUS`.

## Tips

- Use `--explain` (where available) to see how values were chosen. Commands such as `lotar whoami --explain` and `lotar config show --explain` surface each layer in the order above.
- Use `lotar whoami` to see your resolved identity and source chain.
- `LOTAR_DEBUG` does not log resolution steps; it only affects failed mention linking (see [environment.md](./environment.md)).
