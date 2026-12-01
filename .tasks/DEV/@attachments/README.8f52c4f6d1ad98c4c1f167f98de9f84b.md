# Web UI design round (DEV-1059, 2026-12-05)

The design pilot record for lotar's web UI (`view/`): brief, three directions,
critique, selection, refinement, prototype and before/after screenshots. All
content is the repo's demo workspace (`scripts/demo/workspace.mjs`, project
ATLS); no invented people or data beyond it.

## Brief

**Who uses it.** People who run lotar on their own repository: a developer or
a small team, often with agents working tickets in the background. It is
public, so the defaults are what most people see.

**Main tasks.** See what is going on (what is blocked, waiting for review, or
being worked by an agent) and act on one ticket quickly: open it, change its
status or assignee, read the agent's log. On a computer and on a phone.

**What the current UI does against that** (before shots, `shots/before-*`):

- 12 text tabs in one top bar. At 1440 px the last ones run off the edge
  (`Activity` is cut); on a phone the bar scrolls sideways with no hint.
- Every page sits in a large card, and its tables and lanes are cards inside
  it: the banned "cards inside cards".
- The task list wraps tags into a column, so rows have 1 to 3 lines and the
  eye cannot run down the list. Status is muted grey text.
- Board cards put ID, title and priority in three columns, so titles wrap to
  a word per line and "Due Nov 12" breaks over three lines.
- Agents opens with large coloured counters ("1 Running 0 Queued 2 Max
  parallel"): the banned hero stat counters. Job and log labels are uppercase.
- The task panel boxes every section; on a phone the header squeezes the
  title to one word per line beside Archive and Sync issue.

**Information architecture changes.** The nav moves from a top bar to a
grouped sidebar (Work, Overview, Automation, Repository, You) on wide screens
and a bottom bar (Tasks, Boards, Agents, More) on phones. Link order, labels,
hidden-tab preferences and the command palette are unchanged. No product
decision recorded in tickets or docs changes: PageHeader's control order
(DEV-186), the compact phone layout (DEV-419), themes and palettes (DEV-218 to
DEV-220, the frozen default palette) and the REST API all stay.

## Three directions (same content, real widths)

Rough HTML in `previews/`, screenshots in `shots/preview-*`.

| | A · Ledger | B · Triage | C · Console |
| --- | --- | --- | --- |
| Composition | Grouped sidebar, one-line list, ticket docked on the right | Top bar with 4 places + More, list grouped by state, one column | Command bar first, one-line live activity strip, dense table |
| Hierarchy | The row; selected ticket beside it | The state group (Blocked first) | The query and the live strip |
| Type | System sans, mono IDs, one size | Larger sans, title over a meta line | Mono throughout, sans titles |
| Density | High | Low (about 6 tickets per screen) | Highest |

## Critique

Checked against clarity, balance, typography, spacing, coherence, character,
and the banned list (gradient blobs, glass, Inter or a trendy serif on beige,
cards in cards, pills and chip rows, emoji icons, uppercase kickers, hero
counters, three-box grids, hover lift, ambition copy).

- **A · Ledger.** Clearest for "act on one ticket": list and ticket side by
  side, one line per task. Flaws: with the ticket docked permanently the list
  column is too narrow at 1440 px and titles truncate; unicode status glyphs
  depend on the font. No banned items.
- **B · Triage.** Best for "what is going on" and the best phone reading.
  Rejected: at 1440 px only six tickets fit, so a 300-ticket project becomes
  scrolling; grouping hides sorting by due or priority; on a phone it drops
  every nav link but Tasks. Its ruled section headings read as editorial,
  not as a tool.
- **C · Console.** Densest and keyboard-first; its activity strip answers
  "what is going on" in one line. Rejected: mono everywhere makes titles and
  tags harder to read; on a phone the strip stacks into four lines and the
  table squeezes titles to three; the state glyphs rendered as a stray half
  circle in the host's mono font, a failure that only the real-context render
  showed. It also reads as a terminal pastiche.

**Selected: A · Ledger.** Kept from the rejected ones: C's one-line activity
summary (Agents now reads its queue as one line of text) and B's title-first
phone rows.

## Refinement (one round, for named flaws)

`previews/a2-ledger-refined.html`:

1. The ticket pane appears only when a ticket is open; otherwise the list gets
   the width (fixes A's truncated titles).
2. Status marks are drawn in CSS, not font glyphs (fixes the font dependence
   seen in C): open ring, half-filled (in progress), ringed dot (review),
   slashed square (blocked), filled (done). The status name is always beside
   the mark, so status never depends on colour.

## Prototype

The refined preview with its states, `shots/prototype-*`: list at 1920, 1440
and 390 px; open ticket in light and dark; long title and many tags; empty
(no match for the filter); loading; error with retry; phone light, dark, long
and error.

## Rollout (built)

- Shell (`view/App.vue`, `view/styles.css`): sidebar above 900 px, slim top bar
  plus bottom nav at 900 px and below, More opens the full nav as a sheet. One
  `<nav aria-label="Main">`; `.nav__link` order is still NAV_TABS then
  Preferences. Pages sit on the page background with no outer card. The
  version moved from the footer to the sidebar.
- Task list (`TaskTable.vue`): one line per task, tags clipped on the row
  with the full list in the tooltip, mono IDs, status mark plus name; on a
  phone the title comes first.
- Status mark (`view/utils/statusKind.ts`): the server's `task_state.is_done`
  wins; otherwise the name decides; unknown names get the open ring.
- Board (`BoardCard.vue`, `Board.vue`): ID, agent mark and priority on the
  first line, the title across the full card; meta items never break inside;
  lanes are tinted strips, not boxes (an over-limit lane keeps its border);
  minimum lane width 220 px so five lanes fit beside the sidebar at 1440 px.
- Task panel (`TaskPanel.vue`): sections separated by a rule under a heading,
  not boxed; the status badge carries the mark; header actions wrap under the
  title on a narrow panel.
- Agents (`AgentJobs.vue`, `AgentJobLog.vue`): the queue counters read as one
  line of text; job status and log kinds are sentence case.

The other screens (Sprints, Releases, Calendar, Dependencies, Insights,
Automations, Sync, Scan, Config, Preferences) get the new shell and the flat
page; their own layouts are unchanged in this round.

## Before and after

`shots/before-*` and `shots/after-*`: list, board, task panel and agents, light
and dark, at 1920, 1440 and 390 px, from the same seeded demo workspace,
served by the same debug binary with the old and the new web build.

## Limits of this round

- Screenshots were taken on a Linux host with Liberation Sans and Liberation
  Mono; on macOS and Windows the system UI font renders instead.
- The demo's stub agent job stayed queued on this host, so the agents shots
  show a queued job, not a streaming log. The log styling change is two CSS
  rules (sentence case, 12 px), covered by `AgentJobLog.spec.ts`.
