# Manual Sync (Push/Pull)

User guide: [docs/help/sync.md](../help/sync.md) (`lotar help sync`). This document defines the manual-only sync contract for Jira and GitHub integrations. The sync pipeline is invoked explicitly (CLI, UI button, or MCP tool). No polling or webhooks are used.

Sync integrations are still in beta. Use least-privilege credentials and verify the repositories or projects you target before running pull/push, since LoTaR can create and update issues.

## Goals

- Manual only: `lotar pull <remote>` or `lotar push <remote>`.
- Source-of-truth is directional:
  - Pull: remote is authoritative for mapped fields only.
  - Push: local is authoritative for mapped fields only.
- Identity is based solely on platform references (no title matching).
- No repo-stored secrets; auth lives in home config or env vars.

## CLI entrypoints

- `lotar pull jira-home`
- `lotar push jira-home`
- `lotar pull github-company`
- `lotar push github-company`
- `lotar sync check <remote>` (validate credentials, filters, project/repo settings, and the mapping against the project's fields, statuses, types and priorities)
- `lotar push <remote> --task AUTH-1` / `lotar pull <remote> --task AUTH-1` (target one local task, with the same reference identity and pending-creation recovery rules)

Flags (shared):
- `--project <PREFIX>` (limit to a specific project)
- `--auth-profile <name>` (override home config)
- `--dry-run` (show planned changes only)
- `--task <ID>` (push/pull selection only; check validates the remote, not an issue)

## UI + MCP entrypoints

- UI: the Sync page has separate Push, Pull, and Check buttons per remote plus reports. An existing task's **Sync issue** dialog chooses a remote and Pull/Push direction and submits `task_id` for that task; save a new task before syncing it. When something failed, the dialog stays open and lists the run's warnings, or the messages of the failed report entries when there are none; otherwise it closes, and the counts, warnings and info appear as toasts. Auth profiles are managed outside the UI, as described below.
- MCP: separate tools for `sync_pull` and `sync_push` (no combined sync tool).

## Identity (platform references)

Platform references are the canonical link between a LoTaR task and a remote issue. Matching uses only these references; titles are never used.

- Jira reference format: `PROJ-123` (prefix `jira:` accepted and normalized away)
- GitHub reference format: `owner/repo#123` (prefix `github:` accepted and normalized away)

References are stored as typed reference entries on the task (see `ReferenceEntry`), not as ad-hoc custom fields.

Behavior:
- Pull: if a remote issue has no matching local reference, create a new local task and attach the platform reference.
- Push: if a local task has no platform reference, create a remote issue and attach the platform reference.
- Push selection: a remote with `push_tags` pushes only tasks carrying one of those tags (case-insensitive), linked or not; a `--task` push of an untagged task records a skipped entry. Without `push_tags` every task in the project is pushed.
- If the reference is removed locally after a completed sync, a subsequent push creates a new remote issue (by definition, the reference is the source-of-truth for link identity). An unfinished creation is reconciled first, not recreated.

### Creation recovery

Sync serializes mutating runs within a tasks workspace using `.tasks/.sync-pending.lock` (an OS file lock released when the process exits). Remote aliases and push/pull share this lock. Tasks outside that workspace are not eligible for creation/link recovery. This does not lock out ordinary task editors or coordinate separate workspace copies.

Before creating a Jira/GitHub issue or importing a local task, sync persists an intent in `.tasks/.sync-pending.json`. After creation returns, it persists the returned reference/task ID before attaching the platform reference. Journal writes and the linked task are synced to disk before the recovery entry is removed. This journal is required even when optional reports are disabled; do not delete it to clear a sync error.

A retry reconciles known IDs before selecting tasks or indexing references, including task-targeted retries. Recovery is scoped by local project, provider, API endpoint hash, and remote project/repository; remote aliases with identical identity can recover the same operation. A conflicting endpoint/repository or existing reference fails closed instead of attaching across scopes. A push without `--task` goes on when a known issue's task can't take the reference now (archived, deleted, a read-only file): the entry stays, the task counts as failed and is left out of the push, so no second issue is created. A pull, which would import that issue as a new task, and a run with `--task` stop with the task's error. The journal stores no auth headers/tokens or task bodies; the endpoint is hashed rather than stored as a URL.

Task identity is the file resolved by the current storage lookup, not the raw request string. A padded alias such as `TEST-01` keys the same `TEST-1` operation; `TEST-+1` and `TEST-1-extra` are invalid IDs (`TaskId::parse`). Target selection, new intents, and loaded journal entries are canonicalized before comparison; unknown or invalid stored task IDs block recovery rather than being skipped. Canonicalization during a dry run is in-memory only. An entry keeps the `project` and `task_id` it was made with; when its task has moved since, `PendingLink::current_task` follows the move, and the entry is settled by a sync of the old or the new project (`PendingLink::concerns`).

There is no atomic transaction between a remote server and local storage. If creation fails or the process stops after creation but before its returned ID is journaled, sync reports **Indeterminate sync creation** and will not create again automatically. This also applies when local task creation commits but fails before returning an ID.

A push's remote create is different when the server refuses it with HTTP 400, 401, 403, 404, 410, 422 or 429, or answers with a redirect sync doesn't follow (301, 302, 307, 308): no issue can exist, so sync removes the intent, records that task as failed with the server's message and tries it again on the next push. `RequestError::refused` decides by the HTTP status, not by the message. Every other failure keeps the intent and blocks: 5xx, 408, any other status (also 303, which answers a request that was carried out), a timeout, a dropped connection, or a success answer without a readable issue number. If removing the intent fails, the run stops and the intent stays.

A pull's local create is different when it is refused before its write starts (a blank title, a status, priority, type or custom field the project doesn't accept, a refusal rule): no task can exist, so sync removes the intent, records that issue as failed and tries it again on the next pull. `TaskService::try_create_with` tells the two apart by where the error arose (`CreateFailure::nothing_written`), not by its text. An error while the task is being written keeps the intent, also when the write was rolled back. If removing the intent fails, the run stops and the intent stays.

To recover an indeterminate operation:

1. Stop sync runs and back up the pending journal. Keep the original project, remote destination, and auth endpoint configuration.
2. Inspect the remote issues and local tasks to establish whether creation committed. Do not infer identity from title similarity alone.
3. If it committed, fill only the missing `task_id` or `reference` in the matching JSON entry with the verified ID. Retry the same project/remote to attach the reference. Resolve any conflicting local reference explicitly first.
4. Remove an intent only after verifying that creation did not occur. If the outcome remains uncertain, keep it blocked. Never delete a remote issue as blind compensation.

Recovery guarantees depend on keeping the journal with its workspace and on filesystem locking/fsync support. An archived or read-only task and a read-only directory are checked right before remote creation, but concurrent non-sync edits and later I/O failures can still cause linking to fail; the returned identity remains recoverable. Dry runs do not acquire/create the lock, persist recovery state, attach references, write reports, or mutate the remote. Dry runs with resolved auth read remote data (GET requests only) and check pending recovery as the real run does: a pending operation that would stop the run stops the dry run too, and a push counts a task whose created issue is known, but not linked yet, as linked. Push dry runs without resolved auth warn that pending recovery is not reconciled.

The shared atomic writer syncs its temporary file before publishing and never deletes the old journal to retry a failed replacement. Sync additionally fsyncs parent directories on Unix after publication and before forgetting a durable task link. Portable `std::fs` does not provide directory fsync on Windows; Windows power-loss durability is not claimed or runtime-verified by the macOS regression tests.

## Config structure

### Project config (`.tasks/<PROJECT>/config.yml`)

Project config holds all non-auth sync settings.

```yaml
remotes:
  jira-home:
    provider: jira
    project: ENG
    auth_profile: jira.default
    filter: "project = ENG AND status != Done" # the filter replaces the default `project = "ENG"` JQL
    mapping:
      title: summary
      description:
        field: description
        default: "Synced by LoTaR"
      status:
        field: status
        values:
          ToDo: to-do
          InProgress: in-progress
          Done: done
      tags:
        field: labels
        add: [lotar, synced]
      assignee:
        field: assignee
        when_empty: clear

  github-company:
    provider: github
    repo: your-org/your-repo
    auth_profile: github.default
    mapping:
      title: title
      description: body
      status:
        field: state
        values:
          Done: closed
          InProgress: open
```

### Home config (`~/.lotar`)

Home config is auth-only. Project config never stores secrets.
Manage auth profiles manually; the UI and CLI do not create or edit them.

```yaml
auth_profiles:
  jira.default:
    method: basic
    email_env: LOTAR_JIRA_EMAIL
    token_env: LOTAR_JIRA_TOKEN
    base_url: https://your-domain.atlassian.net
  github.default:
    method: token
    token_env: LOTAR_GITHUB_TOKEN
```

## Mapping rules

- `field` indicates the remote property to map to.
- `values` maps local value strings to remote value strings.
- `set` overwrites the remote value with a constant.
- `default` applies only when the local value is empty.
- `add` appends to list fields (e.g., tags/labels).
- `when_empty: clear` removes the remote value when the local field is empty. `skip`, the default, sends nothing.
- `add` with an empty local field: creating an issue pushes the `add` items; an update pushes them only under `clear`, where they replace the list. Under `skip` an update leaves the list alone, since pushing the `add` items would remove the others.
- When a scalar field maps to `labels` and tags are not sent (no `tags` mapping to `labels`, or empty tags under `skip`), an update merges with the labels on the issue and replaces only the labels of the scalar fields it sends: those in `values`, plus the project's `issue.states`, `issue.types` or `issue.priorities` names that `values` leaves out (not with `set`), matched without case. Without a `tags` mapping to `labels`, a custom field mapped there owns the list: when sent, it replaces all labels. If fetching the issue fails, labels are left out of that push, with a warning.
- When `assignee` (or `reporter`) maps to GitHub's `assignees`, an update merges with the assignees on the issue: a person who is among them (any case, any position) changes nothing, a missing one replaces the first and keeps the rest, and missing `add` items are added. A custom field mapped there, or an empty field under `when_empty: clear`, owns the list and replaces it. If fetching the issue fails, assignees are left out with a warning, unless such a field owns the list.

Shorthand is allowed for basic mappings:

```yaml
mapping:
  title: summary
  status:
    field: status
    values:
      Done: done
```

## Merge semantics

- Pull:
  - Only mapped fields are updated locally.
  - Unmapped local fields remain untouched.
  - `status`, `type` or `priority` mapped to `labels` takes the first label that is in `values` or, unless the mapping has `set`, is a configured name that `values` leaves out. Without one the task keeps its value. A `tags` mapping to `labels` leaves these labels out.
  - In a list (tags, list custom fields) with `values`, the task keeps every item that a push sends as the remote value. Without one, the first local value in alphabetical order comes in. A list whose items are the same in another order is no change.
  - `assignee` or `reporter` mapped to GitHub's `assignees` keeps its person while the issue still has them, else takes the first one, through `values` when listed there.
- Push:
  - Only mapped fields are updated remotely.
  - Unmapped remote fields remain untouched.
  - A mapped field is sent only when it differs from the issue. Free text (title, description, custom text fields without `values`) compares with case, ignoring CRLF line endings and surrounding blank space; names (status, labels, people, types, priorities, values mapped through `values`) compare without case.

This guarantees pull→push and push→pull round-trips are no-ops unless a mapped field changed on the source side.

## Pitfalls

- Pull without `--project` uses `default_project` when set; if it is empty, Jira remotes fall back to the remote Jira project key as the local prefix (which may not match your local naming).
- GitHub `filter` uses the Search API, which caps results at 1000 issues and may omit fields compared to the issues list API. A filter without a state term (`state:open`, `is:closed`) returns open and closed issues. The search has no `state:all` (it matches nothing), so LoTaR drops that term from the query.

## Platform notes

### Jira

- CLI auth can use email + API token (basic auth) via env variables.
- OAuth flows are not supported; use manual tokens or basic auth.
- Pulls page through every matching issue (`nextPageToken`) and read the mapped custom fields, for bulk and single-task pulls alike.
- A push writes `components` by name and reads the kind of every other field that isn't built in from the `schema` in `GET /rest/api/3/field`, once per run, never from the local value: `string` text (a document for `:textarea` custom fields and `environment`), `date`/`datetime`, `number`, `option`, and arrays of `option` or `string`. Another or unknown kind, or a value that doesn't fit, leaves the field out with a warning. A pull reads a document as text and another object's `value`, else its `name`; any other object (or one with a `child`) keeps the local value and warns, also with `when_empty: clear`.
- Descriptions, `:textarea` custom fields and `environment` are converted between Atlassian Document Format (ADF) and Markdown-style text: paragraphs are separated by a blank line, line breaks stay line breaks, lists become `- ` / `1. ` items, headings `#`, code blocks fenced, quotes `> `, links `[text](url)` or the bare URL; mentions, emoji, dates and status lozenges become their text. A push turns the same text back into ADF. Formatting such as bold or colors, and mention links, are not kept when you edit a description locally and push it.
- Jira Cloud requires accountId values for reporter/assignee. A pull stores the user's email or display name; a push looks that up and only uses an account whose display name or email matches exactly (an ambiguous name is skipped with a warning). Assignees are compared by accountId, so an unchanged assignee is not pushed again. Use account IDs in mappings to avoid the lookup.

How to get Jira values:
- `email_env`: use your Atlassian account email (direct) or set an env var name.
- `token_env`: create an API token in Atlassian → Account settings → Security → API tokens. Store the token directly or set an env var name.
- `base_url`: your Jira site URL (e.g., `https://your-domain.atlassian.net`).

### GitHub

- Use a PAT or GitHub App token.
- Issue `state` is `open|closed`, and a mapping to `state_reason` (`completed`, `not_planned`, `reopened`) is sent along with a state change. Pushes can write `title`, `body`, `state`, `state_reason`, `labels` and `assignees`; `config validate` / `sync check` warn about mappings to other GitHub fields, which are pulled but never pushed.
- GitHub redirects reads and writes of a renamed repository to `/repositories/<id>/...`, which sync follows (see [Error handling](#error-handling-and-reporting)). The search API answers the old name with 422 instead: a pull then asks for the repository's `full_name` and searches once more under that. `sync check` warns when `full_name` differs from `repo`.
- Pulls page through the search API and use the search results directly (no per-issue refetch). A rate limit stops the run with the time to retry (see [Error handling](#error-handling-and-reporting)).

How to get GitHub values:
- `token_env`: create a Personal Access Token in GitHub → Settings → Developer settings → Personal access tokens. Store the token directly or set an env var name.
  - Fine-grained: grant access to the repo and issues.
  - Classic: use `public_repo` for public repos or `repo` for private repos.
- For GitHub App tokens, install the app on the repo and generate an installation token; store it in your chosen env var.

## Error handling and reporting

- Each sync run returns a summary plus per-task results (created/updated/skipped/failed).
- `--dry-run` returns the same report without applying changes. A push dry run takes the same path as the push up to the first write: it looks up Jira users, issue types, versions and field kinds, or GitHub milestones, and compares each linked issue. If building the auth context fails (no profile, or its token or email variable isn't set), it runs without a client: one warning gives the reason and says that unchanged issues count as updated, and fields that need a lookup are listed by name only. A pull dry run fails without auth.
- A status or state change sent after the main write (a Jira transition, closing a new GitHub issue) that fails records the task as failed, with only the applied fields in the entry. The reference is attached and the journal entry removed before that request, so a later push updates the issue.
- A rate limit is HTTP 429, or 403 with `X-RateLimit-Remaining: 0`, a `Retry-After` header or "rate limit" in the answer. `SyncClient` remembers it and sends nothing more in that run, for GitHub and Jira alike. A push stops at that task, whichever request hit the limit (a lookup, reading, creating or updating the issue, or its status change), also in a dry run: the task is recorded as failed, the tasks not reached get no entry, earlier results and links stay, the report is written and the run ends as `partial`. A limited create leaves no intent. A pull aborts with the error.
- Redirects are handled in `client.rs`, not by `ureq`, which would repeat a redirected write as a `GET` without the sign-in header. A 301, 302, 307 or 308 to the same scheme, host and port is repeated with the same method, headers and body, up to 5 times. One to another server is never followed: the run stops as for a rate limit, with an error that names the new address (without its query) and the auth profile setting. A redirect loop, or a redirect without a usable `Location`, fails that request only. Only a 2xx answer counts as success.
- A push without `--task` checks right before each create whether the task was deleted, archived or moved since the run began, and records it as skipped. With `--task`, that task's own errors (not found, archived, a read-only file) end the run.
- Other per-task failures are normally non-fatal to the overall run. Invalid/indeterminate recovery state and concurrent sync runs abort safely with an actionable error.
- Sync runs emit SSE progress events (`sync_started`, `sync_progress`, `sync_completed`, `sync_failed`) so the UI can show live status.
- Non-dry-run reports are persisted to disk (default `.tasks/@reports`) when `sync.write_reports` is enabled; disable by setting `sync.write_reports: false`. Filenames include a bounded, sanitized run ID and use exclusive creation with a numeric collision suffix. Identical timestamps, repeated client IDs, sanitization collisions, and existing files never overwrite earlier reports. Original IDs remain unchanged inside reports; slashes and other unsafe filename characters are not used in paths.
- REST helpers: `GET /api/sync/reports/list?project=PREFIX` (omit `project` for the global reports root) and `GET /api/sync/reports/get?path=<relative>[&project=PREFIX]`; `project` selects the reports root a run wrote to, which is not always the report's own `project` field.
