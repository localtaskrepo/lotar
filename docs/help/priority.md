# lotar priority

Change or view task priority with validation.

## Usage

```bash
# View current priority
lotar priority <TASK_ID>

# Preview a change and explain the validation (no write)
lotar priority <TASK_ID> High --dry-run --explain

# Change priority
lotar priority <TASK_ID> <NEW_PRIORITY>
```

Flags:
- `--dry-run`, `-n` — Show the change without saving it.
- `--explain`, `-e` — Say which configured priority the value matched; printed with and without `--dry-run`, also when the value is unchanged. With `--format json` it is the `explain` field.
- `--project <PREFIX>` / `-p <PREFIX>` — Override project auto-detection. A ticket number is then looked up in that project only.
- `--format <FORMAT>` — Same renderer options as other commands (text, json, table, markdown).
- `--tasks-dir <PATH>` — Execute against an alternate `.tasks` workspace.

## Notes

- If the task ID includes a project prefix (e.g., FOO-123) and you also pass --project, they must refer to the same project; otherwise the command errors with a Project mismatch message.

## Quick Examples

```bash
# View current priority
lotar priority 1

# Change priority to high
lotar priority 1 high

# With explicit project
lotar priority 123 medium --project=backend

# JSON output for automation
lotar priority 1 low --format=json

```

Changed JSON payloads include `status`, `task_id`, `old_priority`, and `new_priority`. An unchanged request returns the current `priority` and an unchanged message without writing, also when the ticket file spells the priority otherwise (`high` for `High`); do not require an `action` field.

## Priority Values

Available priorities depend on your project configuration. Built-in defaults:

- `low` - Low priority task
- `medium` - Medium priority task (usually default)
- `high` - High priority task

`Critical` and other additional labels require configuration before use.

Check your project's valid priorities:
```bash
lotar config show --project=backend --format=json --full | jq -r '.config.issue_priorities[]'
```

## Task ID resolution

- A number on its own (`123`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched.
- If both a prefixed ID and `--project` are provided they must reference the same project.

## Project Integration

- Respects project-specific priority configurations
- Validates priority values against project settings
- Auto-detects project from task ID prefix
- Falls back to global configuration if no project context

## Alternative Interface

This command is also available through the full task interface:

```bash
lotar task priority <TASK_ID> [NEW_PRIORITY]
# or using the alias
lotar tasks priority <TASK_ID> [NEW_PRIORITY]
```

`lotar task priority` has no `--dry-run` or `--explain`; use `lotar priority` for a preview.

## Output Formats

Priority changes support all output formats:
- `text` (default): Human-readable with colors and emojis
- `json`: Machine-readable for scripts and automation  
- `table` / `markdown` / `md`: aliases for the same text output, not separate renderers

## Error Handling

Common errors and solutions:

- **Invalid priority**: Inspect `lotar config show --project=backend --full` or use the JSON recipe above; `config show priorities` is not a subcommand.
- **Task not found**: Verify task ID and project context
- **Permission denied**: Check file permissions in tasks directory
- **Invalid project**: Verify project exists and is properly configured

## See Also

- `lotar status` - Change task status
- `lotar assignee` - Change task assignee  
- `lotar due-date` - Change task due date
- `lotar task priority` - Full task interface
- `lotar config` - View and modify project configuration
