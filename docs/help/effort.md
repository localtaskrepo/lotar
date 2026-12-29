# lotar effort

Change or view a task's effort estimate.

Usage

```bash
lotar effort <TASK_ID> [NEW_EFFORT] [--clear] [--dry-run] [--explain]
```

- NEW_EFFORT is optional. If omitted (and not using --clear), the current effort is shown.
- Effort strings support time units and points:
  - Time: m (minutes), h (hours), d (days=8h), w (weeks=40h). Examples: 90m, 5h, 2d, 1w. Parts separated by a space are added up: `1d 2h`, `1 hr 30 min`.
  - Points: plain numbers are treated as story points. Example: 3 (-> 3pt).
- Values are normalized on write (e.g., 1d -> 8.00h; 3 -> 3pt).
- Refused, here as in `lotar add`, `lotar edit`, the REST API, MCP, automation `set:` and question options; the ticket stays unchanged:
  - a leading `+` (`+1h`): effort takes the full value, such as `2.5h`, and never adds to the present one
  - a number without a unit next to another part (`1 2`, `1h 30`)
  - parts without a space between them (`1h30m`): write `1h 30m`
  - a value above zero that rounds to 0 (`0.004h`, `0.001`): two decimals are saved; `0` itself works
  - negative values, `nan`, `inf`, numbers too large to store and text that is no effort
- A ticket whose file already holds such a value can still be edited, and counts as 0 in totals.

Options

- `--clear` Clear the effort value; refused together with NEW_EFFORT. An empty NEW_EFFORT is refused; `lotar edit <TASK_ID> --effort ""` clears it too
- `-n, --dry-run` Preview without saving
- `-e, --explain` Say what the value was read as, such as `'2d' read as 16.00h`; printed with and without `--dry-run`, also when the value is unchanged. With `--format json` it is the `explain` field.

Examples

```bash
# Show current effort
lotar effort 12

# Set effort using time
lotar effort 12 2d

# Set effort using points
lotar effort 12 5

# Clear effort
lotar effort 12 --clear

# Preview (no write)
lotar effort 12 1w --dry-run --explain
```

Notes:
- A number on its own (`123`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched.
- New effort values are normalized before saving (e.g., `1d` -> `8.00h`).
