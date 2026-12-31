# lotar release

Releases are the versions you plan and ship, and the tickets that go out in them. They work like [sprints](./sprints.md): each release is a file of its own, a ticket has a list of releases, and the CLI, REST API, MCP tools and web UI's Releases page all read and change the same data.

A release is not the same as a ticket's version fields. `fixed_in` and `affects` ([version fields](./list.md#version-fields)) say what a ticket is about; a ticket's releases say which releases ship it. The two can differ.

## Usage

```bash
lotar release <command> [OPTIONS]
```

## Where releases live

Each release is `.tasks/@releases/<id>.yml`, numbered like sprints:

```yaml
version: 0.15.0
label: Spring
notes: Search and releases
planned_date: 2026-12-01
released_at: 2026-12-02T10:00:00+00:00
created: 2026-11-12T20:00:00+00:00
modified: 2026-12-02T10:00:00+00:00
history:
- at: 2026-12-02T10:00:00+00:00
  actor: alice
  changes:
  - field: released_at
    new: 2026-12-02T10:00:00+00:00
```

- `version` is required and unique. It is stored without a leading `v`, so `v0.15.0` and `0.15.0` are the same release. It must be a version such as `1.4.2`, `0.13` or `1.0.0-rc.1`.
- `label` is optional and names this release only: create and update refuse one that another release has (in any case), and one that reads as an ID (`3`, `#3`), a version (`1.0.0`, `v2`, `0.15.x`) or `none`. A release file that already has such a label still loads and its other fields can be changed.
- `planned_date` is a day (`YYYY-MM-DD`). A release planned for a day before today that is not released is overdue.
- `released_at` is set when the release goes out; while it is empty the release is planned.
- Changes are recorded in `history`. Keys lotar does not know are kept.

A ticket lists its releases by ID:

```yaml
title: Fix crash on start
releases: [3, 4]
```

A ticket can be in several releases: a fix can ship in 0.15.1 and in 0.16.0. Because the list is on the ticket, a ticket keeps its releases when it is moved to another project, renamed or archived. Archived tickets still count in their releases and are listed there; deleted ones are not. Task files without `releases` are in no release.

## Naming a release

Commands, REST and MCP look a release up in this order, and the first that fits wins:

1. ID: `3` or `#3`. A bare number is an ID; write a version with a dot (`2.0`).
2. Exact version: `0.15.0` or `v0.15.0`.
3. Label: `Spring`, in any case.

The [`release:` search](#finding-tickets-by-release) uses the same order, then takes the value as a version range (`>=0.15 <0.16`). A partial version such as `0.15` finds every 0.15.x, also when a release has exactly the version `0.15`.

When several release files share a label, naming it is an error that lists them by ID and version, and nothing is changed or deleted. Name one by its ID or version, and give it another label.

## Commands

- `lotar release create <version> [--label <text>] [--notes <text>] [--planned YYYY-MM-DD] [--released-at <when>]` — creates a release. Its ID is the next one that no ticket names, archived and deleted tickets included. `--released-at` records one that is already out (RFC 3339 or `YYYY-MM-DD`).
- `lotar release list` — every release in version order with its state, dates and how many of its tickets are done, archived ones included. The release date is the day in the time zone of the machine the command runs on (`TZ` when set), here and in `release show`; a `released_at` saved as a day shows as that day everywhere. JSON keeps `released_at` as saved.
- `lotar release show <release>` — one release and its tickets; archived ones end in `| archived`.
- `lotar release update <release> [--version <v>] [--label <text>] [--notes <text>] [--planned <date>] [--released-at <when>]` — changes the fields given. An empty value (`--label ""`) clears a field; `--released-at ""` marks the release planned again. A change that changes nothing writes nothing. The text of `--label` and `--notes` may start with a dash (`--notes "- first point"`); a text that is itself an option, such as `--label`, needs `--notes=--label`.
- `lotar release release <release> [--at <when>]` — marks it released, now or at `--at`. A release that is already released keeps its date without `--at` (`is unchanged`, nothing is written); a given `--at` replaces the date.
- `lotar release reopen <release>` — marks a released release planned again.
- `lotar release delete <release> [--force]` — deletes the release and takes it off its tickets, archived and deleted ones too (without `--force-archived`; they stay archived or deleted). `Taken off:` (`removed_from` in JSON, REST and MCP) names them all. If a ticket can't be saved, the release stays and the error names the ticket; run the command again to finish. It asks first; JSON output and non-interactive input need `--force`.

### Tickets in a release

- `lotar release add <release> [<task-id>...] [--select '<query>']` — adds tickets. They keep their other releases.
- `lotar release move <release> [<task-id>...] [--select '<query>']` — moves tickets to the release: their other releases are replaced by this one.
- `lotar release remove <release> [<task-id>...] [--select '<query>']` — takes the release off the tickets.
- `lotar release backlog [<query>...] [--project <prefix>] [--limit N]` — open tickets that are in no release, narrowed with the [search syntax](./list.md#filters-in-the-query); a misspelled filter gets the same hint as in `lotar list`. A `release:` filter that names a release finds nothing here: `lotar list 'release:1.0.0 -status:Done'` lists that release's open tickets. A `--project` that names no project is an error (exit code 1) that lists the existing ones.

`--select` picks tickets with the same search syntax as `lotar list`, and the `--select-status`, `--select-tag`, `--select-priority`, `--select-type` and `--select-project` flags work as for [`lotar sprint add`](./sprints.md). A selection that finds no ticket, with none named, changes nothing and exits with code 1, and so does a query that excludes a [misspelled filter](./list.md#filters-in-the-query) such as `-asignee:bob`, also when tickets are named. Each membership change is an ordinary ticket update: it is recorded in the ticket's history and runs automation. Only a release delete's changes to archived and deleted tickets run no rule.

`add` and `remove` change the ticket's releases as they are stored when the change is written, so changes at the same time all stay. A `move` replaces them, also one added just before.

A ticket can still name a release that is gone, for example because its file was removed by hand. `add` and `remove` drop that ID when they change the ticket. Naming a release that doesn't exist is an error.

All tickets are checked before the first change. When one is unknown, deleted or archived, `add`, `move` and `remove` report it and change no ticket, over REST and MCP too. `--force-archived` (REST `?force_archived=true`, MCP `force_archived: true`) lets archived tickets through. If saving a ticket fails after the checks, such as on a full disk or because an automation rule refuses it, the tickets changed before it stay changed and the error names them: `Stopped at APP-14 after changing APP-12: ...`.

### Example

```bash
lotar release create 0.15.0 --label Spring --planned 2026-12-01
lotar release add 0.15.0 --select 'status:done release:none'
lotar release add 0.15.0 APP-12 APP-14
lotar list 'release:0.15 -status:done'      # what is still open
lotar release release 0.15.0
```

All commands take `--format json`; the JSON matches the REST responses.

## Finding tickets by release

The `release:` term works in `lotar list`, the web UI's search box, REST `query` and MCP `task_list`:

| Term | Tickets |
| --- | --- |
| `release:0.15` | in a release whose version is 0.15.x |
| `release:0.15.0`, `release:v0.15.0` | in release 0.15.0 |
| `release:3`, `release:#3` | in release #3 |
| `release:spring` | in the release labelled Spring |
| `release>=0.15 release<0.16` | in a release in that version range |
| `release:none` | in no release |
| `-release:none` | in at least one release |

Several values (`release:0.15,0.16`) match tickets in any of them. REST `/api/tasks/list` also takes `releases=<value>,...`, and MCP `task_list` a `releases` parameter. `--sort-by releases` (REST and MCP `sort_by=releases`) orders tickets by their earliest release in version order; tickets in no release come first when ascending.

## REST API

- `GET /api/releases/list` — releases in version order with counts (`task_count`, `done_count`, `open_count`; archived tickets count, deleted ones don't), `state` (`planned` or `released`) and `overdue`. With `query=<search>`, in the syntax of `/api/tasks/list`, the counts cover only the tickets it selects; every release stays listed.
- `GET /api/releases/get?release=<release>` — one release with its tickets, archived ones too (`archived: true`), and history. `query=<search>` keeps only the tickets it selects (`has:open`), `limit` and `offset` read one page, and `total` counts the selected tickets.
- `GET /api/releases/backlog` — open tickets in no release; takes the `/api/tasks/list` filters plus `limit` and `offset`. With `ids=<A,B>` (up to 100) it answers instead where those tickets stand: `named` holds them as list rows, `positions` the backlog index of those in it, `total` the backlog's size.
- Tickets of `get` and `backlog` are list rows, as in `/api/tasks/list`: without description, comments and history. `include=history` adds the history; `GET /api/tasks/get` returns a whole ticket.
- `POST /api/releases/create`, `/update`, `/release`, `/reopen`, `/delete`. `/release` without `at` on a release that is already released keeps its date and answers `changed: false`.
- `POST /api/releases/add`, `/move`, `/remove` with `{ "release": ..., "tasks": [...], "query": "..." }`. `/move` also takes `"from": <release>`: the tickets leave only that release and keep the others, and one that isn't in it only joins. Without `from`, a move replaces all their other releases. An unknown `from` is refused and changes no ticket.
- Task create and update take `releases: [<id>]` (update replaces the list; `[]` or `null` clears it). Every task carries `releases`.

On a [hub](./serve.md), the list holds every served folder's releases, each with its `folder`; `?folder=<its .tasks path>` or `?project=` reads one folder's, and a write goes to the folder `?folder=` names.

The schemas are in [openapi.json](../openapi.json). A change to a release file sends a `release_changed` [event](./sse.md).

## MCP tools

`release_list`, `release_get`, `release_create`, `release_update`, `release_delete`, `release_add`, `release_move`, `release_remove`, `release_backlog`, `release_release` and `release_reopen`; see [MCP Tools](./mcp-tools.md#releases).

## Web UI

The Releases page lists the planned releases newest first, then the backlog (open tickets in no release), then the released ones. A planned release shows its unfinished tickets, a progress bar and its planned date; its done tickets are folded away. A released one is a single row with its date and counts. Done tickets and released releases load when you open them, and long lists come in pages.

- **Move tickets:** drag a ticket from the backlog onto a release to add it, from one release to another to move it, or back to the backlog to take it out of that release. Select several to add, move or remove them at once. A move takes a ticket out of only the release you dragged or selected it from, also when that one is released; it stays in its other releases. A ticket selected in several releases leaves each of those, and one selected in the backlog only joins the target.
- **Archived tickets** are marked and count in their release, but are read-only: they can't be dragged or selected.
- **Edit a release:** its buttons edit, delete, mark it released or reopen it. Open a released release to see them.
- **Project picker:** the one in the header shows only that project's tickets, in the releases, their counts and the backlog; the releases themselves span projects.
- **Search:** the search box finds releases by version, label and notes, and tickets in releases by ID and title, also in lists that are not open. A release that matches shows all its tickets, otherwise only the matching ones show. The backlog is not searched. The status picker narrows the list to planned, released or overdue releases. Both stay in the address (`?q=`, `?state=`), and the bulk move still offers every release, so a ticket you found can go to a release the filter hides.
- **When something fails to load**, the release, the search or the page says so and offers **Retry**. Tickets loaded earlier stay listed as maybe out of date, and counts that could not be loaded read `Count unknown`.

The task panel shows a ticket's releases and sets them, and on the Tasks page a row's actions menu and the bulk actions add tickets to a release. Pages update their list of releases when one is created, changed or deleted elsewhere.

## Automation

Rules can check, change and react to releases:

- condition `release:` on the ticket as it is now: a value as in the search term above, `@next` (the first planned release in version order), `@planned` or `@released` (in a release in that state), or `{ exists: false }` (in no release), `{ in: [...] }`, `{ version: '>=0.15' }`.
- action `add: { release: <release or @next> }` and `remove: { release: <release> }`.
- event `release_changed`, when a ticket's releases change.
- template value `${{ticket.releases[*]}}`.

```yaml
automation:
  rules:
    - name: Done work goes into the next release
      when: { status: Done, release: { exists: false } }
      on:
        updated:
          add: { release: '@next' }
```

See [Automation](./automation.md).
