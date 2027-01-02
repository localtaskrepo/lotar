# lotar status

Change or inspect a task's status with validation, dry-run previews, and optional auto-assignment when nobody owns the task yet.


## Usage

```bash
lotar status <TASK_ID> [<NEW_STATUS>] [--assignee <HANDLE>] [--dry-run] [--explain]
```

- Omit `<NEW_STATUS>` to show the current value (read-only, nothing is written).
- `--assignee` sets the assignee in the same write; `--assignee ""` clears it. It needs a `<NEW_STATUS>`: to change only the assignee, use [`lotar assignee`](assignee.md).
- `lotar task status <TASK_ID> <NEW_STATUS> [--assignee <HANDLE>]` reuses the same handler but always requires the new value.

## Quick Examples

```bash
# Show current status
lotar status 42

# Change the status
lotar status 42 in_progress

# Change the status and hand the ticket over in one write
lotar status 42 needs_review --assignee jane

# Change the status and clear the assignee
lotar status 42 todo --assignee ""

# Explicit project (global flag shared by all commands)
lotar status 123 needs_review --project=backend

# JSON output for automation
lotar status AUTH-7 done --format=json

# Custom tasks directory (matches TasksDirectoryResolver precedence)
lotar status 7 done --tasks-dir=/workspace/.tasks
export LOTAR_TASKS_DIR=/project/.tasks && lotar status 1 in_progress

# Preview with diagnostics
lotar status 42 done --dry-run --explain
```

## Flags and global options

- `-a, --assignee <HANDLE>` - Set the assignee together with the status; takes the [same values](assignee.md#accepted-assignee-formats) as `lotar assignee`, and an empty one clears it.
- `-n, --dry-run` - Preview the change without writing files. Only useful when `<NEW_STATUS>` is provided.
- `-e, --explain` - Explain how `<NEW_STATUS>` and a named assignee were read and how an assignee is chosen; printed with and without `--dry-run`, also when the value is unchanged. With `--format json` it is the `explain` field. Without `<NEW_STATUS>` there is nothing to explain.
- `-p, --project` - Override project detection. Accepts either a prefix (AUTH) or the human-readable project name.
- `--tasks-dir` - Override the workspace path. Shares precedence with `LOTAR_TASKS_DIR` and config defaults (see `docs/help/precedence.md`).
- `-f, --format` - `text` or `json`. `table`, `markdown`, and `md` are aliases for `text`; `jsonl` and `ndjson` alias to `json`.
- `-l, --log-level` - Set verbosity (`error`, `warn`, `info`, `debug`, `trace`). `--verbose` is still accepted and simply maps to `--log-level=info`.

## Reading the current status

With no `<NEW_STATUS>` the command loads the task in read-only mode and prints the current status:

```
✅ Task AUTH-42 status: InProgress
```

JSON output is structured for automation:

```json
{
  "status": "success",
  "task_id": "AUTH-42",
  "status_value": "InProgress",
  "changed": false
}
```

## Changing a status

Changing a status follows these stages:

1. Resolve the workspace/project and load the task.
2. Validate `<NEW_STATUS>` against the merged `issue_states` from config, and a named assignee as `lotar assignee` does. If either is invalid, neither changes.
3. Detect no-op transitions and report when the status (and the named assignee) already matches. A ticket file that spells the status otherwise (`todo` for `Todo`) matches too and keeps its spelling.
4. Without `--assignee`, decide whether this standalone CLI handler should add an owner (when enabled) by checking CODEOWNERS defaults first, then falling back to identity. CODEOWNERS is not itself part of the `@me` identity chain; generic service updates can make their own unassigned-transition decision.
5. If `--dry-run` is present, emit the preview and exit without touching disk.
6. Otherwise write the status and the assignee together, as one history entry, and print the result. With `--explain`, the explanation follows the output of steps 3, 5 and 6.

The `lotar task status` alias builds the same arguments and reuses this workflow.

### Status and assignee together

The assignee you name wins over auto-assign and over the `set.assignee` of an [automation rule](automation.md) that this change fires; the rule's other actions still run. The same holds for `--assignee ""`: nobody gets the ticket. A change that a rule refuses (`on.updating.refuse`) leaves both fields as they were.

While an agent job runs on the ticket, both are recorded for the job's end, and the output has a line for each:

```
✅ AUTH-7: HelpNeeded will be set when job job-20261111T182920.808Z-1 ends
✅ AUTH-7: jane will be assigned when job job-20261111T182920.808Z-1 ends
```

## Review resolution

While a task is in a review state, one listed in
[`review.states`](./config.md#review-states) (unset: `NeedsReview` and `Review`), genuine status or
assignee changes require the reporter's identity by default. A project can
explicitly delegate resolution to additional named reviewers:

```bash
lotar config set review.reviewers alice,bob --project AUTH
lotar whoami --project AUTH
lotar status AUTH-42 Done
```

`review.reviewers` is project-only. Absent or empty lists retain reporter-only
behavior, and another project's list never grants access. Names are matched
case-insensitively as literals; `@me`, agent directives, and wildcards are not
reviewer identities. The reporter remains authorized even when reviewers exist.

A configured reviewer can recover tasks reported by agents, departed members,
unknown identities, or no reporter, without changing the original reporter.
History records the actual resolving actor. Rejection messages identify the
allowed actors and the configuration path for recovery.

The same guard is shared by CLI, REST, and MCP. Unchanged status/assignment
requests remain no-ops, and reviewer membership does not bypass active agent-job
locks or other validation. While an agent job runs on the ticket, a status change
is recorded for the job's end instead of applied
([Status and assignee during a job](agent.md#status-and-assignee-during-a-job)). This is workflow policy based on resolved identity,
not additional user authentication or operating-system access control.

## Status values

Each project controls allowed statuses via `issue_states` and `default_status` in `.tasks/<PROJECT>/config.yml`. Common defaults:

- `todo` - planned work
- `in_progress` - actively being developed
- `needs_review` - undergoing review
- `done` - complete and verified

List the effective values for a project:

```bash
lotar config show --project=backend
lotar config show --project=backend --format=json --full | jq -r '.config.issue_states[]'
```

## Task ID and project resolution

Project detection runs in this order:

1. Explicit `--project` flag (prefix or full name).
2. Prefix embedded in `TASK_ID` (e.g., AUTH-123).
3. `default_project` from merged config.
4. Auto-detected prefix generated from the repo/workspace name when no default exists yet.

A number on its own (`123`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched.

## Output formats

### Text (default)

```
Task AUTH-7 status changed from Todo to InProgress; assignee is now jane.doe
Task AUTH-7 already has status 'InProgress'
Task AUTH-7 status changed from InProgress to NeedsReview; assignee changed from jane.doe to bob
Task AUTH-7 status changed from NeedsReview to Todo; assignee cleared (was bob)
```

### JSON

```json
{
  "status": "success",
  "message": "Task AUTH-7 status changed from Todo to InProgress; assignee is now jane.doe",
  "task_id": "AUTH-7",
  "old_status": "Todo",
  "new_status": "InProgress",
  "assignee": "jane.doe"
}
```

With `--assignee` the object also has `old_assignee` and `new_assignee`, `null` for nobody.

Dry-run previews emit `status: "preview"`, a `status_change` action name, `old_status`, `new_status`, and any `would_set_assignee`. With `--explain`, every output has an `explain` string.

## Dry-run and explain

`--dry-run` shows exactly what would happen without writing. `--explain` adds the last line, also to a real change:

```
DRY RUN: Would change AUTH-7 status from Todo to InProgress; would set assignee = jane.doe
Explanation: 'in_progress' read as InProgress, a valid status for this project; auto-assign uses CODEOWNERS default when enabled, otherwise default_reporter→git user.name/email→system username
```

When the status stays the same, the auto-assign part is left out. With `--assignee`, the line says how that value was read instead, `@me` included. JSON mode has the same text in `explain`.

## Auto-assign semantics

- Off when `--assignee` names the assignee or clears it.
- Guarded by `auto.assign_on_status` (true by default, override via config or `LOTAR_AUTO_ASSIGN_ON_STATUS`).
- CLI path requires the task to be unassigned, the status to actually change, and the previous status to equal the configured default, ensuring the first move away from the default lane assigns an owner.
- When triggered, the candidate list checks for a CODEOWNERS default (when `auto.codeowners_assign` is true: the owner of the last rule for every file, such as `*` or `/**`, not of `/*`, which covers only the root's files; teams and owners `lotar assignee` would refuse are skipped, and a `#` after whitespace starts a comment) before falling back to the standard identity chain documented in `docs/help/precedence.md`.
- The ticket gets this owner only if it is still unassigned when the change is written: someone another command assigned meanwhile stays. The output names the assignee that was saved.
- REST/MCP updates use the same toggles but simply check whether the task was unassigned and the status changed.
- `@me` placeholders on other commands resolve to the same identity before comparisons happen.

## Validation and diagnostics

- Status names are matched without regard to case, spaces or underscores (`in progress`, `in_progress` and `InProgress` are the same), and must exist in the project's configured states.
- Clear errors are shown for a missing workspace, an invalid ID, or a project that cannot be found.
- Combine `--dry-run` and `--explain` to see which config/identity source was used before committing.
- Use `lotar whoami --explain` to see where your identity comes from.

## Error handling

Examples:

```
Status validation failed: Status 'invalid_status' is not enabled for this project. Valid statuses: Todo, InProgress, NeedsReview, Done
Task 'AUTH-999' not found
Task '123' not found
Task '4' is not in project AUTH, and several others have that number: OPS-4, WEB-4; use the full ID
Failed to edit task 'AUTH-7': <filesystem error message>
```

JSON mode surfaces the same messages under the `message` field.

## Environment variables

- `LOTAR_TASKS_DIR` - Highest-precedence workspace override after the command-line flag.
- `LOTAR_AUTO_ASSIGN_ON_STATUS`, `LOTAR_AUTO_CODEOWNERS_ASSIGN`, and the identity-related overrides listed in `docs/help/precedence.md` influence auto-assignment behavior.
