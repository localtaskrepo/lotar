# lotar config

Manage project and global configuration settings with comprehensive features.

## Usage

```bash
lotar config <ACTION> [OPTIONS]
```

## Actions

### show
Display the effective configuration for the global scope (default) or a specific project.

```bash
lotar config show [--project=PREFIX_OR_NAME] [--explain] [--full]
```
Options:
- `--project` — Accepts a project prefix, project directory, or friendly name, in any letter case. If omitted, the command shows the merged global configuration and honors the CLI-wide `--project` flag when present. A name without a project is an error (exit code 1) that lists the existing projects.
- `--explain` — For text output, annotate each key with inline comments showing whether the value came from `--config` (`cli`), env, home, global, or project configuration. JSON output always includes a `sources` map regardless of this flag.
- `--full` — Emit the entire effective configuration (canonical YAML by default, JSON payload when `--format=json`), its keys spelled as a config file reads them. Without `--full`, only non-default values from the allowed sources are shown, and the values `--config` sets, also when they equal the default.

Notes:
- The handler always prints the resolved tasks directory path so you can confirm discovery.
- The text after `---` is valid YAML. It lists every setting a source sets to something other than its default, including `ui.*`, `web_ui_path`, `instance`, `repos`, `remotes`, `server.serve` and `server.trusted_services`; agent profiles show their runner only.
- Config service show/inspect responses omit agent environment maps and auth profile `token_env` / `email_env` fields in effective, raw, and standalone profile sections. Runner details and nonsecret auth metadata remain available to the UI.

### init
Initialize project configuration interactively or non-interactively.

> Tip: `lotar init` is equivalent to `lotar config init`.

```bash
lotar init [--project=NAME] [--prefix=PREFIX] [--workflow=WORKFLOW]
           [--yes|-y] [--with=SCAFFOLDS]
           [--default-assignee|--default-reporter|--default-priority|--default-status=VALUE]
           [--states=...] [--types=...] [--priorities=...] [--tags=...]
           [--copy-from=SOURCE] [--global] [--dry-run] [--force]
```

Behavior:
- By default `lotar init` runs an interactive wizard when stdin/stdout are TTYs. Agents / CI get non-interactive behavior automatically. Pass `-y` / `--yes` to force non-interactive mode even in a TTY; `--project` skips the questions too.
- The wizard asks for name, prefix, workflow, scaffolds, default priority and default assignee, and leaves out scaffolds, priority and assignee when a flag or template sets them. The workflow question takes every name `--workflow` takes. The priority question lists the priorities the new project will have and shows the default lotar will use; Enter saves no `default.priority`. An unknown workflow or a priority outside the list ends init, and nothing is written.
- A bare `lotar init --yes` produces two minimal files:
  - `.tasks/config.yml` with `default.project: <PREFIX>` (created if missing).
  - `.tasks/<PREFIX>/config.yml` with just `project.name`.
  Built-in global defaults are inherited — the saved files stay small.
- `--workflow` picks a preset vocabulary (`default`, `agile`, `kanban`). Presets are composed dynamically in code; no static template file is written verbatim.
- `--workflow` also takes the templates `agent-pipeline`, `agent-reviewed`, `agent-team`, `jira`, `github`, `jira-github`. Each resolves to the `default` workflow plus the relevant scaffolds; the agent templates also bring their own statuses (see [Templates](templates.md)). The old `--template` flag was removed: it fails with a hint to use `--workflow`.
- `--with` is a comma-separated list of opt-in scaffolds:
  - `automation` / `automation:pipeline` / `automation:reviewed` / `automation:team` — writes `<project>/automation.yml`.
  - `agents` — appends a commented example agent profile to the project config.
  - `agents:pipeline` / `agents:reviewed` / `agents:team` — merges the agent template's statuses, types, priorities, agent profiles and worktree settings into the project config. `--states`/`--types`/`--priorities`/`--tags` still win.
  - `sync:jira` / `sync:github` — appends a commented `remotes:` block to the project config.
- Overrides: `--default-assignee`, `--default-reporter`, `--default-priority`, `--default-status`, `--states`, `--types`, `--priorities`, `--tags`. The last four take comma-separated text or a YAML/JSON list (`--states 'Todo,Done'` or `--states '[Todo, Done]'`) and can be repeated. A value that starts with `[` or `{` but isn't a readable list is refused and nothing is written.
- `--copy-from` merges non-identity fields from an existing project (pass its prefix). Its statuses are copied together with their roles (`issue.done_states`, `waiting_states`, `blocked_states`, `work_states`, `review_states`, `merging_states`, `wont_do_states`, and `review.states`), its types with `issue.bug_types`, its tags and custom fields with their properties (colour, type); see [Templates](templates.md#initializing-from-a-template).
- For a project, init warns when the default status or priority isn't in the list the project will have, as `lotar config validate --project` does: its own list, or the one it inherits from the global config or the built-in defaults. The project is still written.
- `--global` writes `.tasks/config.yml` only. Combine with overrides to set workspace-wide defaults. It shows the warnings `lotar config validate --global` would show for that config, such as a default status that isn't in the list, and writes nothing when the check finds errors, also with `--force`.
- `--dry-run` makes the checks of the real command and creates no file or folder. Where the real command would refuse (an existing config without `--force`, an unknown `--copy-from` source, an invalid config), it fails with the same message and exit code; otherwise it shows the same warnings and prints the plan:
  - Each path, and what happens to a file that exists: `overwritten`, `updated` or `unchanged`.
  - The global config is `new`, gets `default.project` because it has none (`setting default.project=FRON`), or stays as it is (`unchanged, default.project=BACK`).
  - `--format json` prints one object with `status`, `message`, `dry_run`, `workflow`, `prefix` (null with `--global`) and `plan`, a list of `{kind, action, path}`. `kind` is `project_config`, `global_config`, `automation`, `agent_template`, `agents_example`, `sync_jira` or `sync_github`; `action` is `create`, `overwrite`, `update`, `set_default_project`, `unchanged`, `merge` or `append`. Warnings and errors go to stderr.
- `--force` overwrites existing config / scaffold files: the config is written fresh in canonical form, so its old comments and unknown keys are gone.
- Without `--prefix`, init refuses a project name that shortens to the prefix of a project with another name (`team2` when `TEAM` belongs to `team`), also with `--force` and `--dry-run`. No file changes; the error names that project and a free `--prefix`. The same project name in any letter case is reinitialized with `--force`.
- Prefix syntax and destination safety are checked even with `--force` and before creating a missing tasks directory. Absolute paths, traversal, and symlinked config destinations are rejected; force only bypasses the overwrite check and, with an explicit `--prefix`, the collision check: `--prefix=TEAM --force` overwrites whatever project `TEAM` holds.
- In a linked git worktree that uses its main checkout's tasks folder ([step 5](./precedence.md#tasks-directory-resolution)), init stops, also with `--global`, `--force` and `--dry-run`, and names that folder. `--tasks-dir <PATH>` sets up another one.
- Initialization preserves existing normalized global settings when setting the default project. An unreadable or malformed existing global config aborts initialization rather than being replaced with defaults.

### set
Set configuration values with validation and conflict detection.

```bash
lotar config set <KEY> <VALUE> [--global] [--dry-run] [--force]
```

Details:
- Use canonical keys such as `server.port`, `issue.tags`, or `custom_fields`, or the shipped flat names (`server_port`, `tags`). Both spellings map to the same field, including the exceptions `default.strict_members` -> `strict_members` and `issue.tags` -> `tags`. Supplying two spellings of one field with different values is rejected; identical values deduplicate. Arrays/maps accept JSON strings (e.g., `"[\"frontend\",\"backend\"]"`) or comma-separated values (e.g., `frontend,backend`). Comma-separated text is split at every comma, so give an entry that contains one, such as `Doe, Jane` or the pattern `[A-Z]{2,}-\d+`, in a JSON or YAML list. A value for a list of names (statuses, types, priorities, tags, members, custom fields, signal words) or for `agent.worktree.waiting_run` that starts with `[` or `{` but isn't a readable list, such as `[Todo, Done` without its closing bracket, is refused and nothing is saved, also with `--config`; `scan.ticket_patterns` takes it as text, since a pattern may start with `[`.
- Not every nested YAML path has a dotted mutation alias. For sprint defaults/notifications use the shipped setter fields `sprints_defaults_length`, `sprints_defaults_overdue_after`, `sprints_defaults_capacity_points`, `sprints_defaults_capacity_hours`, and `sprints_notifications_enabled`. Invalid-field errors list accepted flat names; do not assume the YAML nesting alone makes a CLI setter valid.
- Project scope is chosen via the CLI-wide `--project` flag or the configured `default.project`. Pass `--global` to edit `.tasks/config.yml` instead.
- `set` never creates a project: a `--project`, or without it the `default.project`, that names no existing project folder fails with a hint to create it with `lotar config init --project=NAME` first. A name that only shares its generated prefix with another project (`AUTHOR` when only `AUTH` exists) is not found either; the hint then adds a free prefix (`--prefix AUTH2`). MCP `config_set` and `POST /api/config/set` refuse the same way.
- `--dry-run` runs the exact validation pipeline of a real write — field/schema checks, resolved-configuration checks, and conflict detection against existing tasks — and exits nonzero without editing files when the change would be rejected. Only the write is skipped; no configuration files are created.
- `--force` applies the change despite task-compatibility conflicts (an existing task whose status/type/priority would fall outside the new lists). Schema errors (wrong field name/value), malformed configuration or task files, and newly broken resolved-configuration invariants still abort, with or without `--force`.
- Conflicts reference real task IDs; tasks that were already invalid before the change do not block unrelated updates.
- An empty value in project scope clears that override precisely (e.g., `lotar config set agent_worktree_dir '' --project=ENG` removes only that setting and preserves the other worktree settings).
- A project value is stored also when it equals the one the project would inherit, from the CLI, REST, MCP and the web UI's Configuration page alike: the inherited value can come from your home config, a `LOTAR_*` variable or a [hub](serve.md#hub)'s instance config, which others may not have. The project then keeps its value when the shared one changes. To inherit again, clear the override with an empty value; on the Configuration page choose **Inherit global** or empty the field. There, a default, a default tag list, a signal word or ticket pattern list, an attachment setting or a branch alias list that the project doesn't set is empty and names the inherited value (`Inherit global (alice)`); enter that value, or for aliases choose **Copy inherited**, to store it in the project. A list the project stores as empty (`[]` or `{}`) means none; choose **Inherit global**, or for aliases **Clear overrides**, to inherit again.
- Fields that only make sense globally (`server.port`, `default_project`, sprint defaults) are automatically treated as global even if `--global` is not passed.
- Writes are atomic per file: the candidate is validated first and the whole change lands in one atomic file replace. `lotar` commands and a running server that change the same file take turns (`config set`, `config init`, `config normalize --write`, a ticket that brings a new member), so changes made at the same time all stay; when two set the same field, the last one wins. A command waits up to 30 seconds for its turn, a request to the server 2, then fails and changes nothing. An editor or another program that writes the file doesn't take turns. Accepted writes rewrite only the keys whose value changed: comments, key order, spelling and the formatting of other keys stay (a changed flow list such as `[a, b]` stays a flow list), and a new key joins its section or the end of the file. Comment lines inside a section, also at column 0, stay where they are; a block list that only loses items or gains them at its end keeps its other item lines and the comments between them. When the file can't be patched into exactly the new configuration (a field spelled two ways, say `project.id` next to `project.name`), the write falls back to canonical form, which drops comments and unknown keys. Rejected changes leave the bytes untouched.
- A save from the web UI is refused when the config file changed since the page loaded, for example when a ticket added a member. The page says so, keeps your unsaved edits and offers to reload the settings. An API client gets the same check when it sends the `version` from `GET /api/config/show` or `/api/config/inspect` as `expected_version`: the answer is `409`. Without that field the values are saved, whatever the file holds.

### templates
List available workflow presets and templates.

```bash
lotar config templates
```

Prints the built-in workflow presets (`default`, `agile`, `kanban`) and the templates (`agent-pipeline`, `agent-reviewed`, `agent-team`, `jira`, `github`, `jira-github`) along with the scaffolds each one implies.

`--format json` prints one object with `status`, `presets` and `templates`, both lists of `{name, description}`.

### validate
Validate configuration files for errors and warnings.

```bash
lotar config validate [--project=PREFIX] [--global] [--fix] [--errors-only]
```

Behavior:
- With no flags, only the global configuration is validated. Pass `--project=PREFIX` to check a specific project directory, or combine `--global` and `--project` to validate both scopes in one run.
- The closing line names what was checked (`No errors in the global configuration`). When other projects have a config, a hint names them (`Not checked: BACK, DEMO. ...`), in JSON too, as an `info` line. Check one with `--project=PREFIX`, or every project with [`lotar verify`](./verify.md), which also checks relationships and TODO comments.
- `--project` expects the canonical project prefix/folder name.
- A project whose prefix contains another project's prefix, or is contained in it (`AB` and `ABC`), or differs from one of the same length in a single character (`TEAM` and `TEAL`, from three characters on), gets a warning. `default.project` plays no part in it.
- Each scope's automation rules file is checked too, as saving it would (see [Automation validation](./automation.md#validation)).
- The repository's rules run for every project, so a status, priority or type they name gets a warning only when neither the global config nor any project lists it. A project whose config can't be read counts as listing none. With `--project`, that project's own rules are checked against its config alone.
- A problem in a rule's condition names the rule. The same problem in several rules is one line, with the first three rules and how many more: `Rules 'a', 'b', 'c' and 2 more: Automation condition references unknown type 'Reserch'.`
- A key lotar doesn't read, in the global or the project config, gets one warning with its full path (`agent.worktree.enabledd`), and the nearest known key when one is close. A known key that only works in the other scope is named as global only or project only. The warning names the key, never its value, and the exit code stays 0. Names you choose, such as agent profiles, remotes, custom fields, tag properties and branch aliases, are not checked. Your home config is not checked for unknown keys.
- With `--project`, a mistake inside the `mapping` of a sync remote, inherited ones included, gets a warning: an unknown local field, a status, type or priority the project doesn't have, or a GitHub state other than `open` or `closed` (see [Set up a remote](./sync.md#set-up-a-remote)). The exit code stays 0.
- `--errors-only` limits the report to validation errors (warnings stay hidden, in JSON too).
- `--fix` is reserved for future automated remediation. Today it only prints guidance when errors are present—you must still edit files manually.

### normalize
Rewrite config files into the canonical nested YAML form (supports dotted keys on input).

```bash
lotar config normalize [--global] [--project=PREFIX] [--write]
```
Options:
- Without `--write`, prints the canonical YAML for each target and leaves files untouched.
  - `--format json` prints one object with `status` and `files`, a list of `{scope, prefix, path, would_change, unknown_keys, drops_comments, yaml}`. `scope` is `global` or `project`, `prefix` is the project's (null for `global`), `would_change` says whether `--write` would rewrite the file, `unknown_keys` lists the paths of the keys it would drop because lotar doesn't read them there, `drops_comments` says whether it would remove comments, and `yaml` is the canonical YAML as a string. The list is empty when there is no config file. Warnings and errors go to stderr.
- With `--write`, rewrites every targeted config and reports how many files changed. `--format json` prints one JSON message per line.
- A key lotar doesn't read in that file is not in the canonical YAML. A warning names each one: `Would drop 'auto.identitiy' from global: ...` without `--write`, `Dropped ...` with it.
- `--write` removes the comments of every file it rewrites, also the examples `lotar init` appended. A warning names each such file: `Would drop the comments from project:DEMO` without `--write`, `Dropped ...` with it. To change a key and keep the comments, use `lotar config set`.
- `--project` expects the project prefix/directory name. When omitted (and `--global` is also omitted) the command normalizes the global config plus every project directory that already contains a config file.
- Passing `--global` alone only touches `.tasks/config.yml` if it exists.

## Examples

```bash
# Show global configuration
lotar config show

# Show project-specific configuration (prefix or friendly name)
lotar config show --project=backend

# Show the full effective configuration in canonical YAML
lotar config show --full

# Show configuration with custom tasks directory
lotar config show --tasks-dir=/custom/path

# Initialize new project with agile template
lotar config init --project=backend --workflow=agile

# Preview config initialization (dry-run)
lotar config init --project=my-awesome-project --workflow=default --dry-run

# Initialize with custom prefix
lotar config init --project="Long Project Name" --prefix=LPN --workflow=kanban

# Copy configuration from another project (use its prefix)
lotar config init --project=frontend --copy-from=BACK --workflow=agile

# Force overwrite existing configuration
lotar config init --project=backend --workflow=default --force

# Set a project-level value with validation preview (use dotted canonical keys and the global --project flag)
lotar --project=BACK config set default.priority HIGH --dry-run

# Set global configuration (server port)
lotar config set server.port 9000 --global

# A value that starts with a dash; one like `--word` goes after `--`
lotar config set attachments.max_upload_mb -1 --global

# Set global tags and custom fields for all projects (arrays)
lotar config set issue.tags '["frontend","backend","urgent"]' --global
lotar config set custom_fields '["product","sprint"]' --global
# Comma-separated list works too
lotar config set custom_fields product,sprint --global

# Environment variable integration
export LOTAR_TASKS_DIR=/custom/tasks
lotar config show  # Shows environment-configured directory

# List available templates
lotar config templates

# Validate global configuration
lotar config validate --global

# Validate specific project configuration (pass the prefix)
lotar config validate --project=BACK

# Show only errors, not warnings
lotar config validate --global --errors-only

# Request fix suggestions (currently prints guidance only)
lotar config validate --project=DEMO --fix

# Preview canonical nested config for all files (no writes)
lotar config normalize

# Normalize a single project and write back
lotar config normalize --project=DEMO --write
```

## Advanced Features

### Configuration Precedence
When resolving configuration, LoTaR uses this order (highest wins):
1. Command-line flags (per command)
2. Environment variables
3. Project config (.tasks/<PROJECT>/config.yml) when a project context is resolved
4. Home config (~/.lotar)
5. Global config (.tasks/config.yml)
6. Built-in defaults

Commands that do not operate on a specific project simply skip step 3, so they evaluate CLI → env → home → global → defaults. In a folder a `lotar serve` [hub](serve.md#hub) serves, the instance's config sits below the global config and home drops below it: CLI → env → project → global → instance → home → defaults.

Notes:
- Environment variables override project config: they describe the running process (an agent job, CI, a one-off shell), such as `LOTAR_DEFAULT_REPORTER` for who is acting. Project config overrides home/global, so use home for broad personal defaults and commit per-project differences inside `.tasks/<PROJECT>/config.yml`.
- CLI flags are applied by each command and always win for that invocation.
- Identity (`@me`, a comment's author, a history entry's actor, a new ticket's reporter) follows the same chain: `LOTAR_DEFAULT_REPORTER` outranks the project's `default.reporter`. See [Identity & Users](./identity.md).

### Canonical YAML shape
LoTaR accepts shipped flat fields (such as `default_project`, `default_assignee`, and `server_port`), dotted keys, and nested sections in YAML. Canonical nested/dotted fields take precedence over their flat equivalents regardless of YAML key order. Conflicting dotted and nested definitions of the same path are rejected. Internally, values are canonicalized to sections such as server, default, project, members, review, issue, custom, scan, auto, sprints, and branch. Use `lotar config normalize` to rewrite files into this canonical form.

- Config roots must be mappings; empty or comment-only files still mean built-in defaults. Invalid recognized field types are errors, including invalid values shadowed by another representation. Init aborts before creating project files or rewriting an existing global config when these checks fail.
- Canonical rewrites retain supported config fields, including `agent.context_extension`, `agent.logs_dir`, and the global-only `web_ui_path`. They are not lossless YAML edits (`config set` and other writes patch the file instead, see above): comments, formatting, and unknown keys (including unknown nested keys and fields unsupported in the selected scope) are not retained; the command names each key it drops and each file that loses comments. Review the normalization preview before rewriting configs containing extensions.

- `lotar config normalize --write` keeps a `server.port` the file sets, also the default 8080. It writes only files that are not canonical yet and reports the others as unchanged. All files are parsed first: when one is invalid, none is written.
- When a config file only uses built-in defaults the canonical writer produces a short comment instead of redundant YAML. Modify a value (for example `lotar config set server.port 9000 --global`) and rerun `lotar config normalize --write` to emit the corresponding section.
- Automation flags use the `auto.*` namespace (e.g., `auto.identity`, `auto.identity_git`, `auto.set_reporter`, `auto.assign_on_status`, `auto.branch_infer_type`, `auto.branch_infer_status`, `auto.branch_infer_priority`).
- Legacy `taxonomy.tags` is still read as `issue.tags`. `taxonomy.categories` and `issue.categories` are no longer read; a canonical rewrite (`lotar config normalize --write`) drops them. Use `custom_fields` instead.
- Branch alias maps live under a top-level `branch` section and are merged with project-level overrides.

### Automatic Prefix Generation
Projects automatically get prefixes generated from their names:
- Short names (≤4 bytes, so 4 plain letters): Use as-is (`test` → `TEST`, `a-b` → `A-B`)
- Longer names of several words, separated by hyphens, underscores, spaces or dots: First letters of up to 4 words (`my-awesome-project` → `MAP`, `my_cool_app` → `MCA`, `Web App` → `WA`)
- Other long names: First 4 characters (`longprojectname` → `LONG`)

A prefix holds only letters, digits, `-` and `_`, and starts with a letter or digit. When the rules above give anything else, every other character than a letter or digit separates words: several words give their first letters (`my.x` → `MX`, `a b` → `AB`, `My & Co` → `MC`), one word its first 4 characters (`c++` → `C`). A name without a letter or digit gives `PROJ`. Leading `.` and `@` are dropped first (`.tmp` → `TMP`).

`--project` finds an existing project by its prefix, else by its configured `project.name`. Letter case doesn't matter for either; when several projects match, the exact spelling wins, then the first by folder name. A name that matches neither never selects a project with another name, also when both give the same prefix: with a project `AUTH` named `AUTH`, `--project=AUTHOR` is no project of the folder, and [`lotar add`](./add.md#project-resolution) refuses it; `lotar config init --project=AUTHOR --prefix=AUTH2` creates it. A prefix that is another project's name isn't free either. The commands that only read (`list`, `config show`, `stats`, `changelog`, `sprint backlog`, `release backlog`) refuse it too and list the existing projects: `Project 'AUTHOR' not found. Existing projects: AUTH.` They check only a name you give: a default project may not exist yet. Only a project without a `project.name` answers to every name that gives its prefix.

### Dry-Run Mode
Use `--dry-run` to preview changes without applying them:
```bash
lotar config init --project=TestProject --dry-run
# Output: ℹ️  DRY RUN — workflow 'default', prefix 'TEST'
#   • Project config: <tasks dir>/TEST/config.yml
#   • Global config: <tasks dir>/config.yml (new, default.project=TEST)
# ✅ Dry run completed. Re-run without --dry-run to apply.
```

### Validation & Conflict Detection
`lotar config set --dry-run` runs the same validation pipeline as a real write, including conflict detection against existing tasks, and exits nonzero when the change would be rejected. If the preview reports task conflicts you can either fix the underlying data or re-run with `--force` to apply anyway (schema/type validation and malformed files still block the change). Archived and deleted tickets don't count: they never block a change and aren't named. `lotar task unarchive` and `lotar task restore` check their values again, and refuse a ticket whose status, type or priority is no longer in the config.

An error about a config file that doesn't parse names the file and, for a YAML mistake, the line and column: `Invalid config YAML at line 3 column 12 (/repo/.tasks/config.yml)`. It never quotes the file, which may hold credentials. For a key written twice, the position is the start of the mapping that holds both.

`lotar config validate` surfaces the complete error and warning sets for global and project scopes. It also fails when the home config (`~/.lotar`) doesn't parse, naming the file and the key with the bad value (`Invalid type for config field 'agents.bad.stall_timeout_seconds' (/home/ann/.lotar)`): every command then skips the whole home config, its agent profiles too, and warns once on stderr that it is ignored. A home config lotar can't read, such as one an agent's sandbox denies (`Operation not permitted`), fails `config validate` (`Can't read home config (~/.lotar)`) and is skipped by reads with the same warning. A global config (`.tasks/config.yml`) or an instance's config that doesn't load is skipped by reads that can go on without it, such as `lotar list --project=APP`, with the same kind of warning: `Global config is ignored: Invalid config YAML at line 3 column 12 (/repo/.tasks/config.yml)`. Edits that check the config before writing, such as `lotar status`, fail instead of writing without its agent profiles; rerun them outside the sandbox. The `--fix` flag is a placeholder today—the handler prints guidance but no automated rewrite occurs yet.

Validation now enforces that defaults and branch alias maps reference values that exist in the corresponding `issue.*` lists. When a mismatch is detected the CLI prints a remediation hint with concrete commands so you can adjust the list or clear the offending aliases right away.

Example:

```bash
lotar config validate --project=ENG
❌ branch_status_aliases: Alias 'qa' maps to 'QA' which is not present in issue_states
   💡 Suggestion: Add 'QA' to issue_states or change the alias target
ℹ️  Hint: Update branch_status_aliases with `lotar config set branch_status_aliases '<alias:Target,...>' --project=ENG` or clear it via `lotar config set branch_status_aliases '' --project=ENG`
```

Similar hints are emitted for `default.priority`/`issue.priorities` and `default.status`/`issue.states` mismatches to highlight either adjusting the allowed list (`lotar config set issue_priorities 'Low,Medium,High' --project=ENG`) or changing the default value.

### Configuration Copying
Copy settings between projects while preserving unique identifiers:
```bash
lotar config init --project=new-service --copy-from=ES
```

## Tag colours

A tag can have a colour, shown on its chips everywhere in the web UI. Give it in the tag list itself: an entry is either a plain name or an object with a `name` and properties. Lists without colours stay plain strings, so existing configs keep working.

```yaml
issue:
  tags:
    - "*"            # any tag is still allowed
    - bug
    - name: ui
      color: "#0ea5e9"
    - name: backend
      color: teal
```

- Colours are `#rgb`, `#rrggbb`, or one of `red`, `orange`, `amber`, `yellow`, `lime`, `green`, `teal`, `cyan`, `sky`, `blue`, `indigo`, `violet`, `purple`, `pink`, `rose`, `brown`, `gray`. An unknown colour is ignored (the tag falls back to its automatic colour), and `config validate` warns about it.
- Coloured chips get a tinted background and border; the text keeps the theme's colour, so it stays readable in every theme.
- A project's colours override global ones per tag. A project that inherits the global tag list colours tags under `issue.tag_properties` instead, because its own `issue.tags` list would replace the global one:

```yaml
# .tasks/DEMO/config.yml
issue:
  tag_properties:
    ui: { color: green }
```

- Tags without a configured colour get an automatic one, picked from their name, so a tag looks the same on every page and for everyone. Anyone can turn automatic colours off for themselves in Preferences (Appearance → Tag colours); configured colours always show.
- Set colours on the Config page (Tags & fields): it lists the tags in use, and clicking one adds a row with its current colour to adjust. Or use `lotar config set tag_properties 'ui=#0ea5e9, backend=teal' --global` (a YAML/JSON map such as `{ui: {color: "#0ea5e9"}}` works too; an empty value clears them).
- Other properties in a tag object are kept when LoTaR rewrites the config, so newer versions can add more.

## Version fields

A custom field can hold versions, such as the release a bug affects or the one that fixes it. Give it a type in the field list: an entry is either a plain name (a text field, as before) or an object with a `name` and a `type`.

```yaml
custom:
  fields:
    - product
    - { name: affects, type: version }
    - { name: fixed_in, type: version }
```

- Types are `text` (the default) and `version`.
- A version is `1.4.2`, `v1.4.2` (stored as `1.4.2`), `1.0.0-rc.1`, or a partial `0.13` or `0.13.x`, which means every 0.13 version, prereleases included. Build metadata (`+build.5`) is kept but ignored when comparing. A field holds one version or a list: `affects: [0.13.2, 0.13.3]`, or `--field affects=0.13.2,0.13.3` on the command line.
- Writes through the CLI, REST, MCP and the web UI reject a value that is not a version, and store versions as strings. Write versions in a hand-edited task file in quotes (`affects: '0.10'`): YAML reads an unquoted `0.10` as the number 0.1. A hand-written value LoTaR cannot read does not block other edits of the task; searches skip it.
- Versions compare by semver precedence (`0.9.1` < `0.10.0`, `1.0.0-rc.1` < `1.0.0`). Searches understand ranges (`lotar list 'affects>=0.13' 'affects<0.14'`, see [Version fields](./list.md#version-fields)), sorting by the field follows version order, and automation rules take `version:` conditions ([Version conditions](./automation.md#version-conditions)).
- In the web UI, the task panel's input for a version field suggests the versions the project's tasks already use in it, and the search box suggests each version of a list, in version order.
- A project that inherits the global field list types fields under `custom.field_properties` instead, because its own `custom.fields` list would replace the global one:

```yaml
# .tasks/DEMO/config.yml
custom:
  field_properties:
    affects: { type: version }
```

- Set types on the Config page (Tags & fields → Version fields), or with `lotar config set custom_field_properties 'affects=version, fixed_in=version' --global` (a YAML/JSON map such as `{affects: {type: version}}` works too; an empty value clears them). `config validate` warns about an unknown type (the field then holds text) and about a typed field missing from a fixed field list.
- Other properties in a field object are kept when LoTaR rewrites the config, so newer versions can add more.

## Done States

`issue.done_states` defines which task statuses count as finished. It is independent of sprint lifecycle states and agent-job states. The dotted spelling, nested YAML spelling, and flat `issue_done_states` alias address the same field.

```yaml
issue:
  states: [Todo, InProgress, Review, Closed, Shipped]
  done_states: [Closed, Shipped]
```

An explicit list is authoritative: the final workflow status or a status named `Done` is not also finished unless listed. Values must belong to the resolved project's `issue.states`; empty lists and invalid values are rejected. Changing status vocabulary and done states together validates one complete candidate before writing. Global changes also validate affected project overrides, and `--force` cannot bypass an invalid resolved policy.

When no explicit list exists, automatic inference preserves the legacy rule: the final configured status, configured names `Done`, `Completed`, or `Closed` (case-insensitive), and the `done` branch-alias target. This rule is applied after resolving each project's workflow, not once against the global status list. Omitted project settings inherit an explicit global list; otherwise they use the resolved-project automatic rule.

```bash
lotar config set issue.done_states 'Closed,Shipped' --project=ENG
lotar config set issue.done_states '' --project=ENG
```

The second command clears the project override rather than defining a workflow with no finished states. An explicit project choice remains an override even when it currently matches the inherited list. In the WebUI, **Done States** shows the effective values and whether they are automatic, inherited, or explicitly selected.

Completion affects project and sprint metrics, cross-project dependency checks, workload counts, and worktree cleanup eligibility. Existing cleanup safeguards still apply. Overdue means a non-finished task with a due calendar date strictly before today; due-today tasks and finished tasks are not overdue. All listed states count as finished work; [`issue.wont_do_states`](#wont-do-states) tells which of them mean a ticket was closed without the work. `has:open` ([list](./list.md)) finds the tickets in no done state, each project by its own rule; the open-work figures of Insights link to it.

Resolved configuration responses expose `effective_done_states`, `done_states_mode` (`explicit` or `inferred`), and the live server-local `task_calendar_day`. `config show` also lists `custom_fields_offered`, the field names the web UI offers per `ui.custom_fields_from` (it reads the scope's tasks unless the setting is `config`). These are computed metadata, not writable configuration keys. Changing completion policy reclassifies existing tasks and reports; it does not rewrite task YAML or snapshot the old policy for historical reports.

## Waiting States

`issue.waiting_states` names the statuses that mean a ticket waits for its assignee, such as a question only they can answer. LoTaR never guesses them from status names. The web UI's waiting-for-you button and the status feed's `waiting_count` ([serve](./serve.md#status-feed)) count the tickets in these statuses, and `has:waiting` ([list](./list.md)) finds them, each project by its own list. The dotted spelling, nested YAML spelling, and flat `issue_waiting_states` alias address the same field.

```yaml
issue:
  states: [Todo, InProgress, NeedsAnswer, Done]
  waiting_states: [NeedsAnswer]
```

Values must belong to the resolved project's `issue.states`. A project list replaces the global one, and `[]` turns waiting off for that project. When no layer sets it, nothing counts as waiting: `waiting_count` is empty and the web UI shows no button.

```bash
lotar config set issue.waiting_states 'NeedsAnswer' --global
lotar config set issue.waiting_states '[]' --project=ENG
lotar config set issue.waiting_states '' --project=ENG
```

The last command clears the project override, so the project inherits the global list again.

`issue.blocked_states` names the statuses that mean a ticket waits for something other than a person: another ticket or a date. It follows the same rules (values from `issue.states`, project list replaces the global one, `[]` turns it off, unset means none). The two lists decide:

- Waiting for you (`waiting_count`, the web UI button): `issue.waiting_states` only.
- The blocked tickets in [`lotar sprint summary`](./sprints.md): `issue.blocked_states` only.
- The status feed's `waiting` list, the insights' waiting time and the agent worktree's [`waiting_run`](./agent.md#build-output-while-a-ticket-waits): both lists. `has:on_hold` ([list](./list.md)) finds the tickets in either.
- An agent job's T3 Code thread that waits for an answer hands the ticket back in the first waiting state (`issue.waiting_states`).
- A job held back for open prerequisites ([automation](./automation.md)) sets the first blocked state.

```yaml
issue:
  states: [Todo, InProgress, HelpNeeded, Blocked, Done]
  waiting_states: [HelpNeeded]
  blocked_states: [Blocked]
```

### Which waiting tickets are announced

`notifications.waiting_filter` is a query in the language of [`lotar list`](./list.md#filters-in-the-query). With it, a [notification](./preferences.md#notifications) about a ticket that waits for you comes only once the ticket also matches, whether it matches from the start or later. Unset, every ticket that starts waiting for you is announced. Only the notifications read it: `has:waiting`, `waiting_count` and the web UI's waiting-for-you button show every waiting ticket.

```yaml
notifications:
  waiting_filter: tag:triaged
```

```bash
lotar config set notifications.waiting_filter 'tag:triaged' --global
lotar config set notifications.waiting_filter 'has:waiting' --project=ENG
lotar config set notifications.waiting_filter '' --project=ENG
```

- A project's filter replaces the global one; clearing it inherits the global one again. To announce every waiting ticket of a project despite a global filter, use `has:waiting`, which they all match.
- Filters are combined: a ticket must match them all. Write several values of one filter in one, `tag:a,b`, not `tag:a OR tag:b` or `(tag:a tag:b)`.
- A ticket is announced once for a question. It is announced again when it left the waiting status or went to another person and then waits for you again, or when a newer [question](./comment.md#questions-and-answers) is open. Handing it to an agent profile, or clearing the assignee, and giving it back in a waiting status isn't a new question.
- A changed filter announces nothing that waits and matches at that moment; a ticket that matches it later is announced.
- A filter that can't be used (an unknown `key:`, a filter without a value, an upper-case `OR` or `AND` between two filters, parentheses around filters, a status the project doesn't have) keeps nothing new quiet: every ticket that starts waiting for you, or gets a newer question, is announced, the server's log says why, and `lotar config validate` and `lotar verify` report it as an error. `lotar config set`, also with `--dry-run`, `POST /api/config/set` and MCP `config_set` accept such a filter and warn with the same text; a global filter that works in at least one project gives no warning. A ticket that the filter kept quiet before stays quiet, and is announced once it matches the repaired filter. If you repair it to another query than before, that is a changed filter, as above.
- `project:` in the filter takes a project of the same tasks folder. On a [hub](./serve.md#hub) each folder uses its own configuration.

## Status Roles

Agent jobs and finding reports act on a ticket's status. These keys say which statuses an agent works, reviews or merges in; LoTaR never reads a role from a status name. Each list follows the rules of `issue.waiting_states`: values from the resolved project's `issue.states`, a project list replaces the global one, `[]` turns it off for that project, and unset everywhere the behaviour is off. The statuses a ticket waits in are [`issue.waiting_states` and `issue.blocked_states`](#waiting-states).

| Key | Statuses | Effect when set |
| --- | --- | --- |
| `issue.work_states` | an agent works in | A [finding bundle](./add.md) in one takes a new finding only when its running fix job takes it as a message. |
| `issue.review_states` | an agent reviews in | A job that ends with the ticket in one is a review job: its own comment can give its [verdict](./agent.md) tag. A bundle in one takes no new findings. |
| `issue.merging_states` | an agent merges in | A job without a profile on a ticket in one is a merge job ([merge checks](./agent.md), `review-blocked` holds it). A bundle in one takes no new findings. |

```yaml
issue:
  states: [Todo, InProgress, Reviewing, Merging, Done]
  work_states: [InProgress]
  review_states: [Reviewing]
  merging_states: [Merging]
```

A merge job is also any job of the profile named `merge`, and a review job any job whose profile name contains `review`: those are lotar's own profile kinds, not statuses. So are the tags `review-passed` and `review-blocked` and the comment author `automation`, which LoTaR writes itself.

```bash
lotar config set issue.merging_states 'Merging' --global
lotar config set issue.review_states '[]' --project=ENG
lotar config set issue.review_states '' --project=ENG
```

## Won't-Do States

`issue.wont_do_states` names the statuses of a ticket that was closed without the work: dropped, declined, accepted as it is. LoTaR never guesses them from status names. The key follows the rules of [`issue.waiting_states`](#waiting-states): values from the resolved project's `issue.states`, a project list replaces the global one, and `[]` turns it off for that project.

```yaml
issue:
  states: [Todo, InProgress, Done, Dropped]
  done_states: [Done, Dropped]
  wont_do_states: [Dropped]
```

- A child in one counts as finished for its [epic](./task.md#epics-and-child-progress), also when the status is not a done state.
- A [finding](./add.md) whose newest ticket is in one is not filed again.
- [Insights](./serve.md) count a ticket closed in one as won't do, not as completed work. This needs the status in the done states too.

Usually a won't-do state is a done state as well; list it in both keys.

**Upgrading:** LoTaR used to recognize `WontDo`, `Won't fix`, `Cancelled`, `Canceled`, `Rejected` and `Declined` by name. A project that relied on that has to set the key. Until then no status means won't do: a finding closed in a done state is filed again when it is reported, a child in a status that is no done state keeps its epic open, and insights count every closed ticket as completed. `lotar config validate` points at the key while it is unset and the project has more than one done state.

```bash
lotar config set issue.wont_do_states 'WontDo' --global
lotar config set issue.wont_do_states '[]' --project=ENG
```

## Review States

`review.states` names the statuses in which a ticket waits for a person's review. While a ticket is in one, only its reporter and the people in `review.reviewers` change its status or assignee ([review resolution](./status.md#review-resolution)). It is not `issue.review_states`, which names the statuses an *agent* reviews in.

```yaml
issue:
  states: [Todo, InProgress, Abnahme, Done]
review:
  states: [Abnahme]
```

Values must belong to the resolved project's `issue.states`; case is ignored. A project list replaces the global one, and `[]` lets anyone change these tickets. When no layer sets it, the built-in statuses `NeedsReview` and `Review` are guarded, so a project that uses them needs no setting. A project with another name for its review status has to set the key.

```bash
lotar config set review.states 'Abnahme' --global
lotar config set review.states '[]' --project=ENG
lotar config set review.states '' --project=ENG
```

The last command clears the project override, so the project inherits the global list again.

## Bug Types

`issue.bug_types` names the types that count as bugs in the bug figures of [Insights](./serve.md): reported, fixed and open bugs, time to fix and bug share. LoTaR never guesses them from other type names. `has:bug` ([list](./list.md)) finds these tickets, each project by its own list; the open bug figures link to it.

```yaml
issue:
  types: [Feature, Fehler, Chore]
  bug_types: [Fehler]
```

Values must belong to the resolved project's `issue.types`; case is ignored. A project list replaces the global one, and `[]` means the project has no bugs. When no layer sets it, the built-in type `Bug` counts, so a project with that type needs no setting.

**Upgrading:** Insights used to count every type with the word Bug, Defect, Incident, Regression or Hotfix in its name, also in the plural. A project that relied on a name other than `Bug` has to set the key; until then those types have no bug figures. `lotar config validate` points at the key while it is unset and the project has types besides the built-in ones.

```bash
lotar config set issue.bug_types 'Bug,Defect' --global
lotar config set issue.bug_types '[]' --project=ENG
lotar config set issue.bug_types '' --project=ENG
```

The last command clears the project override, so the project inherits the global list again.

## Configuration Keys

> Legacy note: `issue.categories` is no longer read, and a canonical rewrite drops it. Model the same information with `custom_fields` (the older `custom.fields` alias remains accepted).

### Project-Level
- `project.name` - Optional human-readable project name; folder name remains the canonical identifier
- `issue.states` - Available task statuses
- `issue.done_states` - Explicit finished task statuses; a nonempty subset of the effective `issue.states`. Omit or clear the override to inherit.
- `issue.waiting_states` - Statuses that wait for the assignee; a subset of the effective `issue.states`, `[]` for none. Omit or clear the override to inherit. See [Waiting States](#waiting-states).
- `issue.blocked_states` - Statuses that wait for something other than a person (another ticket, a date); same rules as `issue.waiting_states`. See [Waiting States](#waiting-states).
- `issue.work_states`, `issue.review_states`, `issue.merging_states` - Statuses an agent works, reviews or merges in; subsets of the effective `issue.states`, `[]` for none. See [Status Roles](#status-roles).
- `issue.wont_do_states` - Statuses of a ticket closed without the work; same rules. See [Won't-Do States](#wont-do-states).
- `issue.types` - Available task types  
- `issue.bug_types` - Types that count as bugs in Insights; a subset of the effective `issue.types`, `[]` for none. Omit or clear the override to inherit. See [Bug Types](#bug-types).
- `issue.priorities` - Available priorities, lowest to highest (sorting by priority and the board use this order)
- `issue.tags` - Available tags, optionally with properties such as a colour ([Tag colours](#tag-colours))
- `issue.tag_properties` - Tag colours for inherited tags
- `default.assignee` - Default task assignee
- `default.reporter` - Default task reporter (also used for auto-assign resolution)
- `default.tags` - Default tags for new tasks (applied when no tags provided)
- `default.priority` - Default task priority. Letter case doesn't matter: a new ticket gets the spelling in `issue.priorities`, or its first value when the default isn't listed
- `default.status` - Default task status, matched against `issue.states` the same way
- `members` - Allowed members when `default.strict_members` is true
- `review.reviewers` - Opt-in project-only list of named identities allowed to resolve review status/assignee changes alongside the reporter. Absent or empty means reporter-only. No workspace-global, home, environment, or inline-global override inheritance; use `--project` with config mutations. Entries are literal names/emails, not `@me`, agent directives, or `*`.
- `review.states` - Statuses in which only the reporter and `review.reviewers` change status or assignee; a subset of the effective `issue.states`, `[]` for none. Omit or clear the override to inherit. See [Review States](#review-states).
- `default.strict_members` - Enforce member list for reporter/assignee fields
- `custom_fields` - Custom field definitions, optionally with a type ([Version fields](#version-fields))
- `custom.field_properties` - Field types for inherited fields
- `notifications.waiting_filter` - Which waiting tickets are announced, as a `lotar list` query; replaces the global one. See [Which waiting tickets are announced](#which-waiting-tickets-are-announced).
- `ui.custom_fields_from` - Which custom fields the web UI offers: `config`, `scanned` or `both` (see [config reference](./config-reference.md))
    
For review recovery, for example when a reporter is an agent or has left the
project:

```bash
lotar config set review.reviewers alice,bob --project AUTH --dry-run
lotar config set review.reviewers alice,bob --project AUTH
lotar config show --project AUTH
# Return to reporter-only review resolution
lotar config set review.reviewers "" --project AUTH
```

The canonical project YAML is:

```yaml
review:
  reviewers: [alice, bob]
```

Matching is case-insensitive against the resolved identity in the task's project
(`lotar whoami --project AUTH`). This delegates review resolution, not ownership:
untouched reporter values are preserved and history records the acting identity.
Explicit reporter edits retain their ordinary update semantics. See
[status review policy](./status.md#review-resolution).

Automation (defaults inherited from global):
- `auto.populate_members` - Add new assignees/reporters to the [members list in use](#where-a-new-name-is-written), with or without `default.strict_members` (default: true)
- `auto.set_reporter` - If true, set reporter automatically on create/update when missing
- `auto.assign_on_status` - If true, the shared mutation service may assign the resolved current user on an effective status transition while unassigned; no-op transitions do not gain an owner. The standalone CLI status handler additionally uses the configured default/first state and may prefer CODEOWNERS when enabled. Do not infer CODEOWNERS parity across all mutation surfaces; see [Identity & Users](./identity.md).
- `auto.codeowners_assign` - Enable CODEOWNERS fallback when auto-assigning on first status change
- `auto.tags_from_path` - Allow monorepo path heuristics to seed tags when no defaults were provided
- `auto.branch_infer_type` - Infer task type from branch prefixes like feat/, fix/, chore/
- `auto.branch_infer_status` - Infer task status via `branch.status_aliases`
- `auto.branch_infer_priority` - Infer task priority via `branch.priority_aliases`
- `auto.identity` - Enable manifest/git/system detection for `@me`
- `auto.identity_git` - Allow git config to feed `@me` resolution

### Global
- `server.port` - Web server port
- `default.project` - Default project prefix: letters, digits, `-` and `_`, starting with a letter or digit, up to 64 bytes (an accented letter takes 2 or more). `config set` also takes a project's name, finds it as [`--project`](#automatic-prefix-generation) does and stores the prefix
- `issue.states` - Default task statuses for all projects
- `issue.done_states` - Optional default finished task statuses. When unset throughout the precedence chain, use automatic inference for each resolved project workflow.
- `issue.waiting_states` - Optional default statuses that wait for the assignee. Unset, nothing counts as waiting.
- `issue.blocked_states` - Optional default statuses that wait for something other than a person. Unset, none.
- `issue.work_states`, `issue.review_states`, `issue.merging_states` - Optional default [status roles](#status-roles). Unset, the role's behaviour is off.
- `issue.wont_do_states` - Optional default [won't-do states](#wont-do-states). Unset, no status means won't do.
- `review.states` - Optional default [review states](#review-states). Unset, `NeedsReview` and `Review`.
- `issue.types` - Default task types for all projects
- `issue.bug_types` - Optional default [bug types](#bug-types). Unset, the type `Bug`.
- `issue.priorities` - Default priorities for all projects
- `issue.tags` - Default tags for all projects
- `default.assignee` - Default task assignee for all projects
- `default.reporter` - Default task reporter for all projects (also used for auto-assign resolution)
- `default.tags` - Global default tags for new tasks
- `default.priority` - Default task priority for all projects
- `default.status` - Default task status for all projects
- `members` - Members list shared by every project without its own; a project's own `members` replaces it
- `default.strict_members` - Enforce member list globally (projects can override)
- `custom_fields` - Default custom fields for all projects
- `notifications.waiting_filter` - Default query for which waiting tickets are announced. Unset, all of them.
- `ui.custom_fields_from` - Which custom fields the web UI offers: `config` (named ones), `scanned` (used ones) or `both` (default)
- `sprints.defaults.length` - Default planned sprint length (e.g., `2w`) applied when creating sprints without an explicit length.
- `sprints.defaults.capacity_points` / `sprints.defaults.capacity_hours` - Default sprint capacity values used when not provided by the caller.
- `sprints.defaults.overdue_after` - Default grace period (e.g., `12h`) before overdue warnings trigger.
- `sprints.notifications.enabled` - Toggle lifecycle warnings for start/close operations (default: true). Global only.
- The `sprints` section merges key by key: a layer (home config, environment, `--config`) that sets one key leaves the others to the layers below.
- `scan.signal_words` - Default scanner keywords (default: `["TODO","FIXME","HACK","BUG","NOTE"]`)
- `scan.ticket_patterns` - Regex patterns used globally for ticket detection
- `scan.enable_ticket_words` - Promote task type words (e.g., `Feature`, `Bug`, `Chore`, `Epic`) to signal words when followed by `:`, `(`, `[`, a space-preceded dash, or in ALL CAPS, never when followed directly by `-` or `!(` (built-in default: true)
- `scan.enable_mentions` - Emit references for existing ticket keys (default: true)
- `scan.strip_attributes` - Remove inline attribute blocks after insertion (default: true)
- Automation:
    - `auto.set_reporter` - Enable auto reporter when missing (default: true)
    - `auto.reciprocal_relationships` - Write the other side of relationships (default: true)
    - `auto.link_mentions` - Ticket IDs mentioned in descriptions and comments add related links (default: true)
    - `auto.assign_on_status` - Enable first-change auto-assign (default: true)
    - `auto.identity` - Enable smart identity detection beyond configured default (default: true)
    - `auto.identity_git` - Enable git-based identity detection (default: true)
    - `auto.codeowners_assign` - Prefer CODEOWNERS owner on first status change when task has no assignee (default: true)
    - `auto.tags_from_path` - Derive a tag from monorepo paths like packages/<name> when no tags provided and no defaults exist (default: true)
    - `auto.branch_infer_type` - Infer task type from branch name prefixes like feat/, fix/, chore/ (default: true)
    - `auto.branch_infer_status` - Infer status from `branch.status_aliases` using the first branch token (default: true)
    - `auto.branch_infer_priority` - Infer priority from `branch.priority_aliases` using the first branch token (default: true)
    - `auto.populate_members` - Add new assignees/reporters to the [members list in use](#where-a-new-name-is-written), with or without `default.strict_members` (default: true)

Branch alias maps (global- and project-level):
- `branch.type_aliases` - Map branch tokens to task types. Example: `{ feat: Feature, fix: Bug }`
- `branch.status_aliases` - Map branch tokens to statuses. Example: `{ wip: InProgress }`
- `branch.priority_aliases` - Map branch tokens to priorities. Example: `{ hotfix: Critical }`

Notes:
- When `default.strict_members` is true, reporter and assignee must be listed in `members`. With `auto.populate_members` enabled (default), a new name joins the list first, unless the list comes from outside the repository's files: see [where a new name is written](#where-a-new-name-is-written).
- Keys are matched case-insensitively (normalized to lowercase during parse/merge).
- Project-level maps override/add to global maps. On conflict, project wins.
- Aliases must map to values present in the project's `issue.*` lists; invalid entries are ignored at use time.

Canonical YAML example:

```yaml
issue:
    states: [Todo, InProgress, NeedsReview, Done]
    types: [Feature, Bug, Chore, Epic]
    priorities: [Low, Medium, High, Critical]
auto:
    branch_infer_type: true
    branch_infer_status: true
    branch_infer_priority: true
branch:
    type_aliases:
        feat: Feature
        fix: Bug
    status_aliases:
        wip: InProgress
    priority_aliases:
        hotfix: Critical
```

### Where a new name is written

With `auto.populate_members` on, a ticket's new assignee or reporter joins the list the project uses, in the file that holds it:

| The list in use comes from | A new name is written to |
| --- | --- |
| the project's own `members` | the project's `config.yml` |
| `.tasks/config.yml` | `.tasks/config.yml`, for every project that uses it; the project's config gets no list |
| `~/.lotar`, `LOTAR_MEMBERS`, `--config`, or a hub's instance config | no file |
| nowhere: no layer has one | the project's `config.yml`, as its first list |

A list from outside the repository's files isn't copied or changed: the ticket is saved without adding the name. With `default.strict_members`, a name missing from that list is refused, and the error says where the list comes from. A `.tasks/config.yml` that is a symbolic link counts as outside too.

The write changes only `members`; comments and the other lines stay as written. It is saved together with the ticket: when one write fails, neither file changes. `--dry-run` writes nothing. See [precedence](precedence.md#configuration-precedence) for which list a project uses.

## Templates

- `default` - Basic task management
- `agile` - Agile/Scrum workflow
- `kanban` - Kanban board style

## Global Options

- `--project <PREFIX_OR_NAME>` - Override auto-detected project for any config subcommand (same resolution rules as `lotar config show --project`).
- `--config KEY=VALUE` - Inline configuration override for the current invocation. Accepts the same field names as `lotar config set`, including dotted canonical aliases (e.g., `--config default.strict_members=false`). Multiple flags can be supplied; later ones win, and two spellings of one field with different values are rejected. A `default.project` name is found as [`--project`](#automatic-prefix-generation) finds it. Existing per-command options remain as shorthands.
- `--format <FORMAT>` - Text or JSON; table/markdown/md are text aliases, not separate renderers.
- `--verbose` - Enable verbose output
- `--tasks-dir <PATH>` - Custom tasks directory (overrides environment/config)

## Environment Variables

- `LOTAR_TASKS_DIR` - Default tasks directory location (overrides discovery)
- `LOTAR_PORT` - Web server port override
- `LOTAR_PROJECT` - Default project name; mapped to a prefix and applied as `default.project` (a name is found as [`--project`](#automatic-prefix-generation) finds it)
- `LOTAR_ISSUE_DONE_STATES` - Comma-separated explicit default done-state list. Project and CLI overrides retain their higher precedence; the final list must belong to the effective workflow.
- `LOTAR_DEFAULT_ASSIGNEE` - Default assignee for all new tasks
- `LOTAR_DEFAULT_REPORTER` - Default reporter identity used for auto reporter/assign

Notes:
- Auto reporter and auto-assign behavior are controlled by configuration: set `default_reporter` and (optionally) override `auto.set_reporter` or `auto.assign_on_status` in YAML. The above environment variables can provide defaults, but do not toggle automation flags.
- Testing variable (not for general use): `LOTAR_TEST_SILENT=1` silences warnings in tests.

## Identity Resolution and @me

- Anywhere a person field is accepted (reporter, assignee, default_reporter), the special value `@me` is allowed.
- `@me` resolves via `default_reporter` (CLI override and `LOTAR_DEFAULT_REPORTER` first, then project/home/global), repository-local Git identity (when enabled), system user, then best-effort manifest author. Comments and history entries record this identity; a new ticket's default reporter follows the same order, so `LOTAR_DEFAULT_REPORTER` outranks the project's `default.reporter`. See [Identity & Users](./identity.md) for toggles, caching, and inspection.
- This resolution is used consistently by CLI, REST, and MCP.

## Notes

- Global settings apply to all projects
- Project settings override global defaults
- Templates provide pre-configured workflows
- Configuration is stored in YAML format
- Config, automation, ticket, sprint and release files are UTF-8. LoTaR also reads them with a byte order mark, which some Windows tools add, and leaves it out when it saves the file.
- Environment variables are respected in configuration display and operations
 - See also: [Resolution & Precedence](./precedence.md) for source order and identity rules.
