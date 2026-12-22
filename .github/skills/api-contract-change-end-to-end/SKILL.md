---
name: api-contract-change-end-to-end
description: Use this when changing REST endpoints so Rust DTOs, UI DTOs, OpenAPI, and docs stay in sync.
---

## Goal

Make API changes once, but keep all consumers consistent (CLI/server, UI, docs).

## Checklist

1. Locate the endpoint
- Routing/handlers: `crates/lotar-lib/src/routes/`, `crates/lotar-lib/src/api_server.rs`, `crates/lotar-lib/src/web_server/`

2. Update Rust contract types
- DTOs: `crates/lotar-core/src/api_types.rs`; agent jobs, queue, automation and status: `crates/lotar-agent/src/api_types.rs`
- If you adjust validation/errors, keep behavior consistent with existing API error shapes (`crates/lotar-core/src/errors.rs`).

3. Update UI types + API client
- DTOs: `view/api/types.ts` (aligned with `crates/lotar-core/src/api_types.rs`), `view/api/agentTypes.ts` (with `crates/lotar-agent/src/api_types.rs`)
- Calls: `view/api/client.ts`

4. Update OpenAPI + help docs
- REST schema: `docs/openapi.json`
- If it’s user-visible, update relevant guides under `docs/help/*` (often `docs/help/api-quick-reference.md`, plus the feature-specific page).

5. Add/adjust tests
- Rust behavior: `crates/lotar-lib/tests/*.rs` (integration-heavy, many use `assert_cmd`).
- UI behavior: `npm run test:ui` (Vitest).
- Cross-cutting behavior: consider adding/updating smoke coverage under `smoke/tests/`.

6. Verify with targeted behavior checks, then the final gates in
   [AGENTS.md](../../../AGENTS.md). Use
   [testing-strategy](../testing-strategy/SKILL.md) for targeting and low-noise output.

## Notes

- Treat this repo as “contract-synchronized”: changing just one of Rust/UI/OpenAPI will likely break users or tests.
- Prefer incremental changes that preserve backwards compatibility for existing clients when practical.
