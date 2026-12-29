# lotar task history / diff / at

Read-only history views powered by git. LoTaR never writes to git automatically.

## Usage

```bash
lotar task history <TASK_ID> [-L N]
lotar task history-by-field <status|priority|assignee|tags> <TASK_ID> [-L N]
lotar task diff <TASK_ID> [--commit <sha>] [--fields]
lotar task at <TASK_ID> <commit>
```

Notes:
- Project scope defaults to the current repo or configured `default_project`. Pass `--project` (or the fully qualified ID) when multiple prefixes coexist.
- The project prefix in `<TASK_ID>` can be typed in any case: `alph-1` reads the history of `ALPH-1`. When two project folders differ only in case, the one spelled as typed wins. JSON output and messages name the ID the ticket has today, also for a bare number or the old ID of a moved ticket.
- They read the git repository that holds the tasks directory, also when `--tasks-dir` or `LOTAR_TASKS_DIR` points outside the current folder. A symlinked tasks directory counts as the folder it points to.
- `<sha>` and `<commit>` take a full or short hash, a branch, a tag or a form such as `HEAD~1`. The task file is found where that commit had it, also when the task was archived or moved since. A commit without the task, such as one from before it was added, is an error.
- When the tasks directory is in no git repository these commands return an error, even if the current folder is in one.

## Commands

### history
Show the git commit log for the task file (author, email, ISO-8601 timestamp, subject, commit SHA).

```bash
lotar task history 12
lotar --format json task history 12 -L 50
```

Options/behavior:
- `-L/--limit` (default `20`) caps the number of commits scanned. It takes 1 or more; `0` is an error.
- Text output prints each commit on its own line; JSON output emits `{status, action, id, project, count, items[]}`.
- The list goes back past commits that archived the task, brought it back or put its file in another folder of its project, and past a renamed project or tasks folder. Another task with the same text is never taken for it.
- After a merge of branches it also has the edits made on a branch where the task was not archived or moved yet. Merge commits are left out.
- When no commits exist for the file you will see `No history for this task.`

### diff
Show the raw unified patch for the latest (or specified) commit touching the task file.

```bash
lotar task diff 12
lotar task diff 12 --commit abcdef1
```

Flags:
- `--commit <sha>` pins the comparison to a specific commit; otherwise the latest commit for the task file is used.
- `--fields` emits a structured YAML-aware delta covering `title`, `status`, `priority`, `task_type`, `assignee`, `reporter`, `due_date`, `effort`, `tags`, `subtitle`, `description`, `acceptance_criteria`, `relationships`, `custom_fields`, `sprints`, `releases`, and `extra_fields` (keys in the task file that lotar doesn't know), plus `deleted` or `restored` when the commit deleted or restored the task, each with no old value and `true` as the new one. As in [`lotar changelog`](./changelog.md), a commit that archived the task or brought it back shows `archived` or `unarchived` the same way, and one that moved it to another project shows `moved_from` with the ID it had before. When only the old project's side of a move was committed, that commit shows `moved_to` with the new ID. A file only put in another folder of its project is no change. The command compares the task in the selected commit with its version before that commit, also when the commit moved the file; when one side is missing (the task's first commit has nothing before it) it falls back to dumping the JSON object for inspection. A commit that isn't in the task's history (it didn't touch the task file, or is a merge commit) is an error.
- Raw patch mode prints the git diff exactly, and nothing for a commit that didn't touch the task file; JSON output always wraps the payload with `{status, action, id, project, commit, patch}`.

### history-by-field
Trace changes to a single field: each entry is a commit that changed it, compared with the version before that commit.

```bash
lotar task history-by-field status 12 -L 20
lotar task history-field tags 12
```

Details:
- `history-by-field` also responds to the alias `history-field`.
- `-L/--limit` (default `20`) caps the number of changes listed, newest first. It takes 1 or more; `0` is an error.
- A ticket changed on two branches that were merged: each commit is compared with the version on its own branch, so a change on the other branch is never listed as a change back. Changes made on both branches are all listed. A merge commit is listed only when it changed the value itself: to one that neither branch had, such as one chosen while resolving a conflict (`old` is then the value of the branch merged into), or back from the change of the only branch that had touched the ticket.
- A version that can't be read, such as one committed with conflict markers, is passed over.
- Supported fields: `status`, `priority`, `assignee`, `tags` (matches the `HistoryField` enum in the CLI).
- Text output prints each change as JSON on its own line; JSON mode returns `{status, action:"task.history_field", field, count, items[]}`.

### at
Show the task file snapshot at a specific commit.

```bash
lotar task at 12 abcdef1
```

Returns the full YAML for that version; the commit doesn't have to be one that changed the task. JSON mode embeds it under `content` along with the task/project identifiers.

## JSON Examples

History:
```json
{
  "status": "ok",
  "action": "task.history",
  "items": [
    {
      "commit": "abc123",
      "author": "Alice",
      "email": "alice@example.com",
      "date": "2025-08-01T10:00:00Z",
      "message": "edit"
    }
  ]
}
```

Diff:
```json
{ "status": "ok", "action": "task.diff", "commit": "abc123", "patch": "diff --git ..." }
```

At:
```json
{ "status": "ok", "action": "task.at", "commit": "abc123", "content": "title: One\n..." }
```

History-by-field:
```json
{
  "status": "ok",
  "action": "task.history_field",
  "field": "status",
  "id": "PROJ-12",
  "project": "PROJ",
  "count": 2,
  "items": [
    { "field": "status", "old": "Todo", "new": "InProgress", "commit": "abc123" },
    { "field": "status", "old": "InProgress", "new": "Done", "commit": "def456" }
  ]
}
```
