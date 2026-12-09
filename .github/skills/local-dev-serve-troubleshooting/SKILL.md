---
name: local-dev-serve-troubleshooting
description: Use this to run and debug the UI + server locally (Vite dev server, `lotar serve`, ports, SSE).
---

## Common local dev setups

### UI fast loop (Vite dev server)

- Start UI:
  - `npm run dev`

- In another terminal, start the Rust server:
  - `cargo run -- serve --port 8080`

Notes:
- `lotar serve` port flags: `-p <PORT>` and `--port <PORT>` both set the port. `serve` is the deliberate exception where `-p` means the port.
  - Correct: `lotar serve -p 9000` or `lotar serve --port 9000`
  - Also accepted: `lotar serve 9000` (positional port; kept for backward compatibility)
  - `serve --project X` fails with a hint that the flag was removed (the server serves every project); `-p` before the subcommand (e.g. `lotar -p web serve`) still selects the global project.
  - Running `serve` with no port configured anywhere prefers 8080 and moves to an OS-assigned port (with a warning) when it is busy; explicitly configured ports never move.
  - See: `docs/help/serve.md`

### Production-like UI (embedded/static bundle)

- Build web assets:
  - `npm run build:web`
- Build the binary:
  - `cargo build --release`
- Run:
  - `./target/release/lotar serve --port 8080`

## Debugging tips

- If the UI isn’t updating, confirm SSE is connected (`GET /api/events`). See `docs/help/sse.md`.
- If you’re working on REST handlers, use `docs/help/api-quick-reference.md` and keep `docs/openapi.json` in sync for contract changes.
- The server has no debug log level (`RUST_LOG` does nothing); `LOTAR_DEBUG=1` only reports mentions that could not be linked. CLI commands print debug output with `--log-level debug`.

## Visual verification (browser + vision)

Follow [review-handoff](../review-handoff/SKILL.md) for browser/screenshot evidence.
For manual scenarios use `npm run seed:test-tasks -- --serve`; for durable proof
add a smoke test. Start long-running servers using the harness's managed process
facility, or a dedicated terminal if unavailable, and stop only processes you own.

## Safety

- Treat `.env*` and local config as sensitive; don’t paste secrets/PII into logs/issues.
