# Task Model

Canonical fields, enums, and invariants for tasks returned by REST, MCP, and CLI renderers. The [OpenAPI spec](../openapi.json) mirrors the same schema.


## Identity and IDs

- Tasks are stored under `.tasks/<PROJECT>/<NUMBER>.yml`. The project prefix is derived from the project name unless overridden.
- **Folders inside a project carry no meaning:** a task file may sit in any subfolder of its project folder (`.tasks/DEV/backend/12.yml` is `DEV-12`). Folders whose names start with `.` or `@` are not scanned, except `<PROJECT>/@archive`, which holds archived tasks: normal listings skip it, lookups by ID still find it, and its tasks are read-only. New tasks are created at the top of the project folder; edits write back wherever the file is. There is no layout setting, so changing the configuration never moves files.
- IDs always follow `PREFIX-<NUMBER>` (e.g. `AUTH-42`). CLI commands also take the number alone (`lotar status 42`). A number on its own (`42`) means the current or default project's ticket. If that project has none, it means the only ticket with that number; if several projects have one, the command lists their IDs, changes nothing and exits 1. With `--project`, only that project is searched. A link target (`lotar task relationships add AUTH-1 7`) is looked up in the source ticket's project first.
- Normal content mutations retain `created` and update `modified` using the current clock. Soft deletion and restoration leave both timestamps unchanged and record their own history only when the lifecycle changes. Direct YAML edits and low-level storage writes are not timestamp-validated.
- **ID grammar (canonical parse):** the numeric suffix is the FINAL dash-separated segment, so prefixes may themselves contain dashes, digits, underscores, or Unicode letters (`ABC-OPS-12` -> project `ABC-OPS`, task `12`; `dev-ops-4` -> project `dev-ops`). Prefixes are validated by the same grammar as project folders (1-64 bytes, so an accented letter counts as 2 or more: alphanumeric, `_`, `-`; must start alphanumeric).
- **Letter case doesn't matter in the IDs you type:** `demo-1` finds `DEMO-1` in every command, REST route and MCP tool, also as a link target, and files and output always hold `DEMO-1`. If the folders `DEMO` and `demo` both exist, the one spelled as typed is meant. A `--project` value that differs only in case from an existing project folder refers to that folder (`-p demo` is `DEMO`), so a project cannot be created twice in different cases. When a project name generates a prefix that already belongs to a differently named project (Alpha and Alphabet both give `ALPH`), the new project gets the next free prefix (`ALPH2`).
- **Padded aliases are deliberate:** `TP-001` and `TP-1` denote the same task file (`TP/1.yml`). Reads surface the canonical unpadded spelling in DTO `id` fields. Malformed IDs (empty, missing numeric suffix, non-digit suffix such as `TP-+12` or `TP-1-extra`, path traversal, or numbers overflowing `u64`) fail closed.
- **Multiple storage roots:** reads and searches consider the active tasks root plus sibling workspace `.tasks` roots (monorepo layout). Unfiltered listing, project-filtered listing, full-ID lookup, and bare numeric lookup all discover the same nested-root tasks, using the root that actually holds the task for config, sprint memberships, and attachments.
- **Attachment store concurrency:** all LoTaR surfaces that touch managed attachments (REST upload/remove and the MCP/CLI `attachment` reference kind) serialize blob creation, dedup, reference attach/detach, reclamation checks, and rollback cleanup on a cross-process advisory lock (`.attachments-store.lock` inside the store directory, fs2-backed, bounded contention retry that fails closed). Lock order is always store-lock -> task-lock. Cooperating LoTaR processes are covered; external non-cooperating writers that create or delete blobs in the store directory directly are explicitly unsupported and can produce orphans or dangling references. Repository `file` references can never resolve inside the store (store paths are rejected on add/remove), so they take no store lock.
- **Ambiguity fails closed:** when the same full ID exists in more than one root, lookups return "not found" or an explicit ambiguity error listing both locations — never an arbitrary task. Mutations additionally refuse cross-root targets before any side effect: a task stored in a sibling workspace root must be edited from inside that workspace, and sync canonicalization stays locked to the primary workspace. Listing endpoints enumerate every stored copy (duplicates appear as separate entries) rather than deduplicating an identity they cannot prove.

## TaskDTO fields

Field | Type | Notes
----- | ---- | -----
`id` | `string` | Canonical task identifier (`PROJECT-N`).
`url` | `string?` | The task's web link `<server.public_url>/task/<ID>`; present only while the workspace sets [`server.public_url`](./config-reference.md). Computed, never stored in task YAML.
`title` | `string` | Required summary/title, on one line: a run of line breaks and tabs (with the spaces around it) is saved and shown as one space.
`status` | `TaskStatus` | Validated against `config.issue_states` (see below). Stored as user-provided casing.
`priority` | `Priority` | Validated against `config.issue_priorities`.
`task_type` | `TaskType` | Validated against `config.issue_types`.
`reporter` | `string?` | Optional; resolved via identity helpers if omitted during creation. Takes the [accepted formats](./assignee.md#accepted-assignee-formats).
`assignee` | `string?` | Optional; never auto-cleared when statuses change. Takes the [accepted formats](./assignee.md#accepted-assignee-formats).
`created` | `RFC3339 string` | UTC timestamp recorded at creation. A hand-written file without it is still read, with the file's modification time; the next edit stores that value.
`modified` | `RFC3339 string` | Last content-mutation timestamp; unchanged by soft delete and restore.
`deleted_at` | `RFC3339 string?` | Soft-deletion timestamp. Omitted for active tasks; persisted in YAML and exposed when deleted tasks are explicitly requested.
`archived` | `boolean?` | `true` while the task file is in the project's `@archive` folder (read-only). Omitted otherwise; never stored in YAML, since the location decides.
`moved_from` | `string[]?` | Earlier IDs of a task moved to another project, oldest first (`lotar task move`). Requests may use them; they resolve to this task. Omitted when empty.
`due_date` | `string?` | `YYYY-MM-DD`, or an RFC3339 UTC timestamp when it has a time. CLI, REST, MCP, automation and answers accept the same values ([due-date](./due-date.md#supported-date-formats)): an ISO date, a date with a time, or a relative date such as `tomorrow` or `+3d`, saved as the date it means. Any other text and impossible dates such as `2026-02-30` are refused. An unreadable value already in a task file still loads, is ignored by the due filters, and doesn't block edits of other fields.
`effort` | `string?` | CLI/service writes normalize time to hours with two decimal places (e.g., `90m` becomes `1.50h`) and points to `pt` (e.g., `5pts` becomes `5pt`). Direct YAML reads retain the stored string.
`subtitle` | `string?` | Short secondary label; omitted unless explicitly set.
`description` | `string?` | Markdown-friendly long description.
`tags` | `string[]` | Normalized, unique tags. Always present, `[]` when empty.
`relationships` | `TaskRelationships` | Structured references to other tasks (see below).
`comments` | `TaskComment[]` | Each comment carries `{ date, author?, text, question?, answer?, review? }`; always present, `[]` when empty.
`references` | `ReferenceEntry[]` | Code locations (`code`), external URLs (`link`), repository files (`file`), managed attachments (`attachment`), or platform references (`jira`, `github`); always present, `[]` when empty.
`sprints` | `u32[]` | Numeric sprint IDs the task belongs to; always present, `[]` when empty.
`sprint_order` | `BTreeMap<u32, u32>?` | Optional manual ordering for this task (sprint id → order index).
`releases` | `u32[]` | IDs of the [releases](./releases.md) the task ships in, stored in the task YAML (`releases: [3]`); always present in responses, `[]` when none.
`history` | `TaskChangeLogEntry[]` | Chronological change log entries (field deltas, actor, timestamp); always present, `[]` when empty.
`custom_fields` | `CustomFields` | Map of configured custom-field keys → YAML/JSON values. Always present, `{}` when empty.
`acceptance_criteria` | `string[]?` | Acceptance criteria; omitted when empty.
`child_progress` | `ChildProgressDTO?` | The children's status and how many are finished; computed on read, never stored; omitted for a task without children.
`task_state` | `TaskStateDTO?` | Computed completion and due-bucket snapshot from the task's actual storage root, project configuration, and server-local calendar day. `configured_status` is the status as the project configures it, given only when the stored one differs in letter case; a child in `child_progress` has it too. Never persisted in task YAML.

### Relationships & related structs

- `TaskStateDTO` contains `done_states` (the effective policy for the task's actual storage root and project), `is_done`, `due_bucket` (`today`, `soon`, `later`, `overdue`, or null), and `calendar_day` (`YYYY-MM-DD`). A finished task cannot have the `overdue` bucket. Due-today remains a calendar bucket even for a finished task. Clients use the embedded policy for optimistic status changes rather than borrowing configuration for a homonymous project in another root. These values describe evaluation time; clients refresh after configuration changes and server calendar rollover rather than treating them as stored task fields.
- Invalid explicit done-state configuration is rejected on configuration reads. Legacy task-read paths that cannot return that configuration error project an empty embedded policy and `is_done: false` conservatively, rather than silently substituting the built-in `Done` policy. An empty runtime policy is not a valid writable `issue.done_states` setting.

- `TaskRelationships` exposes dedicated arrays for `depends_on`, `blocks`, `related`, `children`, `fixes`, plus single-value `parent` and `duplicate_of`. All properties are optional; empty collections are dropped on serialization.
- `TaskComment` holds `{ date: RFC3339, author?: string, text: string }`. `author` is the identity that wrote it; comments written before DEV-327 have none.
- A question comment adds `question: { options: [{ key, label, set? }], recommended?, multiple?: false, other?: true }`; an answer adds `answer: { to, choice?: [key], note? }`, where `to` is the question comment's `date`. `text` keeps both in prose. See [Questions and answers](./comment.md#questions-and-answers).
- A review comment adds `review: { verdict: pass|block, commit?, findings?: [{ summary, file?, line?, blocking?: false }] }`; `text` keeps the verdict, summary and findings in prose. See [Reviews](./comment.md#reviews).
- `ReferenceEntry` supports `code` (e.g., `app/lib.rs#120` or `app/lib.rs#12-20`; `#L12`-style input anchors are accepted and stored canonically without the `L`), `link` (URL), `file` (a repository-relative path; paths resolving inside the configured attachments store are rejected), `attachment` (a managed attachments-store blob name, written by uploads and the `attachment` reference kind), and platform references via `jira` or `github`. The `file` and `attachment` kinds are distinct on purpose: managed blobs are never stored under `file` and repository files never under `attachment`, so detach and download operations cannot cross storage roots.
- `TaskChangeLogEntry` captures `{ at, actor?, changes[] }`, where each `TaskChange` includes `field`, `old`, and `new` values for audit review.

Relationship edits maintain `depends_on`/`blocks`, `parent`/`children`, and both
ends of `related` together. The dependency graph coalesces the stored assertions:
`A.depends_on: [B]` and `B.blocks: [A]` describe one edge B to A. A one-sided
legacy declaration still establishes that logical edge, so dependency evaluation
and visualization agree before repair. `fixes` and `duplicate_of` stay directional;
incoming links are computed rather than stored in invented inverse fields.

A `depends_on`, `related`, `parent` or `children` entry may name a task in another repository as
`<repo>:<ID>` (`lotar:DEV-374`), through the global `repos` setting. It is
one-sided and outside the local graph; a dependency on it is done when the
other repo's task is done by that repo's policy, and unresolved (open) while it
cannot be read. An epic counts such a child in its progress (see
[epics](./task.md#epics-and-child-progress)). See [tasks in another repo](./task.md#tasks-in-another-repo).

Parenthood does not implicitly block work, and indirect dependencies are not
saved as extra direct links. Each prerequisite uses its own project's done-state
policy. Existing dangling or conflicting data remains inspectable and does not
block unrelated metadata edits; new relationship operations validate their
affected edges. Explicit repair previews separate mechanical reciprocal or
duplicate normalization from choices such as which dependency to remove from a
cycle. No read operation silently repairs task YAML.

### Custom fields

`custom_fields` is a free-form map backed by `BTreeMap<String, serde_yaml_ng::Value>`. Keys correspond to names declared in `config.custom_fields`, or any name while it is the wildcard `["*"]` (the default). CLI and REST mutate them via `field:<name>` syntax, while listing/filtering converts them back into strings using `custom_value_to_string`. A field declared with `type: version` holds a version string or a list of them, checked on every write and compared by version in filters and sorting (see [Version fields](./config.md#version-fields)).

### Sprints & ordering

Sprint files under `.tasks/@sprints/<ID>.yml` are authoritative for membership and manual ordering: their `tasks` entries identify tasks and carry optional order values. The DTO's `sprints` and `sprint_order` are derived from these records by the sprint services/helpers. The task YAML's legacy `sprints` field remains readable but is not the membership authority.

Releases are the other way round: release files under `.tasks/@releases/<ID>.yml` hold a release's version, dates and notes, and the task YAML's `releases` list is the membership, so it moves with the task. A task can be in several releases. See [Releases](./releases.md).

### YAML extensions

Unknown task YAML keys are retained as typed YAML values across task edits, including scalar, list, and nested mapping values. This covers top-level keys and unknown keys inside `relationships`, `comments`, `references` and `history` entries; sprint files keep unknown keys in `plan` and in `tasks` entries too. This is **semantic preservation**, not lossless text editing: comments, key order, quoting, whitespace, and anchor formatting are not preserved. Built-in fields and their aliases (such as `type`/`task_type`) remain authoritative and cannot be overridden by extension values.

These extensions are separate from `custom_fields`. Top-level ones are not added to REST/MCP task DTOs; unknown keys inside comments, references, relationships and history entries appear as extra keys on those objects. Tolerant legacy parsing retains valid structured fields and extensions; malformed structured data is rejected rather than silently emptied during an edit.

## Enumerations & config-driven values

- `TaskStatus`, `Priority`, and `TaskType` are thin wrappers around strings. They validate against the arrays declared in `config.yml` under `issue_states`, `issue_priorities`, and `issue_types`. The examples below are defaults; workspaces routinely customize them.
	- `issue_states`: built-in `Todo`, `InProgress`, `NeedsReview`, `Done`.
	- `issue_priorities`: built-in `Low`, `Medium`, `High`.
	- `issue_types`: built-in `Feature`, `Bug`, `Chore`, `Epic`.
- Because these values are data-driven, client code should not assume a fixed enum list; always render the exact casing stored on the task.
- Finished status is defined by the task's resolved project policy (`issue.done_states`), not by a client-side comparison with literal `Done`. See [Done States](./config.md#done-states).

## Create/update payloads

- `TaskCreate` accepts `title`, optional `project`, and optional metadata for `status`, `priority`, `task_type`, `reporter`, `assignee`, `due_date`, `effort`, `description`, `tags`, `acceptance_criteria`, `relationships`, `custom_fields`, `sprints`, and `releases`. Missing properties are defaulted downstream; enum strings are validated against the target project's configuration and an explicit `status` is stored atomically with creation. A tag outside the project's `issue.tags` (unless that list has the wildcard `*`) or a `due_date` nobody can read is refused (REST: 400, MCP: `-32602`) and nothing is written. The same holds for `TaskUpdate`, which still accepts a tag the task already has.
- `TaskUpdate` treats every field as optional with explicit null semantics: omitted = no-op, `null` = clear (where clearing is allowed), value = set. Empty string clears the clearable scalars (`reporter`, `assignee`, `due_date`, `effort`, `description`); empty array/object clears `tags`, `acceptance_criteria`, `relationships`, `custom_fields`, `sprints`, and `releases` (release IDs must exist). `title`, `status`, `priority`, and `task_type` treat `null` as omitted. List and map patches replace the whole value, and enum strings are validated against the task's project configuration.
- Both structs share the same schema in `docs/openapi.json`.

## Invariants & best practices

- Keep `created <= modified` when editing YAML manually; low-level persistence does not enforce it.
- **Deletion lifecycle:** normal reads and queries exclude tasks with `deleted_at`. Explicit deleted/all listings expose them, and ordinary edits require restoration first. Soft deletion preserves all content and attachment reachability. Hard deletion only removes the task file and warns about retained managed attachments and detectable incoming relationships; it never deletes repository files or rewrites related tasks.
- **Archive:** archiving moves the file into `<PROJECT>/@archive/` and back, keeping status, links and `modified`. Archived tasks appear in queries only with `archived=yes|all`, are found by ID, count as done/blocked dependencies by their stored status, and refuse every change unless forced (`--force-archived`, REST `?force_archived=true`, MCP `force_archived: true`). Configuration validation ignores archived tasks, so retiring a status is not blocked by old archived work; unarchiving re-validates them.
- **Moved tasks:** `lotar task move` gives a task the next free number in another project and leaves a stub at the old path: a soft-deleted file with `title`, `created`, `deleted_at`, `moved_to: <new ID>`, a `moved` history entry and any Jira/GitHub references. The stub keeps the old number reserved (allocation counts files, there is no counter) and turns the old ID into a redirect that every interface follows at run time; stored references are not rewritten. Stubs are never listed, edited or restored. A chain of moves resolves to its last ID (loops and broken chains are reported), and moving a task back to a project reclaims its stub's number.
- **Duplicate numbers:** if one project stores a number twice (two folders, or a folder and the archive), listings show one copy and warn, lookups report both files, and changes to that ID are refused until one copy is removed or given a new number with `lotar task renumber <ID> --file <path>`.
- **Allocation and missing IDs:** IDs are allocated as the highest numeric filename anywhere in the project folder (subfolders and `@archive` included) plus one. Related tasks roots count too: sibling and parent workspaces, and in a git repository the same tasks folder in the main checkout and every linked worktree, so a ticket filed in a worktree never takes an ID another checkout already has. Soft-deleted files reserve their numbers; physical removal can free the highest number for reuse. Gaps and dangling relationships are tolerated. A missing/deleted dependency is unresolved, not automatically completed. Reused IDs can also match older relationships, job records, or per-ticket worktrees.
- **Change-log vocabulary for comments and references:** a comment add records no history entry: the comment carries its own time and author (DEV-1035; older files have a `comment_added` entry per comment, which relationship repair removes). Comment edits record `comment#N` with old/new text. Reference attach/detach records exactly one `reference_added`/`reference_removed` entry per changed operation, with old/new carrying a `kind:value` display (e.g. `link:https://example.com`, `code:src/a.rs#10-20`, `attachment:report.pdf`); a multi-spelling code detach joins the removed displays. No-op reference operations leave the file byte-identical: no history entry, no `modified` bump, no events, no automation.
- **Reference change events:** server surfaces emit exactly one `task_updated` SSE event per changed reference mutation (REST reference routes, upload, and remove), emitted only after every attachments-store lock has dropped. An upload that stores a blob without changing the task (`attached=false`) is a store-only change and emits no task event. Automation writes may follow with their own events. MCP watcher notifications are a separate id-based channel; LoTaR does not claim cross-channel exactly-once delivery.
- Empty `tags`, `comments`, `references`, `history`, and relationship collections may be omitted. Relationship `parent` and `duplicate_of` are optional single values, not arrays.
- Explicit `assignee` values persist across status transitions; automation must clear them deliberately if needed.
- When exporting/importing YAML directly, use the storage field names: notably `type` in YAML corresponds to `task_type` in DTOs. Unknown keys are preserved semantically as described above, not exposed as configured CLI fields.

See also: [OpenAPI spec](../openapi.json) for the full REST contract and [Identity & Users](./identity.md) for `reporter`/`assignee` resolution rules.
