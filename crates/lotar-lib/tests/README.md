# Tests: naming and structure

Naming standard (singular suffix):
- Unit tests: `*_unit_test.rs`
- Integration suites (end-to-end/domain): `*_integration_test.rs`
- Feature suites (focused behavior groups): `*_features_test.rs`
- CLI end-to-end: `cli_*_test.rs`

General guidance:
- Prefer fewer, consolidated suites over many tiny files.
- Reuse shared helpers from `crates/lotar-lib/tests/common` instead of copying them into a test file (DEV-1219): `common::cli` starts `lotar` (`lotar_in`, `silent_in`, `queue_lotar`; the `Run` trait checks the result: `stdout_ok`, `text`, `text_ok`, `succeeds`, `json_ok`), `common::git` runs `git` (`git`, `git_with`, `init_repo`), `common::mcp` calls the MCP server in process (`request`, `tool_call`, `tool_result`), and `common::write_minimal_config` writes a small global config. A file keeps a `lotar(...)` builder of its own only for env it alone needs, built on `common::cli`.
- For environment variables, use `EnvVarGuard::set`/`EnvVarGuard::clear` so the per-variable mutex is held and the previous value is restored on drop; do not remove or set variables directly mid-test. Fixtures (`TestFixtures::new`, `common::temp_dir`) never mutate the process environment, and child commands get test defaults child-scoped via `common::lotar_cmd`.
- The test process starts with `LOTAR_CHECK_LOCK_HELD=1` (merges never wait for the machine's check lock; set by `reset_lotar_test_environment`, DEV-890) and `LOTAR_AGENT_QUEUE_DISABLE_WORKER=1` (no queue worker outlives its test; set by the process constructor, DEV-801). A test that needs a worker clears the variable for its `lotar` commands (`.env_remove(...)` or `EnvVarGuard::clear`) and waits for the worker to end before its temp folder goes; check-lock tests clear the first and take a port of their own.
- For networked tests, use readiness checks and test-fast flags (e.g., `LOTAR_TEST_FAST_*`).

Runner policy:
- Use nextest by default for speed and reliability.
- Local: `cargo nextest run --cargo-profile ci --all-features --failure-output=immediate-final --retries 0 --lib --bins --tests` (the exact CI command) or `npm run test:rust` → `scripts/rust-test-runner.mjs --cargo-profile dev` (all targets, no `--all-features`): the runner probes real Git capability first and runs the ordinary default profile when it works.
	- CI uses the same flags; JUnit lands at `target/nextest/default/junit.xml` (relative junit paths in `.config/nextest.toml` resolve under the per-profile output dir).
	- Nextest runs no doc tests, and neither CI nor the npm scripts run them; run `cargo test --doc --all-features` by hand when you add one.
- The legacy `cargo test` harness is intentionally disabled and prints guidance to use nextest (enforced by `crates/lotar-lib/tests/nextest_guard_test.rs`; doc tests above are the exception).
- Performance budgets are an explicit opt-in via `npm run test:rust:perf`; only the nextest `perf` profile runs `crates/lotar-lib/tests/performance_test.rs`, the default and `gitless` profiles leave it out (see [performance budgets](../../../docs/developers/performance-budgets.md)).
- Git capability is a build-time contract on CI: Rust-building jobs set `LOTAR_REQUIRE_GIT=1`, so `build.rs` panics when creating a `.git` directory is denied, and the runner aborts before compiling or selecting anything. Git-dependent tests are never compiled out: they live in source-local `git_required` modules (classify per test — pure tests in the same file stay outside the module), each still calling `require_git()` so a raw `cargo nextest` selection fails closed instead of passing silently (smoke mirrors this with `LOTAR_SMOKE_REQUIRE_GIT=1`). The workflow itself runs no git commands.
- Coverage enforcement is declarative, not name-based: after each nextest run, CI records `cargo nextest list --run-ignored all --message-format json` for the identical selection (ignored tests are intentionally included in the listing so a selected-but-ignored test is rejected rather than silently filtered out; the run command itself keeps default ignore semantics) and `scripts/check-test-coverage.py` asserts set equality against the JUnit report — every selected test executed exactly once, none failed or skipped, no stale extras, selected-ignored rejected (JUnit may omit ignored tests, so the manifest's own flag is authoritative). Renames and new tests are picked up from the manifest automatically. Pairing identity is nextest's canonical binary id — each manifest rust-suites key must equal the suite's `binary-id` (kind-qualified, e.g. `lotar::bin/lotar-agent-wrapper`), which is exactly the JUnit classname, so bin-kind and future target kinds pair without any name inventory. The helper's `--self-test` runs as a CI step, and Windows runs every test of the two `windows_regressions` binaries (`crates/lotar-lib/tests/windows_regressions.rs`: storage safety, scan; `crates/lotar-agent/tests/windows_regressions.rs`: async-run monitoring) and the `lotar-agent-wrapper` binary; these tests live in a small binary of their own rather than inline `#[cfg(test)]` modules or the integration binary, so Windows never builds the library's unit-test target or `integration` (DEV-495), where platform-specific cases appear via that run's own manifest. The Windows lane that runs this selection and its fail-closed verification semantics are described in [platform test verification](../../../docs/developers/platform-test-verification.md).
- In sandboxes where `.git` creation is denied, everything still compiles: `npm run test:rust`/`test:rust:agent` auto-select the `gitless` nextest profile whose default filter is `not test(/(^|::)git_required::/)` (inheriting every default-profile setting), report why Git is unavailable plus the dynamically computed exclusion inventory, and write JUnit to `target/nextest/gitless/junit.xml` — excluded tests are reported as skipped, never passed. `LOTAR_REQUIRE_GIT=1` forbids the gitless profile entirely, so full-suite zero-skip assertions hold on CI and normal workstations. No copied test-name inventories: exclusion lists come from `cargo nextest list -E 'test(/(^|::)git_required::/)'` at run time.

 Lint/format parity with CI:
 - Format: `npm run lint:fmt` (`cargo fmt` plus the files in `crates/*/tests/`, which `cargo fmt` alone doesn't find: their module lists are generated, DEV-1661; the pre-commit hook only checks; it never formats).
 - Clippy: `cargo clippy --all-targets --all-features -- -D warnings`.
	 - CI uses these exact flags; the pre-push hook runs clippy on lib and bins only (`--lib --bins --all-features`). Warnings fail both.
	- Toolchain: repository pins Rust via `rust-toolchain.toml` to ensure clippy lints are consistent across local and CI.

 Consolidation targets:
 - Scanner integration in `scanner_integration_test.rs` and features in `scanner_features_test.rs`.
 - Stats snapshot-related tests under modules in `stats_snapshot_test.rs`.
 - Output formatting sanity under a submodule of `output_format_consistency_test.rs`.

 When renaming:
 - Keep logical groupings (command/topic first, detail after): e.g., `scan_bidir_references_test.rs`.
 - Use singular `_test.rs` (not `_tests.rs`).
 - Prefer `*_integration_test.rs` for end-to-end suites like `project_integration_test.rs`, `storage_integration_test.rs`.
