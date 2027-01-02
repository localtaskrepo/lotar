# lotar list (alias: ls)

`lotar list` is your daily dashboard. Type what you want in the same syntax as the web UI search box, switch formats for scripts, and keep the output readable for humans.


## Quick Start

```bash
# Everyone's tasks, default view
lotar list

# Your open work
lotar list mine:true status:inprogress

# Search text plus filters
lotar list login priority:high --project AUTH --page-size 50

# The same query as a flag: open tickets that mention "login redirect"
lotar list --search '"login redirect" -status:done'

# Any of several words, in one call: open tickets that mention one of them
lotar list '/login|redirect|oauth/ -status:done'

# The status and assignee of several tickets, one line each
lotar list 'id:AUTH-12,AUTH-15'

# Pipe JSON into tools
lotar --format json list due_within:7 tag:release
```

There is no separate `search` command: `list` with search text is the search. `--search <QUERY>` (`-q`) takes the same query as a flag; search text matches every status, so add `-status:done` to leave out finished tickets. Quote the whole query when it contains shell characters such as `"`, `|`, `(` or `*`: `lotar list 'status:todo "login redirect"'`.

`lotar list`, the web UI, the REST `/api/tasks/list` and `/api/tasks/export` endpoints and the MCP `task_list` tool share one query: the same filter finds the same tasks in the same order everywhere.

## Filters in the query

The query uses the web search-box syntax. Values come from your configuration, so `priority:p1` works when the project's priorities are P0–P3.

| Write | Means | Aliases | REST / MCP |
| --- | --- | --- | --- |
| `status:todo,inprogress` | any of these statuses | `state:` | `status` |
| `priority:high` | any of these priorities | `prio:` | `priority` |
| `type:bug` | any of these types | `kind:`, `tasktype:` | `type` |
| `tag:ui,api`, `tag:=ui` | any of these tags. A value matches part of a tag, ignoring letter case, `-` and `_`: `tag:ui` also finds `guide`. With `=` in front it is the whole tag in any letter case: `tag:=ui` finds `ui` and `UI` only | `tags:` | `tags` (MCP also `tag`) |
| `sprint:3,4` | in any of these sprints | `sprints:` | `sprints` |
| `release:0.15`, `release:#3`, `release:none`, `release>=0.15` | in a [release](./releases.md#finding-tickets-by-release) by version, ID, label or version range, or in none | `releases:` | `releases` |
| `project:AUTH` | one project | `projectkey:` | `project` |
| `assignee:alice`, `assignee:@me`, `assignee:none` | assignee, yourself, or unassigned (also `unassigned` or `__none__`, in any letter case) | `owner:` | `assignee` |
| `parent:DEV-1,DEV-2` | children of any of these tasks: tasks whose `parent` is one of them, or that one lists in its `children`; `-parent:DEV-1` leaves them out; IDs in any letter case. `parent:<repo>:<ID>` (`parent:web:WEB-7`) names a ticket [in another repo](./task.md#tasks-in-another-repo); a plain ID means this folder's ticket, else the one in the only registered repo with that project. `--all-repos` lists the children in every repo. Children that only the ticket lists are missing while its repo can't be read | | `parent` |
| `mine:true\|yes`, `mine:false\|no` | assigned to you, or not assigned to you (unassigned tasks included), the same as `-mine:true`; any other value is an error | `me:` | `assignee=@me`, or in `query` |
| `due:today\|soon\|later\|overdue` | due bucket: soon is the next 7 days after today; overdue is before today and not done | `duedate:`, `dueon:` | `due` |
| `due_within:3` | due today through 3 days ahead | `duewithin:` | `due_within` |
| `recent:7d`, `recent:2w` | changed in the last N days or weeks, by the task's `modified` time; `-recent:30d` is the opposite: not changed for 30 days | | `recent` |
| `needs:effort,due` | missing every listed field | `need:` | `needs` |
| `has:attachment,image,link,tag,question,sprint,waiting,bug,open,on_hold` | carries every listed kind (`question`: an unanswered [question comment](./comment.md#questions-and-answers); `sprint`: in any sprint, so `-has:sprint` is the backlog; `waiting`: a status the task's own project lists in [`issue.waiting_states`](./config.md#waiting-states), so across projects each project's list applies; `bug`: a type it lists in [`issue.bug_types`](./config.md#bug-types), `open`: a status it does not count as [done](./config.md#done-states), `on_hold`: a status it lists in `issue.waiting_states` or `issue.blocked_states`, all likewise per project) | `with:` | `has` |
| `agent:running,queued,waiting,paused` | an [agent job](./agent.md) works on it in any listed state: `running` (also when it asks or is paused), `queued` (in the agent queue, held by `lotar serve` until a slot frees, or waiting for prerequisites), `waiting` (a running job asks a question; only the process that runs the job, such as `lotar serve`, knows), `paused` (stopped by the load supervisor, or a paused job's retry in the queue). Without `project:`, across all projects; `-agent:running,queued` leaves out tickets with agent work | `agents:` | `agent` |
| `effort_min:2h`, `effort_max:1d` | inclusive effort bounds; time and points never compare; tasks without an effort are left out | `effortmin:`, `effortmax:` | `effort_min`, `effort_max` |
| `field:iteration=wave-2`, `iteration=wave-2` | a custom field | | any other key; MCP `custom_fields` |
| `affects>=0.13`, `affects<0.14`, `affects=^0.13` | a [version field](#version-fields) in a range | | `affects=>=0.13 <0.14` |
| `finding=worktrees:lotar` | tickets reported for that [finding](add.md#findings), in every project (the field needs no declaring); add `archived=all` for archived ones | | `finding` |
| `sort_by=due-date`, `order=asc` | sort key and direction | | `sort_by`, `order` |
| `deletion=deleted\|all` | deleted tasks only, or both | | `deletion` |
| `archived=yes\|all` | archived tasks only, or both (default `no` leaves them out) | | `archived` |
| `q="exact words"` | the search text, set explicitly | | `q`; MCP `search` |
| `-status:done`, `-tag:wip,draft`, `-field:area=billing` | leaves out tasks matching that filter (any of the values) | | in `query` |

REST and MCP also accept the whole query as one `query` parameter, written exactly as here, so a query works the same in the web UI, `lotar list`, REST and MCP.

Rules, the same as in the web UI:

- Values of one filter are ORed (`status:todo,done`, or `status:todo status:done`); different filters are ANDed. There is no OR across different filters: an `OR` or `AND` between them is search text, so `tag:a OR tag:b` finds only tickets that also contain the text "or". When such a query finds nothing, `lotar list` says so for an unquoted upper-case `OR` or `AND` directly between two filters. Parentheses don't group filters either: in `(tag:a OR tag:b)` they are part of the words and values, and an empty result says so. For any of several search words, see [Search text](#search-text).
- A minus in front of any filter leaves out the tasks that match it: `-status:done` (not done), `-tag:wip,draft` (neither tag), `-has:tag` (no tags), `-mine:true`. An excluded status, priority or type the project doesn't have is no error: `-status:wontdo` or `-type:epic` leaves out only tasks that still hold that value, usually none. In `lotar list` they work as plain arguments (`lotar list -status:done --page-size 50`), and a quoted query may start with one (`lotar list '-status:done login'`). A minus on a word (`-oauth`) excludes search text; quote it with other words (`lotar list 'login -oauth'`) so it is not read as a flag. `q=`, `order=`, `sort_by=`, `deletion=` and `archived=` cannot be excluded.
- `--` isn't needed before an excluded filter: write `lotar list -status:done --limit 100`. Everything after `--` is search text, so options go before it: `lotar list --limit 100 -- -oauth`. An option after `--` prints a warning on stderr with the call that works, also with `--format json`; `lotar sprint backlog` and `lotar release backlog` do the same.
- `key:value` adds to a list filter; `key=value` replaces it. Quote values with spaces: `status:"In Progress"`.
- Keys are case-insensitive. A word with a colon whose key is not in the table, such as `title:login`, stays search text. When nothing matches, `lotar list` names such a key if it is no text prefix either, with the closest filter or declared custom field (`asignee:bob`: did you mean `assignee:`?). For an excluded word that looks like a misspelled filter (`lotar list -- '-asignee:bob'`), it does so also when tickets are found. A key with `=` is a custom field where a project allows any (`*`, the default), so when no ticket of the listed projects has that field, archived and deleted tickets included, `lotar list` says so in the same cases (`assigne=bob`: no ticket here has a field `assigne`, did you mean `assignee:`?). A filter without a value (`status:`, `status: todo`, `-tag:""`, or only commas as in `-tag:,`) filters by nothing, and `lotar list` names it in the same cases: when nothing matches, and an excluded one (`-tag:`) also when tickets are found. JSON output has no hint. The MCP tools `task_list`, `sprint_backlog` and `release_backlog` give the same hints for their `query`, in `message`.
- `--select '<query>'` of the commands that change tickets (`lotar task edit`, `archive`, `unarchive` and `move`, `lotar sprint` and `lotar release` `add`, `move` and `remove`, `lotar automation run`) takes this same query. An excluded word that looks like a misspelled filter (`--select '-asignee:bob'`), or an excluded filter without a value (`--select "status:todo -tag:$KEEP"` with `KEEP` unset), would leave nothing out, so in the cases where `lotar list` prints its hint although tickets are found, these commands refuse the query: exit code 1, the hint as the error (with `--format json` a JSON error), no ticket changed. That also holds with `--dry-run` and when tickets are named beside it. To leave out tickets with that text, quote it after the minus: `-"asignee:bob"`, `-"tag:"`. An excluded filter without a value is refused also when the query finds nothing. Otherwise a query that finds nothing gives the usual message plus the hint. `lotar sprint backlog` and `lotar release backlog` print the hints as `lotar list` does and still list. The same `query` is refused by the MCP tools `sprint_add`, `sprint_remove`, `release_add`, `release_move` and `release_remove` (`-32602`), and by REST `/api/sprints/add` and `/remove`, `/api/releases/add`, `/move` and `/remove`, and `/api/automation/run` (400).
- A custom field whose name is also a key above must be quoted: `field:"due"=friday`.
- `@me` (in `assignee:` or `mine:`) fails with an error when no identity is configured, rather than listing nothing.
- A malformed term such as `owner=` or an unclosed quote is an error.

## Unknown values

What happens to a status, priority or type the project doesn't have:

| Query | `lotar list` | REST, MCP, automation, budget planner, other commands |
| --- | --- | --- |
| Next to a known value of the same filter: `status:todo,review`, `--status todo --status review` | lists the known ones, exits 0 and warns on stderr with the skipped value and the valid ones | error |
| No known value in the filter: `status:review` | error | error |
| Excluded: `-status:review` | no error or warning; leaves out only tasks that still hold it | the same |

```bash
lotar list status:todo,review
# ⚠️  Skipped status 'review': not enabled for this project. Valid statuses: Todo, InProgress, Done
```

With `--format json` the warning is JSON on stderr too, so stdout stays one valid document. Each filter counts on its own: `status:todo priority:p9` is an error in a project without P9.

## Version fields

A custom field declared with `type: version` ([Version fields](./config.md#version-fields)) compares versions instead of text:

| Term | Matches |
| --- | --- |
| `affects=0.13.2` | that version |
| `affects=0.13` | any 0.13.x |
| `affects>=0.13`, `affects>0.13.2`, `affects<0.14`, `affects<=1.0` | versions in that direction; `>0.13` means after every 0.13.x, `<=1.0` includes every 1.0.x |
| `affects=^0.13`, `affects=^1.2` | changes that keep the leftmost non-zero number: 0.13.x, or 1.2 up to 2.0 (as in Cargo) |
| `affects=~0.13.2` | patch releases from 0.13.2 on: 0.13.2 up to 0.14 |
| `affects=0.12.4,1.0.0` | either version |

- Comparisons of one field add up: `affects>=0.13 affects<0.14` is every version from 0.13 up to 0.14. An `=` term replaces them. A range can also be the value: `affects=">=0.13 <0.14"`.
- A task's value matches when one of its versions falls in the range. A partial value matches every version it stands for, so a bug that `affects: 0.13` matches `affects>=0.13.2`.
- `-affects>=0.14` leaves out tasks with a version from 0.14 on.
- Prereleases sort before their release: `affects<0.14` leaves out `0.14.0-rc.1`, `affects<0.14.0` includes it.
- Quote the terms in a shell, where `<` and `>` redirect: `lotar list 'affects>=0.13'`.
- A value that is not a version range, or `<`/`>` on a field that is not a version field, is an error.
- `--sort-by affects` sorts in version order; tasks without a version come first ascending.

## Search text

Words that are not filters are the search text. The same rules apply in the web UI search box, the REST `q` parameter and the MCP `search` parameter:

- **Every word must match**, in any order and in any searched field: `lotar list redirect login` finds "Fix the login redirect loop". **For any of several words**, join them with `|` between slashes: `lotar list '/login|redirect|oauth/ -status:done'`. This is a [regular expression](https://docs.rs/regex/latest/regex/#syntax), so special characters such as `.`, `+`, `(` or `$` need a backslash (`'/v1\.2|c\+\+/'`), and typos are not tolerated. When several plain words find nothing, `lotar list` prints this command for them.
- **Quoted phrases** match the words together: `lotar list '"login redirect"'`.
- **Exclusions** drop tasks containing a word or phrase: `lotar list login -oauth`.
- **Partial words, case and accents** don't matter: `redir` finds `redirect`, `uber` finds `über`, and `ATLS-2` finds the task ID.
- **Typos are tolerated** in words of four or more letters (one mistake, two from eight letters): `redirct` finds `redirect`. Only a word that no searched task contains tolerates them: while a task has `hint`, also inside a longer word, `hint` doesn't find `lint` or `into`. Each word is decided on its own, over the tasks that the other filters leave (with `--all-repos`, those of all repos); for `title:hint` only titles count. Words with digits or symbols, phrases, regular expressions and exclusions match exactly.
- **Searched fields:** ID, title, subtitle, description, acceptance criteria, tags, references, and comments.
- **One field only:** prefix a term with `id:`, `title:`, `name:` (ID or title), `subtitle:`, `desc:` (or `description:`), `criteria:` (or `acceptance:`), `ref:` (or `reference:`), or `comment:`, for example `title:login`, `comment:"needs repro"` or `-title:draft`. Put the value right after the colon. A full task ID after `id:` matches that task only: `id:STD-12` finds STD-12 (or a task moved from it) but not STD-120, so scripts that mean one task, such as `lotar automation run <rule> --select 'id:STD-12'`, use this form. Several IDs, separated by commas without spaces, find each of those tasks: `lotar list 'id:STD-12,STD-14'` prints one line per task with its status and assignee, and `-id:STD-12,STD-14` leaves them out. `lotar list` names the IDs in such a list that no task has on stderr and still lists the others; a task that another filter leaves out, or that is deleted or archived, isn't named. Partial IDs such as `id:STD` still match as text. In `lotar list` and the web UI, `tag:` is the tag filter, except before a pattern: `tag:guide 'tag:/^ui$/'` finds tasks with a tag that contains `guide` and also the whole tag `ui`. In REST `q` and MCP `search` it limits a term to tags.
- **Regular expressions** go between slashes: `lotar list '/fix(es|ed)? #\d+/'` or `title:/^draft/`. They are case-insensitive (start with `(?-i)` for case-sensitive), match the original text without accent folding, and may contain spaces: a pattern ends at the first `/` followed by a space or the end. Patterns use [Rust regex syntax](https://docs.rs/regex/latest/regex/#syntax), which always runs in linear time but has no lookaround or backreferences. `\w`, `\d`, `\s`, `\b` and case-insensitive matching understand every script, as do general categories such as `\p{L}` (letters) or `\p{Lu}` (uppercase letters); named scripts and properties such as `\p{Greek}`, `\p{Han}` or `\p{Emoji}` are not supported (use a character range like `[\u4e00-\u9fff]` instead). The same holds for scan ticket patterns, validation patterns and automation `matches` conditions. An invalid pattern is an error (`400` over REST), not an empty result.

Results keep the usual order, except that a search for a full task ID (`lotar list DEV-5`) lists that task first and then every task that mentions the ID. To read one task, use [`lotar show DEV-5`](./task.md#show). Add `--sort-by relevance` (or `sort_by=relevance`) to list the best matches first: an exact ID, then an exact title, then matches in the title, subtitle, description, tags and comments. `--reverse` lists the weakest matches first.

A common word often turns up in comments only. When the results don't fit on one page and more than half of them would not match without their comments, `lotar list` says so on stderr, also with `--all-repos`:

```text
941 of 951 match only in a comment. Leave those out with title: or desc:, or put the best matches first with --sort-by relevance.
```

The list itself stays the same. With `--format json` this is a JSON warning on stderr, so stdout stays one valid document. The hint is left out when every search word is limited to a field (`title:`, `comment:`) and when the results are sorted by relevance. The MCP tool `task_list` gives it in `message`.

### Show the matching text

`--matches` adds, under each listed task, where the search text matched and a one-line excerpt around it, so you don't have to open the tasks one by one:

```bash
lotar list --matches '"did not finish"'
#   APP-7 - Push gives up after 10 minutes [Done] (High) | type: Bug | assignee: alice
#     comment #4: … `git push` could not run: did not finish within 600s …
```

- An excerpt names its field: `subtitle`, `description`, `acceptance criteria`, `reference`, or `comment #4`, the number that [`lotar show APP-7 --comment 4`](./task.md#show) takes. Deleted comments are not searched.
- Words (also those found by similar spelling), phrases, regular expressions and field terms such as `comment:` show their match. Exclusions show none, and neither does a match in the ID, title or tags.
- An excerpt has at most 200 characters; `…` marks where the text goes on. Each task shows at most three, first those that cover every search term, then those from other fields and comments; a last line says how many more there are.
- The listed tasks, their order and the pages stay the same, also with `--all-repos`.
- A query without search text for those fields, such as `status:todo`, prints the normal list and a hint on stderr.
- With `--format json` each task has a `matches` list of `{"field": "comment", "comment": 4, "excerpt": "…"}` (`comment` only for comments, `acceptance_criteria` with an underscore), empty without a match to show, and `matches_omitted` when there are more.

## Flags

Flags set the same filters as the query and combine with it: list filters add up, and the query wins for single values.

| Category | Flags |
| --- | --- |
| Query | `--search/-q '<query>'`: the query as a flag (repeatable) |
| Project or workspace | `--project/-p`, `--tasks-dir`, `--all-repos` ([every registered repo](#all-registered-repos)) |
| Values | `--status/-s`, `--priority/-P`, `--type/-t`, `--tag/-i`, `--sprint` (repeat a flag for several values; all but `--tag` also take a comma list: `--status todo,done`), `--assignee/-a` (`@me`, `none`) |
| Dates | `--due <bucket>`, `--due-within <days>`, `--recent 7d` (any days or weeks) |
| Missing or present | `--needs effort,due`, `--has attachment,image,link,tag,question,sprint,waiting,bug,open,on_hold` |
| Effort | `--effort-min 2h`, `--effort-max 1d` |
| Deletion | Active tasks by default; `--deleted` for deleted tasks only, or `--include-deleted` for both (mutually exclusive) |
| Sorting & size | `--sort-by due-date` (keys: priority, status, effort, due-date, created, modified, assignee, reporter, title, type, project, id, tags, sprints, releases, relevance, `field:<name>`), `--reverse`, `--page-size 100` (alias: `--limit`), plus `--offset` / `--page` |
| Totals | `--sum effort`, `--sum <custom field>` (repeatable): totals over every matching task, not just the page |
| Output | `--format text|json`, `--log-level info`, `--details`, `--matches` ([the text that matched](#show-the-matching-text)); `table`/`markdown`/`md` are text aliases |

The former shortcuts are gone; write the filter instead: `--mine` is `mine:true`, `--unassigned` is `assignee:none`, `--high`/`--critical` are `priority:high`/`priority:critical`, `--overdue` is `due:overdue`, `--due-soon=N` is `due_within:N`, and `--where key=value` is `key=value` (or `field:name=value`).

## All registered repos

`--all-repos` runs the query over this folder and every repo registered in the [`repos`](./config-reference.md) setting, as one list with one order, one total and one page size. It needs no running server and changes no file.

```bash
lotar list --all-repos 'status:todo "login redirect"'
#   APP-12 - Fix the login redirect loop [Todo] (High) | type: Bug | assignee: alice | repo: app
#   OPS-3 - Login redirect in the proxy [Todo] (Medium) | type: Task | assignee: unassigned | repo: infra
```

- **Which repo:** text output ends the common columns with `repo: <name>`; in JSON each task has a `repo` field. This folder goes by the name it is registered under, else `.`. A folder registered under several names counts once.
- **A registered path without a `.tasks` folder** is read as a tasks folder itself: only the tickets in it are listed, not those of the folders next to it. A warning names it when it has no `config.yml` either.
- **This folder** is the one you are in, or the one `--tasks-dir` names; its `repos` setting and your home config's apply.
- **Values differ per repo:** a status, priority or type that a repo doesn't configure matches nothing there, and an exclusion such as `-status:shipped` leaves out nothing there. One that no repo configures is skipped with a warning next to a known value, and an error on its own ([Unknown values](#unknown-values)). A filter on a custom field a repo doesn't declare matches nothing there either.
- **`--project`** (or `project:`) lists only that project's tickets, from whichever repos hold it. It is an error only when no listed repo has the project.
- **Sorting** by `priority` or `status` follows this folder's order; values only other repos have rank after it. Sprint and release numbers belong to each repo, so `sprint:4` finds sprint 4 of every repo.
- **Left-out repos:** a registered folder that is missing or can't be read is named in a warning on stderr, and the others are still listed. JSON has the warnings in a `warnings` list instead (empty without any). When no other repo is registered, a warning says that only this folder was listed.

## Totals

`--sum <field>` adds a total over every task the query matches (all pages): `effort`, or a numeric custom field (`--sum estimate` or `--sum field:estimate`). Repeat it for several totals. Any other name is an error, so a typo is not taken for a total of 0: a bare name must be declared in `custom.fields` of a project the list covers (the default `*` wildcard does not count), while `field:<name>` sums any custom field, declared or not.

```bash
lotar list status:todo sprint:4 --sum effort
#   Sum of effort: 34h + 13pt over 12 task(s) (3 without a value)
```

Effort keeps time (in hours; a day is 8h, a week 40h) and points apart. Tasks without a value, and custom values that are not numbers, are counted separately rather than added. With `--format json` the response has a `sums` list with `field`, `hours`/`points` (effort) or `total` (custom field), `counted`, `missing` and `invalid`. For totals per group (assignee, status, tag, ...) use [`lotar stats effort --by <field> --filter '<query>'`](./stats.md#effort).

## Display styles

| Format | When to use it |
| --- | --- |
| `text` (default) | Colorful summaries for terminals. |
| `table`/`markdown`/`md` | Aliases for exactly the same text output; no aligned table or Markdown table is generated. |
| `json` | Trigger automation or feed dashboards. |

All formats show canonical IDs (`AUTH-12`), even if you entered `12`.

Deleted tasks retain their original status and `modified` timestamp. Deletion is a separate lifecycle, not a completion status; explicitly listing deleted tasks does not add them to normal project statistics or automation workload.

Default order (no sort key) is newest-modified first, matching the REST and MCP list endpoints; ties break by canonical ID ascending. A sort key lists descending (highest, latest or best first) unless `order=asc` or `--reverse` is given, the same in the web UI, REST and MCP. `--sort-by effort` keeps hours and points in separate groups, each sorted by value: descending lists hours first (`20h`, `5h`, `13pt`, `3pt`), ascending is the reverse, points first. With `--sort-by effort` and `--sort-by due`, tasks without a readable effort or due date come last in both directions. `title` ignores letter case and Latin accents (`apple`, `Banana`, `Ünder`, `Zeta`), as search does. A custom field lists numbers by value, before other text (ascending: no value, `-1`, `2`, `10`, `10.5`, `abc`); `10` and `'10'` in the YAML count the same, and `inf` and `NaN` are text. [Version fields](#version-fields) sort in version order. `priority` and `status` sort in their configured order: priorities are listed lowest to highest, so the highest priority comes first, and statuses in workflow order, so the furthest along comes first. Assignees match fuzzily (case and `@`-insensitive), like the API. An unknown `--sort-by` key is an error unless it names a custom field: a bare name must be declared in `custom.fields` (the default `*` wildcard does not count, so typos are caught), while `field:<name>` or `custom:<name>` sorts by any custom field.

Use `--details` to include task descriptions in text output (and in `table`/`markdown`, which print the same text). To find tasks not changed for a while, use `-recent:30d` (see [Filters in the query](#filters-in-the-query)); for totals, use `--sum` (see [Totals](#totals)).

## Recipes

```bash
# High-priority bugs assigned to Alice
lotar list type:bug priority:high assignee:alice

# Custom sprint-field plan view (not numeric sprint membership)
lotar list 'field:"sprint"=2025-W35' --sort-by field:sprint --reverse

# Risk board for PMs
lotar --format json list --project ENG due:overdue --page-size 100

# Sprint 4 work that still needs an estimate
lotar list sprint:4 needs:effort

# Tasks with screenshots, changed this week
lotar list has:image recent:7d

# Open work nobody has touched for a month
lotar list -status:done -recent:30d

# In-progress release work
lotar list status:inprogress tag:release --sort-by due-date

# Every ticket about a topic, in all registered repos
lotar list --all-repos '"rate limit"' --page-size 50

# Check another workspace
lotar list --tasks-dir /repos/infra/.tasks --project INFRA
```

The examples assume the named status/priority values and custom fields exist in your configuration. A status filter also accepts a status that no project configures any more while tasks still hold it (`lotar list status:InProgress` after renaming the workflow), so those tasks can be found and moved to a current status; for other unknown values see [Unknown values](#unknown-values). A query without a project spans every project, so it also takes a status only some projects configure (`lotar list status:Blocked` finds every Blocked task); a query for one project takes only that project's statuses. A custom field named `sprint` is separate from the task's numeric `sprints` membership.

## Performance & etiquette

- Start with a project filter or keep the default page size (20) so listing remains fast on giant repos.
- JSON mode skips banners, which helps tools parse output quickly.
- If you script `lotar list`, prefer `--format json --log-level error` to keep stdout clean.

## Pagination

The default page size is **20** tasks. When there are more results, the text output ends with a hint showing the remaining count and how to fetch the next page:

```
  … 144 more task(s) not shown. Use --page 2 (or --offset 20) to see the next page, or --page-size <N> to change page size.
```

Use either of these patterns:

```bash
# Offset-based (0-based)
lotar list --page-size 50 --offset 50

# Page-based (1-based)
lotar list --page-size 50 --page 2
```

Notes:

- `--limit` and `--per-page` are aliases for `--page-size`.
- `--page` conflicts with `--offset` (pick one).
- In `--format json` the response includes `total`, `limit`, `offset`, `page`, `total_pages`, `has_more`, `has_previous`, `next_offset`, and `next_page` so callers can paginate without parsing text.

## Troubleshooting

| Symptom | Try this |
| --- | --- |
| “Task not found” or inconsistent IDs | Confirm you’re in the right workspace (`lotar status --explain` also prints context) or pass `--project`. |
| `Project 'WBE' not found. Existing projects: …` | `--project` or `project:` names no project (exit code 1). Use a listed prefix or the project's full name, in any letter case. A project without tickets is no error: it has an empty list. |
| Filters return nothing | Drop the custom-field term to make sure the field exists; custom keys must match your config names. |
| Sorting feels off | Ties between equal values always break by canonical ID ascending, even with `--reverse` (which flips the primary order only). Use `--sort-by field:<name>` for custom fields; tasks missing the field sort first ascending and last descending. |

Happy with your filter? Drop it into an alias or script for repeat use.
