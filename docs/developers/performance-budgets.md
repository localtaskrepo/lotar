# Performance budgets

Wall-clock budgets for the CLI live in `crates/lotar-lib/tests/performance_test.rs` and are
enforced **only in the dedicated perf mode**. Ordinary correctness runs never
fail due solely to host load, while performance regressions stay measurable.
The server's endpoints and pages have their own budget in the smoke suite, which
CI runs on every Rust, web or smoke change: see [Endpoint and page budget](#endpoint-and-page-budget-smoke).

## Commands and modes

| Mode | Command | Budgets | Execution |
| --- | --- | --- | --- |
| Correctness (default) | `npm run test:rust` | Not run: `profile.default` leaves out `binary(performance_test)` | `profile.default` (`num-cpus`, configured retries) |
| Perf (opt-in) | `npm run test:rust:perf` | Enforced; failure fails the run | `profile.perf`: serial (`test-threads = 1`), `--retries 0`, no fail-fast |

Only the perf profile runs `crates/lotar-lib/tests/performance_test.rs` (its
`default-filter` selects that binary; the default and `gitless` profiles leave it
out, DEV-1086): with budgets off its tests only check that commands work on big
data, which took 34 s of CPU in every full run. There are no ignored or
cfg-compiled-out performance tests. Run without `LOTAR_TEST_PERF_BUDGETS`
(`cargo nextest run --profile perf`), each budget logs
`[perf-budget] SKIP ... reason=flag-unset` instead of failing.

## Mode rationale

- The opt-in is explicit and one-directional: `npm run test:rust:perf`
  (`node scripts/perf-runner.mjs`) enables `LOTAR_TEST_PERF_BUDGETS=1` for
  its child and rejects an inherited non-opt-in value instead of overriding
  or silently dropping enforcement. `--dry-run` prints the resolved child
  environment and command.
- Controlled execution: the serial `perf` profile in `.config/nextest.toml`
  removes parallel-load noise; `--retries 0` means a blown budget cannot be
  retried away; fail-fast stays off so every budget is measured and
  summarized per label even after one exceeds.
- No silent fallback: the runner fails if cargo-nextest is missing, or if
  the run does not report every expected budget exactly once with a
  matching threshold.

## Baselines and thresholds

The budget values are the pre-existing thresholds of the suite, carried over
unchanged as the baseline (100ms–30s per label; the runner reads the labels
and thresholds from the `perf_budget::check` calls in the test file). Treat any measurement —
local or CI — as a baseline comparison, not a strict SLA: local machines are
uncontrolled runners. Do **not** raise a threshold to make a run pass;
justify any change with measurement evidence first.

## CI measurement

`.github/workflows/performance.yml` runs every Monday (`schedule`) and on
manual dispatch (`workflow_dispatch`). It builds the frontend and Rust `ci`
profile, runs `npm run test:rust:perf` with budgets explicitly enabled, checks
with `scripts/check-test-coverage.py` that every `performance_test` test the
perf selection lists ran and passed, and uploads
`target/nextest/perf/perf-junit.xml`, `target/nextest/perf-run.log` and the
list manifest as baseline artifacts. It is the only automatic run of
`performance_test` (DEV-1104): `ci.yml` and `test:agent` leave it out.

## Endpoint and page budget (smoke)

`smoke/tests/perf.budgets.smoke.spec.ts` (DEV-1341) guards the server under the
data that made the web UI crawl (DEV-1335). `smoke/helpers/perf-fixture.ts`
builds a folder the size of standards' on 2026-12-11: 1,650 git-tracked
tickets, 7,150 git-ignored inbox tickets, 2,260 job logs of about 60 KB,
640 ticket commits in the last 30 days (written with `git fast-import`), and
91 automation rules that reuse long prompts through YAML anchors (DEV-1366).
The spec then starts `lotar serve` and:

- times the main endpoints (the median of 5 warm requests; project stats also
  its first, cold request) and checks each answer's size: decoded, except the
  automation rules (`gzip: true`), whose budget holds the gzipped answer a
  browser downloads (owner, 2026-12-12: the expanded anchors keep it over
  100 KB decoded) and which have no time budget;
- opens every page in Chromium (task list and board, each for one project and
  for all, sprints, releases, calendar, dependencies, insights, agents, automations,
  sync, scan, config and the task panel, DEV-1359) and checks the time to the
  first data (1 s each: the page's data answer, `dataRequest`, has arrived and
  an element only that data renders, `data`, is visible; a failed data answer
  fails the page), the number of `/api/` requests until none came for 2 s,
  and that no URL was asked for twice in that time;
- counts the done tickets the board's `/api/tasks/list` answers carry: at most
  one page of 100 per done status, not all of them (DEV-1355).
- for the board of all projects, flat and grouped into priority swimlanes,
  records the main thread's long tasks while it loads: the longest (200 ms) and
  the total blocking time, each task's time over 50 ms summed (500 ms), so the
  page doesn't freeze (DEV-1400). A page's `storage` entries are set in
  `localStorage` before it opens (`null` removes the key).

The page table and the measuring live in `smoke/helpers/perf-pages.ts`.
`smoke/tests/perf.page-gate.smoke.spec.ts` checks the gate on a small folder:
for Sync, Scan and Config it fails the data answer (the page must fail, and no
`data` element may show) and delays it 1.5 s (first data must wait for it).

Each budget in the spec's `ENDPOINTS` and `PAGES` tables is the target of the
ticket that set it (DEV-1336..1339, DEV-1335, DEV-1359, DEV-1364, DEV-1366,
DEV-1400). Times get a 2x margin (`TIME_MARGIN`) for slow runners and are
enforced only in CI: `CI=true` (GitHub Actions sets it) and a release binary.
Elsewhere, such as a local `npm run smoke` on a loaded machine or a debug build,
the spec reports times without failing on them (DEV-1345). Sizes and
request counts get no margin. A budget whose fix hasn't landed carries
`pending: '<ticket>'`: the spec reports it and doesn't fail on it, and that
ticket's change removes `pending`. Don't raise a budget to make a run pass.

CI runs the spec in the Quality Assurance smoke job, with the release binary,
in the `wall-clock` project (after the other specs, alone). Locally:

```bash
npm run build:web && cargo build --release
LOTAR_BINARY_PATH=$PWD/target/release/lotar npx vitest run --config smoke/vitest.config.ts tests/perf.budgets.smoke.spec.ts
```

Add `CI=true` in front to enforce the times as CI does; on a busy machine
(agent load) they run over, so read an `OVER` time there as noise, not a
regression.

Each budget prints one `[perf-budget]` line: `OK`, `OVER` (fails),
`PENDING` (over, its ticket not landed) or `UNTIMED` (a time over, outside CI or on
a debug build). The header line says whether times were enforced.

Related docs: [Testing & verification](./testing.md) for the required
checklist and [Environment variables](./environment.md) for other toggles.
