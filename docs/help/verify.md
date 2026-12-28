# lotar verify

Check a repository's tasks, configuration and TODO comments in one read-only run, for git hooks and CI.

## Usage

```bash
lotar verify                   # the working tree
lotar verify --staged          # what the next commit holds (the Git index)
lotar verify --strict          # warnings block too
lotar --format json verify     # the findings for scripts
```

| Exit code | Meaning |
| --- | --- |
| `0` | Passed: no blocking findings (warnings are listed) |
| `1` | Blocking findings |
| `2` | Could not verify: no tasks directory, `--staged` outside a Git repository, Git failed or the index snapshot could not be written |

## What it checks

| Check | Errors (block) | Warnings |
| --- | --- | --- |
| `config` | What `lotar config validate` reports as errors, for the global scope and every project, automation rules included; a config file that can't be read or parsed | Its warnings, such as a [key lotar doesn't read](./config.md#validate) (`auto.identitiy`) or a [mistake in a sync mapping](./sync.md#set-up-a-remote), at `global` or the project |
| `relationships` | What `lotar task relationships check` reports as errors (links to missing or deleted tasks, conflicting links), an incomplete check: a linked task that is missing, or an unreadable or ambiguous task file; and `unavailable`: a check that could not run, such as on an unreadable config | Missing other sides of links that `lotar task relationships repair` can add |
| `scan` | none | `untracked_todo`: a TODO comment without a task key, which `lotar scan` would turn into a task; `unknown_task`: a comment key of a project in this tasks directory that names no task; `partly_read`: a file that `lotar scan` [reads only in part](./scan.md#files-read-only-in-part), so a TODO in the rest may be missing; `unread`: a source file that `lotar scan` [can't read](./scan.md#files-scan-cant-read), such as one that isn't UTF-8 |
| `git` (`--staged`) | `unmerged`: a path with an unresolved merge conflict | none |

`--strict` makes warnings block as well, except `partly_read` and `unread`: the file can be valid source, so a commit doesn't have to change it. The scan covers the folder that holds the tasks directory and skips what the [ignore files](./scan.md#scope--filters) exclude, as `lotar scan` does, with and without `--staged`; files in the tasks directory are not scanned. In a linked git worktree that uses its main checkout's tasks folder ([step 5](./precedence.md#tasks-directory-resolution)), it covers the worktree's code and index.

## Working tree and staged

Without `--staged`, it reads the files on disk, including changes you haven't staged.

With `--staged`, it reads the Git index instead. It copies the staged task and config files (`*.yml`, `*.yaml` under the tasks directory), the same files of `HEAD`, the staged source files that differ from `HEAD` and the ignore files into a temporary folder outside the repository, and checks those copies:

- A partially staged file is judged by its staged part; unstaged edits don't count.
- Task errors that `HEAD` already has are listed as `pre_existing` and don't block, so an existing backlog problem doesn't stop unrelated commits. Errors the staged changes add do block.
- The scan covers only staged source files in the folder that holds the tasks directory, not the whole folder, and isn't compared with `HEAD`.
- `.lotarignore`, `.gitignore` and `.ignore` files count as they are in the index: a change you haven't staged has no effect, and neither does an ignore file that is untracked, a symbolic link or outside the repository. Git's own excludes (`.git/info/exclude` and the global excludes file) apply as in `lotar scan`.
- Task files that are not tracked by Git (local scenario projects, for example) are not part of the staged check.

The tasks directory must be inside the Git repository. In a git hook, name it: `lotar --tasks-dir "$(git rev-parse --show-toplevel)/.tasks" verify --staged`, so a `LOTAR_TASKS_DIR` set for another checkout doesn't apply.

## What it never does

It doesn't repair relationships, create tasks, or change source, configuration, the Git index, stash, config or `HEAD`. Git runs with `GIT_OPTIONAL_LOCKS=0`, so not even the index's file-status cache is refreshed. The relationship check may create its lock files in the tasks directory, as `lotar task relationships check` does. Installing a hook that runs it stays your step: see [git](./git.md).

## Output

Text lists one finding per line, then a summary:

```text
blocking [relationships/deleted] DEV-12 DEV-30: Relationship endpoint 'DEV-30' is deleted
error (pre-existing) [relationships/missing] DEV-4 TEST-1: Relationship endpoint 'TEST-1' is missing
warning [scan/untracked_todo] src/lib.rs:12: No task key; `lotar scan` would create a task: handle retries
❌ Verify failed, staged changes: 2 error(s), 1 warning(s), 1 blocking
```

JSON has the same findings, sorted by check, severity, location, code and message:

```json
{
  "mode": "staged",
  "strict": false,
  "passed": false,
  "errors": 2,
  "warnings": 1,
  "blocking": 1,
  "findings": [
    {
      "check": "relationships",
      "severity": "error",
      "code": "deleted",
      "location": "DEV-12 DEV-30",
      "message": "Relationship endpoint 'DEV-30' is deleted",
      "pre_existing": false,
      "blocking": true
    }
  ]
}
```

A run that could not verify prints `{"status": "error", "message": "..."}` and exits `2`.
