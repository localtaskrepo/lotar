# Performance budgets

Wall-clock budgets for the CLI live in `crates/lotar-lib/tests/performance_test.rs` and are
enforced **only in the dedicated perf mode**. Ordinary correctness runs never
fail due solely to host load, while performance regressions stay measurable.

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
unchanged as the baseline (1–30s per label; 15 budgets across 11 tests, see
`EXPECTED_BUDGETS` in `scripts/perf-runner.mjs`). Treat any measurement —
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

Related docs: [Testing & verification](./testing.md) for the required
checklist and [Environment variables](./environment.md) for other toggles.
