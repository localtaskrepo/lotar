# Git Hooks

Opt-in, read-only checks that finish in seconds. CI runs the full test,
build and smoke suites; these hooks only catch the common slips early.

```bash
npm run hooks:install   # sets git config core.hooksPath .githooks
```

**pre-commit** checks only the staged files and never formats, stages or
stashes anything:
- Secrets: betterleaks or gitleaks on the staged changes (`.gitleaks.toml`), when one is installed
- Whitespace: `git diff --cached --check` (trailing whitespace, conflict markers)
- Crates under 3 days old (DEV-1334): a commit that changes `Cargo.lock` runs the owner's shared check
  `~/Development/standards/scripts/supply-chain.ts --staged --file Cargo.lock` (the registry, about a second) and
  is refused with the `cargo update -p <crate>@<new> --precise <old>` that holds the version back; the urgent path
  passes its arguments in `GATE_SUPPLY_CHAIN`. Other commits skip it; a clone without the standards repo skips it
  with a note
- Rust: `rustfmt --check` on staged `.rs` files
- Frontend: Prettier check and oxlint on staged TypeScript/Vue/JS files, ESLint on staged Vue files (templates)
- Tasks: `lotar verify --staged` (when the `lotar` on PATH has it): configuration and relationship errors the
  commit adds, and TODO comments without a task key in the staged files (a warning)

Fix formatting in the files the hook names (it prints the `rustfmt`/`npx prettier --write`
command), not the whole repo, then commit again. The checks read the
working-tree copy; the hook says so when a file is only partially staged.

**pre-push** checks what the push changes, Rust and frontend in parallel:
- Rust files changed: `cargo fmt --check`, clippy on lib and bins (`-D warnings`, one short line per finding)
- Frontend files changed: vue-tsc and smoke typecheck, oxlint, ESLint, Prettier check
- Nothing else changed (docs, tasks): no checks
- Only `merge/<ID>` branches pushed (lotar's merge, for CI): no checks; CI runs them and gates the merge

In a sandbox where the checkout is read-only, Cargo runs from `TMPDIR` and clippy builds there from scratch (a minute or more).

The pre-push checks read the working tree, so commit or stash unrelated
edits first if they would fail on their own.

Bypass once with `git commit --no-verify` or `git push --no-verify`.
