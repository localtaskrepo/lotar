---
applyTo: "**/*.rs"
excludeAgent: ["code-review"]
---

# Backend instructions (LoTaR)

## Tech + structure

- Rust (edition 2024), single `lotar` binary: CLI + HTTP server.
- CLI commands: `crates/lotar-lib/src/cli/` (args under `crates/lotar-lib/src/cli/args/`, handlers under `crates/lotar-lib/src/cli/handlers/`).
- API/server surface: `crates/lotar-lib/src/api_server.rs`, `crates/lotar-lib/src/web_server/`, `crates/lotar-lib/src/routes/` (custom HTTP transport, not Axum).
- DTOs/contracts: `crates/lotar-core/src/api_types.rs` (one file per domain under `api_types/`, re-exported so paths stay `api_types::<Name>`); agent job, queue, automation and status DTOs in `crates/lotar-agent/src/api_types.rs` (DEV-1210).
- Storage/domain: `crates/lotar-core/src/storage/`, `crates/lotar-core/src/project.rs`, `crates/lotar-core/src/workspace.rs`.
- Services: task and sprint services in `crates/lotar-tasks/src/services/`; agent jobs and automation in `crates/lotar-agent/src/` (reached from the task services through `lotar_tasks::hooks`); config, sync, scan and the rest in `crates/lotar-lib/src/services/` (DEV-634).
- MCP server (stdio): `crates/lotar-lib/src/mcp/`.

## Tests + lint

- Use the repo scripts (see the `testing-strategy` skill): `npm run lint`, `npm run test:rust`, `npm test`.
- **Do NOT use `cargo test`** — use `cargo nextest` via the scripts.
- One test file: `cargo nextest run --cargo-profile dev -E 'test(/^<file>::/)'`, not `--test <file>` or `binary(<file>)` (why: `AGENTS.md`, "Verification and contracts").

## Contract sync

Changing a REST input/output shape means updating **all three** together:
`crates/lotar-core/src/api_types.rs` (or `crates/lotar-agent/src/api_types.rs`), `view/api/types.ts` (or `view/api/agentTypes.ts`), `docs/openapi.json`. See the
`api-contract-change-end-to-end` skill.

## Change discipline

- Keep task YAML storage backwards compatible (user-owned files under `.tasks/`).
- Prefer existing error/validation patterns (`thiserror`, `crates/lotar-core/src/errors.rs`) over new ad-hoc types.
