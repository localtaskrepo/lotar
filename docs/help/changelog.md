# Changelog

Show recent changes to tasks from git history.

## Usage

```bash
lotar changelog            # compare working tree vs HEAD in .tasks
lotar changelog HEAD~1     # compare HEAD vs HEAD~1 (range: HEAD~1..HEAD)
lotar changelog --global   # include every project
lotar --format json changelog
```

- By default it shows one project: `--project`, else the [default project](./precedence.md#configuration-precedence) `lotar add` uses too (`--config default.project=...`, `LOTAR_PROJECT` or `LOTAR_DEFAULT_PROJECT`, or `default.project` in a config file; the link says which one wins), else the only project in the tasks directory. When it holds several projects and none of these names one, all of them are covered. The folder you are in doesn't matter. Add `--global` to include every project under `.tasks`. A `--project` that names no project is an error (exit code 1) that lists the existing ones. A deleted project still shows its changes.

- Shows per-task field changes:
  - Default: working tree (incl. staged) vs HEAD.
  - With a ref: changes between <ref>..HEAD.
- It reads the git repository that holds the tasks directory, also when `--tasks-dir` or `LOTAR_TASKS_DIR` points outside the current folder.
- When the tasks directory is in no git repository it prints a notice and returns empty, even if the current folder is in one.
- Compared fields: `title`, `status`, `priority`, `task_type`, `assignee`, `reporter`, `due_date`, `effort`, `tags`, `subtitle`, `description`, `acceptance_criteria`, `relationships`, `custom_fields`, `sprints`, `releases` and `extra_fields` (keys in the task file that lotar doesn't know), the same as [`lotar task diff --fields`](./history.md#diff), plus `comments` and `references`. A new task shows `created`. A task deleted with `lotar task delete` shows `deleted` (`ABC-1  deleted: ∅ → true`, in JSON `{"field": "deleted", "old": null, "new": true}`), the same as a removed file, and one brought back with `lotar task restore` shows `restored`; other changes in the same file are listed after it. A task file in which only something else changed, such as `modified`, `history` or `fix_provider`, is left out.
- A task whose file moved stays one entry, compared with its earlier version (text form in brackets):
  - Archived with `lotar task archive`: `archived` (`ABC-1  archived: ∅ → true`). Brought back with `lotar task unarchive`: `unarchived`. A task created and archived since shows `created` and `archived`.
  - Moved with `lotar task move`: the old ID shows only `moved_to` with the new ID (`ABC-2  moved_to: ∅ → "OTH-1"`), the new ID shows `moved_from` with the old one (`OTH-1  moved_from: ∅ → "ABC-2"`). With one project shown, you see that project's side. After several moves, `moved_from` names the ID the task had at the start. A task created and moved since shows `created` on its new ID.
  - Its other changes follow in the same entry; for a move, on the new ID.
  - A file only put in another folder of its project is left out, unless the task changed too.
- A task whose file is there but can't be read, such as one with merge conflict markers, shows `unreadable`, with `true` for each side it can't be read on. Its fields can't be compared, so they are not listed:
  - Unreadable now: `ABC-1  unreadable: ∅ → true`, in JSON `{"field": "unreadable", "old": null, "new": true}`. A new file that can't be read shows the same.
  - Unreadable before, readable now: `ABC-1  unreadable: true → ∅`.
  - Unreadable on both sides, with different content: `ABC-1  unreadable: true → true`.
  - It shows `deleted` too only when the file was removed. `archived`, `unarchived`, `moved_to` and `moved_from` show as for other tasks where they can be told.
- Text output keeps each task on one line, so long values are a short note: `description: changed`, `acceptance_criteria: changed`, `comments: +1`, `references: -1`, or `comments: changed` when the number stays the same. `relationships`, `custom_fields` and `extra_fields` longer than 80 characters show as `changed` too. JSON output has the full old and new values.

## JSON Example

```json
{
  "status": "ok",
  "action": "changelog",
  "mode": "working",
  "count": 1,
  "items": [
    {
      "id": "AUTH-1",
      "project": "AUTH",
      "file": ".tasks/AUTH/1.yml",
      "changes": [
        {"field": "status", "old": "In Progress", "new": "Done"},
        {"field": "due_date", "old": "2025-08-20", "new": "2025-08-22"}
      ]
    }
  ]
}
```
