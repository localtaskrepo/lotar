# lotar add

Create new tasks with smart defaults and validation.

## Usage

```bash
lotar add "Task title" [OPTIONS]
```

## Quick Examples

```bash
# Basic task
lotar add "Implement user authentication"

# Feature with details
lotar add "Add OAuth support" --type=feature -P high --reporter=lead@example.com --assignee=john.doe

# Bug with due date
lotar add "Fix login crash" --type=bug -P high --due=tomorrow

# Start in a different status
lotar add "Review the login copy" --status=NeedsReview

# A ticket that waits for another, linked when it is created
lotar add "Ship the new login" --status=Blocked --depends-on=AUTH-12

# Feature with custom fields
lotar add "User Management System" --type=feature --field=story_points=13 --field=sprint=2

# A title that starts with a dash: options first, the title after `--`
lotar add --type=bug -- "-p option ignored"

# Custom tasks directory
lotar add "External task" --tasks-dir=/external/projects/tasks --project=external

# Environment variable usage
export LOTAR_TASKS_DIR=/project/tasks
lotar add "Environment task" --project=myapp  # Uses environment directory
```

A title that starts with a dash and contains a space is saved as given (`lotar add "--confine-writes allows edits"`), unless it could be an option with its value: `"-p option ignored"` reads as `-p` with a project name and is refused. After `--` every title works.

## Options

### Core Properties
- `--type <TYPE>`, `-t <TYPE>` - Task type, one of the project's configured types (default config: Feature, Bug, Chore, Epic; an Epic groups child tickets and starts no agent job)
- `--priority <PRIORITY>`, `-P <PRIORITY>` - Priority, one of the configured priorities (default config: Low, Medium, High)
- `--status <STATUS>` - Initial status, one of the configured states (default config: Todo, InProgress, NeedsReview, Done). Without it the task starts in the default status.
- `--reporter <REPORTER>`, `-R <REPORTER>` - Reporter: a username, an email address, `@me` for yourself, or a name lotar knows ([accepted formats](./assignee.md#accepted-assignee-formats)).
- `--assignee <ASSIGNEE>`, `-a <ASSIGNEE>` - Assignee: the same values, or an agent profile such as `@fix`.

### Scheduling
- `--due <DATE>` - Due date (YYYY-MM-DD or relative like 'tomorrow')
- `--effort <ESTIMATE>`, `-E <ESTIMATE>` - Effort estimate (e.g., 2d, 5h, 1w)

### Organization
- `--tag <TAG>`, `-i <TAG>` - Tags (can be used multiple times or take a comma list: `--tag ui,api` is `--tag ui --tag api`). Spaces around a comma and empty parts are dropped, and a repeated tag is saved once. A value without any tag is refused.
- `--description <TEXT>`, `-D <TEXT>` - Detailed description. `-D -` reads it from stdin, trailing newlines trimmed, like `lotar comment -F -`: `lotar add "Title" -D - <<'EOF'`. Any other value, also one starting with `-`, is saved as given.

Types and priorities are whatever your configuration defines, so there are no shortcuts such as `--bug` or `--high`: use `--type bug` or `--priority high` (matched case-insensitively against the configured values).

### Relationships
- `--depends-on <ID>` - A task this one waits for (repeatable or comma-separated)
- `--blocks <ID>` - A task this one blocks (repeatable or comma-separated)
- `--related <ID>` - A related task (repeatable or comma-separated)
- `--parent <ID>` - The parent task
- `--fixes <ID>` - A task this one fixes (repeatable or comma-separated)
- `--duplicate-of <ID>` - The task this one duplicates

`--related AUTH-12,AUTH-15` is `--related AUTH-12 --related AUTH-15`: spaces around a comma and empty parts are dropped, and a task named twice is linked once. `--parent` and `--duplicate-of` take one task and refuse a list.

IDs take the forms of [`lotar task relationships add`](./task.md#edit-categories): `AUTH-12`, `12` in the new task's project, or `lotar:DEV-374` for a task in another repo (`--depends-on`, `--related` and `--parent` only); a plain `DEV-374` is stored as `lotar:DEV-374` when its project is in no tasks folder here, nor the new task's, and in exactly one registered repo. The links are stored in the write that creates the task, together with the other side on the linked task (`AUTH-12` gets `blocks`, unless `auto.reciprocal_relationships` is off or `AUTH-12` is archived), so automation rules on `created` already see them, in their [conditions](./automation.md#relationship-conditions) too. A missing task or an invalid ID, also one in a list, is named and fails the command, also with `--dry-run`, and nothing is created. REST (`/api/tasks/add`) and MCP (`task_create`) take the same links as `relationships`.

### Planning and diagnostics
- `--dry-run` - Preview the task that would be created without writing
- `--explain` - Show where the project came from and how defaults (status/priority/reporter) were chosen
	- Includes project detection source, whether a path-derived tag was added, and any branch-based inference (type/status/priority) with alias hits

### Custom Fields
- `--field <KEY>=<VALUE>` - Arbitrary properties (can be used multiple times)
- `--field=sprint=N` stores a custom field named `sprint`; it does not assign the task to a sprint. Use `lotar sprint add --sprint N TASK_ID` for actual membership (see [Sprints](./sprints.md)).
- A [version field](./config.md#version-fields) takes versions only: `--field affects=0.13.3`, or a list `--field affects=0.13.2,0.13.3`. A leading `v` is dropped; anything else that is not a version is an error.

### Report a problem once
- `--finding <KEY>` - A stable key for the problem (one line, at most 200 characters), for agents and scripts that check repositories and report what they find. See [Findings](#findings).
- `--bundle <NAME>` - With `--finding`: a report whose key has no ticket yet joins the project's open ticket of bundle `NAME` created today instead of a ticket of its own. See [Bundles](#bundles).

### Global Options
- `--format <FORMAT>` - Output format: text or json
- `--verbose` - Enable verbose output
- `--project <PROJECT>`, `-p <PROJECT>` - Target project (overrides auto-detection)
- `--tasks-dir <PATH>` - Custom tasks directory (overrides environment/config)

### Environment Variables
- `LOTAR_TASKS_DIR` - Default tasks directory location  
- `LOTAR_DEFAULT_ASSIGNEE` - Default assignee for new tasks
- `LOTAR_DEFAULT_REPORTER` - Default reporter identity when not provided

Reporter auto-set is driven by configuration: set `default_reporter` and ensure `auto.set_reporter: true` (default). `LOTAR_DEFAULT_REPORTER` outranks a project's `default.reporter`, as in the [configuration precedence](./config.md#configuration-precedence). Without either, the reporter is the current user (`@me`).

Providing `--reporter` overrides all defaults (including `LOTAR_DEFAULT_REPORTER`) after validation.

Notes:
- `@me` resolution order: `default_reporter` (CLI override → `LOTAR_DEFAULT_REPORTER` → project/home/global config) → git user.name/email → $USER/$USERNAME.
- When `--assignee=@me` is provided, it is resolved at the CLI layer so previews and persisted values match.
 - See also: [Resolution & Precedence](./precedence.md).

## Output Formats

Control output with global `--format` option:

```bash
# Human-readable (default)
lotar add "New task" 
# ✅ Created task: AUTH-1
# (followed by Title, Status, Priority, Type and Reporter lines)

# With server.public_url set, the link follows: "  Link: https://lotar.example.com/task/AUTH-1"

# JSON for scripting
lotar add "New task" --format=json
# {"status":"success","message":"Created task: AUTH-1","task_id":"AUTH-1","task":{"id":"AUTH-1", ...}}
# (with server.public_url set, "task" also has "url")

# JSON dry-run preview
lotar add "Preview task" --dry-run --format=json
# {"status":"preview","action":"create","project":"AUTH","title":"Preview task","type":"Feature","priority":"Medium","status_value":"Todo"}
```

## Findings

A check that runs again and again (leftover worktrees, a red CI run, a stale dependency) should report each problem once. Give it a key that stays the same for the same problem:

```bash
lotar add "Leftover worktrees in lotar" --finding worktrees:lotar -D "3 worktrees have no running job" --format json
```

The newest ticket of the project with that key decides what happens. The command exits 0 in every case and names the ticket:

| Newest ticket with the key | What happens | JSON |
| --- | --- | --- |
| none | a new ticket | `{"created": true, "state": "new", "id": "DEV-12"}` |
| open (any status that isn't done) | no new ticket; the report is added to it as a comment with the reporter, date and description. A report with nothing new (no description, or the ticket's description, or the text of the last report comment) adds no comment; it sets the ticket's `finding_seen` field to today's date | `{"created": false, "state": "open", "id": "DEV-12"}` |
| won't do (in the project's `issue.wont_do_states`) | nothing; the problem was accepted | `{"created": false, "state": "suppressed", "id": "DEV-12"}` |
| done | a new ticket, related to the done one (an archived one too; it stays unchanged, see [archive](./task.md#archive--unarchive)) | `{"created": true, "state": "recurred", "id": "DEV-15"}` |

- The JSON also has the usual `status`, `message`, `task_id` and `task` (the new ticket, or the one that already reports the problem). Text output names the ticket in its first line.
- The key is stored in the ticket's `finding` field (also in projects that limit custom fields), so `lotar list finding=worktrees:lotar` lists the tickets that reported it.
- `finding_seen` (`YYYY-MM-DD`) is set without a history entry and leaves `modified` alone, so a daily check doesn't make the ticket look edited every day. `lotar list finding_seen=2026-11-11` lists what a check saw that day.
- Checking and creating hold the project's finding lock (`.finding.lock`), so two agents reporting the same key at the same moment create one ticket.
- Automation rules on `created` run only when a ticket is created; the comment on an open ticket runs `commented` rules.
- REST (`/api/tasks/add`) and MCP (`task_create`) take the same key as `finding`; see [API quick reference](api-quick-reference.md) and [MCP tools](mcp-tools.md#task_create).
- Done means the project's done states (`issue.done_states`, or the inferred ones: see [Done States](config.md#done-states)). Won't do means a status in [`issue.wont_do_states`](config.md#wont-do-states), done or not; without that key no ticket suppresses a finding.

### Bundles

A check that finds many small problems a day can collect them in one ticket per day. Add `--bundle` with a name, the same for all reports that belong together:

```bash
lotar add "Leftover worktrees in lotar" --finding worktrees:lotar --bundle health -D "3 worktrees have no running job"
lotar add "CI red on main" --finding ci:lotar --bundle health -D "The lint job fails"
```

- The first report of the day starts the bundle ticket: title `Health 2026-11-24: Leftover worktrees in lotar`, its `finding_bundle` field `health:2026-11-24`, the description an intro and one section per finding (`## <title>`, the description, ``Finding: `<key>` ``).
- A later report that day with a key no ticket has yet adds its key to the bundle's `finding` list and its section to the description, and counts it in the title (`... and 1 more`). JSON: `{"created": false, "state": "bundled", "id": "DEV-12"}`. A key fixed before (done) also relates the done ticket.
- Keys keep their meaning per key: a key already in a ticket (the bundle or another one) follows the table above, so a repeat goes to the bundle as a comment, and a won't-do bundle suppresses all its keys. `lotar list finding=ci:lotar` finds the bundle, `lotar list finding_bundle=health:2026-11-24` the bundle of that day.
- A bundle takes new findings while it is open. In one of its project's `issue.work_states` ([status roles](config.md#status-roles)) with its fix job running, the report joins it only when the job takes a message about it: the job gets the finding's section as its next turn and fixes it too. A bundle in a work state without such a job (a merge job, a `command` runner, the job that files the report, none running), in one of `issue.review_states` or `issue.merging_states`, done or won't do takes none: the report starts a new bundle ticket the same day, so a fix job never closes a finding it didn't see. The newest bundle of the day that takes the report gets it.
- The next day starts a new bundle. The date is the local date of the machine that runs `lotar add`.
- Joining holds the finding lock like creating, so two agents at the same moment end up in one bundle.
- REST `/api/tasks/add` and MCP `task_create` take `bundle` next to `finding` and bundle the same way.
- The merge job's `finding_check` ([agent merge](agent.md)) runs once per key of a bundle; each must be gone.

## Similar open tickets

`add` warns on stderr when open tickets of the project have a similar title, and still files the new ticket. The warning names them, so an agent that skipped searching can add to the existing ticket and delete the new one:

```text
⚠️  Open tickets with a similar title: LOCA-331 "opgate restart while the Mac is locked drops the signing key". If LOCA-333 is the same problem, add to that ticket and delete this one (lotar task delete LOCA-333).
```

- Two titles are similar when at least 60% of their words match (Dice coefficient over the distinct lowercase words, without words such as `a`, `the`, `is`, `on`). Word order and case don't count.
- Open means not in a done state and not won't do; archived tickets don't count.
- It applies with `--finding` too, when no ticket has the same key: a new subject (`opgate:locked-restart`) with a near-identical title gets the same warning. It names only open tickets with the same check (the part before the first `:`, here `opgate`) or without a finding key; a ticket of another check, such as `worktrees:lotar`, is a different problem even with a similar title.
- With `--format json` the warning is a JSON line on stderr; stdout stays the created ticket.
- REST `/api/tasks/add` and MCP `task_create` name them too, as `similar: [{id, title}]` next to the created ticket, left out when there are none.

## Validation

All task properties are validated against project configuration:

- **Task Type**: Must be in configured `issue_types` list
- **Priority**: Must be in configured `issue_priorities` list  
- **Status**: Defaults to first state in `issue_states`
- **Tags**: Each tag, also each one in a comma list, is validated against `tags` config; the error names the one that is not allowed and nothing is saved
- **Custom Fields**: Validated for format and allowed values

Task creation and any new name in the [members list](config.md#where-a-new-name-is-written) are committed together through the coordinated task transaction. A failed task write does not leave a member/configuration update behind. `--dry-run` performs validation without writing the task or any configuration.

Configure validation rules with:
```bash
lotar config set issue.types feature,bug,chore,epic,spike --global
lotar config set issue.priorities low,medium,high,critical --global
```

`--global` changes `.tasks/config.yml` for every project; use `--project=<PREFIX>` to change one project.

## Project Resolution

Tasks are created in the appropriate project:

1. **Explicit project**: `--project=myproject` or `-p myproject`, a prefix or a configured project name, both in any letter case (`-p beta` finds the project named `Beta`). A name no project has is refused, with the folder's projects in the message, and nothing is created: the command may be meant for another tasks folder. Create the project first with [`lotar config init --project=<name>`](./config.md). Only a folder without any project starts its first one here, and records the name as `project.name`. A new project's prefix is [generated from the name](./config.md#automatic-prefix-generation); when another project has that prefix, or has it as its name, `init` asks for another one (`--prefix`). A new name can have letters and digits of any script (`Économie`), spaces, `-` and `_`, and can't start or end with `-` or `_`. Any other character (`.`, `/`, `!`, `@`) is refused and nothing is created; `lotar init --project "API v2.0"` ([configuration](./config.md)) also takes a name with a dot. An existing project is found by its prefix or name whatever characters that has.
2. **Task ID prefix**: If title starts with "PROJ-", uses PROJ project  
3. **Default project**: `default.project` in the configuration, or the `LOTAR_PROJECT` / `LOTAR_DEFAULT_PROJECT` environment variable. A manifest name never overrides it.
4. **No default project set**: the existing project (the first one alphabetically; a folder with a `config.yml` or task files), else a name detected from the checkout:
	 - Nearest project manifest walking up to the repo root:
		 - `package.json` name (scope stripped, e.g. `@scope/api` -> `api`)
		 - `Cargo.toml` `[package].name`
		 - `go.mod` module last path segment
	 - Git repo name (folder name at repo root)
	 - Current directory name

	 In a folder without any project, a detected name prints a warning with the prefix it creates (also on `--dry-run`), and the first real `add` saves that prefix as `default.project`.

`--explain` names where the project came from, for example `project G from default.project in the configuration`; JSON dry runs with `--explain` also return it as `project_source`.

Auto-detection walks upward but stops at the repository root (supports `.git` directory or file for worktrees/submodules).

Branch inference reads the current checkout's `HEAD`, including linked worktrees whose `.git` file points to an administration directory. Relative `gitdir` paths are resolved from the checkout, and relative `commondir` paths from that administration directory. A detached, missing, or malformed `HEAD` does not provide a branch inference value; configured defaults and explicit task options still apply. These metadata reads do not invoke Git commands or change repository files.

### Auto Tags from Monorepo Paths

When you don't pass any `--tag` and your config has no `default.tags`, LoTaR will try to derive a single tag from common monorepo structures:

- Recognized folders: `packages/<name>`, `apps/<name>`, `libs/<name>`, `services/<name>`, `examples/<name>`
- Only folders inside the repository count, not the ones it lies in: a repository in `apps/myrepo` doesn't get the tag `myrepo`. Without a git repository, the folder that holds `.tasks` is the top. Outside it, no tag is derived.
- Hidden names are ignored (e.g. `.hidden`)
- The derived tag is validated against your configured `tags` list; if invalid, it's skipped

Examples:
```bash
# In repo/packages/api
lotar add "Implement endpoint"             # auto-adds --tag=api if allowed

# In repo/apps/web, with no configured 'web' tag
lotar add "Style header"                   # creates the ticket without the tag
```

Configuration toggle:
- Set `auto.tags_from_path: false` in `.tasks/config.yml` (global) or in a project config to disable this behavior entirely.
	- Default is `true`.

### Branch-aware defaults

When no `--type` is provided, LoTaR will try to infer a task type from the current git branch name:

- `feat/*` or `feature/*` → type = Feature
- `fix/*`, `bugfix/*`, `hotfix/*` → type = Bug
- `chore/*`, `docs/*`, `refactor/*`, `test/*`, `perf/*` → type = Chore

Notes:
- In addition to conventional prefixes, LoTaR also matches configured type names against the branch prefix: if your config lists a type like `Research`, a branch like `research-123` or `research/123` (case-insensitive; supports `-`, `_`, `/`) will infer that type when allowed by your config.
- If the inferred type isn’t allowed by your config’s `issue.types`, it’s ignored and the default below applies.
- Inference only runs inside a git repository with a readable HEAD; otherwise the default below applies.

When the branch gives no type, the ticket is a `Feature` if `issue.types` lists it, else the first type in `issue.types`. The CLI, REST and MCP all follow this rule, and an explicit type always wins. A ticket file without a type reads as the same default, without looking at the branch; reading it doesn't change the file.

Configuration toggle:
- Set `auto.branch_infer_type: false` to disable branch-based type inference.
	- Default is `true`.

Status and priority can also be inferred using branch alias maps when enabled. LoTaR inspects the first segment of the branch (before the first `/`) and looks it up in configured alias maps:

- `branch.status_aliases`: Maps a token to a status from `issue.states` (e.g., `wip: InProgress`)
- `branch.priority_aliases`: Maps a token to a priority from `issue.priorities` (e.g., `hotfix: Critical`)

Behavior and toggles:
- `auto.branch_infer_status` (default `true`) turns status inference from `branch.status_aliases` on or off.
- `auto.branch_infer_priority` (default `true`) turns priority inference from `branch.priority_aliases` on or off.
- Project-level alias maps override/extend global ones; keys are matched case-insensitively (normalized to lowercase).
- Inference only applies when the inferred value is valid per your config; otherwise the normal defaults apply.

See `lotar config help` for how to configure alias maps.

## Examples by Use Case

### Development Team
```bash
# Feature development
lotar add "Implement dark mode" --type=feature --assignee=alice@company.com --due=2025-08-15

# Bug reporting
lotar add "Login page crashes on mobile" --type=bug --priority=high --tag=mobile --tag=urgent

# Technical debt
lotar add "Refactor authentication module" --type=chore --effort=3d
```

### Project Management
```bash
# Larger planned work: an Epic groups child tickets (lotar starts no agent job for it)
lotar add "User Management System" --type=epic --field=story_points=21 --field=quarter=Q3

# Custom sprint label (not sprint membership)
lotar add "Design user profile page" --field=sprint=15 --field=team=frontend

# Assign the returned task ID to an actual sprint
lotar sprint add --sprint 15 TASK_ID
```

### Personal Productivity
```bash
# Simple todo
lotar add "Review pull requests"

# With deadline
lotar add "Prepare presentation slides" --due=friday --effort=2h
```
