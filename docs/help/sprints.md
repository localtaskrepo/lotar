# lotar sprint

Manage sprint definitions, lifecycle, and task membership directly from the CLI. All commands work against the canonical `.tasks/@sprints/<id>.yml` files and share behaviour with the REST API, MCP tools, and web UI.

## Usage

```bash
lotar sprint <command> [OPTIONS]
```

## Naming a sprint

Every command that takes a sprint accepts its number (`3`) or `#3` (quote it in a shell: `'#3'`). A keyword works too, except where noted:

| Keyword | Sprint |
| --- | --- |
| `active` | the one sprint that is active or overdue |
| `next` | the next higher number after the active sprint |
| `previous` (`prev`) | the next lower number before the active sprint |

- **Number, `#N` or keyword:** `show`, `summary`, `review`, `stats`, `burndown`, `update`, `start`, `close`, `normalize`, `add`, `move`, `remove` and `order --sprint`.
- **Number or `#N` only:** `delete` and `cleanup-refs`, so they can't hit a sprint you didn't mean.

A keyword that matches no sprint is an error and changes nothing: there is no active sprint, several are active, or the active one is already the latest (`next`) or the earliest (`previous`). Without an active sprint, `lotar sprint start` without an ID picks the next pending one.

## Override a locked sprint

When a sprint is locked because its lifecycle timestamps are already set, you can manually override them from the CLI. Run the following command to reopen or adjust the recorded window in one step:

```bash
lotar sprint update --sprint <id> --actual-closed-at <date> --actual-started-at <date>
```

Use an empty string (`""`) for either timestamp when you need to clear it entirely. Pairing both flags lets you resume a sprint by clearing the close time and correcting the start in a single invocation.

## Sprint lifecycle

- `lotar sprint create [--label <text>] [--goal <text>] [--length <duration> | --ends-at <date>] [--starts-at <date>] [--capacity-points <n>] [--capacity-hours <n>] [--overdue-after <duration>] [--notes <text>] [--no-defaults]` — writes a new sprint file and seeds plan metadata. Unless `--no-defaults` is passed the handler merges your inputs with `sprint_defaults`, trims empty strings, and persists the result under `.tasks/@sprints/<id>.yml`. A default length or grace period that can't be used, such as `0d` or `-1d` as the length, is left out with a warning that names the setting. The text of `--label`, `--goal` and `--notes` (also of `sprint update`) may start with a dash (`--notes "- first point"`); a text that is itself an option, such as `--label`, needs `--notes=--label`.
- `lotar sprint update <id|--sprint <id>> [OPTIONS]` — edits plan or actual metadata in-place. The command aborts if you omit mutation flags. All plan fields from `create` plus `--capacity-points`, `--capacity-hours`, and `--overdue-after` are available, as are `--actual-started-at` / `--actual-closed-at` for lifecycle correction. Supplying both `--length` and `--ends-at` is allowed; canonicalization keeps `plan.ends_at`, drops `plan.length`, and emits a warning so you know what was persisted. Pass an empty string (`""`) to clear any timestamp.
- `lotar sprint list [--limit N] [--cleanup-missing]` / `lotar sprint show <id>` — inspect pending, active, overdue, or completed sprints. The window in the list ends when a closed sprint was closed, else at its planned end; in JSON, `closed_at` has the close (left out while the sprint is open), and `ends_at` and `computed_end` stay the planned end. A sprint becomes overdue once it is past its end plus `plan.overdue_after` (for example `12h`); until then it stays active. Without a grace period it is overdue right after its end, and an unreadable value adds a status warning and counts as no grace. `--limit` must be greater than zero, and `--cleanup-missing` optionally runs the integrity cleanup routine before rendering; otherwise the handler surfaces which sprint IDs are still dangling so you can decide when to scrub them.
- `lotar sprint start [<id>] [--at <date>] [--force] [--no-warn]` — records `actual.started_at`. When no ID is supplied the CLI selects the next pending sprint (preferring ones whose plan says they should already be running) and prints which sprint it chose. `--at` lets you backdate/future-date the start, `--force` overrides an existing start (which must stay before a recorded close; clear the close time to restart the sprint), and `--no-warn` suppresses overdue/future/overlap notices when you intentionally diverge from the plan. By default the handler warns when other sprints remain active or overdue at the requested instant, and when the start is more than 12 hours ahead. These warnings do not stop the start, and `--force` does not hide them.
- `lotar sprint close [<id>] [--at <date>] [--force] [--no-warn] [--review]` — records `actual.closed_at`. Without an explicit ID the handler closes the most recent active sprint. `--force` allows closing an unstarted sprint or resetting a prior close time, while `--review` immediately runs the review renderer after persisting. The handler warns when other sprints are still active and when the close time is overdue; both sets of notices respect the `--no-warn` flag.
- `lotar sprint delete <id|--sprint <id>> [--force] [--cleanup-missing]` — removes the sprint file after an interactive confirmation (unless `--force`). JSON output and non-interactive input require `--force`; changing output format never confirms deletion. The list of tasks is in the sprint file, so deleting a sprint takes its tasks out of it for good; the tasks themselves stay unchanged. The question and the text answer say how many tasks that is, counted as in `lotar sprint summary` (soft-deleted tasks are left out); for a sprint without tasks they name only the sprint. `--cleanup-missing` also removes deleted sprints from the [legacy `sprints` field](./task-model.md#sprints--ordering) in task files, as `lotar sprint cleanup-refs` does. When the sprint file is removed but that cleanup fails, the command fails with `Sprint #N deleted, but cleaning task references failed: …`; the sprint is gone, so retry with `lotar sprint cleanup-refs N`.
- `lotar sprint review [<id>]` — prints lifecycle timings, completion counts, and outstanding work. When no ID is supplied the handler picks the most relevant sprint: latest complete sprint, otherwise the active one, then the newest pending entry. Reviews are also available via `--format json`.
- `lotar sprint stats [<id>]` — surfaces completion percentages, effort totals, and capacity utilisation alongside timeline metrics for the selected sprint. ID selection follows the same heuristic as `review`, and both the table and JSON payloads mirror the REST responses.
- `lotar sprint summary [<id>]` — emits a concise status digest (started, overdue, blocked, and completion totals) formatted for quick CLI checks or chatops posts. JSON output uses the same payload as the REST/MCP summary endpoints so automated posts do not need to shell out separately. A ticket counts as blocked when its status is in its own project's [`issue.blocked_states`](config.md#waiting-states) and isn't a done status; with that key unset or `[]`, none does, whatever the status is called.

### Dates and durations

Dates (`--starts-at`, `--ends-at`, `--actual-started-at`, `--actual-closed-at` and `--at`) take:

- a date, `2026-12-20` (the start of that day: local midnight, or the first time that exists where a clock change skips it), or a timestamp, `2026-12-20T09:00:00Z` or `2026-12-20 09:00` (local time; on a clock change as for [due dates](due-date.md#supported-date-formats));
- a keyword: `now`, `today`, `tomorrow`, `yesterday`, `next week`, `next monday`, `friday`;
- an offset in days or weeks: `+2w`, `-1d`, `in 3 days`, `3 days ago`, `+1bd` (business days). A minus sign needs no `=`: `lotar sprint start 1 --at -8d`.

`create` and `update` save a date or timestamp as given. A keyword or an offset is saved as the timestamp it means at that moment, so the sprint stays where you put it.

`--length` takes days or weeks (`10d`, `2w`, `2weeks`, `2 weeks`), longer than zero; `--overdue-after` takes hours, days or weeks (`12h`, `1d`), zero included. Both go up to ten years. Days and weeks are calendar days in the machine's time zone, hours are elapsed time: `2w` from 2026-10-19 ends on 2026-11-02 at the same time of day, also when the clocks change in between.

The web form's Length field sets the planned end from the planned start. With a start or an end filled in it also takes hours, minutes, decimals and several parts (`1.5d`, `2w 1d 2h`, `90 minutes`), because the end is saved instead of the length. Text that isn't a length as a whole, such as `1,5d`, `-2w` or `2w foo`, sets no end and leaves one you entered alone; saving shows the server's error.

Sprint commands show and count days in the time zone of the machine they run on (`TZ` when set); MCP and the web burndown chart use the server's. `sprint list` leaves the time out at local midnight, so a sprint planned from `2026-12-28` shows `Dec 28` everywhere. Timestamps in JSON keep their UTC offset.

The web UI shows a date saved without a time as that day in every browser time zone, and a timestamp in the browser's zone. Editing a sprint there keeps such a date a date while its time is 00:00. Saving the form changes only what you edited in it (start, end and length together), so a goal or note someone else changed meanwhile stays. REST and MCP answer with timestamps, and name the plain dates in `dates` (`{"planned_start": "2026-12-20"}`).

A value that can't be read, and an end at or before its start (planned or actual), is an error that names the field and the value, and nothing is saved. The planned end may come before the actual start: that sprint started late. REST answers `400 INVALID_ARGUMENT`, MCP invalid params (`-32602`), and the web form shows the error and keeps what you typed. An update checks only the fields it sets, so a sprint file with an older bad value still loads with a warning and can be renamed or repaired.

### Lifecycle example

```bash
# Start the next pending sprint immediately and capture the timestamps
lotar sprint start

# Close the sprint once work wraps up and review the outcome in one step
lotar sprint close --review

# Reopen the sprint after discovering more work and resume where you left off
lotar sprint update 12 --actual-closed-at ""
```

The web sprint list mirrors these flows: pending sprints expose a **Start** button, active sprints offer **Complete**, and completed sprints surface a **Reopen** action that clears the close timestamp without touching recorded starts.

## Sprint analytics

- `lotar sprint burndown [<id>] [--metric tasks|points|hours]` — generates day-by-day burn data for charting. Omit the sprint ID to reuse the same “most relevant sprint” heuristic as `review`. When the requested metric lacks data (for example, no point estimates) the handler falls back to tasks, emits a warning, and still includes the full JSON series for dashboards.
  - **Days:** the chart has one point per local day, from the sprint's start day to its end day; a ticket finished at 00:30 counts on that day. In JSON a point's `date` is the start of its day with the UTC offset, `2026-12-28T00:00:00+01:00`: read the day from its date part.
  - **Where the chart ends:** a closed sprint's on the day it was closed, an open one's on its planned end (or the one its length gives), an overdue one's today. An open sprint without a planned end runs to the latest ticket change.
  - **Days that haven't happened yet:** an open sprint has remaining values up to today and only ideal ones after it, so one that hasn't started has only the ideal line. The table shows `-` for those days, JSON leaves out `remaining_tasks`, `remaining_points` and `remaining_hours`, and the web chart's Remaining line stops at today.
  - **Ideal line:** reaches 0 on the planned end and stays there, so an overdue sprint shows its delay and one closed early ends above 0. Without a planned end it aims at the end of the chart. `Ideal horizon` is the number of days until it reaches 0. A sprint that starts and ends on the same day has 0 days and an ideal of 0.
- `lotar sprint calendar [--limit N] [--include-complete]` — lists upcoming, in-flight, and optionally completed sprints with relative timing (“starts in 3d”, “ended 2w ago”) plus the window from the actual dates, else the planned ones (an end can come from the length). A missing date is never guessed: the window shows `2026-12-01 -> ?` or “window pending”, the timing “start date tbd” or “in progress”, and the JSON leaves out `start`, `end` and `time_until_*_days`. Sprints without a start come last, by ID. `--limit` must be greater than zero, truncation is called out in the output, and the JSON says so when completed sprints were skipped (`skipped_complete`).
- `lotar sprint velocity [--limit N] [--metric tasks|points|hours] [--include-active]` — aggregates completed sprint throughput, showing per-sprint committed vs completed work, completion ratios, and rolling averages. The default window is 6 sprints when `--limit` is omitted, `--include-active` opts into including active/overdue sprints, and the JSON payload surfaces capacity commitment/consumption ratios for dashboards.
- **Closed sprints stay as they were:** `velocity`, `review`, `stats`, `summary` and `burndown` count a closed sprint's tickets as they were when it was closed: status, effort and assignee. Finishing, reopening, re-estimating or commenting on a ticket after that, also later that day, changes none of them, and a ticket finished in a later sprint counts as completed only there. Open and overdue sprints count the tickets as they are now; so does a closed one once you reopen it. The CLI, REST API, MCP tools and web sprint insights show the same numbers.
- All sprint analytics commands honor the global `--format json` flag, so the tabular output you see in the CLI always has a structured equivalent for dashboards and MCP tools.

Task completion follows each task's own resolved project [Done States](./config.md#done-states), including sprints containing tasks from different projects. A sprint's lifecycle completion is separate from whether its tasks are finished. Reopening a task makes it remaining work again; later completion starts a new completion interval, while moving between two finished states does not restart the clock. Historical burndown replays these transitions, so remaining work can increase after a reopen. A finished task without status history counts as finished since its last change; for a closed sprint, since its last recorded change before the close, else its creation.

Mixed-project status breakdowns still group by label, but the row's `done` flag is true only when every task in that row is finished under its own policy. Task, point, and hour totals classify each task independently. The burndown's days, due-date buckets and runtime `task_state.calendar_day` use the server-local calendar. DST regression coverage keeps offset-carrying transitions unambiguous rather than silently skipping repeated hours.

## Task assignments

- `lotar sprint add [--sprint <ref>] [--allow-closed] [--force] [--cleanup-missing] <task...>` — attaches tasks to a sprint. When `--sprint` is omitted the handler tries to use the single active sprint; if none or multiple active sprints exist you must pass a sprint reference explicitly. You can also put the sprint first, before the tasks: a keyword (`next`, `previous`, `active`), `#N` (always a sprint), or a bare number when that sprint exists; the sprint wins over a task with the same number, so `lotar sprint add 3 7` attaches task 7 to sprint #3. A bare number with no such sprint stays a task when only bare numbers follow. With a full ticket ID after it, it is refused: without a sprint #3, `lotar sprint add 3 ABC-1` changes nothing and exits with code 1, whether or not a ticket 3 exists. Write ticket 3 with its full ID (`ABC-3`) there, or name the sprint with `--sprint`. The sprint can also stand first, alone, when a `--select*` flag picks the tasks (`lotar sprint add 3 --select 'status:todo'`); without one, `lotar sprint add 3` means task 3. With `--sprint`, everything listed is a task. A task number means the current or default project's ticket, else the only ticket with that number; with `--project`, that project's. A task that is already in another sprint is added and stays in its other sprints too. With `--force` it moves instead: it leaves its other open sprints, and the output names them. Closed sprints keep it, so their reports stay the same. `--allow-closed` lets you backfill a closed sprint on purpose; together with `--force` it also takes the task out of its other closed sprints.
- `lotar sprint move [--sprint <ref>] [--allow-closed] [--cleanup-missing] <task...>` — switches tasks to a different sprint in one step. The handler accepts the same sprint-reference shortcuts as `add`, takes the tasks out of their other open sprints, and prints per-task reassignment summaries so you can see what changed. Closed sprints keep their tasks, so an unfinished task moved on to the next sprint still counts in the review of the one it was in. With `--allow-closed` the task leaves closed sprints too, and the target may be a closed sprint. Moving tasks on the web Sprints page and in the add-to-sprint dialog on the Tasks page works the same way.
- `lotar sprint remove [--sprint <ref>] [--cleanup-missing] <task...>` — detaches tasks from the referenced sprint without touching their other memberships. Tasks that were not part of the sprint are listed under “Tasks without that sprint membership”.
- `add`, `move` and `remove` can also pick tasks by query instead of (or as well as) listing them: `--select '<query>'` takes the [web search syntax](./list.md#filters-in-the-query), e.g. `lotar sprint add --sprint 4 --select 'status:todo tag:ui area=billing'`, and runs the same query as `lotar list`. The value flags `--select-status`, `--select-priority`, `--select-type`, `--select-tag` and `--select-project` add to it. The sprint can stand first here too: `lotar sprint add next --select 'status:todo'` adds only the tasks the query finds, to the next sprint. A selection that finds no task, with none listed, changes nothing and exits with code 1, and so does a query that excludes a [misspelled filter](./list.md#filters-in-the-query) such as `-asignee:bob`, also when tasks are listed. Preview the selection with `lotar list` and the same query.
- `lotar sprint backlog [QUERY...] [--project <prefix>] [--tag TAG...] [--status STATUS...] [--assignee <value|@me>] [--limit N] [--cleanup-missing]` — lists tasks that are not assigned to any sprint. It runs the same query as `lotar list`: `QUERY` takes the [web search syntax](./list.md#filters-in-the-query) (e.g. `lotar sprint backlog prio:high has:tag area=billing`), the flags add to it, and invalid values are errors. A misspelled filter gets the same hint as in `lotar list`. Tasks keep the manual backlog order unless the query sets `sort_by=`. `--assignee` resolves `@me`, and `--limit` defaults to 20 (values must be greater than zero). The table output calls out when results were truncated, and JSON responses include integrity diagnostics plus the same backlog entries used by the web UI. A `--project` that names no project is an error (exit code 1) that lists the existing ones.

`add` and `move` refuse a soft-deleted task (`lotar task restore` it first) and an archived one, which the global `--force-archived` flag lets through (REST `?force_archived=true`, MCP `force_archived: true`). The error names the task, and nothing is written when one of several tasks is refused. `remove` takes deleted and archived tasks too. Deleting or archiving a task keeps its sprint memberships, so a restored task is back in its sprint.

Each task whose sprints `add`, `move` or `remove` changed runs its `updated` and `sprint_changed` [automation rules](./automation.md). For an archived task they run only when the change is forced with `--force-archived` (also for `remove`, which works without it), and for a deleted task they never run.

Add, move, remove, and backlog share the `--cleanup-missing` flag so you can remove deleted sprints from the legacy `sprints` field in task files before the command runs; missing references are also reported when you choose not to clean them. Only `add` and `move` support `--allow-closed`, and only `add` exposes `--force` because `move` already takes tasks out of their other sprints. The REST API and MCP tools expose the same cleanup toggles and reassignment metadata (messages plus structured `replaced` entries) for automation.

## Manual backlog ordering

Backlog order is an ordered task-ID list in `.tasks/@sprints/backlog.yml`,
alongside the numeric sprint records. It is not stored on individual tasks:

```yaml
tasks:
  - AUTH-42
  - AUTH-9
  - APP-3
```

Stored tasks appear in that sequence; tasks not yet listed follow by project,
then number (`AUTH-2` before `AUTH-10`). Inactive entries are retained so a task can regain its place when it returns
from a sprint. The backlog file is not a sprint and never assigns membership.

```bash
lotar sprint order AUTH-42 --before AUTH-9
lotar sprint order APP-3 --after AUTH-9
lotar sprint backlog --project AUTH
# Order within an existing sprint instead
lotar sprint order AUTH-42 --before AUTH-9 --sprint 3
```

The task, `--before` and `--after` each take a full ID or a number, for example
`lotar sprint order 42 --before 9`. A number on its own (`42`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched.
`--sprint 3` is always the sprint.

In the web UI, first select that table's **Manual order** button, then drag a
task row to the upper or lower half of another row to place it **before** or
**after** that task. An insertion line shows the target. This works in both
backlog and sprint tables. Drags work right away, even while the page refreshes after the previous reorder; only a reorder or sprint lifecycle change that is still being saved makes rows wait. The selected mode survives reload. Column sorting
exits that table's manual mode without discarding its saved order. Automatic
column sorting uses the same rules as the Tasks page and `lotar list --sort-by`:
effort compares parsed durations or points, missing due dates and efforts sort
last in both directions, sprint memberships compare numerically, and ties fall back
to the task ID.

While automatic field sorting is active, attempts to reorder within the table
are blocked with a tooltip explaining how to switch to Manual order. No saved
order, page position, membership, or sorting mode changes as a result. Rows
remain draggable for assignments between different containers.

The Sprints page loads every open task and every task in a sprint, but only the
100 most recently modified done tasks of the backlog. A note under the backlog
counts the older done tasks it left out; **Load older** loads the next 100, and
live updates keep that many until you switch project. Each project's own
[Done States](./config.md#done-states) decide which of its tasks are done, and
the 100 are the newest across all projects in view; done tasks in a sprint
always load. If a project's done statuses are unknown, the page loads every
task.

When the sprints, the tasks or the manual backlog order can't be loaded, the page
shows the error with **Retry** and keeps showing what did load.

Moves specify a task and one relative anchor, not a replacement list from the
visible page. Project/status filters and pagination therefore leave hidden
tasks in their existing relative order. A same-table reorder updates only the
backlog metadata file or the existing numeric sprint file; it does not rewrite
task YAML, task timestamps, history, or sprint membership. Self/adjacent no-ops
leave the order file unchanged as well.

Dragging a task to another sprint moves it. With Alt (Option), Ctrl or Cmd held
it is copied: it stays in its sprint and joins the other one too. The keys held at
the drop count, so a key released before the drop still moves the task. A drop on
the backlog, or within the same Manual list, needs these keys released.

The closed-sprint rules apply to drags too. If the destination is automatically
sorted, only membership changes and the selected field sort determines the
displayed position. In a Manual destination, a drop on a row moves membership
first, then places the task relative to that row; a placement failure is
reported separately if membership already moved. Closed sprint reordering
requires `--allow-closed` or the UI's existing allow-closed setting.

REST `GET /api/sprints/backlog/order` reads the full active backlog sequence.
`POST /api/sprints/order` and MCP `sprint_reorder` accept `task`, optional
`sprint`, and exactly one of `before`/`after`; omitting `sprint` selects backlog.
Filters are applied before the resulting order is paginated or limited. Normal
task-list and explicit column sorting remain unchanged.

## Normalization and cleanup

- `lotar sprint normalize [<id>] --check` — verifies that sprint files are already canonical. This is the default mode when neither `--check` nor `--write` is provided, making it ideal for CI guardrails: the CLI warns about offending sprint IDs and exits with a non-zero status so you know which ones need attention.
- `lotar sprint normalize [<id>] --write` — rewrites affected sprint files into canonical YAML, trimming whitespace, dropping redundant fields, and emitting informational notices for any automatic corrections (for example, `plan.length` removal when `plan.ends_at` is present). Specify a sprint ID to limit the scope or omit it to rewrite every sprint.
- `lotar sprint cleanup-refs [<id>]` — removes deleted sprints from the [legacy `sprints` field](./task-model.md#sprints--ordering) in task files. Tasks added with current versions have no such field: their membership is in the sprint file and goes with it. The command accepts an optional sprint ID, warns if you ask it to purge references for a sprint that still exists, and reports how many task files were touched (including per-sprint breakdowns and any remaining missing IDs). This is the same cleanup routine invoked by the `--cleanup-missing` flag that appears on other sprint commands.

## Tips

- See [Naming a sprint](#naming-a-sprint) for the forms each command takes. When more tokens follow or a `--select*` flag is given, add/move/remove take the first positional token as the sprint if it is a keyword, `#N`, or the number of an existing sprint, even when a task has that number too. A number that names no sprint is refused when a full ticket ID follows it.
- Use `--format=json` on any sprint command when integrating with scripts; JSON payloads include human-readable reassignment summaries under `messages` alongside the structured `replaced` payload so automation and dashboards can surface forced membership changes immediately.
- When multiple sprints are active, pass `--sprint <id>` explicitly; the CLI refuses to guess to avoid accidental updates.
- `lotar sprint start` and `lotar sprint close` honour `--no-warn` when you intentionally overlap sprints or set timestamps far from now. Leaving warnings enabled is useful when you want the CLI to echo the same overdue/future signals that the `sprint_notifications` config feeds to reviews.
- Web UI sprint assignment flows (task panel, backlog, board) automatically run the same integrity checks, cleaning orphaned memberships when possible and toasting any remaining missing sprint IDs so the guardrails match CLI/API/MCP behaviour.
- If a command warns about missing sprint IDs, rerun it with `--cleanup-missing` or call `lotar sprint cleanup-refs` to remove those IDs from the legacy `sprints` field in task files. That keeps list/backlog output tidy and prevents stale sprint IDs from masking real integrity issues.
