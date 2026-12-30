# git

Activates git hooks that **your repository keeps in a `.githooks/` folder**. LoTaR does not ship hooks for your repository: create the folder and put your hook scripts in it (for example a `pre-commit` that runs your checks), then run `lotar git hooks install` so every clone can turn them on the same way.

```sh
mkdir -p .githooks
printf '#!/bin/sh\nexec cargo fmt --check\n' > .githooks/pre-commit
lotar git hooks install
```

Setting `core.hooksPath` makes git ignore `.git/hooks`. If that folder holds active hooks (anything but `*.sample`), the command lists them and stops; move them into `.githooks/` or re-run with `--force`.


## Hooks

### Install

```shell
lotar git hooks install [--force] [--dry-run] [--format json]
```

Configures your current repository so git executes the scripts in `.githooks`.

#### What the command does

1. Finds the root of the current git repository.
2. Verifies `.githooks/` exists under that root and that it contains at least one non-hidden script (files starting with `.` or ending in `.md` are ignored).
3. Reads the `core.hooksPath` git uses in this repository. It can come from the system, global, local or worktree git config, or a file one of them includes; the later one in this order wins. `GIT_CONFIG*` environment variables are ignored.
	- If it already leads to this checkout's `.githooks` folder, the git config stays as it is, whichever config sets the value. Other spellings of the same folder count: `./.githooks`, `.githooks/`, its absolute path or a symlink to it. A relative path is read from the root of the checkout. The `.githooks` of another checkout, such as the main one seen from a linked worktree, is another folder. The command simply ensures every script is executable (Unix only) and prints a summary.
	- If the system, global or local config names another folder, you must pass `--force`: the hooks in that folder, for example a secret scan for all your repositories, then stop running in this one. An empty value counts too: it turns all hooks off.
	- If the worktree config (`extensions.worktreeConfig`) names another folder, the command fails, also with `--force`: that value would win over the local one. Remove it with `git config --worktree --unset-all core.hooksPath` first.
4. Stops if `.git/hooks` holds active hooks that would stop running, unless you pass `--force`.
5. Unless `--dry-run` is active, runs `git config --local core.hooksPath .githooks` and makes each script executable (`chmod 755`) on Unix platforms. The system and global configs stay as they are. Windows keeps the files untouched because executable bits are not required.
6. Prints a human/JSON summary showing the new path, how many scripts were touched, and the previous value (when known).

#### Options

| Flag | Effect |
| --- | --- |
| `--dry-run` | Changes neither the git config nor file permissions. Prints what the command would do (text or JSON), and fails with the same message and exit code where the command without `--dry-run` would fail. With `--force` it names what is lost: the previous `core.hooksPath`, or the hooks in `.git/hooks` that would stop running. |
| `--force` | Installs although the system, global or local config points `core.hooksPath` at another folder than `.githooks`, and although active hooks in `.git/hooks` would stop running. |
| `--format json` | Emits `{ "status": "success", "action": "git_hooks_install", ... }` to stdout instead of the text summary. `state` is `updated`, `unchanged` (configured already) or `dry_run`; `previous` is the old path and `disabled_hooks` lists the hooks in `.git/hooks` that stop running. Errors continue to stream to stderr via the standard CLI renderer. |

#### Failure cases

- Not inside a repository → `Git repository not found…`
- `.githooks` missing or empty → error explaining what needs to be created.
- Another `core.hooksPath` is set, or `.git/hooks` holds active hooks, without `--force` → error naming the path and the config that sets it, or the hooks.
- The worktree config sets another `core.hooksPath` → error naming the path and the command that removes it, also with `--force`.
- A file included by the local config still overrides the new value → error naming that file; `.githooks` is already written to the local config.
- Unable to run `git` or modify permissions → error string from the failing system call.

Once installed, git will execute the repository’s `pre-commit`, `pre-push`, and any other scripts you added under `.githooks/` automatically.
