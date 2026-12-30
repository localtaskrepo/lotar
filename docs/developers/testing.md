# Testing & Verification

These commands keep CI and local development aligned. Treat them as the required checklist whenever a change touches executable code.

## Required checklist

| Step | Command | Purpose |
| --- | --- | --- |
| Format code | `npm run fmt` | Applies `cargo fmt` (with the files in `crates/*/tests/` by name, since `cargo fmt` doesn't follow their generated module lists) and Prettier (TypeScript, Vue, smoke tests, scripts). The format checks are part of `npm run lint`, not `npm test`. |
| Lint front-end + back-end | `npm run lint` | Runs `vue-tsc` and `tsc` on the smoke suite (`npm run lint:frontend`), oxlint and ESLint (`npm run lint:js`), the Prettier check (`npm run fmt:js:check`), Clippy (`npm run lint:backend`: `cargo clippy --all-targets --all-features -- -D warnings`, then the libraries and binaries built without default features, `npm run lint:backend:features`), `cargo fmt --all --check -- crates/*/tests/*.rs` (`npm run lint:fmt`), the workflow lint (`npm run lint:workflows`: actionlint, zizmor), and the dead-code and duplication gates (`npm run lint:gates`: knip, jscpd, `cargo machete`, vulture), matching CI. `npm run lint:agent` runs the same with short output. |
| Dependency policy | `npm run check:deps` | Runs `cargo deny check` (RustSec advisories, licenses, banned crates, sources) against `deny.toml`; CI runs it in the Security Audit job. Needs `cargo install cargo-deny --locked`. |
| Test suites | `npm test` | Runs `cargo nextest run --cargo-profile dev` (CI runs nextest with the `ci` profile), Vitest (`view/vitest.config.ts`), the release-page tests, the git hook tests (`npm run test:hooks`) and the task seeder tests (`npm run test:seed`). It does not run lint or formatting checks. |
| Smoke tests | `npm run smoke` | Runs `npm run build:smoke` (SPA plus `cargo build --bins --tests`, the same dev build as `npm test`) before the specs under `smoke/tests/`. The binary is `target/debug/lotar`. Check build output for warnings as well as test failures. |

> Policy recap: code changes require `npm run lint`, `npm test`, and `npm run smoke`. Use `cargo nextest`, never plain `cargo test`.

Run full local checks in a worktree of your own, not the main checkout. Other sessions build in the main checkout's `target/`, and cargo makes each build wait for the other's lock (`Blocking waiting for file lock on build directory`; the v0.16.11 release's `npm test` waited 37 minutes there, DEV-1225). An agent job's worktree starts its `target/` as a copy-on-write clone (macOS), so its first build is warm.

## Code quality tools

| Area | Tooling | Where it runs |
| --- | --- | --- |
| Rust style and lints | `rustfmt` (edition 2024), Clippy with `-D warnings`; lint levels in `Cargo.toml` `[lints]` (the owner's standard, including `unwrap_used`: outside tests use `?` with context or `expect("why it cannot fail")`; `clippy.toml` allows unwrap in tests and sets lotar's `large-error-threshold`); suppress with `#[expect(lint, reason = "...")]` so stale suppressions are reported | `npm run lint`, pre-push hook (short output), CI |
| Frontend types, lints and style | `vue-tsc` (view) and `tsc` (smoke); oxlint with type-aware rules for all TypeScript and JavaScript (`.oxlintrc.json` extends `oxlintrc.standard.json`, an unchanged copy of the owner's shared standard; `!` non-null assertions are banned outside tests: use the throwing lookups in `view/utils/lookup.ts`, also in templates, which oxlint does not read); ESLint for Vue templates only (`eslint.config.mjs`, eslint-plugin-vue); Prettier (`.prettierrc.json`). oxlint's type checker reads no `.vue` files, so their `<script>` blocks get only the rules that need no types and `vue-tsc` stays the type check; shared types live in `.ts` files | `npm run lint`, pre-commit (staged files) and pre-push hooks, CI |
| Tests | nextest (manifest vs JUnit check in CI), Vitest, Playwright smoke, hook, release-page and seeder Node tests | `npm test`, `npm run smoke`, CI |
| Dependencies | `cargo deny check` (`deny.toml`), Dependabot alerts, a monthly dependency pass (cargo, npm, GitHub Actions) | `npm run check:deps`, CI Security Audit job |
| Dead code and duplication | knip (`knip.json`, view/smoke/scripts), jscpd over Rust, TypeScript, Vue, scripts and Python (`.jscpd.json`), `cargo machete` and vulture (`scripts/`). Baselines that only shrink (DEV-1287, the owner's code gates, standards STD-670): knip's `--max-issues` in `lint:gates:js`, jscpd's `threshold`, each crate's `[package.metadata.cargo-machete] ignored`, `vulture_whitelist.py`. Fixing a finding lowers its number or removes its entry; never raise one. A second knip run, `knip --production --include exports`, starts from `view/main.ts` alone and has no baseline: an export of `view/` that only tests use fails it. Remove it, or mark a deliberate test helper `/** @internal For tests: … */`. `npx jscpd --reporters ai` lists the clones. Needs `cargo install cargo-machete` and `brew install vulture` | `npm run lint`, `npm run lint:agent`, CI |
| Workflows | actionlint (with shellcheck on `run:` scripts); zizmor runs all its audits, and its `unpinned-uses` audit requires every action pinned to a full commit SHA (`.github/zizmor.yml`); an intended finding carries an inline `# zizmor: ignore[<audit>]` with its reason | `npm run lint:workflows` (actionlint and zizmor 1.33.1 through `uvx`, part of `npm run lint` and `lint:agent`; it fails naming the install command when `actionlint` or `uvx` is missing), CI Workflow Lint job |
| Code scanning | CodeQL for Rust, TypeScript/Vue and workflows | CI on push, pull request and weekly |
| Coverage (report only) | `npm run coverage:rust` (cargo-llvm-cov), `npm run coverage:ui` (Vitest v8); reports under `target/coverage/`. `coverage:rust` still writes its reports when a test fails (it then exits 100) and skips damaged `.profraw` files with a warning; the workflow's run summary names both | Locally, and the Coverage workflow after pushes to `main` |

The Quality Assurance workflow (`.github/workflows/ci.yml`) runs only the jobs a push's paths need: its `Changed paths` job diffs from the newest earlier commit of the branch with a successful run (a newer push cancels an older run, and the older push's changes still need their jobs; with no such run, everything runs) and sorts the changed files into Rust (`src/`, `tests/`, `crates/`, the cargo configs, also `docs/help/`, `docs/openapi.json`, the workflows and other files Rust tests read), web (`view/` and the TypeScript tool configs), Node scripts (also `packaging/npm/`), smoke, workflows (`.github/workflows/` and `.github/zizmor.yml`, for the Workflow Lint job), and docs (`docs/**/*.md`, `.github/**/*.md`, `README.md`, `AGENTS.md`). The UI unit test job typechecks, lints and formats all TypeScript and JavaScript and checks the links between the docs (`view/__tests__/docLinks.spec.ts`), so it runs for web, Node, smoke and docs changes. A Rust change skips the UI unit tests, a web change skips the Rust, Windows and release-target jobs, a change to docs outside `docs/help/` runs only the UI unit test job, and a change to tickets alone runs no job but still reports a green run, which the release workflow requires for the tagged commit. A change to `ci.yml`, `rust-toolchain.toml` or `package.json` runs everything. When you add a test that reads a file outside these paths, add the file to the Rust pattern; `crates/lotar-lib/tests/ci_windows_reporting_contract_test.rs` fails when you forget.

Git hooks are opt-in (`npm run hooks:install`) and take seconds; see [.githooks/SETUP.md](../../.githooks/SETUP.md). Editor defaults are in `.editorconfig`.

## Targeted runs

- `npm run test:rust` – Rust-only suite via `cargo nextest`, after `npm run build:web`; useful while iterating on CLI/service changes.
- `npm run test:ui` – Vitest unit tests for `view/` components.
- `npm run test:smoke:quick` – Executes smoke specs without rebuilding. Use only with fresh artifacts from `npm run build:smoke`; the harness prefers the smoke binary over a release binary.
- `npm run build:web` – Rebuilds the SPA into `target/web` and compressed embedding assets into `target/web-embed`. A fresh worktree needs these before Rust compilation (`test:rust` and `test:rust:agent` build them first); rebuild Rust after asset changes to refresh the embedded UI. `scripts/compress-web.mjs` writes only the embed files whose bytes changed, so a rebuild with no web change recompiles nothing. A web-only or `docs/help` change recompiles only `crates/lotar-web-assets` and the `lotar` binary (the root package), not the library and its tests.
- The tests in `crates/lotar-lib/tests/` run the `lotar` binary of the root package and `lotar-agent-wrapper` through `common::lotar_bin()` and `common::workspace_bin()`, which find them in the build folder above the test binary. Cargo builds them when the tests run for the whole workspace (the default); with `-p lotar-lib` alone they may be stale or missing. The test that needs the embedded UI, `tests/embedded_web_ui_test.rs`, belongs to the root package. Tests reach files outside the crate (`docs/`, `.tasks/`) through `env!("REPO_ROOT")`.

## Troubleshooting tips

- Add `--log-level debug` to the `lotar` command when a failing test needs more context. `RUST_LOG` does nothing (lotar has no Rust logger), and `LOTAR_DEBUG` only reports mentions that could not be linked (see [Environment variables](./environment.md)).
- Smoke tests assume Playwright dependencies are installed (`npm run playwright:install` installs Chromium + system deps).
- Nextest reports live under `target/nextest`; compiled artifacts live in Cargo's target directories. Nextest archives package test binaries for reuse, not cache pruning.

Related docs: [Architecture overview](./main.md) for the build pipeline and [Environment variables](./environment.md) for relevant toggles.
