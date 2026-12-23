# Changelog

Show recent changes to tasks from git history.

## Usage

```bash
lotar changelog            # compare working tree vs HEAD in .tasks
lotar changelog HEAD~1     # compare HEAD vs HEAD~1 (range: HEAD~1..HEAD)
lotar changelog --global   # include every project, not just the current one
lotar --format json changelog
```

- By default it shows only the current project (from `--project`, the folder you are in, or the default project). Add `--global` to include every project under `.tasks`.

- Shows per-task field changes:
  - Default: working tree (incl. staged) vs HEAD.
  - With a ref: changes between <ref>..HEAD.
- It reads the git repository that holds the tasks directory, also when `--tasks-dir` or `LOTAR_TASKS_DIR` points outside the current folder.
- When the tasks directory is in no git repository it prints a notice and returns empty, even if the current folder is in one.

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
