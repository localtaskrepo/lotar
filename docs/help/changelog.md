# Changelog

Show recent changes to tasks from git history.

## Usage

```bash
lotar changelog            # compare working tree vs HEAD in .tasks
lotar changelog HEAD~1     # compare HEAD vs HEAD~1 (range: HEAD~1..HEAD)
lotar changelog --global   # include every project
lotar --format json changelog
```

- By default it shows one project: `--project`, else the [default project](./precedence.md#configuration-precedence) `lotar add` uses too (`--config default.project=...`, then `LOTAR_PROJECT` or `LOTAR_DEFAULT_PROJECT`, then `default.project` of the home config, then of the tasks directory), else the only project in the tasks directory. When it holds several projects and none of these names one, all of them are covered. The folder you are in doesn't matter. Add `--global` to include every project under `.tasks`.

- Shows per-task field changes:
  - Default: working tree (incl. staged) vs HEAD.
  - With a ref: changes between <ref>..HEAD.
- It reads the git repository that holds the tasks directory, also when `--tasks-dir` or `LOTAR_TASKS_DIR` points outside the current folder.
- When the tasks directory is in no git repository it prints a notice and returns empty, even if the current folder is in one.
- Compared fields: `title`, `status`, `priority`, `task_type`, `assignee`, `reporter`, `due_date`, `effort`, `tags`, `description`, `relationships`, `custom_fields`, `sprints` and `releases` (the same as [`lotar task diff --fields`](./history.md#diff)), plus `comments` and `references`. A new task shows `created`. A task deleted with `lotar task delete` shows `deleted`, the same as a removed file, and one brought back with `lotar task restore` shows `restored`; other changes in the same file are listed after it. A task file in which only something else changed, such as `modified` or `history`, is left out.
- Text output keeps each task on one line, so long values are a short note: `description: changed`, `comments: +1`, `references: -1`, or `comments: changed` when the number stays the same. `relationships` and `custom_fields` longer than 80 characters show as `changed` too. JSON output has the full old and new values.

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
