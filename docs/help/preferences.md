# Preferences (Web UI)

Personalize the LoTaR web experience and reset per-browser state without touching your repository files.


## Access

Open the Preferences view from the main navigation (top-right menu). All settings except [notifications](#notifications) live in the browser (`localStorage` or `sessionStorage`) and apply only to the current machine and browser profile—`view/pages/Preferences.vue` never touches your repo files.

## Appearance

- **Mode** — **System** follows the operating system's light/dark setting; **Light** or **Dark** forces one (`localStorage` key `lotar.theme`).
- **Theme** — A select box of skins, each with a light and a dark version: **Classic** (with palettes LoTaR, Ocean, Forest, Ember, Violet, Rose) and High contrast, plus playful skins that also change fonts, corners, backgrounds and effects: Terminal, Matrix, Synthwave, Blueprint, Paper, Retro and Candy. Skins with palettes show colour swatches under the select (for example Terminal in Amber, Green, Red, Cyan or White). The theme from your configuration — your own `~/.lotar` if it sets `ui.theme`, otherwise the repository's Config → Appearance, otherwise Classic · LoTaR — is tagged **Configured**. Picking it stores nothing, so you follow the configuration if it changes; any other choice is kept in this browser (`localStorage` key `lotar.themeName`, written `skin` or `skin:palette`). When the repository has a skin file, **Repository skin** is listed too.
- Choices apply instantly, are applied before the page first draws (no flash of the default colours), and persist between sessions; see `view/utils/theme.ts` and `view/themes.css`.
- Browser chrome (`<meta name="theme-color">`) follows the active theme's background.
- **Tag colours** — **Colour tags that have no colour set** (on by default) gives each tag without a configured colour one picked from its name, the same on every page and for everyone; the preview shows a few examples. Turn it off to show only the colours set in Config, which always win (see [tag colours](./config.md#tag-colours)). Stored as `localStorage` key `lotar.preferences.tags.autoColors`.

## Accent Color

1. Enable **Use custom accent color** to replace the theme's accent colour (in every theme).
2. Pick a color with the visual picker or type a hex value (normalized automatically).
3. The preview chip shows the text colour used on the accent: black or white, whichever has the higher contrast. Focus rings and buttons update immediately.
4. Use **Reset** to return to the default accent and disable the override.

Accent choices are stored in `localStorage` (`lotar.accent`). Disable the toggle to fall back to the theme defaults at any time.

## Table Layout Reset

Use **Reset saved columns and sorting** to clear saved columns, column order, and sort settings for both Tasks and Sprints across projects. It removes the `lotar.taskTable.columns*`, `lotar.taskTable.columnOrder*`, `lotar.taskTable.sort*`, and corresponding `lotar.sprints.*` keys, plus `lotar.boardFields*`, `lotar.boardSort*` and `lotar.calendarHoverFields*`. It does not reset theme, accent, page size, hidden tabs, or repository data.

## Filters

Each page with a search box (Tasks, Boards, Calendar, Sprints, Insights and Dependencies) remembers its last search and filters separately. Turn on **Use the same search and filters on every page** to keep one search and filter for all of them instead: search for something on Tasks, switch to Boards or Calendar, and the same search and filters are already applied. Clearing the filters on any page then clears them everywhere. Turning the option off returns each page to the search it last had on its own. The choice is stored in `localStorage` (`lotar.preferences.filters.shareAcrossPages`, off by default), and the shared search in `lotar.shared.filter`. A filter given in the URL still takes precedence when you open a page.

Select **Clear last used filter** to remove the saved search and filters of every page (`lotar.tasks.filter`, `lotar.sprints.filter`, `lotar.calendar.filter`, `lotar.boards.filter`, `lotar.insights.filter`, `lotar.dependencies.filter` and `lotar.shared.filter`) from localStorage and legacy sessionStorage. It does not delete saved-filter presets or repository data. An explicit URL query can still restore filters on the next visit.

## Keyboard

**Single-key shortcuts** (on by default) lets `c`, `/`, `?`, `j`, `k` and `g` followed by a letter work anywhere outside text fields (see [keyboard shortcuts](serve.md)). Turn it off if single keys get in the way of a screen reader, voice control or your own key bindings; **Ctrl+K** (**⌘K** on a Mac) still opens the command palette. The choice is stored in `localStorage` (`lotar.preferences.shortcuts.singleKey`).

**Show the command palette button in the header** (on by default) can be turned off to declutter the header (the top of the sidebar, or the top bar); the keyboard shortcut still opens the palette. Stored as `lotar.preferences.header.paletteButton`.

## Tasks List

Use **Default page size** (25, 50, 100, or 200; default 50) for Tasks and the independent Sprint/backlog pagers. It is browser-scoped; an explicit Tasks URL page size takes precedence. See [list pagination](./list.md#pagination) for the separate CLI contract.

The **Columns** menu picks the list's columns, saved per project (`lotar.taskTable.columns::<PROJECT>`) and once for the list of all projects (`lotar.taskTable.columns::@all`). The list of all projects and the board of all projects also offer **Project**, the task's project name, on by default there and not offered on a single project's list or board. A selection saved before a column existed picks it up with its default; once you turn it off it stays off.

## Narrow Screens

On screens up to 640 pixels wide, such as phones, **Boards and Tasks layout** picks how those two pages look. **Compact** (the default) shows the board one column at a time: status tabs with task counts sit above the cards, and tapping a tab, swiping sideways over the cards or pressing the arrow keys on the tabs changes the column. Cards span the screen width; tapping one opens the task, and its **⋯** button opens **Move to** (one entry per status) and **Open task**, so moving a card needs no dragging. **Group by** and **Sort by** move into the filter panel's View options, and grouped tasks show as collapsible sections inside the column. The Tasks list shows each task as a short block instead of a table row: ID, status and priority with the actions button, then the title, then the other chosen columns with a label where the value alone is unclear (Project, Reporter, Assignee, Due, Updated); empty fields are left out. A **Sort by** control and its direction button replace the column headers. **Classic** keeps the wide desktop layouts, which you scroll sideways. The setting is stored as `lotar.preferences.layout.narrow`; wider screens always use the desktop layouts.

## Task Panel

Tasks open in the **side panel** on the right, or in the **large view**, a centered window that uses most of the screen. When the large view is at least 900 pixels wide it splits into two columns: the title as an editable heading, the description, attachments, comments and other activity on the left, and the labelled properties (project, type, status, priority), ownership, due date, effort, tags, sprints and custom fields on the right. The right column stays in view and scrolls on its own while you read a long thread. Narrower windows keep the large view in one column, laid out like the side panel. **Open existing tasks in** and **Open new tasks in** pick the view each opens in (both default to Side panel); they are stored as `lotar.preferences.taskPanel.viewExisting` and `lotar.preferences.taskPanel.viewNew`. The button next to Close in the panel header, or **Switch to large view** / **Switch to side panel** in the command palette, switches views for the panel you have open, including when you move on to another task from it, and the next panel opens in the preferred view again. On phones both views fill the screen, so the button is hidden.

The same card has the attachment and link options: show attachments, show link references next to them, and detect links in the title and description.

## Notifications

**Turn on notifications** makes the server notify this device. A new device is told about tickets that start waiting for you and what automation rules notify (with sound), and about changes to tickets you follow (silently). Once it is on, the card asks for each kind of event whether it comes with **Sound**, **Silent** or **Off**:

| Choice | Announces | New device |
| --- | --- | --- |
| A ticket starts waiting for you | A ticket gets a status listed in its project's [`issue.waiting_states`](./config.md#waiting-states) and is assigned to the server's user (`@me`), or was in such a status and is now assigned to you. Once for a question, and with [`notifications.waiting_filter`](./config.md#which-waiting-tickets-are-announced) only when the ticket matches it. | Sound |
| A ticket you follow changes | A new comment, status or assignee, or a finished agent job. | Silent |
| A ticket is assigned to you | Also a ticket that isn't waiting. | Off |
| An agent job fails | On any ticket. | Off |
| The agent queue stalls | Tickets wait, but no job starts, as [queue stall](./agent.md#queue-stalls) detection finds it. | Off |
| A sync or automation rule fails | Also a rule or sync that ran outside the server, on the same machine. A sync that ends with failed items is announced once, with their number. Not a dry run, and not a sync that stops before it starts, such as one with a refused login. | Off |
| An automation rule notifies you | What a rule's [`notify`](./automation.md#phone-notifications) action says, in its own words. | Sound |

**Follow a ticket** with the bell in its header; the bell is blue while you do. Following belongs to the server, so every device of yours that wants followed tickets hears about it. Only what happens from then on is announced.

One change to a ticket sends a device one notification, named by what an automation rule says, or else by the first kind in this list that the device has on, and with sound if any of them has it. More than three at once come as one notification; when all are waiting tickets it opens the board of everything waiting for you. Tapping a notification opens its ticket.

**Keep notifications on screen until I dismiss them** appears where the browser can do that. Ringtone, volume and vibration are set in the device's own notification settings.

- Each device and browser has its own switch and choices: turn them on where you want them. **Send a test** sends one to this device, silent if you chose Silent for waiting tickets. **Turn off** stops them here and forgets its choices.
- They arrive while LoTaR is closed, as long as the server runs; what happened to your tickets while the server was off is announced when it starts; agent jobs that ended and queue stalls from that time are not.
- Browsers offer notifications only over `https` or on `localhost`. A page opened over plain `http` from another machine says so.
- On an iPhone or iPad, first add LoTaR to the Home Screen (Share, then Add to Home Screen) and turn them on in the app opened from there.
- Blocked them once? Allow notifications in the browser's settings for the site, then come back to this card.

How the server sends them and what it keeps: [Notifications](./serve.md#notifications).

## Startup Destination

**Startup destination** picks the page LoTaR opens when you load its plain address (`/`): one fixed page, or **Remember where I left off** for the last main section you visited. Stored as `localStorage` key `lotar.preferences.startupDestination` (default: Tasks list).

A Tasks address with a query always opens Tasks with that query, whatever the startup destination is: a search or filter (`/?q=login`, `/?status=Todo&tags=ui`), a task (`/?taskPanel=PROJ-1`), and also a project alone (`/?project=PROJ`). The Tasks page keeps its project and sort order in its address, so reloading or bookmarking it brings you back to it. With only a project in the address, Tasks also restores [its last search and filters](#filters).

## Navigation

On wide screens the navigation is a sidebar grouped into Work, Overview, Automation, Repository and You; at 900 px and narrower it is a row of links in the top bar that scrolls sideways. **Navigation on wide screens** picks **Sidebar** (the default) or **Top bar**, which puts the brand, the new-task and search buttons and the links in one row across the top of the page, as on phones: Preferences and Activity show as icons and the app version moves to the end of the page. Stored as `localStorage` key `lotar.preferences.layout.navigation`; phones always use the top bar.

Clicking the logo at the top of the sidebar folds it into a narrow strip of icons, which gives the page the freed width; each icon names its page as a tooltip and to screen readers, and clicking the app icon at the top expands it again. In the top bar the logo links to the Tasks page instead. The choice is remembered in this browser (`lotar.preferences.layout.sidebarCollapsed`) and applies only while the sidebar is shown.

Hide tabs you do not use to reduce clutter in the main navigation. Uncheck a tab on the Preferences page and it disappears from the nav immediately; the page itself stays reachable by URL. Preferences is always visible so you can restore tabs. The setting persists in `localStorage` (key `lotar.preferences.hiddenTabs`).

**Dependencies** is visible by default and can be hidden or restored with its Navigation checkbox. Hiding it does not block direct access to `/dependencies`. Existing hidden-tab choices are preserved when new tabs are added. Table and filter resets do not change these choices; clearing browser site data restores default visibility.

## Board Columns

The **Columns** button on a board opens one dialog that arranges the board for this project (or for the board of all projects) and browser without changing the workflow. It shows the columns side by side, like the board:

- **Reorder columns** — drag a column by its header (or focus its ⠿ grip and use the left/right arrow keys).
- **Stack statuses** — drag a status onto another column (or onto a status to place it before that one), or use the status's **⋯** menu (**Move to …**). For example, put `WontDo` with `Done` or `QA` with `NeedsReview`. Each stacked status keeps its own section with a label, count, add button, and drop target, so dragging a card into a section sets exactly that status. Hover, focus or tap the column's count to see the count per status and the WIP limit and, with swimlanes on, the column's count per swimlane. Drop a status on **New column**, or choose **Own column** from its menu, to split it out again.
- **Name columns** — click the pencil next to a column title to name it (for example "Closed"); Enter saves, Escape cancels. Unnamed columns show their statuses, such as `Done · WontDo`.
- **Hide statuses** — the eye toggle hides a status; a note above the board lists hidden statuses and their task counts, with **Show all** to bring them back. Hidden tasks keep their status and still appear in lists, insights, and the CLI.
- **WIP limit** — one limit per column, counting every status in it. The header shows `count / limit` and the column is outlined when it is over the limit.
- **Hide after** (days) — hide cards that entered their current status more than this many days ago. The entry time comes from the task history (status names compared without regard to case or separators); a task that never changed status counts from its creation time. Cards that cannot be dated at all stay visible.
- **Max cards** — show only the most recently updated cards, per status.
- **Reset to defaults** — one column per configured status, nothing hidden, no limits.

Changes apply when you press **Apply**. Swimlane grouping (assignee, priority, type) keeps per-status sections inside stacked columns, with a single header row. Click a section's label (or focus it and press Enter) to collapse the section to its label and count, and again to expand it. With swimlanes on, a status collapses in every swimlane; its label stays in each. A collapsed section still takes dropped cards. The choice is saved in this browser for each project and grouping (`lotar.boardCollapsedSections::<PROJECT>::<GROUPING>`), like collapsed swimlanes. Settings are stored in `localStorage` (`lotar.boardColumns::<PROJECT>`, and `lotar.boardColumns::@all` for the board of all projects); WIP limits, Done-column settings, and stacking saved by earlier versions are picked up automatically. Statuses that are renamed or removed are ignored, newly configured statuses appear next to their configured neighbour, and the presentation-only **Other** column for unknown statuses is never hidden or stacked. Card rules are client-side only: hidden cards still exist and remain searchable via `lotar list` or the REST API.

## Storage Notes

- Settings never modify project configuration files; they are browser-scoped only.
- With **Startup destination** set to **Remember where I left off**, the last page you visited from the main navigation is kept in `localStorage` (`lotar.preferences.lastVisitedSection`), including pages a feature adds, such as Agents, and tabs you hid. Task pages, Preferences and unknown addresses don't change it. If the page no longer exists, such as Agents on a server where agents are off, Tasks opens.
- Clearing site data or using a different browser/device resets preferences.
- If storage access fails (e.g., private browsing restrictions), the UI falls back to defaults and logs a warning in the console.

## Related CLI Options

Use `lotar serve` to launch the workspace-wide UI. Port selection uses `--port` or `-p` (configured `server.port`, default 8080). `serve --project` fails with a hint; select/filter projects inside the UI, not by using `-p` for a project.

```bash
lotar serve -p 3090 --tasks-dir=/work/.tasks
```

The default bind is loopback; do not add `--host=0.0.0.0` unless network exposure is intentional. See [serve](./serve.md) for bind, port-0, and fallback behavior. Other project-scoped commands keep their own `--project` shorthand; the serve exception is specific to this subcommand.
