# lotar stats

Read-only task analytics. History-window commands derive data from git history; snapshot commands inspect current tasks (no git writes).


The project covered is `--project`, else the [default project](./precedence.md#configuration-precedence) `lotar add` uses too (`--config default.project=...`, `LOTAR_PROJECT` or `LOTAR_DEFAULT_PROJECT`, or `default.project` in a config file; the link says which one wins), else the only project in the tasks directory. When it holds several projects and none of these names one, all of them are covered. The folder you are in doesn't matter. Use `--global` to span all projects. A `--project` that names no project is an error (exit code 1) that lists the existing ones.

Performance note: some aggregations apply a safety cap to the number of tasks processed. Override via `LOTAR_STATS_EFFORT_CAP` when needed.

## Usage

```bash
lotar stats <SUBCOMMAND> [OPTIONS]
```

Global flags available on all subcommands:

- Standard CLI flags apply everywhere: `--project` (the project to cover), `--tasks-dir` (custom `.tasks` path), `--format` (text/table/json/markdown), and `--log-level` / `--verbose`.
- Unless otherwise noted, `--global` is the stats-scoped flag that spans every project under `.tasks`. Without it the project named at the top of this page scopes the query.
- `--filter '<query>'` (every command that counts or lists tasks: changed, churn, stale, tags, distribution, due, time-in-status, age, effort, comments, custom fields) keeps only tasks matching a query in the [web search syntax](./list.md#filters-in-the-query), e.g. `lotar stats tags --filter 'status:todo prio:high'`. It runs the same query as `lotar list`, so a stat and a list with the same filter always describe the same tasks. `authors` and `activity` count commits rather than tasks and take no filter.
- Time windows (`--since`, `--until`) accept RFC3339 timestamps (`2025-08-01T10:00Z`), ISO dates, or relative tokens like `14d`, `yesterday`, and weekday names. Without `--until` the window ends now; without `--since` it starts 30 days before its end. `--until 2025-07-01` alone covers the 30 days up to the end of 1 July.
- A day as `--until` (`2025-08-12`, `today`, `yesterday`, `3 days ago`, a weekday name) counts in full, in your time zone: `--since 2025-08-12 --until 2025-08-12` is that one day. An offset without a sign or with a minus sign counts back for both options: `--until 14d` and `--until=-14d` are the day 14 days ago, `--since 14d` and `--since=-14d` start with that day, and `--since 30d --until 14d` covers the days between, both included. An `--until` with a clock time (`2025-08-12 14:00`, RFC3339) ends exactly then. A local time that a clock change skips or repeats is read as for [due dates](due-date.md#supported-date-formats).
- `--threshold` (`stale` and `due --overdue`) is an age, not a date: whole days or weeks as `Nd` or `Nw` (`7d`, `2w`), or `0`. Anything else is an error.
- `--limit N` (every command that has it) takes 1 or more; `--limit 0` is an error with exit code 1.
- `changed`, `churn`, `authors` and `activity` settle the order before `--limit` cuts, so the same history gives the same rows every time. `changed` lists the newest change first; the other three the most commits first, then the newest. Tickets still equal go by ID (`AL-2` before `AL-10`), authors by name and then email, and `activity` groups by the name shown.

## Subcommands

### changed
Tickets changed within a window (git-only).

```bash
lotar stats changed [--since <when>] [--until <when>] [--author <sub>] [--limit N] [--global]
```
Options:
- `--author <sub>`: Case-insensitive substring match on author name/email
- `--limit N`: Max items (default 20)

Example:
```bash
lotar stats changed --since 14d
lotar stats changed --since -14d --until -7d
lotar --format json stats changed --since 7d --author alice
```

### churn
Highest churn by ticket (commit count) in a window.

```bash
lotar stats churn [--since <when>] [--until <when>] [--author <sub>] [--limit N] [--global]
```

Options:
- `--author <sub>`: Case-insensitive substring match on author name/email.
- `--limit N`: Max items (default 20).

### authors
Top authors by commits touching tasks in a window.

```bash
lotar stats authors [--since <when>] [--until <when>] [--limit N] [--global]
```

Notes:
- `--limit N`: Defaults to 20.
- Without `--since`/`--until`, the window is the last 30 days; with `--until` alone, the 30 days up to it.

### activity
Grouped commit activity over time.

```bash
lotar stats activity [--since <when>] [--until <when>] [--group-by author|day|week|project] [--limit N] [--global]
```
Defaults: `--group-by day`, `--limit 20`.

Days and ISO weeks (`2026-W51`) are local, in the time zone of the machine the command runs on (`TZ` when set), whatever zone a commit was made in.

With `--group-by project`, a project's count is the commits that touch a `.yml` file in its folder: its tickets, also archived ones and those in subfolders, and its `config.yml`. A commit counts once per project it touches. Files outside the project folders (`.tasks/config.yml`, `@sprints`, `@releases` and other `@` folders) count for no project.

Examples:
```bash
# Group by day in the last 60 days
lotar stats activity --since 60d --group-by day

# Group by project across all projects
lotar stats activity --since 90d --group-by project --global
```

### stale
Tickets not changed for at least a threshold, measured from each task's `modified` time (not git history), oldest change first. It lists the same tasks as `lotar list -recent:<threshold>`; add `--filter` to narrow them, e.g. `--filter -status:done` for open work only.

```bash
lotar stats stale [--threshold Nd|Nw] [--filter '<query>'] [--limit N] [--global]
```
Defaults: `--threshold 21d`, `--limit 20`.

Examples:
```bash
lotar stats stale --threshold 30d
lotar --format json stats stale --threshold 8w --global --limit 50
```

### tags
Top tags across current tasks (snapshot; not git-window based).

```bash
lotar stats tags [--limit N] [--global]
```
Defaults: `--limit 20`.

Example JSON output:
```json
{
  "status": "ok",
  "action": "stats.tags",
  "items": [
    { "tag": "infra", "count": 7 },
    { "tag": "frontend", "count": 5 }
  ]
}
```

Tags that differ only in upper and lower case count as one, as `lotar list tag:infra` finds both `infra` and `Infra`. The project's [`issue.tags`](./config-reference.md) give the spelling; with `--global`, the first project (by name) that lists the tag. A tag in no list, also where `issue.tags` holds the wildcard `*`, takes the spelling of the ticket changed last. A ticket that holds two spellings of a tag counts once. The ticket files stay as they are. `stats distribution --field tag`, `stats effort --by tag` and Insights count tags the same way.

### distribution
Distribution of tasks by a field (snapshot).

```bash
lotar stats distribution --field status|priority|type|assignee|reporter|project|tag [--limit N] [--global]
```
Defaults: `--limit 20`.

Statuses, priorities and types that differ only in upper and lower case count as one, in the spelling of the configured list: tickets saved as `high` and `High` are both `High`. With `--global`, the first project (by name) that lists the value gives the spelling. A value in no list keeps the spelling of the ticket changed last. The ticket files stay as they are.

Assignees and reporters count the same way, with the names in [`members`](./config-reference.md) as the list: tickets assigned to `bob` and `BOB` count as one person, as `lotar list assignee:bob` finds both. An agent such as `@fix` stays apart from a person named `fix`. Tags count as in [tags](#tags).

To bucket by custom metadata (for example a `product` field), use:

```bash
lotar stats custom-field --field product [--limit N] [--global]
```

Example JSON output:
```json
{
  "status": "ok",
  "action": "stats.distribution",
  "field": "status",
  "items": [
    { "key": "TODO", "count": 10 },
    { "key": "IN_PROGRESS", "count": 4 }
  ]
}
```

### due
Summarize tasks into due-date buckets (snapshot), or show only overdue items with an age threshold.

Overdue excludes tasks finished under their own project's [Done States](./config.md#done-states). A due date on today is not overdue. Date-only values and timestamp due values use the same server-local calendar interpretation as task queries; completed tasks can remain in non-overdue date buckets. This is independent of the task's status label being literally `Done`.

```bash
lotar stats due [--buckets overdue,today,soon,later] [--filter '<query>'] [--global]
lotar stats due --overdue [--threshold Nd|Nw] [--global]
```
Defaults:
- Buckets: `overdue,today,soon,later`, the same as `due:<bucket>` in `lotar list` and the Insights due outlook: `soon` is the 7 days after today, `later` anything after that
- Overdue threshold: `0d` (include any overdue). `--threshold` takes whole days or weeks (`7d`, `2w`) and needs `--overdue`; anything else, such as a negative age, is an error

Example JSON output:
```json
{
  "status": "ok",
  "action": "stats.due",
  "buckets": "overdue,today,soon,later",
  "overdue_only": false,
  "items": [
    { "bucket": "overdue", "count": 2 },
    { "bucket": "today", "count": 1 },
    { "bucket": "soon", "count": 3 },
    { "bucket": "later", "count": 12 }
  ]
}
```

Overdue-only example:
```json
{
  "status": "ok",
  "action": "stats.due",
  "buckets": "overdue",
  "overdue_only": true,
  "threshold": "7d",
  "items": [ { "bucket": "overdue", "count": 4 } ]
}
```

### time-in-status
Compute time spent in each status for tasks within a window (derived from git history; read-only). Output includes per-status seconds/hours/percent and per-task totals.

```bash
lotar stats time-in-status [--since <when>] [--until <when>] [--limit N] [--global]
```

Defaults: `--limit 20`.

Notes:
- The window defaults to the last 30 days; with `--until` alone, to the 30 days up to it.
- Uses commit timestamps and YAML snapshots at each commit to infer status durations. Time still to come is not counted, so `--until today` counts up to now.
- A ticket changed on two branches that were merged: a status counts from the commit that set it, on either branch, and a commit that changed something else doesn't bring back its branch's old status. From the merge on, the merged version's status counts. `lotar stats status` counts the same way.
- Tolerates individual snapshot parse failures; durations are accumulated only when status is known.
- The longest total comes first, equal totals by ticket ID (`AL-2` before `AL-10`). The order is settled before `--limit` cuts.

Example JSON output (excerpt):
```json
{
  "status": "ok",
  "action": "stats.time_in_status",
  "since": "2025-08-01T00:00:00Z",
  "until": "2025-08-18T00:00:00Z",
  "global": true,
  "count": 1,
  "items": [
    {
      "id": "TEST-1",
      "total_seconds": 1432800,
      "total_hours": 398.0,
      "items": [
        { "status": "TODO", "seconds": 774000, "hours": 215.0, "percent": 0.5402 },
        { "status": "IN_PROGRESS", "seconds": 615600, "hours": 171.0, "percent": 0.4296 },
        { "status": "DONE", "seconds": 43200, "hours": 12.0, "percent": 0.0301 }
      ]
    }
  ]
}
```

### status (per-ticket time in status)

```bash
lotar stats status <TASK_ID> --time-in-status [--since <when>] [--until <when>]
```

Notes:
- `<TASK_ID>` is a full ID such as `AUTH-123` or a number. A number on its own (`123`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched.
- `--time-in-status` is currently the only supported mode; the command errors with guidance if it is omitted.
- The window defaults to the last 30 days; with `--until` alone, to the 30 days up to it.
- Output matches `time-in-status` but returns a single entry for the selected task and honors global CLI `--format` settings.

### age

Group tasks by age since creation as a snapshot, using day/week/month buckets.

```bash
lotar stats age [--distribution day|week|month] [--limit N] [--global]
```

Notes:
- Uses each task's `created` timestamp. Bucketing is approximate for months (30 days).
- Default distribution: day. Limit controls how many buckets are shown (newest first).

### effort

Aggregate effort estimates across tasks (snapshot). Effort strings support h (hours), d (days=8h), w (weeks=40h).

Options:
- `--by <key>` grouping key. Built-ins: assignee, reporter, type, status, priority, project, tag, sprint. Declared custom fields are accepted directly (e.g., `--by component`). You can also use `field:<name>` explicitly. Default: `assignee`.
  - Any other name is an error, so a typo is not taken for a result. A bare name must be declared in `custom.fields` of a project the command covers (with `--global`, any of them); the default `*` wildcard does not count. `field:<name>` groups by any custom field, declared or not.
  - `sprint` groups by [sprint](./sprints.md) membership, as `lotar list sprint:1` finds it: the groups are `#1`, `#2` and so on. A ticket in two sprints counts in both, as one with two tags does with `--by tag`, so the groups can add up to more than the total.
  - If a project the command covers declares a custom field `sprint`, that field wins for `--by sprint`; `--by sprints` then still groups by the sprints, but only when no covered project declares a custom field `sprints`, which wins for that spelling in the same way. With `--global`, the declarations of all projects count. `field:sprint` always means the custom field `sprint`.
  - Statuses, priorities, types, assignees, reporters and tags that differ only in upper and lower case are one group, named as in [distribution](#distribution); so are the values of a custom field, as in [custom fields](#custom-fields).
  - Tickets without a value are the row `(none)` in text output, and have `"key": ""` in JSON.
- `--filter <query>` aggregates only the tasks matching a query in the [web search syntax](./list.md#filters-in-the-query), e.g. `--filter 'status:todo tag:ui area=billing'`. It runs the same query as `lotar list`, so the two always agree. (Replaces `--where`.)
- `--unit hours|days|weeks|points|auto` select output unit; auto picks hours for each group that has any, else points. Default: `hours`.
  - Groups are listed largest first in that unit, equal ones by key. `auto` lists the groups in hours first, then the groups in points, each largest first.
- `--since <date>` / `--until <date>` the window of `--transitions` (RFC3339 or relative like `14d`, `yesterday`, weekday names; default: the last 30 days, or with `--until` alone the 30 days up to it). Without `--transitions` they are an error: effort is a snapshot without a date of its own.
- `--transitions <STATUS>` include only tasks that transitioned into STATUS within the window (requires git).
  - Spelling: upper and lower case, spaces, `-` and `_` don't matter, as in `lotar list`: `done` and `DONE` find `Done`. A commit that changes only the spelling of the status is no transition.
  - After a merge of branches: a commit is a transition only when it changed the status its own branch had. The merge commit is one only when it changed the status itself, such as to one chosen while resolving a conflict.
  - A status that no covered project configures is an error (exit code 1) that lists the valid statuses, so a typo is not taken for an empty result. With `--global`, or without a chosen project, a status of any covered project is accepted. A status removed from the configuration is refused too, even if the git history has it.
  - A valid status that no task reached in the window gives the empty result with exit code 0.
  - Window semantics: a task is included if a commit inside [since, until] shows its status changed into STATUS. Commits outside the window are ignored for this filter.
- `--limit <N>` cap number of groups (default 20), keeping the first ones in the order above; `--global` to span all projects.

Examples:
```bash
lotar stats effort --by assignee --unit hours
lotar stats effort --by sprint --filter 'tag:ui'
lotar stats effort --by component --filter 'field:"component"=billing'
lotar stats effort --by field:component --transitions Done --since 14d
```

Tip: `--since 2025-08-12 --until 2025-08-12` targets one day in your time zone; for exact limits, use RFC3339 times like `--since 2025-08-11T00:00:00Z --until 2025-08-13T00:00:00Z`.

JSON output example:
```json
{
  "status":"ok","action":"stats.effort","by":"assignee","items":[
    {"key":"alice","hours":40.0,"days":5.0,"weeks":1.0,"tasks":2}
  ]
}
```

Hours and points are never added together. In text output, a group that also has effort in the other kind ends with that amount: `2.00h  mia  (+3pt)`, or `3pt  mia  (+2.00h)` with `--unit points`. A group with only points shows `0.00h  pat  (+3pt)` under `--unit hours`. JSON always has both totals, `hours` and `points`.

A total too large for a number is capped at the largest one (about 1.8e308). Its row then has `"capped": ["hours"]` or `["points"]` in JSON, and has `(too large, capped)` after the group's name in text output, or inside the note when it is the other kind: `(+<amount>pt, too large, capped)`.

### comments

Top tasks by comment count:

```
lotar stats comments-top [--limit N] [--global]
```

By author:

```
lotar stats comments-by-author [--limit N] [--global]
```

JSON items are `{"author": "alice", "comments": 2}`. Comments written before
lotar recorded authors count together under `"author": null`, shown as
`(no author)` in text output. Names that differ only in upper and lower case
are one author, named as assignees are in [distribution](#distribution).

Notes:
- Both commands default to `--limit 20`; raise it for larger leaderboards.

### custom fields

List most common custom field keys:

```
lotar stats custom-keys [--limit N] [--global]
```

Distribution of values for a specific field:

```
lotar stats custom-field --field <name> [--limit N] [--global]
```

Notes:
- `--limit` defaults to 20 on both custom field commands.
- `--field` ignores the case of the name: `Product` also counts tickets that spell it
  `product`. A ticket holding both spellings counts by the exact one.
- A list value counts once for each item: a ticket with `affects: [0.13.1, 0.14.0]`
  counts toward `0.13.1` and toward `0.14.0`. The same holds when grouping by
  `field:<name>`, as in `lotar stats effort --by field:affects`.
- Values that differ only in upper and lower case count as one, in the spelling of the
  ticket changed last: `Billing` and `billing` are one row. A ticket whose list holds
  both counts once. Values of a `version` field are counted as written.
- Values of a `version` field are listed newest version first, so the limit keeps
  the latest versions; values that don't read as versions follow by count. Other
  fields are listed by count. `--format json` keeps the same order.

## JSON Output Examples

Changed (excerpt):
```json
{
  "status": "ok",
  "action": "stats.changed",
  "items": [
    { "id": "AUTH-12", "project": "AUTH", "file": ".tasks/AUTH/12.yml", "last_author": "Alice", "last_commit": "abc123", "last_date": "2025-08-15T12:00:00Z", "commits": 3 }
  ]
}
```
Authors (excerpt):
```json
{
  "status": "ok",
  "action": "stats.authors",
  "items": [
    { "author": "Alice", "email": "alice@example.com", "commits": 5, "last_date": "2025-08-16T12:00:00Z" }
  ]
}
```

Activity (excerpt):
```json
{
  "status": "ok",
  "action": "stats.activity",
  "group_by": "day",
  "items": [
    { "key": "2025-08-15", "count": 4, "last_date": "2025-08-15T12:00:00Z" }
  ]
}
```

## Notes
- The git-history commands (changed, churn, authors, activity, time-in-status, status, and `effort --transitions`) read the git repository that holds the tasks directory, also when `--tasks-dir` or `LOTAR_TASKS_DIR` points outside the current folder.
- When the tasks directory is in no git repository, they return an empty set with a note (`effort --transitions` returns an error), even if the current folder is in one; snapshot commands work as usual.
- Time parsing is shared across commands and accepts RFC3339, YYYY-MM-DD, and relative forms like `14d`, `yesterday`, weekday names, etc. `--since 14d` starts at local midnight 14 days ago; `--until 14d` ends with that day.
