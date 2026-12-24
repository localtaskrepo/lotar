# Architecture Overview

LoTaR is a Rust workspace with a Vue front-end bundle. The CLI, REST server, MCP process, and scanners all share the same storage + configuration primitives in `crates/lotar-core`. This document sketches the moving parts so you know where to look when changing behavior.

## Repository layout (high level)

| Path | Role |
| --- | --- |
| `Cargo.toml`, `src/main.rs`, `src/bin/` (root package `lotar`) | The `lotar` binary: parses the command line, dispatches to `cli::handlers`, and hands the library the embedded web UI. Also `lotar-agent-wrapper`, which uses only std. The package named `lotar` holds both binaries, so `cargo install lotar` and `cargo install --path .` install them. |
| `crates/lotar-core` | The core modules (DEV-499): config, storage, tasks and types, output, errors, workspace and project resolution, the scanner, and the REST types (`api_types`, `api_events`). It depends on no other workspace crate, so a change above it doesn't recompile it. `crates/lotar-lib` re-exports its modules, so `lotar::config` and `crate::config` keep working. Its unit tests stay in its modules; test-only items it shares with lotar-lib's unit tests (the transaction fault hooks) are compiled always and `#[doc(hidden)]`, because `cfg(test)` doesn't reach across crates. |
| `crates/lotar-tasks` | The task services (DEV-634): task CRUD, comments, questions, reviews, moves, relationships, references, attachments, sprints and releases, built on `lotar-core`, which it re-exports. They call automation and agent jobs through the hooks in `lotar_tasks::hooks`; until `lotar_agent::install_hooks()` runs, saving a task fires no automation and answering a question whose option sets fields fails. |
| `crates/lotar-agent` | Automation and agent jobs (DEV-634): the automation engine and its types, job lifecycle, queue, the harnessmux and `command` runners, job logs and context, built on `lotar-tasks`. The `t3` runner is in `crates/lotar-agent-t3`. `lotar_agent::install_hooks()` connects the task services to them; `src/main.rs` and lotar-lib's test setups call it through `lotar::install_hooks()`. Its build script embeds `docs/help/agent-instructions.md`. A change here recompiles this crate, lotar-agent-t3 and lotar-lib, not lotar-tasks or lotar-core. |
| `crates/lotar-agent-t3` | The T3 Code runner (DEV-1516): each `t3` job's session is a T3 Code thread. Built on `lotar-agent`, whose `RunnerBackend` it implements. `lotar-lib` builds it in with its cargo feature `t3`, on by default, and registers it in `lotar::install_hooks()`; a build without it fails a `t3` job at its start. |
| `crates/lotar-lib` | The library (crate `lotar`): the remaining services (config, projects, scans, sync, audit, sprint analytics), the CLI handlers, MCP and the servers, built on `lotar-agent`, and the Rust tests in `crates/lotar-lib/tests/`. `env!("REPO_ROOT")` gives it the repository root for files outside the crate (`docs/`, `.tasks/`). Its build script embeds `docs/openapi.json`; a packaged crate (`cargo package`) carries it in its own `docs/`, copied by `scripts/stage-crates.mjs`. The help pages come from the binary through `help::set_help_docs`; without them (the library's tests) `lotar::help` reads `docs/help` from the checkout. |
| `crates/lotar-web-assets` | Embeds `target/web-embed` and the help pages in `docs/help` (a packaged crate: its own `web-embed/` and `docs/help/`, copied by `scripts/stage-crates.mjs`). Only the binary depends on it, so a web build or a help edit recompiles this crate and the binary, not the library and its tests (DEV-1225). `docs/help/agent-instructions.md` is the exception: `lotar-agent` compiles it in. |
| `crates/lotar-test-modules` | Dev-only, not published: its `build.rs` lists the files in `crates/lotar-lib/tests` and `crates/lotar-agent/tests` as modules of each crate's `integration` test binary (DEV-1661), so a new test file needs no registration. |
| `crates/lotar-lib/src/cli` | Clap command graph, argument structs, preprocessors, and per-command handlers. |
| `crates/lotar-lib/src/services` | Business logic above automation (config, projects, scans, sync, audit, sprint analytics). It re-exports the services of lotar-tasks and lotar-agent, so `crate::services::task_service` and `lotar::services::automation_service` keep working. |
| `crates/lotar-core/src/storage` | YAML persistence plus higher-level managers. `storage/manager::Storage` handles reads/writes under `.tasks`. |
| `crates/lotar-core/src/workspace.rs` | Tasks directory resolution, search heuristics, and config loading. |
| `crates/lotar-lib/src/web_server/`, `crates/lotar-lib/src/api_server.rs`, `crates/lotar-lib/src/routes/` | HTTP transport, request routing, REST handlers, SSE, and static asset serving. |
| `crates/lotar-lib/src/mcp` | JSON-RPC server shared with IDEs or agents. |
| `view/` | SPA source consumed by Vite. Built assets land in `target/web/` via `npm run build:web`. |
| `docs/help/` | End-user guidance. `docs/developers/` (this folder) now focuses on internals only. |

## Runtime layers

1. **CLI entry (`src/main.rs`)** – Normalizes arguments with `cli::preprocess::normalize_args`, parses them with Clap, and dispatches to `cli::handlers`. `output::OutputRenderer` produces text or JSON; table/Markdown options currently alias text.
2. **Project + config resolution** – `workspace::TasksDirectoryResolver` locates `.tasks`; `config::resolution` is the shared configuration merge engine (see `precedence.md`). Identity-based automation uses `utils::identity*`.
3. **Services + storage** – Handlers call `services::*` and `storage::manager::Storage`. Persisted tasks live in `storage::task`; API DTOs live in `api_types.rs`. Task mutations use `task_service.rs`, though some reference and attachment paths still mutate storage directly.
4. **API + SSE** – `web_server/` implements HTTP over `TcpListener`, with request dispatch in `api_server.rs` and handlers under `routes/`; it does not use Axum. Services and `api_events.rs` supply events for SSE, alongside filesystem watchers.
5. **MCP + tooling** – `mcp/server.rs` exposes the same mutations over JSON-RPC/stdio. Tool definitions live in `mcp/server/tools/` and map directly to service calls.
6. **Front-end** – Vite compiles `view/`. `lotar serve` serves embedded assets by default or a configured external UI directory, and handles `/api/*` requests in the same server.

## Data flow cheatsheet

1. CLI parses args → `cli::handlers::<command>` builds a context (project, renderer, validator).
2. Handler calls a service (`task_service`, `sprint_service`, etc.).
3. Service loads YAML via `Storage`, mutates it, and persists using `serde_yaml_ng`.
4. Changes emit structured events (`api_events`) that feed SSE and the status feed (`services::status_feed`); MCP list-changed notifications come from the tasks watcher (`mcp/server/watchers.rs`) and the task history and activity feed read git (`services::git_history`).
5. `output::OutputRenderer` converts CLI results into text or JSON using `output::{text,json}`.

## Build & release

- Front-end: `npm ci && npm run build:web` compiles the SPA into `target/web`. Smoke tests (`npm run smoke`) depend on this build.
- Backend: `npm run lint` runs typechecking, oxlint, ESLint (Vue templates), Clippy, and Rust/Prettier formatting checks; `npm test` runs Nextest with Cargo profile `dev`, then Vitest, the release-page tests, the git hook tests and the seeder tests (CI runs Nextest with profile `ci`).
- Release: `npm run build` builds and compresses the SPA, then runs `cargo build --release`. The binary embeds `target/web-embed` with `include_dir!` in `crates/lotar-web-assets`; `crates/lotar-lib/src/web_server/` reads it through `web_server::set_embedded_assets`, which `main` calls.
- Smoke: `npm run smoke` rebuilds via `npm run build:smoke`, producing `target/debug/lotar` (`cargo build --bins --tests`, the same build as `npm test`, so after `npm test` it builds nothing), then executes the smoke suite. No separate release build is needed.

## Watchers & automation

- Filesystem watchers (notify-based) live in `web_server/watch.rs` and `mcp/server/watchers.rs`. They monitor `.tasks/*/*.yml` for change broadcasts.
- Scan automation (`scanner.rs`) rewrites references and applies inline metadata. CLI flags configure it via `ScanHandler`.
- Branch/tag inference utilities live under `utils::task_intel`. They’re invoked during add/status flows and wired through config toggles under `auto.*`.

## Where to start when…

- **Adding a command** – define args in `crates/lotar-lib/src/cli/args`, add handler logic under `crates/lotar-lib/src/cli/handlers`, hook it up in `cli::Commands`, then document the internals in `cli.md`.
- **Changing workspace discovery** – update `workspace.rs` and `cli::project`, plus refresh `environment.md` and `precedence.md`.
- **Modifying REST/MCP behavior** – adjust `crates/lotar-lib/src/routes/` or `crates/lotar-lib/src/mcp/server/` and check `crates/lotar-core/src/api_types.rs` (agent types: `crates/lotar-agent/src/api_types.rs`). REST shape changes also require `view/api/types.ts`, `docs/openapi.json`, and the relevant help pages.
- **Tweaking automation** – look at `services/task_service.rs`, `utils/identity.rs`, and `config::*`. Tests usually live under `crates/lotar-lib/tests/auto_*` or `crates/lotar-lib/tests/cli_*`.

For command-specific details, jump to [CLI Internals](./cli.md). For schemas and precedence, see the references listed in `index.md`.
