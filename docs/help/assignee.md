# lotar assignee

Change or view a task's assignee with validation and project-aware ID resolution.

## Usage

```bash
# View current assignee
lotar assignee <TASK_ID>

# Unassign (-n previews); an empty value does the same
lotar assignee <TASK_ID> --clear [--dry-run] [--explain]
lotar assignee <TASK_ID> ""

# Change assignee
lotar assignee <TASK_ID> <NEW_ASSIGNEE> [--dry-run] [--explain]

# Change the assignee together with the status (an empty value clears it)
lotar status <TASK_ID> <NEW_STATUS> --assignee <NEW_ASSIGNEE>
```

- `--dry-run`, `-n` - Show the change without saving it
- `--explain`, `-e` - Say what the value was read as and who `@me` is, such as `'@me' read as jane.doe, a valid assignee for this project`; printed with and without `--dry-run`, also when the value is unchanged. With `--format json` it is the `explain` field.

While an agent job runs on the ticket, a new or cleared assignee is recorded for the job's end and the command says so (`ravi will be assigned when job <id> ends`); see [Status and assignee during a job](agent.md#status-and-assignee-during-a-job). A job that is only queued holds nothing: the change applies at once, the assignee's queued job leaves the queue unstarted, and the command says so.

## Examples

```bash
# Get current assignee
lotar assignee 1

# Set to yourself (resolved via identity detection)
lotar assignee 42 @me

# Set using @username with explicit project for numeric IDs
lotar assignee 42 @john_doe --project=AUTH

# Preview a change
lotar assignee 42 @me --dry-run

# JSON output for automation
lotar assignee 42 jane@example.com --format=json
```

## Accepted assignee formats

A ticket's assignee and reporter take the same values, in the CLI, REST, MCP, question options and automation rules:

- Username, with or without `@`: `john_doe`, `@john_doe` (letters, numbers, underscore, dash and period)
- Email: `john.doe@example.com`
- `@me`, in any letter case (`@Me`, `@ME`): resolved to your detected identity; refused when none is found. `me` without the `@` is a username
- `@<agent profile>`: `@fix`
- Any other name lotar already knows, such as `Sam Example`: your own resolved name, a name in the project's `members`, its default assignee or reporter, or the ticket's present assignee or reporter. Case doesn't matter.

Anything else is refused and nothing is saved, neither the ticket nor `members`: the CLI exits 1, REST returns 400 `INVALID_ARGUMENT`, MCP returns invalid params. To use another name with a space, add it to `members` first. With `strict_members`, the name must also be in `members`.

`none`, `unassigned` and `__none__` (in any letter case, with or without `@`) mean no one and are refused as well, also when `members` lists them. To unassign a ticket use `--clear` or an empty value (`null` in REST and MCP); `__none__` works only in the [list filter](list.md) `assignee:__none__`. A ticket that already holds such a name stays editable, and a `default.assignee` or `default.reporter` set to one counts as not set.

[Sync](sync.md) saves the names a remote gives as they are.

`@me` is refused the same way when no identity is found (no `default.reporter`, git user or `USER`, such as in a container or CI job): `Could not resolve @me: no identity configured`. The ticket keeps its assignee. A configured `default.assignee` or `default.reporter` of `@me` doesn't stop `lotar add` then; the field stays empty.

Use `lotar whoami --explain` to see how identity is resolved for @me.

## Task ID resolution

- Full IDs like AUTH-123 are used as-is
- A number on its own (`123`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched.
- If both the ID prefix and `--project` are given, they must refer to the same project

## JSON output shapes

- Get current assignee (`lotar assignee <ID> --format=json`):
```json
{
  "status": "success",
  "task_id": "AUTH-1",
  "assignee": "john.doe@example.com",
  "changed": false
}
```
When no assignee is set: `"assignee": null`.

- Set new assignee (`lotar assignee <ID> <ASSIGNEE> --format=json`):
```json
{
  "status": "success",
  "message": "Task AUTH-1 assignee changed from john.doe@example.com to jane@example.com",
  "task_id": "AUTH-1",
  "old_assignee": "john.doe@example.com",
  "new_assignee": "jane@example.com"
}
```

## Notes

- Validation rejects invalid usernames and emails. An empty value, or only spaces, is `--clear`, also in `lotar task assignee`.
- @me is resolved to a concrete identity when saving.
- Works across multi-project workspaces; resolution is project-aware.

## Alternative interface

This is also available under the task umbrella:

```bash
lotar task assignee <TASK_ID> [NEW_ASSIGNEE]
```

## See also

- `lotar whoami` – Show resolved identity
- [`lotar status`](status.md) – Change task status, with `--assignee` both in one write
- `lotar priority` – Change task priority
- `lotar due-date` – Change task due date
