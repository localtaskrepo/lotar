---
name: testing-strategy
description: Choose meaningful behavior checks and run targeted Rust, UI, or smoke tests before the required final gates; includes low-noise commands.
---

## Strategy

- Start with the affected behavior (one failing test or file), then run the
  applicable final gates in [AGENTS.md](../../../AGENTS.md): in a fix, rework or
  review job, lint and the tests for what changed (a filter, a file, the touched
  crate); the merge runs the full suites once (DEV-797). Repeat successful
  checks only for subsequent changes, failures, or unresolved risks.
- Before hand-off, a fix, rework or review job runs `npm run test:changed`
  (`scripts/changed-tests.mjs`, DEV-1440): it diffs the branch against main and
  runs the existing specs that reach the change: UI unit specs that import a
  changed file, smoke specs for a changed page's route, an API path a changed
  file calls (specs that watch those requests) or serves, a changed smoke helper
  or fake agent, agent job code, a CSS class or test id the change removes from
  the UI, and `perf.budgets` for any UI or HTTP route change. It prints each
  pick with its reason and lists the changed files it could not map; cover those yourself (Rust: nextest). `--list` only prints;
  `--no-build` skips `npm run build:smoke`. A spec it should have picked and
  didn't is a bug in the script: fix its rule, with a case in
  `scripts/tests/changed-tests.test.mjs`.
- Find the tests for what changed: Vue specs are named after their components
  (`view/__tests__/<Component>.spec.ts`), smoke specs after the surface and page
  they drive (`smoke/tests/ui.<page>...`, `api.*`, `cli.*`, `mcp.*`). Tests also
  depend on a change through behaviour: before a targeted run counts as done,
  grep `view/__tests__`, `smoke/tests` and `crates/*/tests` for the testids,
  visible text, API field names and error messages the change renames or
  removes, and run the files that match. The full suites stay at the merge (DEV-1079).
- For a bug, reproduce its actual symptom with a focused failing test or command
  before fixing when feasible. Minimize inputs, test a falsifiable hypothesis,
  and remove temporary instrumentation. If reproduction is unavailable, state
  the evidence and limitation instead of blocking all useful analysis.
- Test observable behavior at an existing public boundary with independent
  expected values, not private implementation structure or tautological assertions.
  For test-first work, implement one failing behavior, make it pass, then proceed
  to the next slice. Ask about a testing boundary only when it changes the agreed
  design, not as a mandatory gate before every test.
- Tests remove every temp file and folder they create. `npm run test:rust`,
  `test:ui` and the smoke suite run with a fresh temp folder and fail when
  anything is left in it (`scripts/rust-test-runner.mjs`, `scripts/vitest-temp-guard.mjs`;
  the vitest guard ignores Chromium's own `.org.chromium.Chromium.*` files).
- One full run per machine at a time (DEV-784): a full Rust, UI or smoke run
  takes `agent.merge.check_cores` of the machine's check lock (all
  its cores when unset)
  (port 47586 and one per core after it; other repositories' lighter merge
  checks take a share, DEV-1078; lotar's own merge checks run on CI and take
  none, DEV-1079; `scripts/check-lock.mjs`), and print `Waiting for the machine's check lock
..., held by <run>; 3rd in line` while another holds it; waiters go in the
  order they came (DEV-1053). That wait is not a hang. Runs
  filtered by file, test name or nextest filter don't wait, so iterate with them.
- Wall-clock tests run serially (DEV-785): the nextest `wall-clock` test-group
  (`.config/nextest.toml`, `max-threads = 1`, started first) and the
  `WALL_CLOCK_SPECS` lists in `view/vitest.config.ts` and `smoke/vitest.config.ts`
  (a `wall-clock` project that runs one file at a time after the parallel files).
  A test that waits on real time or flakes under load goes there: add its exact
  name to the nextest filter, or its spec file to the list, in the change that
  finds it, and name it in the hand-off comment instead of filing a ticket. A
  test that also fails alone is a real failure. A wait whose limit
  only catches a hang (minutes, not seconds) keeps a test out of the group.
- Pure documentation needs link/example/consistency checks. Run executable
  examples in isolated temporary workspaces. Embedded prompts and behavioral
  configuration need relevant behavior checks even when their files are Markdown.

## Rust (nextest)

- Full (`--cargo-profile dev`, the same build `npm run build:smoke` makes; CI uses `ci`): `npm run test:rust` (runtime Git probe: default profile when Git works, else the `gitless` profile with reported `git_required` exclusions — see [tests README](../../../crates/lotar-lib/tests/README.md))
- Filter by substring: `npm run test:rust -- <substring>`
- Integration tests build into one binary (`crates/lotar-lib/tests/integration.rs`, DEV-302); each `crates/lotar-lib/tests/<file>.rs` is a module, so test names start with the file name. Select one file with `-E 'test(/^<file>::/)'`. A new file there runs without being registered: `crates/lotar-test-modules` lists the files at build time (DEV-1661). Plain `cargo fmt` misses these files; `npm run lint:fmt` checks them.
- List exact test names: `cargo nextest list --cargo-profile dev`
- Pass-through test-binary args (e.g. `--nocapture`): `cargo nextest run --cargo-profile dev <filter> -- --nocapture`
- Pass `--cargo-profile dev` to raw nextest too: without it cargo uses its `test` profile, which builds every dependency once more (about 2 GB) instead of reusing the dev build (DEV-579).
- Raw nextest (no npm runner) still selects `git_required` tests; they fail closed via `require_git()` when Git is unavailable — never a silent pass.
- Fast clippy-only loop (lib+bins, no `--all-targets`/`--all-features`): `npm run lint:backend:fast`
- `npm run test:rust` and `test:rust:agent` run `npm run build:web` first; `include_dir!` (crates/lotar-web-assets) requires the generated `target/web-embed` directory. In a fresh worktree run `npm run build:web` yourself before other cargo commands (raw nextest, clippy).
- Don't narrow Rust runs with `-p lotar-lib`: its tests run the `lotar` binary of the root package, which only a workspace run rebuilds; a stale one fails those tests with `is stale ... cargo build` (DEV-1255). Filter with `-E` instead.
- The tests of `crates/lotar-core` (DEV-499), `crates/lotar-tasks` and `crates/lotar-agent` (DEV-634) run no binary, so `-p` works for them: `cargo nextest run --cargo-profile dev -p lotar-agent` builds that crate and the ones below it. Agent and automation tests that need only the services go in `crates/lotar-agent` (unit tests, or files in `tests/`, declared with `mod <file>;` in `tests/windows_regressions.rs` only when the Windows CI job must run them); those that run the `lotar` binary or REST stay in `crates/lotar-lib/tests`.
- Sandbox denial is not a code failure: when cargo stops before compiling with `sccache` (the `rustc-wrapper` in `~/.cargo/config.toml`) and `Operation not permitted`, the agent sandbox blocked the cache server. Rerun the same command with the harness's approval for unsandboxed execution; if that is refused, rerun it with `RUSTC_WRAPPER=` (empty disables the wrapper; a slower, uncached build). Report which retry ran.

## UI unit tests (vitest)

- Full: `npm run test:ui`
- By name: `npm run test:ui -- -t "<substring>"`
- Single file: `npm run test:ui -- view/<path>/<file>.test.ts`
- Typecheck frontend and smoke: `npm run lint:frontend`; oxlint + ESLint (Vue templates): `npm run lint:js`; Prettier check: `npm run fmt:js:check`

## Smoke (Playwright + vitest harness)

- Full (builds first): `npm run smoke`
- Quick (no rebuild — assumes fresh artifacts): `npm run test:smoke:quick`
- By name: `npm run test:smoke:quick -- -t "<substring>"`
- By file: `npm run test:smoke:quick -- smoke/tests/<suite>.smoke.spec.ts`
- Serialized watch loop: `npx vitest watch --config smoke/vitest.config.ts --maxWorkers=1 --maxConcurrency=1 --no-file-parallelism`
- Install browsers if missing: `npm run playwright:install`

If smoke fails on environment/binary/server issues, switch to the `smoke-suite-debugging` skill.

## Low-noise output (agent / CI logs)

Prefer these commands with ANSI disabled and compact reporters:

- Lint: `npm run lint:agent`
- Rust + UI tests: `npm run test:agent`
- Rust-only: `npm run test:rust:agent`
- UI-only: `npm run test:ui:agent`
- Smoke (builds): `npm run test:smoke:agent` · quick: `npm run test:smoke:quick:agent`

These can satisfy the corresponding final gates when run without filters; do not
rerun the noisy variants solely for their names. One execution difference matters:
`test:rust:agent` sets `--retries 0`, overriding configured nextest retries. A pass
is sufficient; if it fails, inspect the failure and use the normal Rust command
when configured retry behavior is relevant. Report flaky recovery, not a clean
first pass. Quick smoke is for iteration with fresh artifacts, not a substitute
for the build-first final smoke gate.

Behavioral testing and reproduction techniques adapted from AI Hero's `tdd` and
`diagnosing-bugs`; see [sources and license](../THIRD_PARTY_NOTICES).
