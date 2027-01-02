# lotar task

The full task command group. Every task operation lives here. The most common ones also have top-level shortcuts (`lotar add`, `lotar list`, `lotar show`, `lotar edit`, `lotar status`, ...). Some operations exist only under `lotar task`: `relationships`, `delete`, `restore`, `archive`, `unarchive`, `move`, `timeline`, `history`, `history-by-field`, `diff`, `at` and `reference`.


## Invocation

```bash
lotar task <ACTION> [OPTIONS]
lotar tasks <ACTION> [OPTIONS]   # alias
```

- All global flags (`--project/-p`, `--tasks-dir`, `--format`, `--log-level`, `--verbose`) behave exactly as they do for the top-level commands because this mode reuses the same workspace/project detection logic.
- Running `lotar task` (or `lotar tasks`) with no action lists the available actions, as `lotar task -h` does; `lotar task <ACTION> --help` shows one action's arguments and options.
- A number on its own (`123`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched.

## Actions at a glance

| Action | Purpose | Shares handler with |
|--------|---------|---------------------|
| `add` | Create a task with the core fields. | `lotar add`. |
| `list` | Search/filter tasks with pagination helpers. | `lotar list`. |
| `show` (alias `view`) | Print one or more tasks with all their details. | `lotar show`. |
| `edit` (alias `update`) | Modify an existing task, optionally previewing changes. | `lotar edit` / `lotar update`; same pipeline as `lotar add`. |
| `status` | Change a task status (the new status is required here). | `lotar status`. |
| `priority` | Show or update priority. | `lotar priority`. |
| `assignee` | Show or update assignee. | `lotar assignee`. |
| `due-date` | Show or update due date. | `lotar due-date`. |
| `relationships` | List, check, repair, graph, or edit relationship categories. | Shared relationship service. |
| `effort` | Show, set, or clear effort estimates. | `lotar effort`. |
| `delete` | Soft-delete a task, or permanently remove it with `--hard`. | Delete helper. |
| `restore` | Restore a soft-deleted task. | Restore helper. |
| `archive` / `unarchive` | Move tasks into the project's `@archive` folder (read-only) or back. | Archive helper. |
| `move` | Move tasks to another project; old IDs keep working. | Move helper. |
| `renumber` | Give one copy of a number stored twice the next free number. | Move helper. |
| `timeline` | Changes, comments, event log notes, commits and agent jobs of a task, oldest first. | See [timeline](#timeline). |
| `history` / `history-field` | Git history utilities. | See `docs/help/history.md`. |
| `diff` | Show the latest (or specific) git diff for a task. | History/diff helper. |
| `at` | Print the file at a specific commit. | History helper. |
| `comment` | Add or list comments for a task. | `lotar comment`. |
| `reference` | List, add or remove links, repository files, code ranges and attachments. | Reference and attachment services. |

Each action below notes where it differs from the top-level shortcut; for behavior details see the dedicated help pages linked in the rightmost column.

## Action details

### add

```bash
lotar task add "Task title" [--type|-t] [--priority|-P] [--status] [--reporter|-R] [--assignee|-a] [--due|-d] [--effort|-E] [--description|-D] [--tag|-i TAG[,TAG] ...] [--field|-F key=value ...] [--finding KEY [--bundle NAME]] [--depends-on|--blocks|--related|--fixes ID[,ID] ...] [--parent|--duplicate-of ID]
```

- Uses the same pipeline as `lotar add`, so status/priority/type defaults, auto-tags, branch inference, and validation all match the dedicated command.
- `lotar task add` takes the same fields, `--finding`/`--bundle` and relationship flags as `lotar add`, but no `--dry-run` or `--explain`; use `lotar add` for those.

### list

```bash
lotar task list [QUERY...] [--assignee|-a <VALUE>] [--status|-s <VALUE>...] [--priority|-P <VALUE>...] [--type|-t <VALUE>...] [--tag|-i <VALUE>...] [--sprint ID...] [--due BUCKET] [--due-within DAYS] [--recent 7d] [--needs FIELDS] [--has KINDS] [--effort-min VALUE] [--effort-max VALUE] [--sort-by|-S FIELD] [--reverse|-R] [--page-size|-L N] [--offset N | --page N] [--deleted | --include-deleted] [--details] [--matches] [--sum FIELD...]
```

- Same as `lotar list`: `QUERY` uses the web search syntax (`status:todo mine:true has:tag field:area=billing`), see `docs/help/list.md`; the query is the one REST and MCP run.
- Sorting accepts `priority|status|effort|due-date|created|modified|assignee|reporter|title|type|project|id|tags|sprints|releases|relevance` or `field:<name>` and defaults to 20 results per page.
- `--details` adds task descriptions to the text output.
- `--matches` shows [where the search text matched](./list.md#show-the-matching-text) under each task.
- Use `--page-size` (alias: `--limit`) with `--offset` or `--page` to paginate.
- A task with children shows how many are finished after its effort: `| children: 2/3 done`. `parent:DEV-1` lists a task's children.

### show

```bash
lotar show <TASK_ID>...              # also: lotar view, lotar task show
lotar show DEV-12,DEV-15             # as: lotar show DEV-12 DEV-15
lotar show <TASK_ID>... --fields     # only status, assignee, tags and the other fields
lotar show <TASK_ID>... --fields status,assignee # only these fields
lotar show <TASK_ID>... --description # only the description
lotar show <TASK_ID>... --brief      # each comment as one line
lotar show <TASK_ID> --comment 3     # one comment in full
lotar show <TASK_ID> --comment 3,5-7 # several
lotar show <TASK_ID>... --last 2     # the newest two of each ticket
lotar show <TASK_ID>... --brief --last 2 # --brief, with the newest two in full
lotar --format json show <TASK_ID>...
```

- Prints the task's fields, relationships, description, acceptance criteria, references and comments. Empty sections are left out.
- Accepts the same IDs as other commands: `DEV-12`, `12` inside a project, an old ID of a moved task, or a soft-deleted task. A ticket of another registered repo works too, see [Tasks in another repo](#tasks-in-another-repo).
- `--format json` prints the full task as the REST API returns it, with its history.
- `--brief` prints each comment as one line: `#N`, date, author and the comment's first line, cut at 200 characters; `…` marks a comment that goes on. Report details (commits, checks, next step) are left out, and a last line names `--comment <N>`. With `--format json` the task has no `history`, each comment's `text` is cut the same way, and `report` and `review` are left out. This is the form agent jobs read a ticket in (DEV-884): the full form of a long-running ticket runs to tens of thousands of characters.
- `--brief`, `--comment` and `--last` shorten attachment names, which fill much of a ticket with many screenshots (DEV-2478). Plain `lotar show` and `--format json` always print everything:
  - With `--brief`, more than 5 attachments are one line after the other references: their number and [`lotar task reference list <TASK_ID> --kind attachment`](#reference), which prints names and paths.
  - In a description or comment with more than 5 attachment links, each prints as its caption: `[light 1920]` for `[light 1920](attachment:home-light-1920.<hash>.png)`, also for a picture. Links in code stay as written, and so does the rest of the text. A closing line says how many were shortened and names the commands for the names and the exact text. Don't save the shortened text back with `lotar comment --edit` or `lotar task edit -D`: take it from `--format json`.
  - The one-line comments of `--brief` are only cut at 200 characters, as above.
- A task with children prints a `Children (2 of 3 done)` section after its relationships: one line per child with its ID, status and title. `--format json` has the same as `child_progress` (`done`, `total`, `children` with `id`, `title`, `status`, `done`, and `configured_status` when the project spells the status with other letter case).
- Several IDs (repeatable or comma-separated) print each ticket in the order given, with a blank line between them; a ticket named twice, also by another form of its ID, is printed once. An ID that isn't found prints its error on stderr after the other tickets, and the exit code is 1.
- `--fields` prints only the ID and title line and the field lines (status, priority, type, assignee, reporter, due date, effort, tags, sprints, releases, created, modified, custom fields; the web link when there is one), without relationships, children, description, acceptance criteria, references and comments. When the description has checkboxes, a last line counts the ticked ones: `Checkboxes: 3 of 5`. It takes several IDs and can't be combined with `--description`, `--brief`, `--last` or `--comment`. With `--format json` the task has the same fields, named as in the full JSON, and `checkboxes` (`{"done": 3, "total": 5}`, left out when there are none).
- `--fields status,assignee,tags` prints only the ID and title line and the named fields, one line each in the order named; a field without a value prints as its empty label (`Assignee:`). `--fields=status,tags` and names before the ID (`lotar show --fields status DEV-12`) work too.
  - A name is that of a printed line or a JSON key, in upper or lower case: `type` or `task_type`, `due` or `due_date`, `deleted` or `deleted_at`, also `url`, `archived` and `checkboxes`. `custom_fields` stands for all custom fields that are set; one custom field goes by its own name. A built-in name wins over a custom field of the same name.
  - After `--fields`, a word that is a number or ends in `-` and a number is a ticket ID. Name a custom field spelled like that with `=`: `--fields=area-2`.
  - With `--format json` the task has `id`, `title` and the named fields under their JSON keys, custom fields inside `custom_fields`; one without a value is `null` or an empty list.
  - A name that is no field of any of the tickets is an error (exit 1) that lists the valid names, before any ticket is printed. Description, comments and relationships are no fields: use `--description`, `--brief`, `--comment <N>` or `lotar task relationships <TASK_ID>`.
- `--description` prints only the ID and title line, a blank line and the whole description as stored: not indented, every attachment link in full. Fields, relationships, children, acceptance criteria, references and comments are left out. A ticket without a description prints `No description for DEV-12.` under its title line, and the exit code is 0. It takes several IDs and can't be combined with `--fields`, `--brief`, `--last` or `--comment`. With `--format json` the task has only `id`, `title` and `description`, which is `null` when there is none.
- For the status and assignee of several tickets, one line each, use [`lotar list 'id:DEV-12,DEV-15'`](./list.md) instead: it names an ID that doesn't exist on stderr and still exits 0.
- `--comment <N>` prints only comment `#N` in full, with its report. A list with ranges (`3,5-7`) prints those comments in number order, each once, with a blank line between them; a range spans at most 1000 numbers. `--last <N>` prints the newest `N` comments in full, all when there are fewer; 0 is an error, and deleted comments don't count.
- A comment number given on its own (`9`, or the 9 in `1-3,9`) that is 0, past the last comment or a deleted comment is an error (exit 1) that names the range; the other listed comments are still printed.
- A range may run past the last comment: `--comment 1-30` prints the comments it holds, and when it leaves numbers out, one line on stderr says which comments the ticket has. Only a range that holds no comment is an error (exit 1), one line per range; the other listed comments are still printed. A number given both alone and in a range counts as given alone.
- `--last <N>` with several IDs prints each ticket's newest comments under a line with its ID and title; a ticket without comments says so.
- `--brief --last <N>` prints what `--brief` prints, but with the newest `N` comments in full. It takes several IDs too.
- `--comment` takes a single ticket and can't be combined with `--brief` or `--last`, because comment numbers belong to one ticket.
- With `--format json`, one ID prints that task and `--comment <N>` with one number prints that comment. Several print one document, also when some or all are missing; the errors go to stderr:
  - several IDs: `{"tasks": [...], "not_found": ["DEV-99"]}`, each task as for one ID, `not_found` with the IDs as typed; with `--last <N>` each task's `comments` has only the newest `N`;
  - `--comment` with a list or range, and `--last` with any number on one ID: `{"id": "DEV-12", "comments": [...], "not_found": [9]}`, each comment with its `number`, `not_found` with the missing numbers given on their own; a range that holds no comment adds nothing to it, but the exit code is 1;
  - `--brief --last <N>`: the `--brief` JSON of each task, with the newest `N` comments whole (full `text`, `report` and `review`).
- With [`server.public_url`](./config-reference.md) set, the second line is the ticket's web link (`https://lotar.example.com/task/DEV-12`), and the JSON has it as `url`.

### edit

```bash
lotar task edit [TASK_ID] [--select QUERY] [--title|-T] [--type|-t] [--priority|-P] [--reporter|-R] [--assignee|-a] [--effort|-E] [--due|-d] [--description|-D] [--append TEXT] [--check TEXT|N ...] [--uncheck TEXT|N ...] [--tag|-i TAG[,TAG] ...] [--untag TAG[,TAG] ...] [--field|-F key=value ...] [--dry-run|-n]
```

- Also available as `lotar edit <TASK_ID> …` and `lotar update <TASK_ID> …`.
- `--select '<query>'` makes the same edit on every task the query matches, in the [search syntax of `lotar list`](list.md#filters-in-the-query), together with a named task if one is given: `lotar edit --select 'tag:web status:done' -F fixed_in=0.15.0`. Each task is checked on its own; the command reports the tasks it updated, the ones the edit left unchanged and the ones it could not edit, and fails when any could not be edited. A blank query is refused, and so is one that excludes a [misspelled filter](list.md#filters-in-the-query) such as `-asignee:bob`, before any task is changed.
- An edit that leaves the task as it was, such as `--untag` with a tag it doesn't have, writes nothing, prints `Nothing changed in '<ID>'` and exits 0. With `--select` those tasks aren't counted as updated: `Nothing changed in 2 task(s): DEV-12, DEV-9`.
- A status or assignee change [held for the ticket's running agent job](agent.md#status-and-assignee-during-a-job) isn't "nothing changed": the command says when it applies (`DEV-12: ravi will be assigned when job <job> ends`). Other fields of the same edit are written at once and reported as updated.
- With `--format json` an edit of one task prints `status`, `message`, `task_id`, `changed` (`false` when nothing was written) and `task`, and `deferred` when a change is held. With `--select` it prints `status`, `action`, `dry_run`, `updated` and `unchanged` (lists of IDs), `failed` (`{"id", "error"}` each) and, when changes are held, `deferred` (`{"id", "message", "outcome"}` each); a task with only a held change is in neither `updated` nor `unchanged`. Both lists stay empty in a dry run, which prints a preview per task.
- An empty value clears the due date, effort, assignee or reporter: `lotar edit DEV-12 --due "" --effort ""`.
- `--field key=value` sets one custom field and keeps the task's other fields; `--field key=` drops the field. The name can't be empty: `--field =value` is refused, and `--field =` drops a field an earlier version saved without a name.
- `--tag` adds tags and `--untag` removes them, whatever their case; both can be given several times or take a comma list: `--tag ui,api` is `--tag ui --tag api`. A tag that isn't allowed is named and the task stays as it was. When the task holds a tag saved with its comma, such as `ui,api` from an earlier version, `--untag ui,api` removes that one and leaves `ui` and `api`; `--tag ui,api --untag ui,api` turns it into the two tags.
- To change a tag's letter case, add the new spelling and remove the old one: `--tag Bug --untag bug` turns `bug` into `Bug`. The added spelling stays, every other one goes. With the same spelling in both (`--tag bug --untag bug`), `--untag` wins and the tag is removed.
- `--tag`, `--untag` and `--field` change the tags and fields as they are stored when the edit is written, so tag and field edits at the same time both stay. When two set the same field, the last one written wins.
- `--description -` (`-D -`) reads the new description from stdin, trailing newlines trimmed, like `lotar comment -F -`; with `--select` every matching task gets the same text. When stdin can't be read the command fails and changes nothing. `lotar task add -D -` works the same way.
- `--append <TEXT>` adds the text to the end of the description after a blank line and leaves the rest as it is; a blank description becomes the text. `--append -` reads it from stdin as `-D -` does. Blank text is refused.
- `--check <TEXT|N>` ticks one Markdown checkbox (`- [ ]`) of the description and `--uncheck <TEXT|N>` clears one; both can be given several times. A whole number is the box's position, counted from 1; anything else is part of the item's text as written, upper and lower case included. Boxes in code blocks don't count.

  ```bash
  lotar edit DEV-12 --check 1 --check "docs describe it" --append "Checked on macOS only."
  ```

  The text output then says what the ticket has now, so there is no need to print it again:

  ```text
  ✅ Task 'DEV-12' updated successfully
  Checkboxes: 2 of 3
    Open: 3. The help page names the option
  ```

  - After `--check`, `--uncheck`, `--append` or `--description` it has the count of ticked boxes, as `lotar show --fields checkboxes` does; a description without checkboxes has no such line.
  - After `--check` or `--uncheck` it also lists the open boxes with the number `--check` takes, each cut to one short line: the first 10, then how many more are open.
  - After `--tag` or `--untag` it has a `Tags:` line with all tags of the ticket.
  - The lines also follow `Nothing changed in '<ID>'`, and include what automation rules and other edits changed meanwhile. `--select` and `--dry-run` don't print them; `--format json` has the whole ticket in `task`.

  When a value matches no box or more than one, or one box is both checked and unchecked, the command changes nothing and lists the boxes with their numbers. A box already in the wanted state is fine. With `--append`, the boxes are looked up before the text is added.
- `--append`, `--check` and `--uncheck` change the description as it is stored when the edit is written, so two edits at the same time both stay. They can't be combined with `--description`. With `--select` they apply to every matching task; one where a box can't be told is reported as failed and the others are updated.
- Validates and normalizes edits in the task's project context, including `@me` handling, before updating through the shared task service.
- When `auto.populate_members` is enabled, new reporter/assignee members and the task edit are saved in one coordinated transaction. Validation or write failures do not leave member configuration changes behind; a pending transaction that cannot be safely recovered blocks the edit.
- `--dry-run` lists each field the edit would change with its old and new value, and nothing else. Values read as in `lotar show`, an unset or cleared one as `(empty)`; a changed description is shown in full, old and new. An edit that changes nothing prints `Would change nothing in '<ID>'`.

  ```text
  $ lotar edit AB-3 --title New --effort 3h --untag ui --dry-run
  DRY RUN: Would update 'AB-3':
    Title: Old → New
    Effort: (empty) → 3.00h
    Tags: api, ui → api
  ```

- With `--format json` the preview has `status: "preview"`, `action: "edit"` and `task_id`, then `task_type`, `priority`, `assignee`, `due_date` and `tags` with the values as the edit gives them (`-a Bob` is `Bob` here, also when `bob` stays saved), `description` when the edit sets it, and `changes`: one `{"field", "old", "new"}` per changed field, named as in [`lotar changelog`](./changelog.md), empty when nothing changes. For `custom_fields`, `old` and `new` hold only the fields that change.
- A dry run writes nothing and refuses the same values as the edit itself. It lists what the task's history would record, so a configured default (`default.tags`) that the edit fills into a field you didn't set is not listed. It doesn't tell whether an automation rule would refuse the edit, or whether a running agent job would hold back an assignee.
- Dry runs validate membership against an in-memory member list without writing task or configuration files.
- Backlog and sprint task order is stored in collection metadata, not task fields. Use row drag-and-drop or `lotar sprint order`; see [manual backlog ordering](./sprints.md#manual-backlog-ordering).
- Status/assignee changes in a [review state](./config.md#review-states) (`review.states`; unset, `NeedsReview` and `Review`) require the reporter or an explicit project reviewer from `review.reviewers`; empty lists keep reporter-only behavior. Reporter metadata is preserved and history records the acting identity. See [review resolution](./status.md#review-resolution).

### status

```bash
lotar task status <TASK_ID> <NEW_STATUS> [--assignee <HANDLE>]
```

- This alias always supplies a new status and therefore writes immediately; use `lotar status` if you need to inspect the current status or run `--dry-run/--explain`.
- `--assignee` sets the assignee in the same write; an empty value clears it.
- See `docs/help/status.md` for validation, auto-assign semantics, and output formats.

### priority

```bash
lotar task priority <TASK_ID> [NEW_PRIORITY]
```

- Without `NEW_PRIORITY` it prints the current value; otherwise it validates and updates the task, like `lotar priority`.
- Refer to `docs/help/priority.md` for supported values and renderer output.

### assignee

```bash
lotar task assignee <TASK_ID> [NEW_ASSIGNEE]
```

- Accepts raw emails, usernames, or the `@me` token (resolved via the identity chain in `docs/help/precedence.md`).
- `lotar task assignee` has no `--dry-run` or `--explain`; use `lotar assignee` if you need a preview.

### due-date

```bash
lotar task due-date <TASK_ID> [NEW_DATE]
```

- `NEW_DATE` accepts absolute (`YYYY-MM-DD`) or relative values (`tomorrow`, `+3d`, etc.) as described in `docs/help/due-date.md`.
- Preview/explain flags are only available via the top-level `lotar due-date` command.

### relationships

```bash
lotar task relationships <TASK_ID> [--kind <KIND> ...]
```

- `--kind` accepts any combination of `depends-on`, `blocks`, `related`, `parent`, `children`, `fixes`, `duplicate-of` and filters the output accordingly. Any letter case works, and so do `depends_on` and `duplicate_of`, the spelling of ticket files and JSON; the same holds for `--kind` of `add` and `remove` and `--from`/`--to` of `move`.
- Loads relationships from storage and renders them in text or JSON form.

#### Check and repair

```bash
lotar --project APP task relationships check
lotar --project APP --format json task relationships repair --dry-run
lotar --project APP --format json task relationships repair --dry-run --issue-id "<diagnostic ID>"
lotar --project APP task relationships repair --apply --expected-revision "<repair-preview revision>"
```

`check` is read-only and exits nonzero for blocking findings or incomplete data.
Warnings remain visible but do not alone fail the check. Links to or from a
soft-deleted task are warnings: soft delete keeps them so `restore` brings them
back. Inspection and repair
preview do not initialize missing task directories or recover pending journals.
Application is explicit and requires the **repair preview's** revision, bound to
its scope (the `--project`, or all projects of the folder without one), selected
issue IDs and inventory; graph/check revisions are not interchangeable tokens.
Apply with the same `--project` and `--issue-id` options as the preview: an
unscoped preview applies unscoped, to every project in the folder, also
through a [`lotar serve` hub](serve.md#writes-through-the-instance) that serves
the folder. Alias-only repairs preserve duplicate multiplicity, duplicate
repairs preserve the retained spelling, and missing-mirror repairs do not normalize
other entries in that field. Batch repair may perform combined normalization.
If inputs changed, obtain and review a fresh preview.

A custom field change is recorded per field, as `field:<name>` with that
field's old and new value only: a field set for the first time has no old
value, a removed one no new value. `lotar task timeline` shows it as
`foo qux → zzz`. Older entries named `custom_fields` hold all of the ticket's
custom fields before and after the edit, and stay as written.

`lotar task timeline`, the task panel's Timeline tab and the activity drawer say
a link change in words, such as `relationships - depends-on APP-2, + blocks APP-2`;
the file, JSON, REST and MCP keep the stored `removed: {"depends_on":["APP-2"]}` and
`added: {"blocks":["APP-2"]}`.

Relationship history stores only the added and removed values, and description
history only a line count such as `+3 -1 lines`: `lotar task diff` and
`lotar task at` show the full texts from git. A batch repair also previews and
compacts older relationship and description history on writable active tasks
in the selected scope. History-only repairs preserve the task's modification
time and the original entries' timestamps and authors. Relationship entries
that only record ordering or use an unrecognized format are kept as written.
The same repair removes the `comment_added` markers older files kept for each
comment (the comment carries its own time and author); an entry that also
records other changes keeps them.

Coordinated inspection may initialize ignored advisory lock files and the
coordinator directory inside existing tasks roots, including external context.
It never creates an absent tasks root or changes task, configuration, history, or
transaction-journal data. Concurrent inspection requests share read locks.
Transient writer contention is retried with a bounded 500 ms wait budget; the
entire partial lock set is released before retrying. Persistent contention,
unsupported/unwritable synchronization or pending recovery remains an explicit
unavailable result rather than a clean check.

Safe repairs deduplicate proven identities and add unambiguous reciprocal
assertions on active tasks. Review the preview: restoring a mirror may undo an
intentional manual deletion of just one side. Repair does not guess missing IDs,
create placeholder tasks, delete edges, break cycles, choose parents, restore
deleted tasks, change statuses, or request agent jobs. Unreadable or ambiguous
data is not treated as an absent dependency. See [Task Model](./task-model.md).

#### Edit categories

```bash
lotar task relationships add APP-42 APP-9 --kind depends-on
lotar task relationships move APP-42 APP-9 --from depends-on --to blocks
lotar task relationships remove APP-42 APP-9 --kind blocks
lotar task relationships add APP-42 APP-8 --kind parent --expected-current APP-7

# Several links in one call
lotar task relationships add APP-42 --depends-on APP-9 --related APP-10 --related lotar:DEV-374
# APP-42 depends-on APP-9: added
# APP-42 related APP-10: exists already
# APP-42 related lotar:DEV-374: added
lotar task relationships add APP-42 APP-11 APP-12 --kind blocks
lotar task relationships add APP-42 APP-11,APP-12 --kind blocks   # the same
```

`add` takes either targets of one `--kind` (repeatable or comma-separated), or the link flags of
[`lotar add`](./add.md#relationships) (`--depends-on`, `--blocks`, `--related`
and `--fixes`, each repeatable or comma-separated, `--parent` and `--duplicate-of` once), not both.
Several links are stored all or none: when one is refused (a missing task, a
cycle, a second parent), the command fails, nothing is written, and the error
names every refused link and why. A link that exists already is reported and
doesn't stop the others. The output has one line per link; `--format json` lists
them in `links` (`kind`, `target`, `added`) next to `changed`, `changed_tasks`
and `revision`, the fields a call with a single link answers. `--expected-current`
works with a single link only: a task that has a parent, or is a duplicate,
gets another one only when the option names the current one, which the error of
a refused call shows. A parent in another repo is replaced by one here only
after you remove it. REST: `POST /api/relationships/add`.

Kinds are relative to the first, focused task. Adding Depends on maintains the
target's Blocks assertion; changing Depends on to Blocks reverses dependency
direction in one operation. Removing a relationship removes its reciprocal too.
Set `auto.reciprocal_relationships: false` (globally or per project) to write
only the focused task's side; removal still clears both sides. A link to an
archived task is written only on the focused task's side too: the archived task
is read-only, so it doesn't list the link, and `check` doesn't report the
missing side as an issue.

`remove` can clear a stored link from either side even if one task is missing.
If neither side lists that link, two existing local tasks give `changed: false`
and exit 0. An unknown local ID makes the command name it and exit 1 without
writing. A target in another repo (`<repo>:<ID>`) need not resolve for removal.
A link stored as a plain ID (`APP-9`) is removed by that ID, also when its project
is now only in another repo; a `<repo>:APP-9` link next to it stays.

Mentioning another ticket's ID in a description or comment (`see APP-9`) adds a
Related link to it, unless the two are already linked in any way. Only newly
written mentions count, so removing such a link by hand sticks, and links are
never removed when the text changes. A task in a project git tracks gets no link to
one in a project it doesn't track (ignored or never added, such as a local
scenario project), since a clone would lack it; a new project links once it is
committed. Turn this off
with `auto.link_mentions: false`.
Other categories between the same pair remain intact. Parent/Duplicate of
replacement requires the expected current target, preventing silent replacement
after another edit. Cross-project edits within the same tasks root are supported;
cross-workspace writes are refused.

The task panel uses compact category rows. Use each row's plus button to add a
link, drag a chip between categories to change its kind, and use its x button to
remove it. Direction reversals and occupied singular destinations require explicit
confirmation. The dependency preview stays collapsed until requested. Relationship
changes arrive through live backend updates without a manual reload or loss of
the current panel scroll/draft. Following a task link preserves browser history:
Back returns to the previous task, including when opened over another view.

#### Tasks in another repo

```bash
lotar task relationships add STD-54 lotar:DEV-374 --kind depends-on
lotar task relationships STD-54
#   depends-on:
#     - lotar:DEV-374 [Todo] Release v0.15.0 https://lotar.pyxzl.net/task/DEV-374
```

A ticket can depend on, or be related to, a ticket in another repository's
LoTaR: write `<repo>:<ID>`, where `<repo>` is a name in the global
[`repos`](./config-reference.md) setting (`repos: { lotar: ~/Development/lotar }`).
Only `depends_on`, `related`, `parent` and `children` hold such references
(for epics across repos, see [Epics and child progress](#epics-and-child-progress)),
and only the focused task changes: the other repo is never written and does not know the dependent.
Adding one checks that the task exists there. A plain ID such as `DEV-374`
works too when its project is in no tasks folder of this repo but in exactly
one registered repo: it is stored as `lotar:DEV-374`, also through a
[hub](./serve.md#hub) and by [`lotar add`](./add.md). `task relationships`, `show`
and `task relationships --format json` (as `cross_repo`) show its status,
title and link (the other repo's `server.public_url`).

```bash
lotar show DEV-374            # from the standards repo
# From repo lotar: /home/ann/Development/lotar/.tasks
# DEV-374  Release v0.15.0
```

`lotar show`, `lotar task timeline`, `lotar task reference list` and
`lotar task relationships <ID>` read a
ticket of another repo the same way, by `<repo>:<ID>` or a plain ID. Text output
starts with the repo and tasks folder it came from; `--format json` prints the
same JSON as in that repo. A project in a tasks folder of this repo always wins:
a number it lacks is `not found`, without a look elsewhere. So is a ticket whose
project is in no registered repo, or in several (the error names them; use
`<repo>:<ID>`). Registered folders that are missing or unreadable are skipped.
[`lotar agent list-jobs --ticket <ID>`](./agent.md) lists the agent jobs of such a
ticket by the same rules, except that a project in no registered repo is no
error: it says `No job logs found`, as for a local ticket without jobs.
To search every registered repo at once, use
[`lotar list --all-repos`](./list.md#all-registered-repos).
All of this works in a linked git worktree too, without `--tasks-dir`: the repos
registered by the [hub](./serve.md#hub) that serves its main checkout count there,
after the worktree's own `repos` and before your home config's. This repo's own
tickets and other settings come from the worktree's tasks folder, or, when git
ignores that folder and the worktree has none, from the
[main checkout's](./precedence.md#tasks-directory-resolution), also for commands
that change a ticket.
When the worktree has its own tasks folder and only the main checkout has the
ticket (it was filed after the worktree's commit), `show`, `status`, `comment`,
`assignee`, `task edit` and the other commands that open one ticket say `not found`
and name the main checkout's folder: `The main checkout has <ID>: use --tasks-dir
<folder>`. They read and change nothing there by themselves, and say nothing of it
when `--tasks-dir` or `LOTAR_TASKS_DIR` chose the folder.
Commands that change a ticket (`status`, `assignee`, `comment`, `task edit`, ...)
refuse one of another repo and write nothing; the error names the repo and the
`--tasks-dir <folder>` to use.

Dependency evaluation reads the other repo's task each time, by that repo's
done-state policy, so a dependent counts as unblocked once the other ticket is
done. A reference that cannot be read (repo not registered, folder missing,
task missing or deleted) is unresolved: the prerequisite stays open, as for a
deleted local one, and `task relationships check` warns (`external_unresolved`)
without failing. Such references are not part of the local graph or its
repairs, and `lotar:DEV-12` in a description is not linked as a mention.
In the web task panel's Relationships tab such a chip shows the other task's
status (or `unresolved`, with the reason on hover) and opens its link in a new
tab; without a `server.public_url` there it is plain text. Type `<repo>:<ID>`
into Depends on or Related to add one; it can only be dragged between those
two. The status is read when the tab opens or the chips change. The other repo
cannot notify this one when its ticket closes:
the dependency counts as done the next time it is evaluated, for example when
an agent job for the dependent starts, and `lotar automation run` fires the
dependent's [`unblocked` rules](./automation.md#when-prerequisites-are-done).

#### Explore dependencies

```bash
lotar --project APP --format json task relationships graph --root APP-42 --depth 2 --max-nodes 100
```

`--filter '<query>'` keeps only tasks matching a query in the [web search syntax](./list.md#filters-in-the-query), the same as the Dependencies page filter, e.g. `--filter 'status:todo tag:ui'`. Referenced tasks outside the filter stay as context.

The graph coalesces reciprocal declarations into one typed edge with stored
provenance. Dependency arrows run from prerequisite to dependent. Graph depth is
bounded to 0-8 and node count to 1-500; partial/truncated output is explicit and
the CLI exits nonzero for incomplete graph data. Parenthood does not itself imply
a dependency, and transitive dependencies are not written as extra direct links.

In the UI, expand the Relationships tab's dependency preview or open the
Dependencies navigation tab. Its visibility is controlled in Preferences, like
other navigation tabs; hiding it does not block direct links. The compact task
view and full page share an accessible task/edge list and optional diagram. The
text list is expanded by default without the diagram and collapsible alongside it.
Independent relationship choices expose hierarchy, related, fixes, and duplicate links; unresolved
nodes and cycles stay visible. Activating a task card or connection endpoint on
the full page drills into that task as the graph root and opens its details in
one browser-history entry, preserving project, relationship choices and other
filters. Back/Forward restores the previous graph root and corresponding details;
closing details keeps the current root. Inline task-panel previews retain their
ordinary task-navigation behavior. The full page's **Fix relationships** button opens a safe-repair preview;
review its project/workspace scope and confirm before any task data changes. On a
[hub](serve.md) it needs a project, since a repair changes one repository.
Repairable problem cards also have **Fix** actions. These preview only the chosen
problem, not every safe fix in the project; the selected issue IDs are bound to
the preview revision and must match when applying. Unsafe problems require manual
review instead of choosing a cycle edge or parent automatically.

The full page uses one shared search for text, structured filters, and task
lookup by ID or title. Choose a task suggestion or press Enter on an exact ID to
explore one task and its connections; ordinary text searches more broadly.
An exact ID names a listed project (`SHOP-1`, also typed `shop-1` or `SHOP-001`)
or an existing ticket, also by the ID it had before it moved. Other text of that
shape, such as `utf-8`, is searched and opens no ticket.
Typing an exact full ID or a unique numeric ID highlights its visible match
without requiring a suggestion click, navigation, or dismissal of completions.
Ambiguous numeric matches are not chosen arbitrarily. Shared task suggestions
rank exact canonical IDs and numeric suffixes ahead of prefixes and textual
matches before applying the result limit, with deterministic natural-ID ties.
Type-filter suggestions also work when editing a token in the middle of search.
Clearing search removes the selected task scope while retaining other conditions.
**Fields** controls the details rendered directly on diagram and list cards,
with choices saved per project. Cards use the compact Board header, badges, and
wrapping metadata rather than a hover-card definition list. There is no separate
graph hover-only layer. Saved search and conditions restore both input and
matching results when returning to the view; explicit route values take priority.

The standard Filters panel includes **Relationship types** checkboxes and Depth
through its view-options extension. Any combination, including no types, is
valid; dependencies are not forced on. **All** selects or clears the whole group
and indicates partial selections. Only the selected connections are followed to
show context. Diagram connections use differentiated strokes, arrow styles, and
the matching legend without per-arrow text clutter. Accessible SVG titles and
the styled Connections list identify their types. Color is supplementary, not
the only way to identify a link. Parallel relationship types remain separate.
The diagram grows with the viewport, and the task list uses bounded compact
cards rather than full-width rows. Diagram frames and connection rows fit their
content instead of reserving an empty right gutter; wider graphs remain scrollable.
Many-stage graphs scroll inside the plot without widening the page. Tasks without
connections in the selected relationship types are hidden by default; enable
the **Show unlinked tasks** toggle inside Filters to include them. It is aligned
with Connection range and uses the same pressed-state button styling as other view controls. Explicitly
focused or exact-ID matched tasks and unresolved diagnostic context remain visible.
During a root reload, the previous view retains its geometry but is clearly
inactive until the requested snapshot arrives. The plot keeps its viewport height
and page position; inner scroll clamps naturally when the new graph is smaller,
so the newly focused card stays reachable without blank retained canvas extents.
View changes refresh only the affected data/components, not the search or page.
Status, priority, type, assignee, tag, sprint, date, and custom filters are applied
by the backend before the node limit; connected tasks outside the filters remain
labeled as context. Sorting determines bounded selection and order within each
dependency stage, without reversing prerequisite direction. The diagram uses
dependency stages rather than a fixed grid and groups cycles explicitly. With no
visible connections, the task list is the default view.

**Connection range** counts shortest hops from the selected task, or from each
matching task when no single task is selected. Stages are ordering columns, not
hop distances. For `A -> B -> C -> D`, focusing C with two hops includes A, B, C,
and D, producing four stages although every task is at most two links from C.
When unlinked tasks are hidden, relationship-kind and connectivity selection
occurs before the node budget so recent standalone tasks cannot crowd out the
connected graph. Partial projections still report their explicit node limit.
An accepted empty result shows the empty state rather than a retained blank plot.
The previous plot may remain inactive while loading, but not after an empty result
has been confirmed.

**Tasks in this graph** lists the returned tasks; **Connections** explains their
visible links in a responsive multi-column grid. **Problems shown in this graph**
uses severity-marked cards with readable titles, affected-task links and
safe-fix/manual-review guidance, and reports only what is detected in
that bounded view. **Validate project/workspace** checks the complete selected
scope, regardless of graph focus, depth, relationship choices, or filters. The URL
uses `relationships` for the comma-separated connection kinds (`none` for an
empty selection) and `type` for task-type filters. Older `layers` and layer-only
`type` links remain readable.

`lotar verify` checks configuration, relationships and TODO comments in one
read-only run (see [verify](./verify.md)). `scan --dry-run` previews what a scan
would change; a normal `scan` writes files.

#### Epics and child progress

A task's children are the IDs in its `children` list plus every task whose `parent` names it, so both count when [`auto.reciprocal_relationships`](./config-reference.md) is off. A child counts as finished in a done state of its own project or in one of its [`issue.wont_do_states`](./config.md#wont-do-states). `lotar show`, `lotar list`, the task list, board cards and the task panel show how many children are finished; the board can group by parent.

When the last unfinished child of a task of type `Epic` finishes, the epic is set to its project's `Done` state (or its first done state) and gets an automation comment naming each child and its status. The epic keeps its assignee. Reopening a child afterwards leaves the epic as it is, and other types, such as a Feature with children, never close by themselves. A close that fails is reported as an `automation_failed` event and leaves the child's change in place.

An epic's `children` may name a ticket in another repo as `<repo>:<ID>` (see [Tasks in another repo](#tasks-in-another-repo)): `lotar task relationships add STD-521 gairola:G-48 --kind children`. It is read from that repo each time and counts in the progress by that repo's done and won't-do states; `show`, `--format json` (`child_progress.children[].url`) and the task panel show its status, title and link. One that cannot be read (repo not registered, folder missing, ticket deleted) is listed as unresolved, with the reason, and counts as not finished, so an unavailable repo never closes an epic. A ticket in another repo finishing never tells this repo, so [`lotar automation run`](./automation.md#running-rules-on-a-schedule) closes each open Epic whose children, in every repo, are all finished, reported as `epic-close` (`lotar automation run epic-close` runs only that). A task's `parent` may name an epic in another repo too; it shows that epic's status and title, but the epic counts it only when its own `children` lists it, since the other repo is never written. Replacing a parent needs `--expected-current`, and a parent in another repo is removed before a local one is set.

### effort

```bash
lotar task effort <TASK_ID> [NEW_EFFORT] [--clear] [--dry-run] [--explain]
```

- Wraps the primary `lotar effort` command, so it supports previews, explanations, and clearing effort values. See `docs/help/effort.md` for accepted formats (`2d`, `5h`, point counts, etc.).

### delete

```bash
lotar task delete <TASK_ID> [--hard] [--dry-run] [--force | --yes | -y]
```

- Default deletion keeps the YAML file, sets `deleted_at`, and hides the task from normal views. It preserves the task's content, ID, attachment references, and sprint memberships.
- Soft delete and restore leave `modified` unchanged. Lifecycle operations append timestamped history entries; repeating an operation that is already applied does not change history.
- `--hard` permanently removes the task file and drops it from every sprint that lists it. Attachment blobs are **not** deleted: warnings list retained attachments, detectable incoming task relationships and the sprints it was removed from. Related task files are not rewritten.
- A hard-deleted number can be handed out again: when it was the highest in its project, the next new task gets the same ID (a warning says so) and inherits whatever still points at it, such as links in other tasks, commit messages and TODO comments. Soft delete keeps the number reserved.
- `--force`, `--yes`, and `-y` only skip confirmation; they never select hard deletion. Without one of them, deletion asks on the terminal (on stderr); with `--format json` or when stdin is not a terminal it fails with an error instead of prompting, and answering anything but `y` exits 1. `--dry-run` previews the selected deletion mode without writing.
- Use `lotar list --deleted` to list deleted tasks, or `--include-deleted` to list active and deleted tasks together. These flags are mutually exclusive.
- Physical file removal remains supported. Missing IDs do not prevent other tasks from loading. ID allocation uses the highest numeric filename anywhere in the project folder (subfolders and `@archive` included) plus one: tombstones reserve IDs, while removing the highest file permits its number to be reused. Reuse can associate old relationships, Git history, and agent records with a different task; increment the filename manually when retaining that distinction matters.

### restore

```bash
lotar task restore <TASK_ID> [--dry-run]
```

- Clears `deleted_at` while keeping the same ID, content, and surviving sprint memberships. The task becomes visible normally again.
- `--dry-run` previews restoration without changing task data.
- Restore requires values compatible with the current project configuration; it does not invent a replacement workflow status.
- Hard-deleted tasks cannot be restored by this command because their file is gone. User-managed history or backups remain independent recovery options.

### archive / unarchive

```bash
lotar task archive [TASK_ID...] [--select '<query>'] [--dry-run|-n]
lotar task unarchive [TASK_ID...] [--select '<query>'] [--dry-run|-n]
```

- Archiving moves the task file into its project's `@archive` folder, keeping the path below the project folder (`DEV/web/12.yml` becomes `DEV/@archive/web/12.yml`); unarchiving moves it back. Nothing else in the file changes except an `archived`/`unarchived` history entry; status, links and `modified` stay as they are.
- Archived tasks are left out of lists, search, boards, task stats and tag suggestions unless a query asks for them with `archived=yes` (only archived) or `archived=all`. Looking a task up by ID still finds it, so links, the dependency graph and sprint history keep working, and a `Done` dependency stays done.
- Archived tasks are read-only everywhere (web UI, CLI, REST, MCP, automations). To change one anyway, add the global `--force-archived` flag (`lotar --force-archived comment DEV-12 -m "..."`); REST takes `?force_archived=true` and MCP `force_archived: true`.
- A link from an active task to an archived one (`lotar add --related DEV-12`, `task relationships add`, a finding that comes back after its done ticket was archived) is stored only on the active task: the archived task's file stays unchanged, so `show`, REST, MCP and the web UI list the link on the active task alone. `task relationships check` doesn't report the missing side; once the task is unarchived, it does, and `repair` adds it. Adding a link with the archived task as the focused task is refused; with `--force-archived` both sides are written.
- `--select` takes the same query as `lotar list` and adds every match: `lotar task archive --select 'status:done -recent:30d'` archives finished tasks nobody changed for 30 days. For `unarchive` the query looks inside the archive. Run it from cron or CI to archive on a schedule, or use the automation action `archive: true` to archive right when something happens. A query that excludes a [misspelled filter](list.md#filters-in-the-query) is refused.
- A task whose file can't be read, for example with merge conflict markers in it, is neither archived nor unarchived: the file stays where it is and the error names it. Repair the file first. The other tasks of the command are still moved.
- Soft-deleted tasks can be archived too. Unarchiving requires the stored status, priority and type to be valid under the current configuration, like `restore`.
- Tasks can also be grouped in any subfolder of their project folder by hand (`DEV/backend/12.yml` is still `DEV-12`). Folders starting with `.` or `@` are not scanned, except `@archive`. Moving a file with `git mv` archives it just like the command does. A number stored twice in one project (for example after a merge that brought in a file in another folder) is listed once with a warning, and changes to that ID are refused until one copy is removed or given a new number with [`task renumber`](#renumber).
- LoTaR versions before 0.11 only read the top level of a project folder: they do not see nested or archived tasks and can hand out their numbers again. Upgrade every client before archiving or nesting tasks.

### move

```bash
lotar task move [TASK_ID...] --to <PROJECT> [--select '<query>'] [--status S] [--type T] [--priority P]
                [--reporter R] [--assignee A] [--field key=value ...] [--dry-run|-n]
lotar task move <OLD_ID> --record <NEW_ID>
```

- The task gets the next free number in the target project (`DEV-12` becomes `WEB-40`) and keeps its title, description, comments, references, attachments, tags, relationships, sprints and history. Its history gains a `moved` entry and `moved_from: [DEV-12]` lists its earlier IDs. The target project must exist; name it by its prefix, in upper or lower case (`--to web` is `--to WEB`), or by its configured name, also in any letter case.
- The old file stays behind as a small *stub*: a soft-deleted task with `moved_to: WEB-40`. It keeps the number taken and makes the old ID a redirect. Every command, the REST API, MCP and the web UI accept `DEV-12` and act on `WEB-40`: links in descriptions, URLs and bookmarks, relationships, sprint and backlog lists, commit messages, TODO comments in code and `lotar list DEV-12` all find the moved task. `show`, `task relationships`, the REST and MCP task lists, the release lists, the answers to ticket changes with their update events, and the board show a link to it as `WEB-40`. Nothing else is rewritten; when LoTaR saves a list anyway (a sprint reorder, a relationship change) it stores the current ID. Stubs are hidden from every list, the trash included, and cannot be edited or restored.
- Values the target project does not have are fitted to it: a status, type or priority it does not know becomes its default (the change is printed), unless you choose one with `--status`, `--type` or `--priority`. A custom field the target does not allow stops the move; set it with `--field name=value` or drop it with `--field name=`. `--reporter` and `--assignee` change people for projects with strict members (an empty value clears). `--dry-run` shows the new ID and every change without moving anything.
- `--select` moves every task the query matches, in the [search syntax of `lotar list`](list.md#filters-in-the-query). A query that excludes a [misspelled filter](list.md#filters-in-the-query) is refused.
- A task moved back to a project it came from takes its old number again, in the project's normal folder, or in `@archive` when the task is archived. Moves chain: after `DEV-12` -> `WEB-40` -> `OPS-3`, all three IDs reach the task, and an automation rule's [relationship condition](./automation.md#relationship-conditions) may name any of them.
- Refused: moving within the same project, deleted tasks (restore them first), tasks with an agent job running or queued, and archived tasks unless `--force-archived` is given (the task then lands in the target's `@archive`). A [refusal rule](automation.md#refusing-a-change) of the target project can refuse the values the move changes, with `--dry-run` too. Both files are written in one transaction, so a failed move leaves nothing half done. Attachment files are copied when the projects keep attachments in different folders, and the agent context file is renamed with the task.
- `lotar task history`, `history-field`, `diff` and the stats commands include the commits from before the move, made to the old file.
- Moved a file by hand (`git mv DEV/12.yml WEB/40.yml`)? Run `lotar task move DEV-12 --record WEB-40` to add the redirect and the `moved_from` entry afterwards. Upper and lower case in the prefixes don't matter here either. The same command corrects a redirect to a ticket that doesn't exist; a redirect to an existing ticket stays, and the command is refused.
- A sync pull of the old project keeps matching the remote issue to the stub (it carries the remote reference) and skips it, rather than importing it again; sync the moved task from its new project.
- LoTaR versions before 0.11 show the stub as a deleted task and do not follow the redirect.

### renumber

```bash
lotar task renumber <TASK_ID> --file <PATH> [--dry-run|-n]
```

- Resolves a number stored in more than one file. `lotar show <TASK_ID>` lists the files; `--file` picks the copy that gets the next free number in the project. It stays in its folder (`DEV/web/12.yml` becomes `DEV/web/41.yml`) and its history gains a `renumbered` entry. The other copy keeps the old ID.
- No redirect is left, since the old ID still belongs to the other copy. Links, sprint entries and commits that meant the renumbered copy still say the old ID; the command reminds you to update them.
- Refused for an ID stored in one file (use [`task move`](#move) to change project) and for a move stub.
- Two branches that each create `DEV/12.yml` give a merge conflict rather than a duplicate: keep one side as `DEV/12.yml`, save the other side in a subfolder such as `DEV/merged/12.yml`, and run `lotar task renumber DEV-12 --file .tasks/DEV/merged/12.yml`.

### timeline

```bash
lotar task timeline <TASK_ID> [--threads] [--last <N>]
lotar --format json task timeline <TASK_ID> [--threads] [--last <N>]
```

- Lists what happened on the task, oldest first: field changes (with who made them), comments, notes from the ticket's event log (see [automation](automation.md#comments-and-the-event-log)), commits that changed the task file or name its ID in their message (`DEV-12 Fix login` counts, `DEV-123` doesn't; also IDs it had before a [move](#move)), and agent jobs (profile, runner, model, status, how long it ran, cost and summary). A comment stands for itself; older files' `comment_added` history markers are left out.
- Agent jobs come from the running server's memory and from the saved job logs (`<tasks dir>/@agent-logs`, see [agent logs](agent.md#notes)), so jobs of earlier runs and other processes are listed too; jobs from before a [move](#move) count.
- `--threads` adds each job's whole thread below it: agent replies, tool calls and the prompts it got. Use it to read what earlier agents on the task said and did.
- `--last <N>` prints only the newest N events of any kind, each in full, still oldest first. When older events are left out, the first line of the text output says how many; JSON has no such note. Use it instead of `tail`, which counts lines and can cut an event in two. N is a whole number of at least 1.
- JSON output is the `TaskTimeline` of `GET /api/tasks/timeline`: `{task_id, entries}` with a `kind` per entry (`change`, `comment`, `event`, `commit`, `job`). The MCP tool `task_timeline` returns the same and takes `threads` and `last` too.
- A soft-deleted task still has its timeline, with the deletion as a change. A task that never existed or was deleted with `--hard` is `Task not found`.
- Outside a git repository the timeline has no commits.

### Git history helpers (`history`, `history-field`, `diff`, `at`)

- `lotar task history <TASK_ID> [--limit|-L N]` - shows the git commit log touching the task file.
- `lotar task history-field <FIELD> <TASK_ID> [--limit|-L N]` - alias for `history-by-field` that traces only `status`, `priority`, `assignee`, or `tags` changes.
- `lotar task diff <TASK_ID> [--commit <SHA>] [--fields]` - prints the latest raw patch (or a specific commit). `--fields` switches to the structured renderer that lists per-field changes.
- `lotar task at <TASK_ID> <COMMIT>` - dumps the task file snapshot at `git show COMMIT`. All behaviors match `docs/help/history.md`.

### comment

```bash
lotar task comment <TASK_ID> [TEXT] [--message|-m TEXT] [--file|-F PATH] [--dry-run|-n] [--explain|-e]
```

- Works like `lotar comment`: TEXT comes from one of the positional argument, `--message` or `--file` (more than one is an error), else piped stdin. Without a text the command lists existing comments; an empty one is an error.
- See `docs/help/comment.md` for JSON payloads and formatting rules.

### reference

```bash
lotar task reference list <TASK_ID> [--kind <KIND>]...
lotar task reference add link <TASK_ID> <URL>
lotar task reference add file <TASK_ID> <REPO_PATH>
lotar task reference add code <TASK_ID> <PATH#LINE[-LINE]>
lotar task reference add attachment <TASK_ID> <STORED_NAME>
lotar task reference add upload <TASK_ID> <LOCAL_FILE>...
lotar task reference add upload <TASK_ID> <LOCAL_FILE> --replace <STORED_NAME>...
lotar task reference remove <link|file|code|attachment> <TASK_ID> <VALUE>
```

- `list` prints the task's references, one per line as `<kind>: <value>`, in the order `lotar show` has them. An attachment's line has its stored name, two spaces and the absolute path of its file; a file that isn't in the store shows as `missing: <path>`, and the command still succeeds. Two names for the same content show the same path. It only reads, and finds a task as `lotar show` does: archived, soft-deleted and [another repo's](#tasks-in-another-repo) tasks too.
- `list --kind attachment` keeps only that kind: `link`, `file`, `code`, `attachment`, `jira` or `github`. Repeat it or separate kinds with commas (`--kind link,code`); an unknown kind is refused.
- `list` with `--format json` prints `{"task_id": ..., "references": [...]}`: each reference has `kind` and `value`, an attachment also `path` and `exists`. A task without references has an empty list; the text output says so.
- `add link` takes any address or text, except a `javascript:`, `data:` or `vbscript:` address, also with tabs, line breaks or leading control characters in it (also over REST and MCP). Such a link already in a ticket file still loads and prints; the web UI shows it as plain text, and `remove link` removes it.
- `add code` takes a path alone, or with `#3`, `#2-3`, `#L2` or `#L2-L3`; the `L` forms are saved without the `L`. Line 0, a line past the end of the file, an end before the start and any other anchor are refused, and the task stays unchanged (also over REST and MCP). A reference saved earlier still shows its snippet when the file is shorter now, as long as its first line exists.
- In a code reference only the part after the last `#` names lines, and only when it has no `/` in it: `C#/Program.cs` is a path alone, `C#/Program.cs#2` its line 2. When a file is named exactly as typed, such as `notes#1` or `C#.md`, the reference means that whole file, not a line of `notes`; its lines are `notes#1#2`.
- `upload` copies a local file into the attachments store and attaches it, with the same checks as the web UI: `attachments.max_upload_mb`, photo metadata stripping, and one stored copy per identical file. A file whose content is already stored under another name is attached under its own name too, sharing the stored copy, so a ticket lists both (DEV-1439); the copy stays while any name still refers to it, also in a link in a description or comment. The stored name keeps only A-Z, a-z, 0-9, `.`, `-` and `_` of the file's name; if nothing usable is left before the extension, it is `file`, so `画面.png` becomes `file.<hash>.png`. It prints the stored name (`Stored as <name>`) and the Markdown to paste into a description or comment (`![caption](attachment:<name>)` for an image, `[caption](attachment:<name>)` otherwise; see [comment](./comment.md#attachments)). The task is checked before anything is stored.
- `upload` with several files, such as `lotar task reference add upload DEV-12 shots/*.png`, attaches them in the order given and writes the ticket once: one history entry and one update event. All files are checked first; if one is missing, unreadable, a folder or over `attachments.max_upload_mb`, nothing is stored or attached and the error names every such file and why. The output has one line per file (`Stored as <name>: <Markdown>`), then the count (`Attached 12 files`); a file the ticket already has is marked `(already attached)` and is no error. With `--format json`, `files` lists each file's `path`, its stored name as `value`, and `changed` (`false`: already attached); one file alone answers with `value` and `changed` at the top level instead. While a [running instance](serve.md#writes-through-the-instance) serves the folder, one command can upload at most about 383 MiB.
- `attachment` attaches a file already in the store by its stored name.
- `upload --replace <STORED_NAME>` replaces an attachment, such as a screenshot redone in a rework: the upload takes the old attachment's place (a replaced cover image stays the cover) and the old reference is detached, so the ticket shows only the current file. Repeat `--replace` to retire several with one upload. It works with one file per call; several files with `--replace` are refused. A name the task doesn't carry is refused before anything is stored.
- `remove attachment` retires an attachment without a replacement. Both detach the reference only; the stored file stays in the store.
- Removing an attachment in the web UI (or with `POST /api/tasks/attachments/remove`) also deletes the stored file once nothing uses it. In use means: a ticket has it as an attachment, or a description or comment links it as `attachment:<name>`, on any ticket that shares the store, including the one it is removed from. Links under another name for the same content count, and so do archived and deleted tickets and deleted comments. A name in plain text or code is no link and doesn't keep the file.
- The store is `attachments.dir` of the task's project (default `@attachments` in the tasks directory). A project can point it at a folder inside its own directory, such as `DEV/@attachments`, to keep its attachments in git when other projects are ignored.

## Tips and examples

```bash
# Quick flows
lotar tasks list --project=backend mine:true due_within:5
lotar task edit AUTH-42 --priority=High --tag backend --tag api --dry-run --format=json
lotar task history AUTH-42 --limit=5
lotar tasks comment AUTH-42 -m "Ready for review" --dry-run
```

- The top-level shortcuts (`lotar add`, `lotar status`, etc.) are quicker to type and some have extra flags, such as `lotar add --dry-run`. Use `lotar task` for everything else.
- All actions continue to respect identity resolution, workspace detection, and configuration precedence exactly as described in `docs/help/precedence.md`.
