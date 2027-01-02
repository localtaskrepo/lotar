# MCP Tools Reference

Every MCP tool can be invoked directly (`method: "task/list"`) or through `tools/call` using its snake_case name (`task_list`). Control-plane methods (`initialize`, `tools/list`, `notifications/*`, …) are not tools and are rejected under `tools/call` as unknown names. This guide summarizes the parameters, validation rules, and response payloads implemented by the server.


## Conventions

- All parameters use `snake_case` and mirror the CLI/REST field names.
- Responses follow the MCP `content` convention: `result.content[*].text` contains pretty-printed JSON (or multi-line text). Parse that string if you need structured data.
- Tool arguments are validated against each tool's advertised `inputSchema` before the handler runs. Missing required arguments, unknown fields, and type violations return JSON-RPC error `-32602` with `error.data.tool` (the tool name) and `error.data.issues` (what failed). This is a strictness change: previously undocumented extra fields were never supported aliases — they are now rejected instead of being silently ignored. For example, `sync_pull`/`sync_push` reject an unknown `dryrun` field instead of treating it as `dry_run`, so a misspelled dry-run request can no longer trigger a live sync.
- Enum values (`status`, `priority`, etc.) are validated with the same `CliValidator` as the CLI; errors include `error.data.suggestions`/`error.data.details` when enum hints are available.
- Unknown or control-plane tool names under `tools/call` return `-32602` with an `Unknown tool: <name>` message and are never dispatched. Unknown direct methods return `-32601` Method not found.
- Semantic/domain failures (unknown task ids, membership failures, sync failures, …) are tool-execution failures, not protocol errors: the response carries `result.isError: true` with no JSON-RPC `error` object, and the existing explanation/data envelope lives in the `content[0].text` payload. Bulk tools keep partial outcomes in `updated[]`/`failed[]` instead of failing the whole call.
- `tools/call` results additionally embed a `functionResponse` compatibility wrapper (successes and `isError` conversions alike); direct method calls omit it.
- `@me` is accepted anywhere a reporter/assignee is expected and resolves using the same identity chain as the CLI. A reporter or assignee is otherwise a username, an email address, `@<agent profile>`, or a name lotar already knows such as one in the project's `members` ([accepted formats](assignee.md#accepted-assignee-formats)); anything else is an invalid-params error (`-32602`) and saves nothing.
- Many responses include `enumHints` so hosts can surface the project’s allowed values.
- Hints are advisory, not schema constraints. Tool-list hints describe configuration only when the workspace has at most one project; multi-project workspaces omit them rather than advertise another project's values. Request-scoped validation and response hints use the operation's resolved project configuration. Configuration changes refresh these values.
- Sprint IDs are not included in `enumHints` or tool-list field hints. Discover current sprint IDs and labels with `sprint_list`; sprint integrity diagnostics are separate from enum hints.
- For paginated tools, `cursor: null` behaves as omitted and permits the `offset` alias. A non-null `cursor` takes precedence over `offset`.

## Task Tools

**Ticket numbers:** the tools that take `project` next to `id` or `ids[]` (`task_get`, `task_timeline`, `task_delete`, `task_restore`, `task_archive`, `task_unarchive` and the reference tools) also accept a number without its prefix, such as `"12"`. With `project` (a project's prefix or name, in any letter case) it names that project's ticket only; without it, the default project's ticket, else the only ticket with that number. A number that fits no ticket, or several with none in the default project, is an error (an entry in `failed[]` for the bulk tools) and changes nothing. `task_update`, the comment tools and `task_move`, whose `project` is the target, need the full ID, such as `AUTH-12`.

**Repeated tickets:** the `task_bulk_*` tools handle each ticket once per call. A ticket named again in `ids[]`, also in another spelling the tool accepts (`AUTH-12`, `auth-012`) or by the ID it had before a move, counts once, at its first place, and `updated[]` lists it once.

### `whoami`
- **Params:** optional `explain` (bool).
- **Behavior:** resolves the user identity used for `@me`.
- **Response:** JSON with `status`, `user`, and optional `explain` metadata.

### `task_create`
- **Params:** `title` (required), optional `description`, `project`, `priority`, `type` (alias `task_type`), `status`, `reporter`, `assignee`, `due_date` (alias `due`), `effort`, `tags[]`, `acceptance_criteria[]`, `relationships`, `custom_fields` map (legacy `fields`, an object or `key=value` strings, also works; `custom_fields` wins per key), `sprints[]` (positive integers), `finding` and `bundle`. REST `/api/tasks/add` and `/api/tasks/update` read these bodies with the same parser, so both surfaces accept and reject the same keys and values.
- **Behavior:** validates `status`/`priority`/`type` against the target project's configuration (project-only enum values are accepted; failures carry `error.data.suggestions` from that project); an explicit `status` is persisted atomically with creation; auto-fills missing defaults (priority/type/status/reporter/assignee/tags) per project config; without a `type` it takes the type the git branch gives, else `Feature` when the project's `issue.types` lists it, else the first type listed, as [`lotar add`](add.md#branch-aware-defaults) does; a tag outside the project's `issue.tags` is an invalid-params error (`-32602`) that names the valid tags and saves nothing, unless the list has the wildcard `*`; `@me` supported for people fields. A [version field](config.md#version-fields) in `custom_fields` takes versions only (a string, or an array of them); anything else fails the call. `due_date` takes the [CLI's date formats](due-date.md#supported-date-formats), relative ones such as `+3d` included, and saves the date they mean; anything else returns `-32602` and writes nothing, in `task_update` too.
- **Response:** JSON blob containing the saved `task` plus `metadata.appliedDefaults` (fields the server filled) and `metadata.enumHints` when available.
- **Findings:** with `finding` (a stable key for a problem), the problem is reported once, as with [`lotar add --finding`](add.md#findings): the response adds `finding: {created, state, id}` (`state` is `new`, `recurred`, `open`, `suppressed` or `bundled`), and `task` is the ticket it names. With `bundle` too, a report joins today's bundle ticket as with [`lotar add --bundle`](add.md#bundles). When nothing was created there is no `metadata`.
- **Similar tickets:** a created ticket's response adds `similar: [{id, title}]`, the open tickets of the project with a similar title ([Similar open tickets](add.md#similar-open-tickets)); left out when there are none.
- **Project:** An explicit `project` is a project's prefix or its name, in any letter case: `de`, `Delta` and `delta` all create the task in project `DE` named `Delta`, as `lotar add -p` does. A name no project has is refused, unless the folder has no project yet: then it starts the first one, as [`lotar add -p`](add.md) does. When omitted, MCP uses the configured default project (`default.project` or `LOTAR_PROJECT`), else the existing project (first alphabetically), else a prefix from the repository folder name, for both enum validation and creation; it does not pre-validate against unrelated global values.
- **Type Alias:** A non-null `type` takes precedence over `task_type`; `type: null` permits the alias. This precedence is consistent in create, patch, and list filters, and REST follows it too.

### `task_get`
- **Params:** `id` (required), optional `project`, and `include_deleted` (bool, default false).
- **Response:** Pretty-printed `TaskDTO` for the requested record. Every `TaskDTO` has `url`, the ticket's web link, while the workspace sets [`server.public_url`](./config-reference.md).

### `task_timeline`
- **Params:** `id` (required), optional `project`, `threads` (bool, default false), and `last` (whole number of at least 1, default all entries).
- **Response:** `{task_id, entries}`, oldest first; with `last` only the newest entries of any kind, each in full. Each entry has `at` and a `kind`: `change` (`actor`, `changes`), `comment` (`index`, `comment`), `commit` (`commit`, `author`, `email`, `message`) or `job` (`job`: profile, runner, model, status, times, `usage`, `summary`). Jobs of earlier server runs come from the saved job logs. With `threads: true` each job also has `thread`, its whole log: agent replies, tool calls and prompts. Read it to learn what earlier agents on the task said and did. A soft-deleted task works too, its deletion listed as a `change`; one deleted with `hard` is `Task not found`. See [timeline](task.md#timeline).

### `task_update`
- **Params:** `id` (required) and `patch` object. Patch keys mirror `task_create` fields (including the `task_type`, `due` and `fields` aliases; `custom_fields: null` clears) plus `acceptance_criteria`, `sprints`, `description_append`, `description_check` and `description_uncheck`.
- **Behavior:** tri-state semantics per key: omitted = no-op, `null` = clear, value = set. Empty string clears reporter/assignee/due_date/effort/description; empty array/object clears tags/acceptance_criteria/relationships/custom_fields/sprints. `title`/`status`/`priority`/`type` treat `null` as omitted and blank titles are rejected. Enum strings are validated against the task's project configuration (failures return `-32602` with `error.data.suggestions`); a new tag outside the project's `issue.tags` fails the same way as in `task_create`, while one the task already has stays accepted; list and map patches replace the whole value; `sprints` must be an array of positive integers (invalid entries are rejected, not dropped); membership failures keep the `Task update failed` envelope with `data.message` (a tool-execution `isError` result). A description change records only a line count such as `+3 -1 lines` in the task's history, not the old or new text; the CLI's `lotar task diff` and `lotar task at` read the full texts from git ([git history helpers](task.md#git-history-helpers-history-history-field-diff-at)).
- **Changing part of the description:** `description_append` (string) adds text to the end after a blank line; `description_check` and `description_uncheck` (arrays) tick and clear checkboxes, each named by its number from 1 or by part of its text: `{"description_check": [1, "docs describe it"], "description_append": "Checked on macOS only."}`. They work like [`lotar edit --append`, `--check` and `--uncheck`](task.md#edit), on the description as stored when the update is written. A value that matches no box or several returns `-32602` with the numbered boxes and changes nothing; so does combining them with `description`. `null` means omitted.
- **Response:** Updated `TaskDTO` serialized to JSON. While an agent job runs on the ticket, a status or assignee change is not applied: the task comes back unchanged in those fields with `deferred: {job_id, status?, assignee?}` and a `message` ("HelpNeeded will be set when job <id> ends"), and the job's end applies it ([Status and assignee during a job](agent.md#status-and-assignee-during-a-job)). A job that is only queued holds nothing: the change applies, and when it takes that job off the queue the task comes with `dropped_job: {job_id?, message}` and the same `message`.

### `task_comment_add`
- **Params:** `id` (required), `text` (required unless `answer` or `review` is given), optional `question`, `answer` or `review`.
- **Behavior:** appends a new comment. The comment carries its own time and author, so it adds no history entry. `question: {options: [{key, label, set?}], recommended?, multiple?, other?}` asks a question with `text` as the question; an option's `set` takes `status`, `assignee`, `reporter`, `priority`, `type`, `due_date`, `effort`, `tags`, checked when asking. A question with the `text` and option keys of one still open on the task writes nothing and returns `status: "skipped"` with the open question's date in `open_question`. `answer: {to?, choice?, note?, via?, relayed_by?}` answers the question asked at `to` (default: the newest open one) with option keys or, without `choice`, in words (`note` or `text`); `via` and `relayed_by` mark an answer relayed from elsewhere (see [relayed answers](comment.md#questions-and-answers)); it then applies the chosen options' `set` as an update by the caller, who is also the comment's author. `review: {verdict, commit?, findings?: [{summary, file?, line?, blocking?}]}` reports a review with `text` as its summary; `verdict` is `pass` or `block`, and a `pass` review has no blocking finding. Invalid questions, answers and reviews return `-32602` with the reason. See [Questions and answers](comment.md#questions-and-answers) and [Reviews](comment.md#reviews).
Reports add optional `report: {commits?, checks?, next?}` to plain comments only; they cannot accompany a question, answer or review. See [Hand-off reports](comment.md#hand-off-reports).
- **Response:** Updated `TaskDTO`.

### `task_comment_update`
- **Params:** `id` (required), `index` (0-based, required), `text` (required).
- **Behavior:** updates the comment at the specified index and records a history entry. A question keeps its options, an answer its choice, a review its verdict and findings ([lotar comment](./comment.md#edit-delete-and-restore)). A deleted comment is refused; restore it first.
- **Errors:** a refused change (a deleted comment, a deleted ticket, an archived one without `force_archived: true`) is an `isError` result with the reason, and nothing is written. An `index` the ticket doesn't have returns `-32602`.
- **Response:** Updated `TaskDTO`.

### `task_comment_delete` and `task_comment_restore`
- **Params:** `id` (required), `index` (0-based, counting deleted comments, required).
- **Behavior:** soft-deletes or restores the comment (DEV-809): it stays in `comments` with `deleted_at`, and the history records `comment#N.deleted_at`. A deleted question is withdrawn (no longer open, can't be answered); a deleted answer leaves its question open again, and restoring it is refused while another answer to that question exists. Deleting a deleted comment, or restoring one that isn't deleted, changes nothing (`changed: false`). See [lotar comment](./comment.md#edit-delete-and-restore).
- **Errors:** as for `task_comment_update`; a restore refused over another answer is an `isError` result too.
- **Response:** `{ status, action, id, index, changed, task }` with the updated `TaskDTO`.

### `task_reference_add`
- **Params:** `id` (required), optional `project`, `kind` (required: `link|file|code|jira|github|attachment`), `value` (required).
- **Behavior:** attaches one reference to a task with the same semantics as the bulk variant: `file` values are repository-relative paths (attachments-store paths are rejected), `attachment` values are stored blob names and fail closed when the blob is missing, and `code`/`file` adds require a repository root.
- **Response:** JSON with the updated `task` and a `changed` flag.

### `task_reference_remove`
- **Params:** `id` (required), optional `project`, `kind` (required: `link|file|code|jira|github|attachment`), `value` (required).
- **Behavior:** detaches one reference with the same semantics as the bulk variant: `attachment` detach is reference-only and never deletes blobs, `code` removal works outside a Git repository, and `file` removal requires a repository root.
- **Response:** JSON with the updated `task` and a `changed` flag.

### `task_bulk_update`
- **Params:** `ids[]` (required), `patch` (required, same keys as `task_update` including the `task_type` alias and the `description_*` changes), optional `stop_on_error`.
- **Behavior:** applies the same patch to multiple tasks using the `task_update` tri-state semantics. Enum validation runs per task against its own project configuration, so a value valid in one project can fail in another (reported per id in `failed[]`). When `stop_on_error=true`, aborts after the first failure. A `custom_fields` patch replaces each task's whole map, so it does not set one field and keep the others; for that, use `lotar edit --select '<query>' -F key=value` or the Tasks page's **Set field…**.
- **Response:** JSON with `updated[]` and `failed[]` per task id, plus `deferred[]` (`id`, `message`, `outcome`) for tickets whose running agent job holds the status or assignee change for its end, and `dropped_jobs[]` (`id`, `job_id?`, `message`) for tickets whose queued job the change took off the queue.

### `task_bulk_comment_add`
- **Params:** `ids[]` (required), `text` (required), optional `stop_on_error`.
- **Behavior:** appends the same comment to multiple tasks through the same pipeline as the single-task tool: identical comment timestamps (no history entry), and `on.commented` automation fires exactly once per task. Malformed or unknown ids are reported per id in `failed[]` (padded aliases like `TP-001` canonicalize). When `stop_on_error=true`, aborts after the first failure.
- **Response:** JSON with `updated[]` and `failed[]`.

### `task_bulk_reference_add`
- **Params:** `ids[]` (required), optional `project`, `kind` (required: `link|file|code|jira|github|attachment`), `value` (required), optional `stop_on_error`.
- **Behavior:** attaches the same reference to multiple tasks. `file` values are repository-relative paths (attachments-store paths are rejected); `attachment` values are stored blob names, fail closed when the blob is missing, and serialize on the store lock. `code` and `file` adds resolve repository-relative paths and therefore require a repository root — a missing root fails those items individually with `Unable to locate git repository` instead of aborting the batch. Every changed item records one `reference_added` history entry and fires the same post-commit automation as the single-task tool.
- **Response:** JSON with `updated[]` and `failed[]`.

### `task_bulk_reference_remove`
- **Params:** `ids[]` (required), optional `project`, `kind` (required: `link|file|code|jira|github|attachment`), `value` (required), optional `stop_on_error`.
- **Behavior:** detaches the same reference from multiple tasks. `attachment` detach is reference-only and never deletes blobs. `code` removal matches stored values and works outside a Git repository (like the single-task tool); `file` removal still requires a repository root, failing per item when it is missing. Every changed item records one `reference_removed` history entry and fires the same post-commit automation as the single-task tool.
- **Response:** JSON with `updated[]` and `failed[]`.

### `task_delete`
- **Params:** `id` (required), optional `project`, and `hard` (bool, default false).
- **Behavior:** default soft deletion sets `deleted_at`, retains content, and leaves `modified` unchanged. Hard deletion removes only the task file, retaining managed attachment blobs and incoming task relationships.
- **Response:** JSON with `deleted`, `hard`, and `warnings[]`; hard-delete warnings list retained attachment references and detectable incoming relationships.

### `task_restore`
- **Params:** `id` (required) and optional `project`.
- **Behavior:** clears `deleted_at` and appends history without changing `modified`; restores the same ID and content under current project validation. Already-active tasks are unchanged.
- **Response:** Updated `TaskDTO`.

### `task_move`

- **Params:** `id` (an old ID of an already moved task works too), `project` (the target's prefix or name, in any letter case), optional `status`, `task_type`, `priority`, `reporter`, `assignee` (empty clears), `custom_fields` (`null` or `""` drops a field), `dry_run`, `force_archived`.
- **Behavior:** gives the task the next free number in the target project, or its old number when it returns to a project it came from, and leaves a stub at the old ID that redirects every later request. Values the target does not have fall back to its defaults unless set; a custom field the target does not allow fails the call until it is set or dropped. Refused for deleted tasks, tasks with a running or queued agent job, archived tasks without `force_archived`, and values a [refusal rule](automation.md#refusing-a-change) of the target project turns down.
- **Response:** `{from, to, changes: [{field, old, new}], dry_run, task: TaskDTO}`; `task.moved_from` lists earlier IDs.

### `task_archive` / `task_unarchive`
- **Params:** `id` (required) and optional `project`.
- **Behavior:** moves the task file into its project's `@archive` folder, or back, and appends an `archived`/`unarchived` history entry; status, links and `modified` stay as they are. Archived tasks are left out of `task_list` unless `archived` is `yes` or `all`, are still returned by `task_get`, and are read-only: every tool that writes tasks refuses them unless called with `force_archived: true`. Unarchiving validates stored values against the current project config. Already in place: unchanged. A task whose file can't be read fails and its file stays where it is; repair the file first.
- **Response:** Updated `TaskDTO` (`archived: true` while archived).

### `task_list`
- **Archive visibility:** `archived` is `no` (default), `yes` (only archived tasks), or `all`.
- **Deletion visibility:** `deletion` is `active` (default), `deleted`, or `all`; invalid/blank values fail validation. Deleted tasks retain status and content but cannot be ordinarily edited until restored.
- **Params:** filters matching `TaskListFilter`: `project`, `status`, `priority`, `type`, `tag`, `assignee` (`@me`, or `none`, `unassigned` or `__none__` for unassigned), `search` (all words must match; quoted phrases, `-word` exclusions, `title:`/`comment:` field scopes, `/regex/` terms, and typo tolerance for words that no searched task contains, see [search text](list.md#search-text); an invalid pattern is an invalid-params error), `sprints`, `parent` (one ID or `<repo>:<ID>`, CSV or array, in any letter case: the children of any of these tasks, the same as `query: "parent:..."`), `custom_fields`, smart filters `due` (`today|soon|later|overdue`), `due_within` (days from today, inclusive), `recent` (days or weeks such as `7d`, `30d`, `2w`, by `modified` time), `needs` (CSV or array of `effort`,`due`), `has` (CSV or array of `attachment`,`image`,`link`,`tag`,`question`,`sprint`,`waiting`,`bug`,`open`,`on_hold`: tasks carrying all of them; `tag` means at least one tag, `question` an unanswered question comment, `sprint` membership in any sprint, `waiting` a status the task's own project lists in `issue.waiting_states`, `bug` a type it lists in `issue.bug_types`, `open` a status it does not count as done (`issue.done_states`), `on_hold` a status it lists in `issue.waiting_states` or `issue.blocked_states`), `effort_min`/`effort_max` (inclusive effort bounds such as `2h` or `3pt`), `agent` (CSV or array of `running`,`queued`,`waiting`,`paused`: tasks an agent job works on in any listed state, see [list filters](list.md#filters-in-the-query)), `query` (filters and search text in the web search-box syntax, the same as `lotar list`, e.g. `status:todo prio:high has:tag owner:@me -tag:wip affects>=0.13 "login redirect"`, where a leading minus excludes a filter and [version fields](list.md#version-fields) take ranges; added to the other params, malformed terms are invalid-params errors; `search` stays plain search text), ordering `sort_by` (builtins `priority`,`status`,`effort`,`due-date`,`created`,`modified`,`assignee`,`reporter`,`title`,`type`,`project`,`id`,`tags`,`sprints`,`releases`,`relevance` or `custom:<name>`/`field:<name>`; tags compare lexicographically and sprints numerically, empty first ascending) and `order` (`asc|desc`), `limit` (default 50, max 200), and `cursor` (string/number). Multiple values can be sent as arrays or comma-separated strings; multi-value filters (`status`, `priority`, `tags`) also accept `null` to clear the filter.
- **Errors:** `assignee: "@me"` that cannot be resolved fails closed as a tool-execution `isError` result (never returns the unfiltered list). Invalid explicit `status`/`priority`/`type` values (with enum hints), invalid `sprints` entries, and invalid `order`/`sort_by`/`due`/`due_within`/`recent`/`needs`/`has`/`agent`/`effort_min`/`effort_max` values return `-32602` instead of being silently dropped, as do explicitly blank `due`/`recent`/`needs`/`has` strings. Enum filters validate against the explicit `project`'s resolved configuration when one is requested.
- **Response:** JSON with `status`, `message`, `count`, `total`, `cursor`, `limit`, `page`, `totalPages`, `hasMore`, `nextCursor` (number or null), `tasks[]`, and optional `enumHints`. Pagination is 0-based; pass the returned `nextCursor` to fetch the next page. Pages iterate a deterministic global order (default `modified` desc, canonical-ID ascending tiebreak) identical to REST `/api/tasks/list` and `/api/tasks/export`.
- **Misspelled filters:** when nothing matches, `message` also names a word in `query` that is no filter (`asignee:bob`) or a field no ticket has (`asignee=bob`), with the closest filter; for an excluded one that looks misspelled (`-asignee:bob`), it does so also when tasks are listed. A filter without a value (`status:`, `-tag:`) is named in the same cases. When nothing matches, so is an `OR` or `AND` between two filters, which is search text, or parentheses around filters, which group nothing. The cases are those of [`lotar list`](list.md#filters-in-the-query). It is a hint, never an error, and changes no result.
- **Matches in comments:** when the results don't fit in one `limit` and more than half of them match `search` (or the search text in `query`) only in a comment, `message` says how many and names `title:`, `desc:` and `sort_by=relevance` to narrow or reorder the search. The cases are those of [`lotar list`](list.md#search-text).
- **Completion and due dates:** `due: "overdue"` means non-finished tasks due before today's local calendar date. Each task uses its own project's done-state policy, including mixed-project results; finished and due-today tasks do not match. Task DTOs include computed `task_state` metadata rather than a persisted completion flag. See [Done States](./config.md#done-states).

## Relationship Tools

These tools share the same typed graph and mutation service as the CLI and REST
API. Task YAML retains its existing relationship fields. Dependency edges point
from prerequisite to dependent; reciprocal `depends_on`/`blocks` declarations
are one edge, not a cycle. IDs preserve project-prefix casing.

Read operations may initialize advisory lock metadata inside existing tasks roots
to coordinate snapshots, but never create an absent root or change task/config
or journal data. Unavailable locks and pending recovery are reported explicitly.

**Project:** `project` in `relationship_graph`, `relationship_check` and `relationship_repair` takes a project's prefix, in any letter case, or its name: `delt`, `Delta` and `delta` all mean project `DELT` named `Delta`, also in a workspace nested next to this one. A prefix wins over another project's name, and of two prefixes that differ only in case the one spelled as typed is meant. An unknown project is an error and changes nothing. A project in the `filters` of `relationship_graph` (`project`, or `project:` in `query`) takes the same spellings; there an unknown one gives an empty graph, and the `project` parameter wins over it.

### `relationship_graph`
- **Params:** optional `project`, `task_id`, `depth` (0-8), `max_nodes` (1-500), `relationship_kinds` (`dependency`, `hierarchy`, `related`, `fixes`, `duplicate`), `include_isolated`, and `filters` (task-list filters, name to string).
- **Behavior:** reads a bounded, coordinated graph snapshot with stored provenance. It does not repair files, recover journals, or infer missing relationships from cached task-list pages.
- **Response:** `nodes`, `edges`, `issues`, `revision`, `complete`, and `truncated`. Unresolved targets remain explicit nodes rather than silently disappearing.

### `relationship_check`
- **Params:** optional `project`.
- **Behavior:** reports invalid targets, reciprocal inconsistencies, self-links, conflicting parents, and cycles by relationship kind. A missing or unreadable inventory is not a clean result.
- **Response:** structured `issues`, snapshot `revision`, and `complete`.

### `relationship_mutate`
- **Params:** required `source`, `target`, `kind`, and `operation`; optional `from_kind` and `expected_current`.
- **Kinds:** `depends_on`, `blocks`, `related`, `parent`, `children`, `fixes`, `duplicate_of`. These are categories relative to `source`, not the canonical graph edge kinds.
- **Operations:** `add`, `remove`, or `change_kind`. A category change requires `from_kind`; changing Depends on to Blocks reverses the dependency. Occupied singular destinations require their expected current target before replacement.
- **Behavior:** validates and updates all affected assertions together. Removing a logical edge removes its reciprocal too; unrelated categories remain untouched. Same-category moves and repeated additions are effective no-ops.
- **Removal:** A stored link can be cleared even if one task is missing. If no link matches, two existing local tasks give `changed: false`. An unknown local ID causes an error naming it. A `<repo>:<ID>` target need not resolve. A link stored as a plain ID is removed by that ID, also when its project is only in another repo.
- **Response:** `changed`, `changed_tasks`, and `revision`.

### `relationship_repair`
- **Params:** optional `project`, `issue_ids`, `apply` (default false), and `revision`.
- **Behavior:** previews conservative duplicate/alias and reciprocal repairs. Batch repair (omitted or empty `issue_ids`) also compacts legacy relationship and description history on writable active tasks. Applying requires `apply: true` and the unchanged preview revision. Inspect the preview: restoring a missing mirror may undo an intentional manual one-sided deletion. Repairs never guess targets, delete edges, break cycles, choose parents, or restore deleted tasks.
- **Response:** `applied`, `changed_tasks`, `revision`, and `issues`.

## Sprint Tools

### `sprint_list`
- **Params:** `limit` (default 50, max 200), `cursor`/`offset` (string/number), optional `include_integrity`.
- **Response:** JSON with `status`, `count`, `total`, `cursor`, `limit`, `hasMore`, `nextCursor` (number or null), `sprints[]`, and optional `missing_sprints`/`integrity`.

### `sprint_get`
- **Params:** `sprint` (reference like `#1`, numeric id, or [keyword](./sprints.md#naming-a-sprint) `active`, `next` or `previous`) or `sprint_id` (numeric; wins over `sprint`). A keyword that matches no sprint is an invalid-params error (`-32602`); an unknown number is a tool error (`isError: true`).
- **Response:** JSON with `status` and a single `sprint` entry.

### `sprint_create`
- **Params:** `label`, `goal`, `plan_length`, `starts_at`, `ends_at`, `capacity_points`, `capacity_hours`, `overdue_after`, `notes`, `skip_defaults` (boolean, default `false`; explicit `null` is rejected). Capacity values are non-negative integers, not fractions.
- **Response:** JSON with `status`, created `sprint`, plus any warnings/defaults applied. A configured default length or grace period that can't be used is left out, with a warning.

### `sprint_update`
- **Params:** `sprint`/`sprint_id`, as for `sprint_get` (keywords included), plus any fields to update. Fields left out stay as they are. `null` clears `capacity_points`, `capacity_hours`, `actual_started_at` and `actual_closed_at`, and leaves every other field unchanged. An empty string clears a text or date field: `label`, `goal`, `plan_length`, `starts_at`, `ends_at`, `overdue_after`, `notes`, `actual_started_at` or `actual_closed_at`.
- **Response:** JSON with `status`, updated `sprint`, and any warnings.

### `sprint_summary`
- **Params:** `sprint`/`sprint_id`, as for `sprint_get` (keywords included).
- **Response:** Same payload as the CLI sprint summary report (status, metrics, timeline).

### `sprint_burndown`
- **Params:** `sprint`/`sprint_id`, as for `sprint_get` (keywords included).
- **Response:** Same payload as the CLI sprint burndown report (`series[]` etc.). A point's `date` is the start of a day in the server's time zone; its date part is the day. The `remaining_*` fields are left out on the days after today of an open sprint.

### `sprint_velocity`
- **Params:** `limit` (positive integer, default 6), `include_active` (default false), `metric` (`tasks|points|hours`). Invalid explicit windows are rejected rather than silently defaulted.
- **Response:** Same payload as the CLI sprint velocity report.

### `sprint_add`
- **Params:** `tasks` (string or array; may be omitted when `query` is given), `query` (also act on the tasks this search selects, in the web search-box syntax, e.g. `status:todo tag:ui`), optional `sprint` (reference like `#1`, numeric id, or keyword), optional `sprint_id` (numeric id), `allow_closed` (default `false`), `force_single`/`force` (advertised aliases, default `false`: a task stays in its other sprints too; `true` moves it out of the open ones, and of closed ones only with `allow_closed: true`; `replaced` names the sprints it left), `cleanup_missing` (remove dangling references first), and `force_archived` (default `false`).
- **Refused:** soft-deleted tasks, and archived ones without `force_archived: true`. Nothing is written when one of several tasks is refused.
- **Misspelled filters:** a `query` that excludes a word that looks like a misspelled filter (`-asignee:bob`), or a filter without a value (`-tag:`, also when the query finds nothing), would leave nothing out, so it is refused with `-32602` and the hint, also when `tasks` names tickets; nothing is written. The cases are those of [`--select`](list.md#filters-in-the-query). To leave out tickets with that text, quote it after the minus: `-"asignee:bob"`.
- **Aliases:** `force_single: null` permits the `force` alias; a boolean `force_single` takes precedence, including explicit `false`.
- **Response:** JSON with `status`, `action` (always `add`), `sprint_id`, `sprint_label` (null for a sprint without a label), lists of `modified`, `unchanged`, `replaced` (`task_id` and the `previous` sprint numbers), `missing_sprints`, and optional `integrity` metrics. If tasks were moved out of other sprints, `messages` says so in words, and a text content item with the same lines comes before the JSON.

### `sprint_remove`
- **Params:** Same forms as `sprint_add` (`tasks` scalar or array and/or `query`, optional `sprint` reference/numeric id, optional `sprint_id`, optional `cleanup_missing`).
- **Misspelled filters:** a `query` that excludes one, or a filter without a value, is refused, as in [`sprint_add`](#sprint_add).
- **Response:** Same JSON as `sprint_add` with `action` always `remove`, and without `replaced` and `messages`. `unchanged` lists the tasks that weren't in the sprint.

### `sprint_delete`
- **Params:** `sprint` (reference like `#1` or numeric id; keywords are refused) or `sprint_id` (numeric id; wins over `sprint`), plus optional `cleanup_missing` to also remove deleted sprints from the legacy `sprints` field in task files.
- **Behavior:** Deleting a sprint takes its tasks out of it for good; the tasks themselves stay unchanged. `force` is not a parameter of this tool — it was previously advertised but ignored, and the schema now rejects it as an unknown property (`-32602`).
- **Response:** Two content items: a summary sentence and a JSON object containing `status`, `deleted`, `sprint_id`, `sprint_label`, `removed_references`, `updated_tasks`, and optional `integrity` data. A failed reference cleanup after the sprint file is gone is an error whose message is `Sprint #N deleted, but cleaning task references failed`, with the cause in `data.message`.

### `sprint_backlog`
- **Params:** `project`, `status` list, `tag` filter, `assignee`, `query` (the web search-box syntax, same as `task_list`), `limit` (default 20, max 100), `cursor`/`offset` (<= 5000), and `cleanup_missing`. Tasks are selected with the shared task query, so invalid values are `-32602` errors with enum hints, as in `task_list`.
- **Ordering:** Unless `query` sets `sort_by`, uses `.tasks/@sprints/backlog.yml` task-ID sequence, followed by unlisted IDs by project, then number. Filtering precedes ordering and cursor slicing follows it. Task files are not ranked or rewritten. See [manual backlog ordering](./sprints.md#manual-backlog-ordering).
- **Misspelled filters:** `message` holds the same hint as in [`task_list`](#task_list) for a misspelled filter or one without a value in `query`, and is left out when there is none.
- **Validation:** `sort_by`, `order`, `due`, `recent`, and `needs` are not parameters of this tool and return `-32602`. Put them in `query` instead, e.g. `due=today sort_by=priority order=desc`.
- **Validation:** Explicit status values are matched in any letter case and validated against the configuration of the selected `project` (without one, the workspace's); invalid values return `-32602` with its suggestions, also when the backlog is empty.
- **Response:** Paginated backlog with `status`, `count`, `total`, `cursor`, `limit`, `nextCursor` (number or null), `tasks[]` (`id`, `title`, `status`, `priority`, and `assignee`, `due_date`, `tags` when set), `missing_sprints`, optional `integrity` and `enumHints` (of the selected `project`, else of the workspace), and `truncated`/`hasMore` flags. Empty pages retain the same pagination fields; cursors beyond the result set are clamped to its length.

### `sprint_reorder`
- **Params:** `task`, exactly one of `before`/`after`, optional positive `sprint` (omitted/null selects backlog), and `allow_closed`.
- **Effect:** Relative move within the selected collection only; no membership changes or task-file writes. The server reloads current metadata under lock, preserving hidden/filter/page entries and rejecting invalid or stale anchors. Effective no-ops preserve stored bytes and timestamps.
- **Response:** One-line JSON with `status`, `tasks` (all task IDs of the sprint or backlog in their new order, not paginated), `changed` (`false` for a no-op), and `sprint_id`, which is left out for the backlog.

## Releases

[Releases](./releases.md) work like sprints. Every tool that takes `release` accepts an ID (`3`), `'#3'`, a version (`'0.15.0'`, `'v0.15.0'`) or a label. Errors (unknown release, duplicate version, a [label](./releases.md#naming-a-release) that is taken or that several releases share, bad date) are tool errors (`isError: true`).

### `release_list`
- **Params:** none.
- **Response:** `{ status, total, releases[] }` in version order; each release has `id`, `version`, `label?`, `display_name`, `notes?`, `planned_date?`, `released_at?`, `state` (`planned`|`released`), `overdue`, `task_count`, `done_count`, `open_count`. Archived tasks count, deleted ones don't.

### `release_get`
- **Params:** `release`.
- **Response:** `{ status, release, total, tasks[], history[] }`; `tasks` holds archived tasks too, with `archived: true`, as rows without description, comments and history (`task_get` returns a whole task).

### `release_create` / `release_update`
- **Params:** `version` (required to create; stored without a leading `v`, unique), `label` (unique in any case; not an ID, a version or `none`), `notes`, `planned_date` (`YYYY-MM-DD`), `released_at` (RFC 3339 or `YYYY-MM-DD`). `release_update` also takes `release`; fields left out or `null` stay as they are, and an empty string clears `label`, `notes`, `planned_date` or `released_at`.
- **Response:** `{ status, release, changed }`; `changed` is false when nothing changed.

### `release_release` / `release_reopen`
- **Params:** `release`, and for `release_release` an optional `at` (defaults to now).
- **Effect:** Sets or clears `released_at`. Without `at`, a release that is already released keeps its date and `changed` is false; a given `at` replaces the date. Response as `release_update`.

### `release_delete`
- **Params:** `release`.
- **Effect:** Deletes the release and takes it off its tasks, archived and deleted ones too. If a task can't be saved, the release stays and the error names the task; call it again to finish. Response `{ status, deleted, release_id, removed_from[] }`.

### `release_add` / `release_move` / `release_remove`
- **Params:** `release`, `tasks` (ID or array), and/or `query` (web search syntax selecting more tasks), `force_archived`.
- **Effect:** `add` keeps a task's other releases, `move` replaces them, `remove` takes this one off. Response `{ status, action, release_id, release_version, modified[], unchanged[] }`.
- **Refused:** unknown and soft-deleted tasks, and archived ones without `force_archived: true`. No task is changed when one of several is refused. A `query` that excludes a misspelled filter or one without a value is refused with `-32602`, as in [`sprint_add`](#sprint_add).

### `release_backlog`
- **Params:** `project`, `query`, `limit` (default 50, max 200), `cursor`.
- **Response:** Open tasks in no release, as rows without description, comments and history: `{ status, total, count, limit, offset, tasks[], hasMore, nextCursor }`, and `message` with the same hint as in [`task_list`](#task_list) for a misspelled filter or one without a value in `query`, left out when there is none.

`task_create` and `task_update` (`patch.releases`) take release IDs; `task_list` takes `releases` (`'none'`, an ID, a label, a version or range) and `sort_by: releases`.

## Project Tools

### `project_list`
- **Params:** `limit` (default 50, max 200), `cursor` (string/number, 0-based, <= 5000), and `offset` (cursor alias).
- **Validation:** `sort_by`, `order`, `due`, `recent`, and `needs` are rejected with `-32602`; the handler never implemented these previously advertised parameters.
- **Response:** Paginated project metadata in `projects[]`, with `count`, `total`, `cursor`, `limit`, `hasMore`, and `nextCursor` (string or null). Projects are ordered by prefix.

### `project_stats`
- **Params:** `name`: the project's prefix or full name, in any letter case. An unknown project is an error that lists the existing ones; an empty or blank name returns `-32602`.
- **Response:** Aggregated stats (open counts, priorities, etc.) for the requested project.

## Config Tools

### `config_show`
- **Params:** `global` (bool) and optional `project` scope: the prefix or the full name, in any letter case. An unknown project is an error that lists the existing ones; the default project may not exist yet.
- **Response:** Pretty-printed YAML-equivalent JSON representing the resolved config at the requested scope.

### `config_set`
- **Params:** `values` map of key→string plus optional `global`/`project` selectors. Values must be strings — non-string values are rejected by the schema (silent coercion was removed).
- **Project:** `project` takes the prefix or the full name of an existing project, in any letter case; without it, the default project is used. An unknown project, or a default project without a folder, is an error (`Project 'GHOST' not found`) and nothing is created.
- **Review delegation:** `{"project":"AUTH","values":{"review.reviewers":"alice,bob"}}` opts that project into named reviewers. A JSON-array string is also accepted; an empty string clears delegation. The setting is project-only, rejects directives/wildcards, and never bypasses active-job locks. See [review resolution](./status.md#review-resolution).
- **Response:** Text summary indicating success along with any validation warnings/info from the config service.

## Sync Tools

### `sync_pull`
- **Params:** `remote` (required), optional `project`, `task_id`, `auth_profile`, `dry_run`, `include_report`, `write_report`, `client_run_id`, `force_archived`.
- **Behavior:** `task_id` targets one local task using a fully qualified ID. The shared sync service resolves its project and remote linkage and rejects project/ID mismatches. Omit it or pass `null` to sync the selected project's scope. `dry_run` previews changes but pull still needs remote authentication and reads.
- **Response:** JSON summary plus report metadata; `include_report` returns per-item entries.

### `sync_push`
- **Params:** `remote` (required), optional `project`, `task_id`, `auth_profile`, `dry_run`, `include_report`, `write_report`, `client_run_id`.
- **Behavior:** `task_id` targets one local task with the same project/ID validation as `sync_pull`; omit it or pass `null` for the selected project's scope. `dry_run` previews changes: it reads the remote, or without credentials looks only at the local tasks and says so in a warning. Unknown fields such as `dryrun` remain errors and never trigger a live sync.
- **Response:** JSON summary plus report metadata; `include_report` returns per-item entries.

## Agent Tools

### `agent_run`
- **Params:** `ticket_id` (required, e.g. `PROJ-1`), `prompt` (required), optional `runner` (one of the [runners](agent.md#runners), such as `claude`, `codex` or `t3`), `agent` (profile name from config), and `model` / `effort` / `provider` to override the profile's settings for this run.
- **Validation:** Supply either `runner` or `agent`. `model`, `effort` and `provider` accept letters, digits and `. _ - : / @ [ ]`. Unknown tickets, unsupported runners, unknown profiles, and a start an automation [refusal rule](automation.md#starting-an-agent-job) turns down return explanatory tool-execution `isError` results; malformed argument types still return `-32602`.
- **Behavior:** With a `lotar serve` instance on the folder, the job starts there. Otherwise it is checked as `lotar agent run` checks it and queued for the queue worker, so it outlives the MCP session; a ticket already queued or running for that agent is an `isError` result.
- **Response:** Job details including the job ID used for status tracking (`status: queued` for a queued job).

### `agent_status`
- **Params:** `id` (job ID, required).
- **Response:** Job details including status, exit code, last message, and timing, for a job of this process, the queue, the queue worker or another process, or the job log. Unknown job ids are tool-execution `isError` results.

### `agent_list_jobs`
- **Params:** none.
- **Response:** All agent jobs of the tasks folder (this process's, the queue worker's and other processes', logged ones, and queued ones that have a job id; running, queued, completed, failed, cancelled; newest first), the queue statistics of every process, and `queue`, the waiting tickets as `GET /api/jobs` returns them.

### `agent_cancel`
- **Params:** `id` (job ID, required).
- **Behavior:** Cancels a job of this process, removes a queued one from the queue, or asks the process that runs it (the queue worker) to stop it; through a running instance when one serves the folder.
- **Response:** Whether the job was cancelled, plus job details. An unknown id (`Job not found`) and a job that already ended (`Job '<id>' already ended: completed`; it stays as it is) are tool-execution `isError` results.

### `agent_send_message`
- **Params:** `id` (running job ID, required), `message` (required).
- **Behavior:** Works for a running job of every runner except `command`, which does not take messages. A job another process runs (the queue worker) gets the message through its session. A queued or ended job is an error (`Job is not running`), as is an unknown id (`Job not found`).
- **Response:** Updated job details.

## Schema Tool

### `schema_discover`
- **Params:** Optional `tool` name to filter the output.
- **Response:** Same structure as `tools/list`: `{ "status": "ok", "toolCount": N, "tools": [ ...definitions with inputSchema... ] }`. Use this to refresh per-tool enums without triggering a separate `tools/list` round-trip.

See also: [Identity & Users](./identity.md), [Task Model](./task-model.md), and [lotar mcp](./mcp.md) for transport details.
