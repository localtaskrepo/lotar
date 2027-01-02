# lotar serve

Start the local web app. It serves the web UI that is built into the `lotar` binary, plus a REST API and a live event stream (SSE) for scripts and other tools. It reads and writes the same task files as the CLI.


## Usage

```bash
lotar serve [OPTIONS]
```

## Examples

```bash
# Start server; prefers the built-in default port 8080 and, when nothing
# configured a port anywhere, moves to an OS-assigned port if 8080 is busy
lotar serve

# Pin a specific port via the environment (never falls back)
LOTAR_PORT=3000 lotar serve

# Start on custom port
lotar serve --port=3000

# Start with specific host binding
lotar serve --host=0.0.0.0 --port=8080

# Open browser automatically
lotar serve --open

# Custom tasks directory
lotar serve --tasks-dir=/custom/path --port=8080

# Environment variable usage
export LOTAR_TASKS_DIR=/project/tasks
lotar serve  # Uses environment-configured directory

# Custom web UI
lotar serve --web-ui-path=/path/to/custom/ui

# Force embedded UI (useful for testing)
lotar serve --web-ui-embedded
```

## Options

- `-p <PORT>`, `--port <PORT>` - Port to bind server to. When the flag (or a bare positional port) is omitted, the port is resolved in the documented order: `--config server.port=...`, then `LOTAR_PORT`/`LOTAR_SERVER_PORT`, then the config file's `server.port` (`~/.lotar`, then `.tasks/config.yml`; in a folder a hub serves, `.tasks/config.yml`, then the instance's, then `~/.lotar`; in a folder that only names an `instance`, `.tasks/config.yml`, then `~/.lotar`), then the built-in default `8080`; `--port` beats everything. Each layer's request is honored exactly — including a request for `8080` itself — and config-set ports are validated to 1–65535 by the existing `--config` validation, so an OS-assigned port via config uses the file spelling (`server.port: 0`) or `--port 0`. Pass `0` to bind an OS-assigned ephemeral port; the startup banner then reports the actual bound port. `serve` is the deliberate exception where `-p` means the port; for every other command — and before the `serve` subcommand itself (`lotar -p web serve`) — `-p` remains the short form of the global `--project` option.
- `--host <HOST>` - Host address to bind to (default: localhost). `localhost` listens on both 127.0.0.1 and ::1 with the same port, and the port counts as busy if either address is taken. Binding to anything other than a loopback address prints a warning: the API has no authentication.
- `--allow-host <NAME>` - Extra host name the server answers to (repeatable; `LOTAR_ALLOWED_HOSTS` takes a comma-separated list). See [Host checks](#host-checks).
- `--open` - Automatically open browser after starting server
- `--web-ui-path <PATH>` - Path to a directory containing custom web UI assets. When set and the directory exists, files are served from here first, falling back to the bundled UI if not found. When omitted, the `web_ui_path` that `lotar config show` prints applies: `--config web_ui_path=...`, then `LOTAR_WEB_UI_PATH`, then the tasks folder's config, then the home config.
- `--web-ui-embedded` - Force serving only the embedded/bundled UI assets, ignoring any custom web UI path. Useful for CI testing to ensure the bundled UI works correctly.
- `--exit-on-upgrade` - Stop (exit status 0) when the `lotar` binary is replaced, for example by `brew upgrade`, so a service manager starts the new version. It first waits, for at most 90 minutes by default, until a merge that runs its checks has [finished](agent.md#jobs-whose-process-died), serving as usual meanwhile, then [finishes the requests it accepted](#stopping-the-server). Its started agent jobs keep running, and the restarted server [takes them over](agent.md#jobs-whose-process-died); a job it held for a free slot goes to the agent queue. Use it only when something restarts the server; see [Run as a service](#run-as-a-service).
- `--format <FORMAT>` - Output format: text or json
- `--verbose` - Enable verbose output
- `--tasks-dir <PATH>` - Override tasks directory resolution

Assets are served with compression: clients that send `Accept-Encoding: gzip` receive pre-compressed variants (~70% smaller transfer), and content-hashed asset files carry `Cache-Control: immutable` so repeat visits load from browser cache. The HTML entry points always revalidate (`no-cache`). JSON API responses of 1 KB or more are gzip-compressed for the same clients, and say `Vary: Accept-Encoding`.

> Tip: the server serves every project—project defaults are resolved per request inside the REST handlers—so `lotar serve --project` fails with that hint, and `-p` before the command (`lotar -p web serve`) only changes the CLI project context, not the server port.

### Readiness and bind semantics

The `Host:`/`Port:`/`URL:`/`Build:` banner is printed only after a bind attempt succeeds, and `--port 0` advertisements always show the actual bound port. Automated clients can treat that banner as the readiness signal: when no attempted bind succeeds — a busy port that was explicitly configured (including a request for `8080` itself), or any other bind error such as permissions or an unknown host — the command prints the bind error, exits with a non-zero status, and never prints the banner. The single exception is the implicit default: when nothing configured a port and the built-in `8080` is busy, the server binds an OS-assigned port instead and the banner reports that actual port (see [Default-port fallback](#default-port-fallback) below). This is the contract the smoke harness relies on (see `smoke/helpers/server.ts`). The `Build:` line names the running build and when it started serving (`   Build: lotar 0.17.0-next.3, serving since 2026-12-16T09:00:00Z`), so a service log shows which build each start ran and when.

#### Default-port fallback

Exactly one case does not fail on a busy port: when **no** source configured a port — no `--port`/`-p`/positional, no `--config server.port=...`, no `LOTAR_PORT`/`LOTAR_SERVER_PORT`, and no `server.port` in the config files — the built-in default `8080` is preferred, and if it is already in use on the bind host the server binds an OS-assigned port on the same host instead. The command then prints a warning naming the preferred default and the actual port (`Default port 8080 is already in use on <host>; serving on port <N> instead`), the `Port:`/`URL:` banner reports the actual port, and `--open` uses it. Any explicitly configured port is strict: `--port 8080`, `--config server.port=8080`, `LOTAR_PORT=8080`, or a config file setting `server.port: 8080` all fail fast with the usual bind error instead of moving, because the requester asked for that exact port. Bind failures for other reasons (permissions, unknown host) never trigger the fallback. The `URL:` line always stays plain text for scripts; the `Port:` line is the only banner line that may be styled (bold on an interactive terminal, and bold yellow when the fallback moved the port; `NO_COLOR`, JSON output, and piped streams always stay plain).

## Environment Variables
- `LOTAR_PORT`, `LOTAR_SERVER_PORT` - Serve port when `--port` is omitted (`LOTAR_PORT` wins if both are set; `--config server.port` and `--port` outrank them). Locks the server to that exact port: no fallback when it is busy, and an invalid value aborts the command before binding. Resolved through the config precedence chain (see [precedence](precedence.md)).
- `LOTAR_TASKS_DIR` - Default tasks directory location
- `LOTAR_WEB_UI_PATH` - Path to custom web UI assets directory (`--web-ui-path` and `--config web_ui_path` outrank it)
- `LOTAR_WEB_UI_EMBEDDED` - When set to `1`, force embedded UI only (same as `--web-ui-embedded`)
- `LOTAR_SERVE_EXIT_ON_UPGRADE` - When set to `1`, same as `--exit-on-upgrade`
- `LOTAR_SSE_DEBOUNCE_MS` - Default debounce window for `/api/events` (overridden by the `debounce_ms` query parameter).
- `LOTAR_SSE_READY` / `LOTAR_TEST_FAST_IO` - Testing hooks that control synthetic readiness events and heartbeat cadence.
- `LOTAR_ENABLE_POLL_WATCH=1` - Also check the tasks folder for changes on a timer (every 200 ms; change it with `LOTAR_POLL_WATCH_INTERVAL_MS`). Use it when the browser misses changes made outside the server, for example in Docker or on a network drive.

### Web Interface
- **Task Dashboard** - Overview panes powered by the `/api/tasks/list` endpoint.
- **Task Management** - Creation, editing, effort/status changes, and comments go through the REST API and follow the same rules as the CLI. In **Bulk select** mode, the bulk actions menu assigns or unassigns the selected tasks, adds them to or removes them from a sprint, deletes them, or (**Set field…**) sets one declared custom field to a value on all of them, or clears it when the value is empty; their other custom fields stay as they are. A version field's value is checked as in the task panel.
- **Project Views** - Per-project filters share logic with CLI list filters; preferences are stored client-side (see `docs/help/preferences.md`).
- **Boards** - Without a project selected, the board shows the tasks of every project: one column per status of any project, in the first project's order with other projects' extra statuses next to their configured neighbour (statuses differing only in case, spaces, `-` or `_` share a column). Hide or combine the columns you don't need in **Columns**; this layout is saved apart from each project's. **Group by** then also offers **Project**, one swimlane per project. A card can't go to a status its project doesn't have: while you drag it, those columns are dimmed and dashed, a drop there shows a message and changes nothing, and on a phone **Move to** disables them. Pick a project in the filter, or open `/boards?project=<PREFIX>`, for that project's own board with its statuses, layout, grouping and sort. Priority swimlanes display highest first by reversing the project's configured low-to-high priority sequence (the defaults display High, Medium, Low). Type swimlanes follow configured order. Unknown values follow alphabetically, and missing values appear last. Assignee swimlanes remain alphabetical with unassigned last. Values that differ only in letter case (`high`, `High`) share one swimlane, as in `lotar list` and `lotar stats`: a priority or type is named as the board's configured list spells it, any other value as the ticket changed last does. Versions stay apart. **Group by** also offers the custom fields set by [`ui.custom_fields_from`](config-reference.md) (by default the declared ones, then the ones the tasks use): one swimlane per value, a task whose field holds a list in the lane of each of its values, and tasks without a value in a last **(none)** lane. A version field's lanes are in version order (`0.9.1`, `0.12.4`, `1.0.0-rc.1`, `1.0.0`), other fields' alphabetically. **Parent** puts each card in its parent's lane, headed with the parent's ID and title: its own `parent` wins, else every task whose `children` lists it; a parent the filter hides is fetched for its title, and a card without a parent goes to **(none)**. Tasks whose statuses are not configured for that board remain visible in a presentation-only Other column, including assignee/priority/type swimlanes, with the same query membership and ordering as regular columns. Other paginates in the flat view; it is not a new workflow status or a drag/drop status target. Configured statuses named `Other` or `__other__` remain real workflow columns. Completion policy stays separate from board presentation. **Sort by** orders cards inside each column (last modified, created, priority in configured order, due date, effort, title, ID in natural order so `A-2` comes before `A-10`, assignee or type) with an ascending/descending toggle, saved per project in this browser. While the filter selects exactly one sprint, **Sprint order** shows cards in the manual order set on the Sprints page; sorting never changes task or sprint files. Each column shows its first 30 cards and a **Show N more…** button that adds 30; inside a swimlane each cell shows 10 at first. While a big board loads, it says how many tickets have arrived (`2,000 of 5,950 tickets`) and stays usable. Leaving the board and coming back (through the menu or the browser's Back button) keeps the filter, grouping, sort, collapsed swimlanes and status sections, and expanded columns; Back also returns to the previous scroll position. The **Columns** dialog orders, names, stacks, and hides status columns and sets per-column WIP limits and card rules; stacked statuses keep their own sections and drop targets (see [Preferences](preferences.md#board-columns)). **Fields** picks what each card shows, saved per project in this browser (`lotar.boardFields.columns::<PROJECT>`, without a suffix for the board of all projects). On the board of all projects, **Project** (on by default, only offered there) labels each card with its project's name, such as `Quarter Inch Studio`; **Relationships** (off by default) lists the IDs a card blocks, depends on, fixes or duplicates, its parent, children and related tasks, with Blocks highlighted. The Tasks list of all projects offers the same **Project** column, on by default and after the ID; it sorts by project prefix. On a phone the board shows one column at a time and the Tasks list shows rows instead of a table; see [Narrow screens](preferences.md#narrow-screens).
- **Consistent page headers** - Every page puts view options (such as Columns, Fields or the calendar's Sprint schedule), then Clear filters and Reload, at the right of the title row. Page controls and actions (search and filters, scope pickers, sorting, Export, + Sprint, Validate project, Stop all and similar) sit in the row below. On narrow screens the view-option buttons shrink to icons.
- **Unified Filters** - Tasks, Boards, Calendar, and Sprints share one search field for text and filter expressions. Press Enter to apply tokens such as `status:Todo` or `field:iteration="beta release"`; the separate Custom filters input is gone. The filter panel's **Custom field** picker lists every custom field (with a find box for long lists) and marks fields that already have a filter; picking one inserts an editable `field:name=` prefix into search, which then suggests known values. Quote names or values containing spaces (`field:"Release Stage"="beta group"`), and quote an entire literal such as `"code=sample"` when it should be searched as text rather than an assignment. Quoted field names always address actual custom fields, even reserved names (`field:"sprint"=inc-2`); unquoted aliases such as `field:priority=High` retain their built-in routing. Unknown `key:value` terms remain text. Equality assignments replace that field's value, while multi-selection colon tokens add selections; explicit `q=...` replaces other free text in the same draft. Invalid explicit drafts show an inline error without replacing the currently applied filter.
- **Filter Panel** - Quick picks, view options, and labelled fields are grouped in a responsive inline panel. Tags and custom fields use the top search (`tags:ui` and `field:iteration=beta`) rather than separate text inputs. The x button clears search text or an unfinished draft, dismisses its errors, and returns focus to search; already-applied filter chips remain. Applied custom fields, tags, and task visibility are removable chips. Clear conditions keeps the selected project and current sort; Close filters or Escape returns focus to the Filters button. Existing saved filter objects remain supported, including custom values containing punctuation; sort preferences retain their separate owner.
- **Actions** - The plus button beside LoTaR opens New task from any view, carrying an explicit project context when available and otherwise leaving project choice to the editor. It is disabled while a task panel is already open, so it cannot reset an unfinished edit. The question-mark button before it counts the tickets that wait for you: in a status their project's [`issue.waiting_states`](config.md#waiting-states) lists and assigned to you, in every project; with no waiting statuses configured it isn't shown. It opens the board of every project filtered to you and those tickets (`/boards?assignee=@me&has=waiting`: each project's own waiting statuses apply, so the board shows exactly the counted tickets), updates as tickets change (the event stream sends the count, `waiting_for_you` in [SSE Events](./sse.md)), and shows no number when none wait or before the count arrives. The browser keeps the last waiting statuses, so the button is in place at once on the next page load; when the event stream fails, or sends no count within 3 seconds, the button reads it once from `GET /api/waiting-for-you`, so it still shows and opens the board. Mobile toolbars use compact icons for filtering, export, columns/fields, and bulk selection, with accessible names, titles, pressed state, and a compact selection count; desktop labels remain visible.
- **Keyboard shortcuts and command palette** - Press **Ctrl+K** (**⌘K** on a Mac), or the search button next to **+ Task**, to open the command palette: type to jump to any page, run an action (new task, activity, theme, shortcut list), or find a task by ID or title and open it. With the search empty it lists your recently opened tasks. While a task is open it offers that task's actions (set status or priority, assign to me, switch between the side panel and the large view, copy its ID or a link), and on pages with a search bar it offers quick filters (my tasks, overdue, due in the next 7 days, unassigned, changed in the last 7 days, clear filters) and switching project. Arrow keys move, Enter runs, Esc closes. Outside text fields, single keys work too: `c` new task, `/` focus the page search, `?` list every shortcut, `j` and `k` to move through the Tasks list or a board (Enter opens the selected task), and `g` followed by a letter to change pages (`g t` Tasks, `g s` Sprints, `g b` Boards, `g c` Calendar, `g d` Dependencies, `g i` Insights, `g a` Agents, `g u` Automations, `g y` Sync, `g n` Scan, `g o` Config, `g p` Preferences). Single-key shortcuts can be turned off in [Preferences](preferences.md#keyboard); the palette shortcut always works.
- **Search text** - Plain words in the search box must all match, in any order; quote a phrase (`"login redirect"`), exclude with `-word`, limit a term to one field (`title:login`, `comment:safari`), or use a regular expression (`/fix(es|ed)? #\d+/`); small typos are forgiven in words that no searched task contains. The full rules are in [search text](list.md#search-text). While searching, **Best match** on the Tasks page orders results by relevance; turning it off, clicking a column header or clearing the search returns to the saved sort.
- **Search & Filtering** - Advanced filtering mirrors `lotar list` options (`assignee`, `tags`, `status`, unified filters, etc.). The toolbar search box also accepts `key:value` tokens (`status:todo priority:high sprint:2 tag:ci "multi word"`); plain words stay free-text, unknown tokens pass through as custom field filters, and suggestions appear as you type (arrow keys + Enter or Tab to apply).
- **Themes and branding** - Skins with light and dark versions and, for most, colour palettes: Classic (LoTaR, Ocean, Forest, Ember, Violet, Rose), High contrast, and playful skins that also change fonts, corners, backgrounds and effects (Terminal, Matrix, Synthwave, Blueprint, Paper, Retro, Candy). Everyone picks their own theme and light/dark mode in Preferences, where the configured theme (`ui.theme` from their own `~/.lotar`, else the repository) is tagged **Configured**. Config → Appearance sets the repository default theme, a skin file of your own (`ui.theme_file`, theme variables only), a name, logo (with an optional dark-mode version) and browser tab icon, as repository-relative paths or uploads stored in `.tasks/@branding/` (see `ui.*` in the [config reference](config-reference.md)).
- **Attachments** - Attach files in the task panel with **Attach**, by dropping them on the panel, or by pasting a screenshot. Pasting into the description also inserts an inline link (`![name](attachment:<stored name>)`, shown as the picture). JPEG, PNG and WebP photos lose their location, camera and other personal metadata on upload, without re-encoding; orientation and colour profiles stay. Images and videos appear as a gallery: click one to open the viewer (images, video, audio, PDF and text files; arrow keys step through, Esc closes; Cmd/Ctrl-click still opens a new tab). The first image is the card cover; use the star on another image to make it the cover, or drag tiles and chips (or press Alt+Arrow on one) to reorder. Removing a file can be undone for a few seconds before it is sent. Boards, the list's Attachments column and calendar hover cards show previews; the server makes small previews of large images on demand and keeps them in memory only, dropping ones nobody has looked at for an hour. Search `has:image`, `has:attachment` or `has:link` to find tasks that carry them, and `has:tag` for tasks with any tag. HEIC photos preview only in Safari; other browsers offer a download.
- **Move to another project** - Choose another project in an existing task's project field (or run **Move to another project…** from the command palette) to move it. A dialog shows the new ID and lets you pick the status, type and priority from the target project's own values. The old ID keeps working: links, bookmarks and URLs open the task under its new ID.
- **Large task view** - The button next to Close in the task panel switches between the side panel and a large centered view that shows the task on the left and its properties, people, tags, sprints and custom fields in a right column that scrolls on its own. Preferences choose which view existing and new tasks open in (see [Preferences](preferences.md#task-panel)).
- **Assignee picker** - Assignee and reporter in the task panel, the Assign dialog of the task list, the Run agent dialog and person values in the automation rule editor share one searchable picker. It lists Unassigned, your recent picks (up to 4, stored in this browser as `lotar.assigneePicker.recent`), you, the project's people, then the agent profiles grouped by role: the profile name up to its first `-`, so `fix`, `fix-codex` and `fix-light` sit under **fix**, base profile first. Each agent shows its runner, model, effort and provider, and its description (`agents.<name>.description`, when set) under the name. Every word you type must match a name, runner, model, effort, provider or description, and Enter takes the first match; a name nobody has is offered as **Assign to “name”**. Arrow keys and Page Up/Down move (Home and End too while the search is empty), Escape closes only the picker. The Run agent dialog lists agents only; the rule editor adds the special values (`@reporter`, `@least_busy`, `@agent` and so on). On phones it opens as a sheet from the bottom.
- **Timeline** - The task panel's Timeline tab lists everything that happened on the task, newest first: field changes, comments, commits of the task file and agent runs. An agent run shows its profile, runner, model, status, how long it ran, its cost and its summary; **Show thread** loads what the agent said and did, and follows it live while the job runs. Runs of earlier server sessions come from the saved job logs, so they survive a restart. The same timeline is `lotar task timeline` and the MCP tool `task_timeline`.
- **Comments and Timeline filters** - Chips above the Comments tab show or hide each author's comments (click **automation** to hide automation's). The Timeline tab has chips by kind (Changes, Comments, Commits, Agent runs), by changed field (Status, Assignee, Tags, Other) and by author. Each tab says how many entries are hidden and offers **Show all**. Your choice is kept in this browser for every task (`lotar.preferences.taskPanel.commentFilter` and `lotar.preferences.taskPanel.timelineFilter`).
- **Edits from elsewhere** - An open task panel picks up changes made by the CLI, agents, automations or another tab. Fields you have not touched update; a field you are editing that changed elsewhere shows a notice that lets you reload the other value or keep yours. Saves are refused if the task changed since the panel last saw it, so a save never overwrites a change it has not seen: the panel takes the newer task, sends your other edits again, and asks about the clashing field.
- **Task references** - Task IDs written in descriptions, comments and agent messages (`See DEV-12`) become links: hover or focus one to see that task's card with all its fields, including custom fields, and click to open it (Cmd/Ctrl-click opens it in a new tab). Only IDs of existing projects are linked, so text like `UTF-8` stays plain; IDs inside code, code blocks and existing links are left alone.
- **File references** - Repository files named in descriptions, comments and agent messages become links: paths in text or inline code (`docs/help/serve.md`, `src/main.rs:42`, `src/main.rs#L10-L20`), absolute paths inside the repository, markdown links to relative paths, and a bare name such as `api_types.rs` when exactly one file in the repository has it. Only existing files are linked. A markdown link that names a heading (`docs/help/serve.md#usage`) opens the file at the top; a file whose own name contains the `#` wins. A click opens a read-only viewer over the page: markdown renders (Source shows the text), code and config files are highlighted with line numbers, a referenced line or range is highlighted and scrolled to, and images show. Click a line number to point the link at that line, Shift-click to select a range. The open file is in the address (`?file=src/main.rs:42&fileProject=DEV`, the project whose repository holds it), so a reload or a shared link shows it again and Back closes it. The `file` and `code` references in the References tab open the same viewer. Only files git would track are readable: ignored files such as `.env`, anything in `.git` and anything outside the repository stay out, and files over 2 MiB are not shown.
- **Details on hover** - A number or short label whose parts the page already has shows them in a card: hover, focus or tap it, and Escape closes it. Most are underlined with dots: a swimlane's count (tickets per status), a card's or row's child progress (children per status, and the open ones), a card's **+N** related tickets and its attachments, a sprint's, the backlog's and a release's count (tickets per status), and a sprint's capacity (estimated effort against it). In Insights the tiles and bars of open work show their count per status (**Open work by Status** per priority), **Completed** per type, and **On time** the late tasks and those without a due date. Statuses that differ only in letter case (`inprogress`, `InProgress`) count as one in the cards of children, sprints, the backlog and releases, named as the ticket's project configures it. A count that one status covers stays plain.
- **Insights** - Metrics for every role, computed by the server from the filtered tasks' history in the browser's time zone (no git access needed; the page loads the numbers, not every task, and refreshes when tasks change), for a chosen period (last 7/30/90 days, 6 or 12 months, all time, or a custom date range) compared with the period before. Views: **Overview** (open, completed, won't do with its share of closed work, created, net flow (created minus completed, also per period in the table), lead time, overdue, on-time rate, created vs completed, open work over time, what needs attention, open work grouped by status, priority, type, assignee or tag), **Delivery** (throughput per week with a split by type, priority, who completed it, current assignee or project, work in progress, waiting work with its median wait and the longest waiting tasks, cycle and lead time with percentiles, flow efficiency (time in active statuses over lead time), cycle time distribution, time in each status averaged over the tasks that passed through it, aging work), **Team** (a sortable workload table with each person's work in progress, waiting work and oldest work in progress, the work each completed, who completed work (agents, automation or people), and activity per person; agents, automation and `@` queues are marked, listed after the people and left out of the people counts; names that differ only in letter case are one person, as are such spellings of a tag, status, priority or type on every view, see [stats](stats.md#tags)), **Planning** (due date outlook, upcoming deadlines, estimates, time to clear open work at the current pace (waiting work left out), scope by tag, investment mix), **Quality** (bugs reported vs fixed, open bugs over time, time to fix, reopened work and the reopen rate of closed work, open bugs by priority and age; a task is a bug when its project's [`issue.bug_types`](config.md#bug-types) lists its type, without that setting when its type is `Bug`), **Agents** (what lotar's agent jobs cost: cost, tokens or jobs per period split by project, profile, provider, model, round, sprint or release; cost, jobs and review → fix rounds per ticket done in the period; failure, takeover, stall and usage-limit pause rates; the cached share of input; time queued against time running; read from the [usage history](agent.md#usage-history), so the status and tag filters don't apply) and **My work** (your own open, overdue, due within 7 days from today, and completed tasks). Due dates are bucketed by the browser's day. Definitions: a status is *waiting* when its project's [`issue.waiting_states` or `issue.blocked_states`](config.md#waiting-states) lists it; work *starts* at its first move into an *active* status (neither the project's starting status, nor waiting, nor done), or at creation when it was created in one; it is *completed* when it last entered a done status (moving between done statuses keeps the first date, reopening resets it; the open work and open bugs charts still show a reopened task as closed for the days it was done), and *completed by* whoever made that move; work closed as won't do (in a done status that its project's [`issue.wont_do_states`](config.md#wont-do-states) lists) is counted apart and left out of completed work and its durations; cycle time runs from start to completion and lead time from creation to completion; 85th-percentile figures need at least five completed tasks. Partial periods at either end of a chart are drawn lighter. Every chart has a table view, counts and rows open the matching tasks (open-work counts open the list with `has:open`, the waiting count with `has:on_hold,open`, so each project's own statuses apply), and the view and period are kept in the URL and in this browser.
- **Personalization** - Preferences view interacts solely with browser storage; no server-side config is modified.
- **Automations** - The Automations page lists rules as plain sentences with an on/off switch and **Run now** for manual rules (preview first, then run). The rule editor is one screen: **When** (triggers, including *Manually / cron*), **If** (conditions with your project's values) and **Then** (actions per trigger), with an **Insert value** menu and `${{` suggestions for placeholders, a preview on a real task, **Try it** to simulate the unsaved rule, and ready-made examples. See [Automation](automation.md).
- **Accessible Dialogs** - Configuration, scan confirmation, automation-rule editing, sync-remote editing, and agent stop-all use the shared dialog controls. Dialogs have named titles, keep keyboard focus inside with Tab/Shift+Tab (a button in a toast, such as **Undo** after removing an attachment, is one more stop), lock background interaction and scrolling, and restore focus on close. Escape or a backdrop click dismisses only the topmost dialog; in-flight forms block dismissal until their request settles. Long dialogs scroll within the viewport on desktop and mobile.
- **Safe Confirmations** - Scan and agent stop-all confirmations initially focus Cancel. Cancel, Escape, and backdrop dismissal do not start the operation; agent stop-all requires its explicit confirmation button instead of a native browser popup. The scan confirmation opt-out preference remains available; unavailable storage defaults to showing confirmation, and a denied preference write does not block an explicitly approved scan.

### API Endpoints
- `POST /api/tasks/add` - Create new task (body: TaskCreate; supports `@me` for people fields; auto-set reporter if enabled; accepts atomic initial `status`, `custom_fields` map, and `acceptance_criteria`, all validated against the target project's config)
- `GET /api/tasks/list` - List tasks
	- Query params:
		- `project` (prefix)
		- `status` (CSV; validated against config)
		- `priority` (CSV; validated against config)
		- `type` (CSV; validated against config)
		- `assignee` (supports `@me` to filter to current user)
		- `tags` (CSV)
		- `q` (free-text search)
		- `deletion=active|deleted|all` (default `active`; invalid/blank values return HTTP 400)
		- `include=history` (keep each row's history and add `comment_activity`, each comment's date and author; other values return HTTP 400)
		- `ids` (CSV of up to 100 task IDs: only those, with `positions` in the full order)
	- Notes:
		- Rows leave out `description`, `comments` and `history` and carry `comment_count`, `history_count`, `open_question` and `status_since`; `GET /api/tasks/get` returns the whole task
		- Invalid values for `status`, `priority`, or `type` return HTTP 400
		- Any additional query key is treated as a property filter. Declared custom fields can be used directly (e.g., `?sprint=W35`). Multiple values allowed via CSV; matching is case- and separator-insensitive.
- `GET /api/tasks/get?id=...` - Get task by id (deleted tasks are hidden; opt in with `include_deleted=true`)
- `GET /api/tasks/values[?project=PREFIX]` - Distinct people (assignees, reporters), tags and string or number custom field values of the project's active tasks, sorted; all projects without `project`; the task panel's suggestions
- `POST /api/tasks/update` - Update task (body: TaskUpdateRequest: flat fields with `id` + optional properties; supports `@me` for reporter/assignee; `status`/`priority`/`type` are validated against the task's project config, `null` clears clearable fields, and list/map patches replace the whole value; an optional `expected_modified`, the `modified` value you loaded, makes the update fail with 409 `CONFLICT` and write nothing if the task changed since; an optional `keep_assignee: true` with `assignee` keeps the automation rules this change fires from setting another assignee)
- `POST /api/tasks/delete` - Soft-delete task (body: { id, hard?: bool }); hard deletion retains attachment blobs and returns warnings listing attachments and incoming task relationships
- `POST /api/tasks/restore` - Restore a soft-deleted task (body: { id }); delete/restore do not change `modified`
- List/export accept `deletion=active|deleted|all` (default `active`); deleted tasks retain their workflow status and are excluded from normal statistics
- `GET /api/projects/list` - List projects
- `GET /api/projects/stats?project=PREFIX` - Project stats
- `GET /api/whoami` - Resolve the identity that auto-populates reporter/assignee fields.
- `GET /api/capabilities` - This server's [capabilities](#capabilities): which agent runners, efforts and agent features it has.
- `GET /api/status` - This instance's [status feed](#status-feed): running jobs, agent queue, waiting tickets and their count by assignee, configured hosts, this machine's gates, 24-hour job and question counts, a queue stall, and runaway agent work.
- Sprint endpoints (`/api/sprints/*`) expose creation, listing, metrics, and cleanup flows (see `docs/help/sprints.md` for the full matrix).
- Release endpoints (`/api/releases/*`) create, list, fill and release releases (see [Releases](./releases.md)).

### Real-time Updates
- Server-Sent Events (SSE)
	- `GET /api/events` — stream of task, sprint, release, config, project, sync, automation and agent job events and the count of tickets waiting for you; the full list of kinds is in [SSE Events](./sse.md).
	- Optional query params:
		- `debounce_ms` — debounce window in ms (default 100; env fallback `LOTAR_SSE_DEBOUNCE_MS`)
		- `kinds` — CSV list of event kinds to include
		- `project` — project prefix filter
	- Behavior & reliability:
		- Sends `retry: 1000` on connect to advise client reconnection delay
		- Emits `:heartbeat` comments periodically when idle to keep connections alive
		- A filesystem watcher monitors `.tasks/**` and emits `project_changed` events whenever YAML files are added/modified/removed, ensuring the UI refreshes even when tasks are edited outside the browser.
	- Testing aids: set `LOTAR_SSE_READY=1` and pass `?ready=1` to receive a one-time `ready` event when the connection is established (used by the smoke suite).

### Hub

Run one web server across several repositories while each repository keeps its own tasks folder. In the server folder's `config.yml` or in `~/.lotar`, register the paths and select which repos to serve.

```yaml
repos:
  design: ../design
  docs: ../docs/.tasks
server:
  serve: [design, docs]
```

Paths follow the [repo registry rules](config-reference.md). `serve: all` selects every registered repo. The server always includes its own tasks folder. The server folder's value takes precedence over the home value, and `serve: []` disables the hub. For one run, `lotar --config server.serve=all serve` outranks both, and `--config 'repos={design: ../design}'` adds registrations. Restart after changing the selection.

The server folder is the instance: its `.tasks/config.yml` holds the instance's settings (`server.*`, `repos`, `agents`, `agent.*`) and the defaults its repositories share, and its `.tasks/automation.yml` holds the [shared rules](automation.md#shared-rules-of-a-hub). Keep them there rather than in `~/.lotar`; `lotar config validate` warns about each instance setting it finds in the home config (`server.serve`, `server.port`, `server.public_url`, `agents`, `agent.merge`, `agent.worktree.max_parallel_jobs`, `agent.provider_gate`, `agent.provider_health`, `agent.anomaly`, `agent.memory_gate`, `agent.disk_gate`, `agent.stall`, `agent.job_history`). A served repository, and the server folder itself, resolve the instance's config below their own [global config](precedence.md#configuration-precedence) and above home, and `lotar config show --explain` labels those values `instance`. Repos the instance registers are known to every served repository, with a relative path counted from the server folder's repository.

The server, its queue workers, agent jobs and `run` actions find the instance through `LOTAR_INSTANCE_DIR`, which the server sets for the processes it starts. A `lotar` command in a shell, or `lotar mcp`, finds it the same way when the variable is set, else from the record the server leaves for each folder it serves (`instance-<hash>.json` beside the [agent queue](agent.md), see [Writes through the instance](#writes-through-the-instance)). The record stays after the server stops, so a served folder's config, `lotar config show --explain`, `lotar automation simulate` and `lotar automation run` use the instance's settings and [shared rules](automation.md#shared-rules-of-a-hub) also while it is down. The record only names the server folder: its `server.serve` must still list the folder, else the folder resolves alone. A server started with `--config` for `server.serve` or `repos` records the folders it served instead, which count until it next starts. A hub's own `server.serve` names repos its own config or the home config registers, and those of a hub that serves it when `LOTAR_INSTANCE_DIR` names that hub at start (never one found only from a record); the record keeps that hub, so a shell checking the record later resolves the same names against the current configs. A folder no hub has served since the queue directory was last cleared (a fresh machine, a cleared cache) has no record: start the hub once, or set `LOTAR_INSTANCE_DIR=<server folder>/.tasks`.

#### A folder the hub doesn't serve

A repository with its own `lotar serve`, or none, can still take the instance's settings: `instance: <path>` in its own `.tasks/config.yml` names the instance's repository or tasks folder (`~/` is the home folder, a relative path starts at the repository holding this tasks folder).

```yaml
# .tasks/config.yml of a repository with its own server
instance: ~/Development/hub
```

The folder then resolves the instance's `config.yml` below its own and above home, as a served folder does: its server, queue worker, agent jobs, `lotar agent run` and every shell command read the instance's `agents`, `agent.provider_gate`, `agent.provider_health`, `agent.disk_gate` and other settings from there, and `lotar config show --explain` labels them `instance`, each agent profile included. It doesn't take the settings that describe the instance's own repository and server: `agent.merge`, `server.port`, `server.public_url` and `server.serve` come from the folder's own config or home, so a merge job runs the folder's checks and ticket links point at its own server. The setting lives in the folder's file so every process finds it without `LOTAR_INSTANCE_DIR`; an inherited `LOTAR_INSTANCE_DIR` never adds an instance to a folder it doesn't serve. Its commands need the instance [trusted](trust.md) too, since its agent profiles run there.

The folder stays separate: the instance doesn't serve it, its writes don't go through the instance's server, the instance's [shared rules](automation.md#shared-rules-of-a-hub) don't apply to it, and its own server doesn't serve the instance's folders (`server.serve: all` covers only the repos it and home register). Only the folder's own `.tasks/config.yml` counts: `instance` in home or in the instance's file adds nothing. A hub that serves the folder wins over the setting. A path with no tasks folder adds no layer, so home stays above the repository; `lotar config validate` warns about it. Once every folder that needs them names the instance, the other instance settings can leave the home config for the instance's. `agent.merge`, `server.port`, `server.public_url` and `server.serve` don't apply there, so `lotar config validate` in such a folder tells it to move them from the home config to the folder's own `.tasks/config.yml` instead.

The hub combines task and project lists. A project's prefix identifies its folder, which supplies that project's configuration. File names in a ticket open from that ticket's repository: the file viewer's address carries its project (`?file=guide.md&fileProject=DESIGN`). Ticket links in task responses use the server's configured `public_url`. Look up a ticket by its full ID or specify its project. If a selected folder is missing or two folders hold the same prefix, startup fails with a diagnostic. The hub notices new projects while running. If a collision appears later, hub API requests return a conflict until it is resolved.

Without a project picked, the Config and Automations pages show the server folder's global settings and rules and name that folder; pick a project for the settings and rules in its own repository. The Scan page needs a project and scans that project's repository.

The Dependencies page without a project shows and validates the relationships of every served folder, as `GET /api/relationships/graph` and `GET /api/relationships/check` do; if one folder can't be read, they fail with an error that names it. With a project or ticket they read the folder that holds it. A repair changes one folder: **Fix** on a problem repairs it in its ticket's project, and **Fix relationships** asks you to pick a project first.

A change goes to the folder that holds its ticket or project: creating, editing, commenting, attaching, linking, archiving and deleting a served folder's ticket write in that repository, with its states, locks, history, attachments, [automation rules](automation.md) and [trust](trust.md). A request whose tickets or projects span several folders, such as moving a ticket into another folder's project, is refused with `400 CROSS_FOLDER`. A relationship is written in its source ticket's folder only: a target in another repo is stored there as `<repo>:<ID>` (see [Tasks in another repo](task.md#tasks-in-another-repo)). A change that names no ticket or project goes to the server folder; an unscoped relationship repair (`POST /api/relationships/repair`, as `task relationships repair --apply` without `--project` sends it) applies to every project of a folder and names that folder in `?folder=<its .tasks path>`, also while it has no project; a path the server doesn't serve is refused with `400`. Sprint and release changes go to the server folder's records, or to the folder `?folder=` names, as `lotar sprint` and `lotar release` in a served folder send them; a ticket of another folder is refused the same way, and a sprint `query` skips the tickets of other folders it matches. Other writes, a repair that names a project included, ignore `?folder=`.

Releases, sprints and sync reports of every served folder are listed together. Their IDs repeat between folders, so on a hub each carries its `folder` (the `.tasks` path), and the release and sprint lists name every folder with its projects under `folders`. `?folder=` reads one folder's, `?project=` those of the folder that holds the project; a release or sprint asked for without either comes from the first folder that holds it, the server folder first, and `GET /api/sprints/velocity` covers the server folder. The Releases and Sprints pages show the project of each, create one in the project you pick, and move a ticket only into a release or sprint of its own folder.

`GET /api/jobs` includes jobs and combined queue counts from every served folder. `data.queues` also contains each folder's queue, holds and counts, keyed by its registered name (`.` for the server folder). When several selected names resolve to the same folder, the first name alphabetically identifies it. Each job, queued entry and parked entry includes its project prefix when the ticket ID identifies one. Combined queue entries preserve the order within each folder's queue. The combined parallel limit is only present if all folders set one. If a queue cannot be read, the request returns an error naming the repository.

`GET /api/events` streams task and job changes from the served folders, including when filtered by project.

Closing a ticket fires the [`unblocked` event](automation.md#when-prerequisites-are-done) on tickets in the other served folders that wait for it (`depends_on: [design:DESIGN-4]`), with that folder's rules, as it does in the ticket's own folder.

Agent jobs started on a served folder's ticket run in that repository, in its worktree when the folder enables worktrees, and write their logs to its `@agent-logs`. A merge job lands the branch in that repository's main checkout, with its `agent.merge` settings, and amends that folder's pending ticket changes into the merged commit while it is unpushed; the server's own repository stays untouched. Cancelling, messaging or answering a job acts in the folder whose log holds it. Each folder keeps its own queue, but one queue worker runs them all, under the server folder's global `agent.worktree.max_parallel_jobs`; a folder's own global limit doesn't apply while it is served, and project limits still do. The server starts that worker at startup when a queue has waiting entries, and any `lotar` command that queues a job in a served folder starts it when it isn't running. It is a separate process: it keeps running jobs through a server restart or upgrade. A `lotar agent worker` for a served folder refuses to start while that worker runs, and a folder's own worker that ran before the server started joins it: it also runs every served folder's queue no other worker runs, and once it exits the shared worker takes its folders over. At startup and every 30 seconds the server recovers every served folder's orphaned jobs.

### Writes through the instance

A running `lotar serve` is the instance of every folder it serves. It records its address and folders beside the [agent queue](agent.md) (`instance-<hash>.json` in the queue directory), and a `lotar` command or `lotar mcp` server on a served folder sends its task changes to the instance's REST API instead of writing the files. A second `lotar serve` started on a served folder records itself for that folder and takes its writes while it runs; once it exits, the hub records the folder again within 30 seconds, without a restart. The instance's [automation rules](automation.md) then fire once, in the instance, and the web UI shows the change as a live event. The change keeps its author: the client sends the identity it resolves ([`default_reporter` and the detectors](precedence.md#identity-resolution-and-me)) in the `X-Lotar-Actor` header, and the instance makes it the comment's author and the history entry's actor for that request. An agent job's command also sends the job's [identity](agent.md#job-identity-and-limits) (`X-Lotar-Job-Identity`), which beats `X-Lotar-Actor`; a command a person types at a terminal sends a key that says so (`X-Lotar-Person`). A command an agent job runs also sends the job's `LOTAR_AGENT_JOB_ID`, `LOTAR_TICKET_ID` and `LOTAR_AUTOMATION_EVENT` (as `X-Lotar-Agent-Job-Id`, `X-Lotar-Ticket-Id` and `X-Lotar-Automation-Event`), so the instance treats its change as the job's, as it would in the command itself: a job's own automation `run` command applies at once ([job outcome](agent.md)), and a rule does not tell a job its own comment.

These go through the instance:

- CLI task changes: `add`, `status`, `priority`, `assignee`, `effort`, `due-date`, `edit` and their `--clear`, `comment` (a plain comment, `--question`, `--answer`, `--review`, and `--edit`, `--delete`, `--restore`), and `task delete`, `task restore`, `task archive`, `task unarchive` and `task move`.
- CLI sprint, release and relationship changes: `sprint create`, `update`, `start`, `close`, `delete`, `add`, `move`, `remove` and `order` (`start` and `close` as an update of the sprint's actual dates), `release create`, `update`, `delete`, `add`, `move`, `remove`, `release` and `reopen`, `task relationships add`, `remove` and `move`, and `task relationships repair --apply`.
- CLI reference changes: `task reference add` and `remove` for `link`, `file`, `code` and `attachment`, and `task reference add upload`. The command reads the uploaded files and sends their content, at most about 383 MiB in one command. In a linked git worktree that uses the [main checkout's tasks folder](precedence.md), `file` and `code` still name the worktree's files, and in the main checkout its own, also when the instance was started in a worktree: the command sends its checkout's path, and the instance accepts only a checkout of that repository.
- `agent cancel`: the instance cancels the job it runs, or removes it from the queue. It answers `{"job": ...}` with the whole job. A job that already ended is [refused](errors.md) with `job_ended`, which the command reports as how it ended, with exit code 0.
- MCP: `task_create`, `task_update`, `task_comment_add`, `task_comment_update`, `task_comment_delete`, `task_comment_restore`, `task_delete`, `task_restore`, `task_archive`, `task_unarchive`, `task_move`, `task_bulk_update`, `task_bulk_comment_add`, `sprint_create`, `sprint_update`, `sprint_delete`, `sprint_add`, `sprint_remove`, `sprint_reorder`, `release_create`, `release_update`, `release_delete`, `release_add`, `release_move`, `release_remove`, `release_release`, `release_reopen`, `relationship_mutate`, `relationship_repair`, `task_reference_add`, `task_reference_remove`, `task_bulk_reference_add`, `task_bulk_reference_remove`, `agent_run` and `agent_cancel`. Through the instance, `agent_run` starts the job there, with the instance's environment, and a usage hold queues it as the web UI does instead of refusing it.

These still write the files directly: `sprint cleanup-refs` and `normalize`, which have no REST route, `add --bundle` reports, `add` into a project that has no folder yet, dry runs, and `agent run`, which queues the job in the [agent queue](agent.md) the instance works through (with `--wait` or `--follow` it runs the job in the command, with its environment).

`--format json` prints the same either way, and an error the instance answers with reads as the command's own. With no running instance, or one that refuses the connection within half a second, the command writes the files itself, as without a server; `--verbose` says once which way the writes go, also when no instance serves the folder. The command connects to the instance directly, also where the environment sets a proxy (`HTTP_PROXY`). A request the instance received and failed is not written again locally, since that could apply it twice.

When the connection breaks after the request was sent (the server crashed, or stopped at [its limit](#stopping-the-server)), the command fails with `the instance at <url> didn't answer: <reason>. The change may or may not have been saved: check the ticket before sending it again`. `--format json` and the MCP tools carry the same message.

### Stopping the server

On SIGTERM, SIGINT (Ctrl+C) or SIGHUP, and on an upgrade exit (`--exit-on-upgrade`, once no merge runs its checks or [the wait for them](agent.md#jobs-whose-process-died) is over), the server:

1. Closes its port. A `lotar` command or MCP server that writes from then on writes the files itself, or goes through the next server once that listens.
2. Finishes and answers the requests it already accepted, including the automation rules they run, for at most 15 seconds after the stop. Open event streams (`/api/events`) and connections that sent no request don't hold it up.
3. Hands its agent jobs to the next `lotar` process, also those a rule started meanwhile: started ones to the next server's [takeover](agent.md#jobs-whose-process-died), waiting ones to the agent queue. This can wait longer than the 15 seconds for the agent queue's lock.

A request still open at the limit is cut off, and the server's log says how many were. A second signal ends the server at once, without finishing requests or handing jobs on. A service manager that waits less than 15 seconds before it kills the server, as `docker stop` does by default (10 seconds), cuts a slow request off earlier.

### Install as an app

The web interface can be installed, so it opens in its own window with its own icon: in Chrome and Edge with **Install** in the address bar or the menu, on Android with **Install app** or **Add to Home screen**, on an iPhone, iPad or Mac in Safari with Share, then **Add to Home Screen** or **Add to Dock**. The address has to be `https` or `localhost`. The app is the same page and needs the server; it stores nothing for use offline. Two servers installed on one device are two apps.

### Notifications

A browser or installed app that [turned notifications on](./preferences.md#notifications) hears from the server about what that device chose, such as a ticket that starts waiting for the server's user, on a [hub](#hub) in any folder it serves. [`notifications.waiting_filter`](./config.md#which-waiting-tickets-are-announced) limits which waiting tickets it announces. Anyone who can open the web interface can turn them on for their own device, and gets the server's user's notifications.

- The server sends them itself over Web Push, through the push service of each browser (Google, Apple, Mozilla or Microsoft), so it needs outgoing `https`. The ticket's ID and title are encrypted for the device; the push service sees only that something was sent.
- The first use makes a key pair for the server. It is kept with the devices, their choices, the followed tickets and what was already announced in `push.json`, readable only by you, in the `lotar` folder of your user data directory (`~/Library/Application Support` on macOS, `~/.local/share` on Linux) or in the folder [`LOTAR_PUSH_STATE_DIR`](./environment.md) names. Without the file every device has to turn notifications on again.
- A failed sync or automation rule, or a sync that ended with failed items, of another `lotar` process, such as an agent worker, and what a rule's [`notify`](./automation.md#phone-notifications) action says is kept in `push.json` until the server sends it, within about five seconds.
- A push service that fails is tried again three times within about six minutes. A device it reports as gone is removed.

### Capabilities

`GET /api/capabilities` says what this build of lotar can do, so a client shows only the features it has:

```json
{"data": {"agents": {"enabled": true, "runners": ["claude", "codex", "copilot", "gemini", "cursor", "amp", "droid", "opencode", "kilo", "antigravity", "t3", "command"], "runner_labels": {"claude": "Claude Code", "codex": "Codex"}, "efforts": ["low", "medium", "high", "xhigh", "max"], "kinds": [{"name": "release", "starts_first": true}, {"name": "fix", "starts_first": false}], "holds": [{"kind": "memory", "label": "Memory gate", "short_label": "Memory"}], "features": ["holds", "hosts", "t3", "transcript"]}}}
```

(`runner_labels`, `kinds` and `holds` are shortened here.)

- `agents.enabled`: whether the server runs agent jobs. The web UI shows its agent pages, settings and job details only then.
- `agents.runners`: the runners an agent profile can name that this build can run. `t3` is listed only when lotar was built with the T3 Code runner (cargo feature `t3`, on by default).
- `agents.runner_labels`: each of those runners as people know it, such as `Claude Code` for `claude`.
- `agents.efforts`: the reasoning efforts a profile's `effort` takes, lowest first.
- `agents.kinds`: the kinds of jobs lotar tells apart by the profile's name, in the order the queue starts them; `starts_first` marks those that finish started work and so start ahead of other jobs of the same priority.
- `agents.holds`: what can hold the queue's work back, as the Agents page names it: the `kind`, its `label` and a `short_label` for a narrow screen.
- `agents.features`: `holds` (the [memory and disk gates](agent.md#memory-gate)), `hosts` ([agent hosts](agent.md#agent-hosts)), `t3` (T3 Code threads) and `transcript` (job transcripts, `GET /api/jobs/transcript`), as this build has them.

The answer depends only on the build, not on the folder or its config.

### Status feed

`GET /api/status` returns one small document about this instance, for tools that show several instances side by side and link into each one's UI. It needs no extra configuration. Task events keep the waiting tickets and question counts current. The server reuses job data from unchanged log files and leaves out log messages, job summaries and question text.

```json
{ "data": {
  "version": 6,
  "instance": { "name": "lotar", "url": "https://lotar.example.com" },
  "generated_at": "2026-11-25T22:00:00Z",
  "running": [ { "job_id": "job-1", "ticket_id": "DEV-12", "title": "Fix the login", "profile": "fix", "runner": "t3",
                 "started_at": "2026-11-25T21:40:00Z", "job_url": "https://lotar.example.com/agents?job=job-1",
                 "ticket_url": "https://lotar.example.com/task/DEV-12" } ],
  "queue": { "count": 1, "held": true, "held_reason": "waiting for memory: ...",
             "entries": [ { "ticket_id": "DEV-14", "profile": "review", "queued_at": "2026-11-25T21:50:00Z",
                            "waits_for": "waiting for memory: ...", "ticket_url": "https://lotar.example.com/task/DEV-14" } ] },
  "waiting": [ { "ticket_id": "DEV-9", "title": "Pick a name", "status": "HelpNeeded", "assignee": "mallox",
                 "since": "2026-11-25T20:00:00Z", "ticket_url": "https://lotar.example.com/task/DEV-9" } ],
  "waiting_count": { "mallox": 1 },
  "jobs_24h": {
    "profiles": { "fix": { "finished": 0, "failed": 1, "cancelled": 0, "cost_usd": 0.25,
                           "runs_per_hour": [2,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0] } },
    "runs_by_ticket": { "DEV-12": 2 },
    "failed_jobs": [ { "ticket_id": "DEV-12", "profile": "fix", "finished_at": "2026-11-25T21:30:00Z",
                       "job_url": "https://lotar.example.com/agents?job=job-2" } ]
  },
  "hosts": [ { "name": "worker", "hours": "09:00-21:00", "timezone": "America/Los_Angeles",
               "on_demand": false, "within_hours": true, "reachable": true, "last_seen_at": "2026-11-25T21:59:30Z",
               "running_job_ids": ["job-1"] } ],
  "machine": {
    "load": { "enabled": true, "value": 17.6, "limit": 16, "holds": true, "detail": "load average 17.1 over 5 minutes on 8 cores, ..." },
    "memory": { "enabled": true, "value": 62, "limit": 30, "holds": false, "detail": "pressure normal, swap 2.0 of 8.0 GB" },
    "disk": { "enabled": true, "value": 210.4, "limit": 20, "holds": false, "detail": "free on the job worktrees' disk at /Volumes/Builds/jobs" },
    "allowance": { "jobs": 2, "why": "1-minute load 17.6 of 16, CPU 93% busy over 1 min", "adjusted_at": "2026-11-25T21:59:00Z" },
    "swap_percent": 25, "load_per_core": 2.1
  },
  "providers": [ { "provider": "claude", "running": 2, "failures": 0 },
                 { "provider": "codex", "running": 0, "failures": 1, "held_until": "2026-11-25T22:40:00Z" } ],
  "questions_24h": { "DEV-9": 2 },
  "stall": { "since": "2026-11-25T21:20:00Z", "minutes": 40, "running": 0, "threshold": 2, "queued": 3,
             "waits": [ { "waits_for": "the claude usage hold", "count": 2 }, { "waits_for": "starting", "count": 1 } ],
             "holds": [ { "provider": "claude", "until": "2026-11-26T02:00:00+00:00" } ],
             "checked_at": "2026-11-25T22:00:00Z" },
  "odd": [ { "kind": "profile_loop", "profile": "fix", "count": 12, "usual": 0.5,
             "text": "fix: 12 runs in the last hour, usually 0.5", "url": "https://lotar.example.com/agents?agent=fix" },
           { "kind": "ticket_jobs", "ticket_id": "DEV-12", "count": 7,
             "text": "DEV-12: 7 jobs in 24 h", "url": "https://lotar.example.com/agents?ticket=DEV-12" } ]
} }
```

- `version`: the format's version. New fields may be added; existing ones keep their meaning. Ignore fields you don't know.
- `instance.name`: `ui.name`, else the repository's folder name. `instance.url`: `server.public_url`, else `http://` and the request's `Host`. Every link starts with it.
- `running`: the jobs running now in any process, for every folder this server serves, oldest first; `profile` is the agent profile (empty for a bare runner) and `job_url` opens the job's log on the Agents page. `starting_since` is set while the job's agent session [hasn't started yet](agent.md#stalls-and-tickets-that-move-on), from when it began to start.
- `queue`: the waiting entries of every folder this server serves, folder by folder in start order, with what each waits for, then those a LoTaR process keeps in its memory. `count` is the `queue_stats.queued` of `GET /api/jobs`. When the local slots are full or memory or CPU holds new jobs, the feed reports that limit or hold without checking agent hosts. `lotar agent queue` also checks whether a job could start on a remote host. `held` is true while new jobs wait for memory, CPU or disk space, the queue is paused or the last queue worker stopped on an error, in every folder where work waits, and `held_reason` says why (several reasons joined by `; `, each once). A usage hold or a failed login of one provider doesn't hold the queue: the entries it holds say so in `waits_for`. `waiting`, `waiting_count`, `jobs_24h` and `questions_24h` cover the server's own folder.
- `waiting`: tickets in a status their project's [`issue.waiting_states` or `issue.blocked_states`](config.md#waiting-states) lists, longest waiting first, with `assignee` (who it waits on) and `since` (when it got that status, the date of its question).
- `waiting_count`: the tickets in a status their project's [`issue.waiting_states`](config.md#waiting-states) lists, by assignee (empty when no project sets it), so a tool can show how many questions wait for a person without counting `waiting` itself. Unassigned tickets count under `""`; an assignee with none is left out. The web UI shows the signed-in person's number next to **+ Task** and links it to the board of those tickets.
- `jobs_24h`: activity in the 24 hours ending at `generated_at`. `profiles` is keyed by agent profile (empty string for a bare runner). `finished` counts successful jobs. `failed`, `cancelled` and `cost_usd` also use the recorded end time. The cost sums known USD amounts across those outcomes. `runs_per_hour` is a 24-item array, most recent hour first, by the time each job was queued, else created, so a run counts the same before and after a restart. `runs_by_ticket` counts those same runs by ticket ID. `failed_jobs` is newest first. In-memory records take precedence over saved logs for the same job ID. A missing recorded end contributes no outcome or cost. A saved job counts by its recorded dates, not the log file's; one without a valid date is skipped, a status line with an unknown status or a malformed date leaves the last valid one in place, and a replaced log is read again. Logging turned off or a pruned or unreadable log can leave history incomplete.
- `hosts`: each configured agent host, with its schedule, effective IANA timezone when known, and the IDs of jobs running there. `hours: null` means always scheduled. An omitted timezone in the config uses the machine's timezone. `on_demand` (version 6) is true for a host with a [`wake`](agent.md#agent-hosts) command: it is switched on only when its capacity is needed, so `reachable: false` is normal there and no problem. `within_hours` follows the same schedule as job placement. `reachable` comes from the server process's latest usable placement check within the last minute and is `null` when that process has no recent observation. Reading the feed never contacts or wakes a host. `last_seen_at` is when the server process last found the host ready; it is absent when it hasn't since it started.
- `machine` (version 4): this machine's gates that hold new jobs, each with `enabled` (false while switched off), `value` against `limit`, `holds`, a `detail` (CPU use, swap, or why it holds) and an `error` when the reading failed (then no `value`). `load` is the 1-minute load average against `agent.memory_gate.max_load_per_core` times the cores (the gate holds on the 5-minute average with the CPU busy); `memory` is free memory in percent of RAM against `warn_min_free_percent` (memory pressure warn under it holds, as do critical and nearly full swap); `disk` is free GB on the fullest job worktree or build root volume against `agent.disk_gate.min_free_gb`. `allowance` is the [load supervisor's](agent.md#memory-gate) number of jobs this machine may run now, and why; absent while it doesn't read the load. Remote hosts' load isn't read. `swap_percent` and `load_per_core` (version 5) are what `max_swap_percent` and `max_load_per_core` limit: swap in use in percent, and the 5-minute load average per core; each is absent while it isn't read.
- `providers` (version 5): each provider with running jobs or recent failures on this machine: `running` jobs that count toward `agent.provider_gate.max_parallel_jobs` (not those on an agent host), `failures` within `agent.provider_health.window` not yet counted into a hold, and `held_until` while failures hold it.
- `questions_24h`: count of structured question comments by ticket ID, using comment creation time. Both open and answered questions count. Deleted questions and deleted tickets are excluded. Tickets with zero questions are omitted.
- `stall` (version 3): `null`, or the agent queues' [stall](agent.md#queue-stalls) once it has lasted `agent.stall.minutes`: `since` when, `minutes` how long, `running` and `threshold` (fewer running than this is the stall), `queued` entries that could start, `waits` what they wait for in a few words with counts, `holds` the provider usage holds among them, and `checked_at` the last look.
- `odd` (version 3): [runaway agent work](agent.md#runaway-agent-work), worked out from `jobs_24h`: each looping profile (`kind: profile_loop`, `profile`, `count` runs in the last hour, `usual` runs per hour over the 23 hours before), most runs first, then each ticket with many jobs (`kind: ticket_jobs`, `ticket_id`, `count` jobs in 24 hours), most jobs first. `text` says it in one line; `url` opens the Agents page filtered to the profile or the ticket. Empty when nothing runs away.

Access is as for the other endpoints (see [Host checks](#host-checks)): a program on the same machine reads `http://localhost:<port>/api/status`; through a reverse proxy, the proxy's domain. A web page on another origin can't read it from the browser: fetch it from the page's server.

## Access URLs

Once started, the server provides:
- **Web Interface**: `http://<host>:<port>`
- **API Base**: `http://<host>:<port>/api`

## Run as a service

To keep a server running for a repository, for example so a reverse proxy can always reach it, let the system start it: launchd on macOS, systemd on Linux. LoTaR does not install services itself; copy one of the files below and adjust the paths, port and names. Three things are easy to get wrong:

- **The `lotar` path.** Use the stable path you run from a terminal (`/opt/homebrew/bin/lotar`, `/usr/local/bin/lotar`, `~/.cargo/bin/lotar`), not a versioned one such as `/opt/homebrew/Cellar/lotar/0.12.0/bin/lotar`, so upgrades take effect.
- **`PATH`.** Services start with a very short `PATH`. Agent jobs need the agent CLIs (`claude`, `codex`, ...) and `git`, so set `PATH` to what `echo $PATH` prints in your terminal. Tokens for sync or agents are not inherited either. Put them in the service only if you accept them being stored in that file.
- **Upgrades.** Add `--exit-on-upgrade` so the server stops when `lotar` is upgraded and the service manager starts the new version. It watches the path the service runs, so a Homebrew upgrade (a new version behind the same symlink) counts.

macOS: save as `~/Library/LaunchAgents/com.example.lotar.myrepo.plist`, then run `launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.example.lotar.myrepo.plist`. Stop it with `launchctl bootout gui/$(id -u)/com.example.lotar.myrepo`. A server stopped this way finishes its open requests and hands its agent jobs on; see [Stopping the server](#stopping-the-server).

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.example.lotar.myrepo</string>
  <key>ProgramArguments</key>
  <array>
    <string>/opt/homebrew/bin/lotar</string>
    <string>serve</string>
    <string>--port</string><string>8101</string>
    <string>--host</string><string>0.0.0.0</string>
    <string>--allow-host</string><string>tasks-myrepo.example.home</string>
    <string>--exit-on-upgrade</string>
  </array>
  <key>WorkingDirectory</key><string>/Users/you/Development/myrepo</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
    <key>MallocSpaceEfficient</key><string>1</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>/Users/you/Library/Logs/lotar-myrepo.log</string>
  <key>StandardErrorPath</key><string>/Users/you/Library/Logs/lotar-myrepo.log</string>
</dict>
</plist>
```

`MallocSpaceEfficient` makes macOS take back the memory the server frees after large answers. Without it, macOS leaves that memory with the server, which matters with thousands of tickets: serving 10,700 tickets and 11,400 job logs, the server took 160 MB after a busy minute instead of 540 MB, and answered as fast (measured on macOS 27.2). Apple doesn't document the setting, so a later macOS may drop it. The agent jobs the server starts inherit it.

Linux: save as `~/.config/systemd/user/lotar-myrepo.service`, then run `systemctl --user daemon-reload && systemctl --user enable --now lotar-myrepo`. Run `loginctl enable-linger` if it should also run while you are logged out. `Restart=always` matters: with `--exit-on-upgrade` the server exits with status 0, which `Restart=on-failure` would not restart.

```ini
[Unit]
Description=LoTaR web server for myrepo

[Service]
WorkingDirectory=%h/Development/myrepo
ExecStart=%h/.cargo/bin/lotar serve --port 8101 --host 0.0.0.0 --allow-host tasks-myrepo.example.home --exit-on-upgrade
Environment=PATH=%h/.cargo/bin:%h/.local/bin:/usr/local/bin:/usr/bin:/bin
Restart=always

[Install]
WantedBy=default.target
```

Read [exposing the server](#notes) before using `--host` with anything but `localhost`.

## File Watching

- `notify` watches `.tasks` recursively when the server starts. Any create/modify/remove event under a project directory emits a `project_changed` SSE payload with `{ "name": "<PREFIX>" }` so browsers refresh caches or task lists.
- The server debounces each SSE connection; the client chooses the window with the `debounce_ms` parameter, or `LOTAR_SSE_DEBOUNCE_MS` sets the fallback.
- The logs of agent jobs other processes run are also checked every 2 seconds, so their live lines arrive when the system reports a file change late or not at all.
- Some setups do not report file changes, for example Docker bind mounts on macOS or Windows and network drives. Set `LOTAR_ENABLE_POLL_WATCH=1` there so the server also checks for changes on a timer.

## Data safety

- Each task and sprint file is written in one step, so a crash never leaves half a file. A change that touches several files (for example a new task plus its sprint) is undone as a whole if it fails.
- The tasks folder gets a `.gitignore` for these runtime files (lock files, `.txn-pending.json`, sync's `.sync-pending.json`, `.<name>.tmp-*` and agent job context files `<ID>.context`), so `git add .tasks` commits only task data. LoTaR writes it when it is missing and never changes an existing one, so add a line a newer version lists (such as `.sync-pending.json`) to an existing file yourself; an attachments folder outside `.tasks` needs its own rule for `.attachments-store.lock`.
- Leave `.task.lock`, `.sprints.lock`, `.releases.lock` and `.txn-pending.json` files alone. Deleting them does not fix anything and can break recovery. A leftover `.<name>.tmp-*` file is not removed automatically, and there is no cleanup command yet; if you are not sure whether something is still writing it, keep it.
- LoTaR does not promise that changes survive a power cut. Commit your `.tasks` folder to git regularly.

Developers can find the details in [Write locking and transactions](../developers/task-model.md#write-locking-and-transactions).

## Development Notes

- Request limits: HTTP bodies are capped at 16 MiB (`413` beyond), except attachment uploads, whose cap follows `attachments.max_upload_mb` (uploads are base64 inside JSON, so the request is about 4/3 of the file; `-1` stops at 512 MiB). Several files in one request (`upload-set`) may fill 512 MiB together. Bodies must have a `Content-Length`; chunked bodies get `411`. At most 64 connections are served at once; more get `503` with `Retry-After: 1`. Idle sockets time out after 30 seconds; MCP stdio frames are capped at 10 MiB. Static file requests containing `.`/`..` path segments are rejected. A known path asked with the wrong method gets `405` with an `Allow` header.
- The API is same-origin only: no `Access-Control-Allow-Origin` header is emitted, and mutating requests (`POST`/`PUT`/`PATCH`/`DELETE`) carrying an `Origin` that does not match the server's `Host` are rejected with `403 Forbidden`. Non-browser clients (CLI, scripts, MCP) send no `Origin` and are unaffected.
- Preflight: `OPTIONS /api/*` returns `204 No Content` with headers:
	- `Access-Control-Allow-Methods: GET,POST,OPTIONS`
	- `Access-Control-Allow-Headers: Content-Type`
- Static files are served with the following priority:
	1. **Custom UI path** (if `--web-ui-path`, `LOTAR_WEB_UI_PATH` or `web_ui_path` in a config is set and the directory exists)
	2. **Embedded assets** (bundled at compile time via `include_dir!`)
	3. **Filesystem fallback** (`target/web/`, only when no custom path is configured)
- Use `--web-ui-embedded` or `LOTAR_WEB_UI_EMBEDDED=1` to skip the custom path and only serve embedded assets.

### Search Filters

The shared search in Tasks, Board, Calendar and Sprints accepts plain search words plus filters such as `status:Todo`, `tags:ui`, `assignee:@me` and `field:iteration=beta`. The help icon beside the search opens the complete filter reference, including aliases, visibility and sorting assignments. Arrow keys navigate autocomplete; Enter or Tab accepts a suggestion. Quote values containing spaces, for example `status:"In Progress"` or `tags:"release candidate"`.

Tag, assignee and custom-field value suggestions combine configured choices with values observed in tasks loaded in the current project scope. They retain observed choices when other filters hide those rows, but do not enumerate every task or borrow values from another selected project. Values not suggested can still be entered directly. Status, priority, type, sprint and project choices use their existing option lists.

Smart-filter suggestions use the server's supported values: `due:today|soon|later|overdue`, `recent:7d|30d|90d` (any days or weeks work), `needs:effort|due`, `has:attachment|image|link|tag|question|sprint|waiting|bug|open|on_hold` (`question`: an unanswered question comment; `sprint`: in any sprint; `waiting`: a status the task's own project lists in `issue.waiting_states`; `bug`: a type it lists in `issue.bug_types`; `open`: a status it does not count as done; `on_hold`: a status it lists in `issue.waiting_states` or `issue.blocked_states`), and `agent:running|queued|waiting|paused` (tickets with an agent job in that state; the **Agent working** quick pick and the command palette's "Show tasks agents work on" set `agent:running,queued`, and the results follow jobs as they start and end) (the `|` separates alternatives here, not query syntax). `due_within:3` (due today through three days ahead), `effort_min:2h` and `effort_max:1d` (inclusive effort bounds) take a typed value. A minus in front of any filter excludes it (`-status:done`, `-tag:wip`, `-field:area=billing`), shown as a "Not …" chip. The search box, `lotar list`, REST and MCP share one query, so a filter finds the same tasks everywhere. Use commas for multiple values. For multi-select filters, colon tokens add selections while canonical `key=value` assignments replace them. `deletion=active|deleted|all`, `order=asc|desc` and `sort_by=priority` are assignments, not colon filters. Unknown colon terms remain plain search text; quote reserved custom names such as `field:"sprint"=inc-2` to distinguish them from native filters.

### Custom Web UI

You can serve a custom or development UI by pointing to a directory containing web assets:

```bash
# Serve from a local development build
lotar serve --web-ui-path=./my-custom-ui/dist

# Or set it in .tasks/config.yml or the home config
web_ui_path: /path/to/custom/ui
```

The custom UI path takes precedence over embedded assets. If a requested file is not found in the custom path, the server falls back to the bundled UI. This allows partial overrides or testing new UI builds without recompiling the Rust binary.

After frontend changes, `npm run build` rebuilds the UI and release binary. Restart a server using embedded assets to load that new binary, then reload the browser page; rebuilding alone cannot replace JavaScript already loaded in a running server or browser tab. File-based `--web-ui-path` serving reads the updated asset tree, but the browser page still needs a reload. If multiple servers are running on different ports, verify the address being viewed.

## Notes

- Server runs until interrupted (Ctrl+C)
- Web interface works with all modern browsers
- API handlers expect JSON bodies and respond with `{ "data": ... }`, or `{ "error": { "code", "message" } }` on failure.
- `--host=0.0.0.0` accepts connections from other machines. Only do this on a trusted network or behind your own authentication: anyone who can reach the port can change tasks, config and automation rules, and automation rules run shell commands. LoTaR has no login of its own. Anyone who can reach the port can also start agent jobs, which run your configured agent CLIs with your accounts and keys, and sync runs, which use your tokens. Before making the server reachable from the internet, put it behind authentication, such as a reverse proxy with `basic_auth` or `forward_auth`, or keep it inside a VPN.
- Behind a reverse proxy (for example Caddy on another machine, one domain per repository), start each server with `--host` set to an address the proxy can reach and `--allow-host <its domain>`. Keep the original `Host` header (Caddy's `reverse_proxy` does by default): changes are refused when the browser's `Origin` does not match the `Host` the server sees. Serve each instance at the root of its domain; the web UI does not support a sub-path such as `/lotar/`.

### Host checks

To block DNS rebinding (a web page that points its own domain at your machine), the server rejects any request whose `Host` header is not one of these, with `403`:

- `localhost` or a `*.localhost` name
- an IP address, such as `127.0.0.1`, `[::1]` or `192.168.1.20`
- the `--host` value, when it is a name
- a name passed with `--allow-host` (for example a reverse proxy's public name); `--allow-host '*'` turns the check off

Mutating requests must also send an `Origin` that matches `Host`, and responses carry `X-Frame-Options: SAMEORIGIN` and `Content-Security-Policy: frame-ancestors 'self'`, so other sites cannot frame the UI. `GET` requests never write files.

Question, answer and review comments can be filtered independently using the Comments tab’s Type chips. A review comment shows its verdict as a badge with the commit and lists its findings, blocking ones first; the newest verdict also shows next to the task's status. “Always show open questions” overrides author and type filters for unanswered questions only; it is off by default and saved with your comment-filter preferences. Hidden answers do not reopen answered questions.
