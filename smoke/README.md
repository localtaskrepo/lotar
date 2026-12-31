# Smoke Test Harness

This directory contains the TypeScript-based smoke-test harness for exercising the built LoTaR CLI and web UI end to end. The tests are designed to run against the compiled binary and the production web bundle, isolating each scenario inside a temporary workspace so they can execute in parallel without conflicting state.

## Layout

- `helpers/` — reusable utilities for running the CLI, managing temporary workspaces, seeding git repositories, launching the web server, and driving the browser via Playwright.
- `tests/` — the smoke suites (`*.smoke.spec.ts`), named by area, such as `cli.*`, `api.*`, `mcp.*` and `ui.*`.
- `vitest.config.ts` — Vitest configuration scoped to this harness. Tests run in worker threads and use generous timeouts to accommodate longer CLI/UI interactions.
- `tsconfig.json` — TypeScript compiler settings dedicated to the smoke harness.

## Running the suite

```bash
npm run smoke
```

The `smoke` script builds the web UI and the dev binaries (`npm run build:smoke`: `build:web`, then `cargo build --bins --tests`) and runs the suite with Vitest. It does not install browsers: run `npm run playwright:install` once. Each test case creates a dedicated temporary directory, sets the appropriate `LOTAR_*` environment variables, and, when needed, launches the `lotar serve` process on a dynamically allocated port.

## Development tips

- Use the helpers in `helpers/` to keep tests declarative. For example, `SmokeWorkspace` exposes `runLotar`, `initGit`, and filesystem helpers, while `startLotarServer` handles lifecycle management of the background web server.
- Stop every server you start (`await server.stop()` in a `finally`). A run that ends with a server still running fails, and a detached reaper (`helpers/server-guard.ts`) kills the servers of a run that fails or is killed.
- A test that times out keeps running in the background. Open browsers, servers and workspaces through `withBrowser`/`withPage`, `startLotarServer` and `SmokeWorkspace.create`: after a file with a failed test, `helpers/setup.ts` closes what they still hold (`helpers/owed-cleanup.ts`), so the run reports the failure and leaves no temp entries behind.
- One full test run per machine at a time (DEV-586, DEV-784): a full smoke run takes a share of the machine's check lock (port 47586 and one per core after it, DEV-1078; `scripts/check-lock.mjs`): the cores `agent.merge.check_cores` in `.tasks/config.yml` sets (DEV-1223), or all of them without that setting. It waits in line while other full runs (smoke, UI or Rust, also another repository's merge checks; lotar's own merge checks run on CI, DEV-1079) hold too many of the cores (first come, first served: DEV-1053), because runs side by side starve each other's browsers into timeouts. A run filtered by file or test name (`-t`) doesn't wait; its own processes get `LOTAR_CHECK_LOCK_HELD=1`, as do a full run's, so nothing in a run waits for the lock again.
- Spec files that wait on wall-clock budgets are in `WALL_CLOCK_SPECS` in `vitest.config.ts` (DEV-785): they run in the `wall-clock` project after the other files, one file at a time. A spec that fails under load and passes alone goes on that list. Slow browser specs that time out under load are in `LOAD_SENSITIVE_SPECS` (DEV-1088): the `load-sensitive` project runs them three at a time between the two.
- Don't wait out a fixed time: poll for the state, fast-forward the page's clock (`page.clock.install()` and `fastForward`, as `ui.reference-kinds` does for the attachment Undo window) or check a no-op against the requests its genuine counterpart makes (`ui.noop-mutations`).
- Prefer `describe.concurrent` suites and keep per-test state self-contained so the harness can run in parallel without coordination overhead.
- If you add browser-based checks, `withPage` wraps Playwright in a safe lifecycle that automatically closes pages and browsers even when assertions fail. A test or script that starts a browser itself passes `headlessLaunchOptions()` (`scripts/headless-browser.mjs`): on a Mac it keeps the browser away from WindowServer, which loses ports to each headless browser and logs the user out when none are left (DEV-2349).
- To debug a single test, run `npx vitest watch --config smoke/vitest.config.ts smoke/tests/<file> -t "<name>"` (add `--maxWorkers=1 --no-file-parallelism` to serialize); `SMOKE_DEBUG=1` logs workspace and server details from the helpers.
