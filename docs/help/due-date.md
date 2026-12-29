# lotar due-date

Change or view a task's due date with validation and project-aware ID resolution.

## Usage

```bash
# View current due date
lotar due-date <TASK_ID>

# Remove the due date (-n previews)
lotar due-date <TASK_ID> --clear [--dry-run] [--explain]

# Change due date
lotar due-date <TASK_ID> <NEW_DATE> [--dry-run] [--explain]
```

- An empty `NEW_DATE` is refused; use `--clear`. `lotar edit <TASK_ID> --due ""` clears it too.
- `--dry-run`, `-n` - Show the change without saving it
- `--explain`, `-e` - Say how the date was read, such as `'in 2 weeks' read as 2027-01-09`; printed with and without `--dry-run`, also when the value is unchanged. With `--format json` it is the `explain` field.

## Examples

```bash
# Get current due date
lotar due-date 1

# Set to today/tomorrow/next week
lotar due-date 7 today
lotar due-date 7 tomorrow
lotar due-date 7 "next week"

# Set to yesterday
lotar due-date 7 -1d

# Set an explicit date (YYYY-MM-DD)
lotar due-date 7 2025-09-01 --project=AUTH

# Preview a change
lotar due-date 7 "next friday" --dry-run --explain

# JSON output for automation
lotar due-date 1 2025-09-01 --format=json
```

## Supported date formats

- ISO Date: `YYYY-MM-DD` (stored as that date, with no time)
- RFC3339 DateTime: `2025-12-31T15:04:05Z`, `2025-12-31T15:04:05+02:00`
- Local DateTime (assumed local tz): `YYYY-MM-DD HH:MM[:SS]`, `YYYY-MM-DDTHH:MM[:SS]`; a time the clock change repeats means the first of the two, a skipped one moves forward by the length of the gap (`02:30` becomes `03:30`)
- Relative keywords: `today`, `tomorrow`, `next week`, `next <weekday>`
- Offsets: `+3d`, `-1d`, `+2w`, `+1 day`, `+2 weeks`, `in 3 days`, `3 days ago`, `yesterday`, `now` — whole-day offsets are computed in local date arithmetic (DST-safe)
- Business days: `+1bd`, `+3 business days`, `next business day`
- Weekday shortcuts: `this friday`, `by friday`, `fri`, `next week monday`

`this friday`, `by friday`, `next friday` and `fri` all mean the coming Friday. On a Friday they differ: `this friday` and `by friday` mean today, `next friday` and `fri` mean a week later.

## Task ID resolution

- Full IDs like AUTH-123 are used as-is
- A number on its own (`123`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched.
- If both the ID prefix and `--project` are given, they must refer to the same project

## JSON output shapes

- Get current due date (`lotar due-date <ID> --format=json`):
```json
{
  "status": "success",
  "task_id": "AUTH-1",
  "due_date": "2025-09-01",
  "changed": false
}
```
When no due date is set: `"due_date": null`.

- Set new due date (`lotar due-date <ID> <DATE> --format=json`):
```json
{
  "status": "success",
  "message": "Task AUTH-1 due date changed from 2025-08-15 to 2025-09-01",
  "task_id": "AUTH-1",
  "old_due_date": "2025-08-15",
  "new_due_date": "2025-09-01"
}
```

## Notes

- A date without a time, and every relative date such as `tomorrow` or `+3d`, is stored as a plain date (`2025-09-01`). A date with a time is stored as an RFC3339 timestamp in UTC; a time without a timezone is read as local time.
- Validation checks format and supports only the formats listed above. Error messages include hints with examples.
- Works across multi-project workspaces; resolution is project-aware.

## Alternative interface

This is also available under the task umbrella:

```bash
lotar task due-date <TASK_ID> [NEW_DATE]
```

## See also

- `lotar status` – Change task status
- `lotar priority` – Change task priority
- `lotar assignee` – Change task assignee
