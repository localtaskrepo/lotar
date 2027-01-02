# Configuration Reference

Canonical configuration groups by scope, with types and effective built-in defaults. Canonical YAML only emits non-default values; a comment-only `.tasks/config.yml` still uses defaults. Inspect `lotar config show --full --format=json` for resolved flat fields under `.config`; this CLI envelope is not REST's `.data`. YAML/dotted names below are input names, not JSON response paths. Typed fields are defined in `crates/lotar-core/src/config/types.rs`, the `agent:` and `agents:` ones in `crates/lotar-agent/src/agent_config/`; accepted dotted aliases, settable scopes, inspect labels and the value kind `config set` parses are cataloged in `crates/lotar-core/src/config/fields.rs` and, for the agent keys, `crates/lotar-agent/src/agent_config/fields.rs` (parsers in `crates/lotar-core/src/config/field_kinds.rs`).

## Precedence
CLI > env > project > home > global > defaults (commands without a project skip the project step). In a folder a hub serves, or one that names an `instance`: CLI > env > project > global > instance > home > defaults. See [Resolution & Precedence](./precedence.md).

## Canonical keys (nested)
- server.port: number (default 8080)
- server.serve: list of registered `repos` names, or `all`. Enables the [hub](serve.md#hub) alongside the server's own tasks folder. An empty list disables a home setting. Set this in `~/.lotar` or in the server folder's `config.yml`, for example `lotar config set server.serve all --global` or `lotar config set server.serve "second, third" --global`; `[]` writes the empty list and an empty value removes the key.
- server.trusted_services.<name>: `key_file` (an absolute path or one that starts with `~/`) and `users` (list of names). A local service whose writes under those names count as [verified](automation.md#trusted-services). Set it in the instance's `config.yml`, which then needs [`lotar trust`](trust.md), or in `~/.lotar`; edit the file, `lotar config set` doesn't take it.
- server.public_url: string (unset by default) — the address people open the web UI at, like `https://lotar.example.com`. When set, `lotar show` and `lotar add` print each ticket's link `<public_url>/task/<ID>` (the link the web UI's "copy link" builds), the task JSON of `show`, `add`, `list`, REST and MCP has it as `url`, and an agent job's prompt has it as `- Link:` under the ticket's ID (so a T3 Code thread links back to its ticket). Unset, no link is printed or returned. It must start with `http://` or `https://` and have no `?` or `#`; a trailing `/` is dropped.
- default.project: string (default project prefix)
- default.assignee: string
- default.reporter: string
- default.priority: configured string (default Medium)
- default.status: optional configured string (unset by default; creation uses the first configured state)
- default.tags: string[]
- default.strict_members: boolean (default false)
- members: string[]
- review.reviewers: string[] (project only; default empty) — people besides the reporter who may resolve review status and assignee changes. Entries are plain names or emails, not `@me`. Set it with `--project`; see [config](./config.md).
- review.states: optional string[] of statuses in which only the reporter and `review.reviewers` change status or assignee, from the effective `issue.states` (case is ignored). Project replaces global, `[]` means none; unset, `NeedsReview` and `Review`. See [Review States](./config.md#review-states).
- issue.states: string[] (e.g., [Todo, InProgress, NeedsReview, Done])
- issue.done_states: optional nonempty string[] of finished task statuses, all drawn from the effective `issue.states`. An explicit list replaces inference; omitted project values inherit, and without any explicit list LoTaR infers completion after resolving the project's workflow. See [Done States](./config.md#done-states).
- issue.waiting_states: optional string[] of statuses that mean a ticket waits for its assignee (for example a question to answer), all drawn from the effective `issue.states`. A project list replaces the global one, and an empty list switches it off for that project. Unset everywhere, nothing counts as waiting. See [Waiting States](./config.md#waiting-states).
- issue.blocked_states: optional string[] of statuses that mean a ticket waits for something other than a person (another ticket, a date), all drawn from the effective `issue.states`; inherits and switches off like `issue.waiting_states`. See [Waiting States](./config.md#waiting-states).
- notifications.waiting_filter: optional query in the language of `lotar list`, such as `tag:triaged`, global or per project (a project value replaces the global one). A ticket that waits for the server's user is announced only once it matches. Unset or blank, every one is. A query that can't be used announces every one that starts waiting, is logged, and is an error in `config validate`. See [Which waiting tickets are announced](./config.md#which-waiting-tickets-are-announced).
- issue.work_states: optional string[] of statuses an agent works in, from the effective `issue.states`. A finding bundle in one takes a new finding only as a message to its running fix job. Project replaces global, `[]` turns it off; unset, off. See [Status Roles](./config.md#status-roles).
- issue.review_states: optional string[] of statuses an agent reviews in. A job that ends with its ticket in one is a review job (its comment gives its verdict tag); a bundle in one takes no findings. Same rules as `issue.work_states`.
- issue.merging_states: optional string[] of statuses an agent merges in. A job without a profile on a ticket in one is a merge job; a bundle in one takes no findings. Same rules as `issue.work_states`.
- issue.wont_do_states: optional string[] of statuses of a ticket closed without the work: finished for its epic, its finding not filed again, and in insights not completed work. Same rules as `issue.work_states`; unset, no status means won't do. See [Won't-Do States](./config.md#wont-do-states).
- issue.types: string[] (built-in [Feature, Bug, Chore, Epic])
- issue.bug_types: optional string[] of the types that count as bugs in [Insights](./serve.md), from the effective `issue.types` (case is ignored). Project replaces global, `[]` means none; unset, the type `Bug`. See [Bug Types](./config.md#bug-types).
- issue.priorities: string[] (built-in [Low, Medium, High]; Critical requires configuration)
- issue.tags: list of tag names (default wildcard ["*"]); an entry can also be an object with properties, `{ name: ui, color: "#0ea5e9" }`. See [Tag colours](./config.md#tag-colours)
- issue.tag_properties: map of tag name to properties (`color`), for a project that colours inherited tags without its own `issue.tags` list; `config set tag_properties` writes it
- custom_fields: string[] (default wildcard ["*"]); an entry can also be an object with a type, `{ name: affects, type: version }`. See [Version fields](./config.md#version-fields)
- custom.field_properties: map of field name to properties (`type`: `text` or `version`), for a project that types inherited fields without its own `custom.fields` list; `config set custom_field_properties` writes it
  - For both lists, `["*"]` allows any value, a named list allows only those values, and `[]` allows none (for example, it turns custom fields off). In project scope a blank `config set` value clears the override, so set an explicit empty list with `lotar config set custom_fields '[]' --project=DEMO`.
- ui.custom_fields_from: `config`, `scanned` or `both` (default `both`), global or per project. Which custom fields the web UI offers as columns, card fields, filters, **Group by** swimlanes and bulk edit choices: `config` the ones `custom_fields` names, `scanned` the ones the project's tasks use, `both` the named ones first, then the used ones, most used first. Names that differ only in case are one field (the named spelling, else the most used one); `source_repo` and `Source Repo` stay two fields. With the default wildcard, `both` offers the fields the tasks use. Bulk edit offers only names the server accepts: under a named list, only those
- attachments.dir: string (default "@attachments"), the folder for uploaded files. Relative paths resolve under the tasks directory and can't contain `..`: `config set` refuses such a value, and a saved one gives a warning in `config validate` and `verify`. For a folder elsewhere, use an absolute path. A plain name such as `uploads` is a folder next to the projects: while it holds no `config.yml` and no tickets it is not a project, so it is missing from project lists, and `add`, `task move` and `config init` refuse it as a project. A folder that is a project stays one, also when the setting points at it or inside it (`DEV/@attachments`).
- attachments.max_upload_mb: number (default 10) — `0` disables uploads; `-1` is unlimited (the server still stops at 512 MiB per upload); positive values are MiB. Another negative number in a config file is an error in `lotar config validate`, and the default applies
- sync.reports_dir: string (default "@reports"), the folder for sync reports. Same rules as `attachments.dir`, also for a plain name.
- sync.write_reports: boolean (default true)
- agent.context_enabled: boolean (default true) — when true, LoTaR stores per-ticket `.context` files to support agent resume/continue; disable for stateless runs. If you don’t want to share context files, add `.context` to `.gitignore`.
- agent.context_extension: string (default ".context")
- agent.logs_dir: optional string (default `<tasks dir>/@agent-logs`). Job events are written to `<logs_dir>/<JOB_ID>.jsonl` so `lotar agent status`/`logs`/`list-jobs` and the Agents page find finished jobs. Relative paths resolve from the workspace root; `off` turns logging off. The folder gets a `.gitignore`; logs are kept by `agent.job_history`; see [Agent Jobs](./agent.md).
- `agent.models` maps model names to a model ID, or to an ID per runner (`claude`, `codex`, `t3`, …) with an optional `default`. Profiles, `usage_fallback` entries and runs use a name in place of the ID; a value that names none is the ID. `LOTAR_MODEL_<NAME>` overrides a name. A closer layer replaces a name's whole entry. See [named models](./agent.md#named-models).
- `agent.providers` maps a provider name to how lotar recognizes it: `aliases` (runner, provider and T3 Code instance names), `models` (model names it makes, for a job that names a model but no provider), `account_env` (the variable a profile sets to use another login, such as `CLAUDE_CONFIG_DIR`; usage limits count per value), `t3_instance` (T3 Code's id for it, such as `claudeAgent`; matched in any case), `split_cache_tokens` (it reports uncached input apart from cache reads and writes), `claude_settings` (its T3 Code threads read `.claude/settings.local.json`) `usage_groups` (limits of their own for some models: a name and its model patterns) and `usage_reader` (where its usage limits are read: `agent`, the default, `codex_sessions` or `agy`). Patterns are lowercase with `*` for any text: `*claude*` contains, `gpt*` starts with, `agy` is exact. `claude`, `codex` and `antigravity` are built in; an entry for one of them changes only the fields it sets, another name adds a provider. Each tasks folder reads its own; a change applies to the next job. See [providers](./agent.md#providers).
- `agent.model_prices` maps exact model IDs or profile model aliases to `input`, `cache_read`, `cache_write` and `output` USD rates per million tokens. A job is priced only when its model's entry has all four nonnegative rates; an entry missing one leaves those jobs unpriced. Set this in your home config (`~/.lotar`) to price the jobs of every tasks folder; a repository's or project's config prices its own. A higher-precedence layer replaces the whole entry for a matching model. Reports price every job in the usage history at today's rates, also those that ended before a rate was set. See [job costs](./agent.md#job-costs).
- agent.instructions: string | { file: string } (default: built-in) — prepended to agent prompts. Inline strings are used directly; file paths can be absolute or relative to the tasks directory.
- `agent.worktree` merges key by key: a layer's section replaces only the keys it sets, in the usual precedence (CLI > env > project > home > global). A `build_root` in the repository's `.tasks/config.yml` stays when your home config sets other `agent.worktree` keys; a `build_root` set in the home config, a project's config or the environment wins over it.
- agent.worktree.enabled: boolean (default false) — when true, agent jobs run inside a git worktree.
- agent.worktree.dir: string (default `.lotar-worktrees/<repo>` in the repo’s parent directory) — worktree root directory; `{repo}` in it is the repo’s folder name (`/Volumes/Builds/worktrees/{repo}`); relative paths resolve from the repo’s parent directory. The disk gate reads its volume; see [Agent Jobs](./agent.md).
- agent.worktree.build_root: string (default none) — folder for the worktrees' build output: a new worktree's `target` links to `<build_root>/<repo>/<ticket-id>`, which cleanup removes with the worktree; relative paths resolve from the repo’s parent directory. Needs `target` ignored as `/target`; see [Agent Jobs](./agent.md).
- agent.worktree.branch_prefix: string (default "agent/") — prefix used when creating agent branches.
- agent.worktree.max_parallel_jobs: optional whole number (unset means unlimited). Further jobs wait in the queue; `0` pauses new jobs.
- agent.worktree.cleanup_on_done / cleanup_on_failure / cleanup_on_cancel / cleanup_delete_branches: booleans (default false). `cleanup_on_done` also removes the worktree of an open ticket whose work a merge job landed. Eligibility and clean/merged/active-job safeguards still apply; see [Agent Jobs](./agent.md).
- agent.worktree.cleanup_ignored_files: boolean (default true). When true, git-ignored files (build output) don't keep a worktree from being cleaned up; untracked and modified files always do. Set false to keep any worktree that holds ignored files.
- agent.worktree.cleanup_paths: list of paths inside the worktree (default none), like `[target]`. When a job ends and no other job runs for its ticket, LoTaR deletes these paths from the job's worktree if git ignores them and tracks nothing under them; the worktree stays. Paths must be relative, without `..` or `.git`. `config set` takes a comma-separated list or a YAML list.
- agent.worktree.waiting_run: list, program first (default none), like `[cargo, clean, --workspace]`. When a job ends with its ticket in one of its project's `issue.waiting_states` or `issue.blocked_states`, or a job is held back for open prerequisites, LoTaR runs it in each of the ticket's worktrees, without a shell; see [Build output while a ticket waits](./agent.md#build-output-while-a-ticket-waits). From a repository's config it runs only after [`lotar trust`](./trust.md); from your home config it always runs. `config set` takes a comma-separated list or a YAML list; an empty value turns it off.
- agent.memory_gate.enabled: boolean (unset: on on macOS, off elsewhere) — while the machine is short of memory or its CPU load is high, new agent jobs wait in the queue ([memory gate](./agent.md#memory-gate)). Global config only.
- agent.memory_gate.max_swap_percent: whole number (default 85) — swap use, in percent of the swap total, from which new jobs wait while less than 20% of memory is free.
- agent.memory_gate.warn_min_free_percent: whole number (default 30) — macOS memory pressure warn holds new jobs only while less than this percent of memory is free; critical pressure holds at any free memory, and warn holds where free memory can't be read.
- agent.memory_gate.max_load_per_core: whole number (default 4; `0` turns the load reading off) — the 5-minute load average, per CPU core, over which new jobs wait (56 on 14 cores), while the CPU was at least 80% busy over those 5 minutes (a load of disk waits holds nothing).
- agent.memory_gate.settle_seconds: whole number (default 120) — how long memory and load have to stay normal before held jobs start.
- agent.disk_gate.min_free_gb: whole number (default 60; `0` turns it off) — free space in GB on the job worktrees' volume (the build root's when set) under which new jobs in job worktrees wait in the queue ([disk gate](./agent.md#disk-gate)). Global config only.
- agent.disk_gate.idle_hours: whole number (default 6) — under the floor, the cargo build profiles of job worktrees with no running job and no build or commit for this long are removed first, oldest first.
- agent.stall.running: whole number (default 2; `0` turns it off) — fewer jobs running than this while queued work could start is a [queue stall](./agent.md#queue-stalls); a lower `max_parallel_jobs` wins. Global config only; not settable with `config set`.
- agent.stall.minutes: whole number (default 30) — how long every look must be stalled before `stall` shows and `queue_stall` rules fire.
- agent.disk_gate.clean_below_gb: whole number (default 0: the floor) — free space in GB under which those idle build profiles are removed without holding jobs, when over `min_free_gb`; a floor kept low so jobs run still cleans before the disk nears full.
- agent.provider_gate.max_parallel_jobs: whole number (default 3; `0` turns it off) — jobs that run on one provider at once, across every tasks folder on this machine; jobs on an agent host count against its `max_jobs` instead. Further jobs on that provider go to their profile's agent host when it has room, else wait in the queue ([provider gate](./agent.md#provider-gate)). Global config only.
- agent.provider_gate.max_used_percent: whole number (default 90; `0` turns it off) — a provider whose fresh usage reading is at or over this percent of a window starts no new job until the window resets; jobs with a `usage_fallback` move to its first free entry.
- agent.provider_gate.reserve_window_hours: whole number (default 0: the reserve always holds) — within this many hours of a window's reset, `max_used_percent` holds nothing: only 100% or a rejected reading holds the provider ([provider gate](./agent.md#provider-gate)). Global config only.
- agent.provider_health.failures: whole number (default 3; `0` turns it off) — failed session starts, and jobs that failed within 10 minutes with a provider error, that hold a provider on this machine ([provider health](./agent.md#provider-health)); jobs with a `usage_fallback` move there meanwhile.
- agent.provider_health.window: whole minutes (default 30) — how long a failure counts.
- agent.provider_health.hold: whole minutes (default 60) — how long the hold lasts; a job that tries the provider halfway through and fails again doubles it, up to 6 hours.
- agent.anomaly.loop_runs: whole number (default 10; `0` turns it off) — job starts in the last hour from which an agent profile loops, when also over `loop_factor` times its usual rate ([runaway agent work](./agent.md#runaway-agent-work)).
- agent.anomaly.loop_factor: number (default 3) — how many times its usual hourly rate (the 23 hours before) a profile must run to loop.
- agent.anomaly.ticket_jobs: whole number (default 6; `0` turns it off) — jobs in 24 hours from which a ticket runs away.
- agent.planner.<provider>: map (default none) — the [budget planner](./agent.md#budget-planner) starts tickets so `<provider>`'s usage window (`claude`, `codex`, … as `lotar usage` names it) is spent by its reset. Keys: `eligible` (a search in the web syntax, required: the tickets it may start), `start` (`tag` and/or `assign`, at least one: how it starts a ticket), `reserve` (percent, default 5, kept unspent until the last day before the reset), `window` (default `seven_day`), `first` (searches whose tickets start before the rest, in order), `dollars_per_percent` (a fixed list-price cost of 1% of the window; unset: fitted from the window's jobs). The load refuses an entry with an unknown key, a value of the wrong type, an empty `eligible`, no `start` action or a `reserve` outside 0 to under 100, naming the key (`agent.planner.claude.reserv: unknown key`). Global config only; set as a whole (below).
- agent.hosts.<name>: map (default none) — a second machine `t3`, `claude` and `codex` jobs run on over ssh when this one has no free slot (job or provider gate slot) or the memory gate holds (not the disk gate) ([Agent hosts](./agent.md#agent-hosts)). Home config only: a repository's `agent.hosts` is ignored. Keys: `ssh` (destination, required), `t3_environment` (the host's T3 Code environment, id or label, required), `max_jobs` (default 1), `hours` (`HH:MM-HH:MM`, unset: always), `timezone` (IANA name, unset: this machine's), `wake` (a shell command), `repos` (list of the repositories whose jobs may run there: names of the home config's `repos`, or paths; unset: any), `note` (text added to the prompt of its jobs' agents, such as what the host may not hold). The load refuses a bad `hours` or `timezone` and a `repos` name the home config doesn't list. Not settable with `config set`.
- agent.job_limits.enabled: boolean (default false) — agent jobs change only what their ticket allows ([Job identity and limits](./agent.md#job-identity-and-limits)). Global or per project; not settable with `config set`, as are the next three.
- agent.job_limits.tags: list (default none) — tags a job may neither set nor remove, such as those that start or approve work.
- agent.job_limits.fields: list (default `[provider]`) — ticket fields, built-in or custom, a job may not change or set on a new ticket.
- agent.job_limits.allow.<profile>: list (default none) — what the jobs of a profile may do beyond that: `tickets`, `tags`, `fields`, `agents`, `workspace`.
- agent.job_history.keep_days: whole number (default 14) — days a job log is kept after it was last written; jobs of open tickets and running jobs are always kept ([job history](./agent.md)). Global config only; not settable with `config set`.
- agent.job_history.max_mb: whole number (default 100; 0: no limit) — MiB a log folder's job logs may take; over it, the oldest removable logs go first.
- All `agent.worktree.*` settings can be changed with `config set` (global or per project) using their flat names: `agent_worktree_enabled`, `agent_worktree_dir`, `agent_worktree_build_root`, `agent_worktree_branch_prefix`, `agent_worktree_max_parallel_jobs`, `agent_worktree_cleanup_on_done`, `agent_worktree_cleanup_on_failure`, `agent_worktree_cleanup_on_cancel`, `agent_worktree_cleanup_delete_branches`, `agent_worktree_cleanup_ignored_files`, `agent_worktree_cleanup_paths` and `agent_worktree_waiting_run`, or (except `build_root` and `waiting_run`) on the Config page under Agents. An empty value clears a project override; an empty job limit means no limit.
- The queue's limits, `agent.memory_gate.*`, `agent.disk_gate.*`, `agent.provider_gate.*` and `agent.provider_health.*`, can be changed one key at a time with `config set`, REST and MCP, under the names above or their flat ones (`agent_memory_gate_max_swap_percent`): `lotar config set agent.disk_gate.min_free_gb 40`. `agent.planner` is set as a whole, as a YAML/JSON map: `lotar config set agent.planner '{claude: {eligible: "status:Todo", start: {tag: planned}}}'`. They go to the global config; an empty value restores the default (no planner). Each section merges key by key, like `agent.worktree`; a higher layer's `agent.planner` replaces the whole map. Running workers and servers use a change at their next check, without a restart. In the web UI they are under Config → Agents → Queue limits, beside what each is compared with now.
- agent.merge: optional map (default none) — lotar merges a merge job's branch itself (rebase, checks, fast-forward, push) and starts the merge agent only for what needs judgment; see [Agent Jobs](./agent.md#lotars-own-merge). A project's `agent.merge` replaces the repository's whole. It runs commands, so `lotar trust` covers it like rules and agent profiles. Set it in the config file; `config set` doesn't take it.
  - agent.merge.checks: string[] — commands run through the shell in the ticket's worktree after the rebase, in order, under the machine's check lock ([one full check run at a time](./agent.md#lotars-own-merge))
  - agent.merge.install: optional string — runs before the checks when the rebase changed a lockfile (`package-lock.json`, `pnpm-lock.yaml`, `yarn.lock`) or the worktree is new, e.g. `npm ci`; also in the main checkout, before the `.tasks` amend, when the landed commits change a lockfile
  - agent.merge.push: boolean (default false) — push the main checkout's branch after landing
  - agent.merge.finding_check: optional string — runs in the main checkout after landing a ticket with a finding key (`lotar add --finding`); its output must no longer contain `[<key>]`. The key is in `LOTAR_FINDING`.
  - agent.merge.ci: optional — run the checks on GitHub Actions instead of on this machine (DEV-1079); see [Merge checks on CI](agent.md#merge-checks-on-ci).
    - agent.merge.ci.workflow: string — the workflow file a push to `merge/<ticket>` runs, e.g. `ci.yml`. Its `push` trigger must include `merge/**`.
    - agent.merge.ci.covers: list of strings, default all — the commands of `agent.merge.checks` the workflow runs; the others still run here, under the check lock.
    - agent.merge.ci.timeout_minutes: number, default 120 — how long the merge waits for the run before it cancels it and runs the checks here.
    - agent.merge.ci.gh: string, default `gh` — the GitHub CLI to run, for a lotar whose `PATH` lacks it.
  - agent.merge.check_cores: whole number, default all of them — the cores of the machine's check lock the checks take (DEV-1078), the merge agent's checks too; runs whose shares fit run side by side ([check lock](./agent.md#lotars-own-merge)). `lotar agent check-lock` without `--cores` takes it from the current folder's `.tasks/config.yml`, and lotar's own test scripts (`scripts/check-lock.mjs`) take it and run that many tests at once (DEV-1223). Set it small for a repository whose checks are light.
  - agent.merge.group_size: whole number, default 8 — the most tickets whose waiting merges share one run of the checks on this machine (DEV-2243); `1` checks each ticket by itself. See [One run for several waiting merges](agent.md#one-run-for-several-waiting-merges).
- agent.automation: removed. A config file that still has this block is refused with an error naming `agent.automation` (a home config is skipped with a warning); delete the block. Agent job status changes and reassignment are `job_started` / `job_completed` / `job_failed` / `job_cancelled` rules in the automation file; see [Automation Rules](./automation.md#agent-job-queueing). The `agent_on_*` keys of `config set` were removed.
- agents: map (named agent CLI profiles; values may be a runner string or a full object)
  - agents.<name>.runner (required, unless `extends` gives it or the profile is `abstract`): `claude` | `codex` | `copilot` | `gemini` | `cursor` | `amp` | `droid` | `opencode` | `kilo` | `antigravity` | `t3` (the [harnessmux](https://github.com/localtaskrepo/harnessmux) agent of that name) | `command`
  - agents.<name>.extends: optional profile name — the profile takes the named profile's keys where it writes none; each key it writes replaces the parent's whole. With it, `runner` may come from the parent. See [Profile inheritance](./agent.md#profile-inheritance)
  - agents.<name>.abstract: boolean (default false) — only a parent for `extends`: needs no `runner`, can't be assigned or started, and stays out of the assignee picker
  - agents.<name>.description: optional string — what the profile is for; the assignee picker shows it under the profile's name and its search matches it
  - agents.<name>.permissions: `read-only` | `workspace` | `full` (default `workspace`) — what the agent may do without asking; `t3` and `amp` jobs get no rule against `git push` or edits outside the job's directories. See [Agent Jobs](./agent.md#permissions)
  - agents.<name>.on_permission: `deny` | `allow-reads` | `allow` | `ask` (default `allow-reads` for `read-only`, else `allow`) — what a job does when the agent asks for permission; `ask` shows the question in the job view. See [Messages and questions](./agent.md#messages-and-questions)
  - agents.<name>.model / effort: optional strings — the agent's model id, and effort `low` | `medium` | `high` | `xhigh` | `max` (any value for `command`); runs and automation actions can override them. See [Agent Jobs](./agent.md#model-and-effort)
  - agents.<name>.options: map — the agent's own ACP config options, id to value (`harnessmux capabilities <agent>` lists them), for values outside `effort`'s such as `reasoning_effort: ultra`; not for `command`
  - agents.<name>.provider: optional string — `t3` runner only: the T3 Code provider instance (`claudeAgent`, `codex`, …) the model runs on; `claude` is taken as `claudeAgent`; set it together with `model`. See [T3 Code threads](./agent.md#t3-code-threads)
  - agents.<name>.thread_name: optional string — `t3` runner only: the T3 Code thread's title, with the ticket's `${{...}}` templates filled in when the job starts (for example `"${{ticket.id}} fix: ${{ticket.title}}"`); default `<ID> <title>`. A continued thread is renamed to it before its turn. A rule's `agent.thread_name` wins. See [T3 Code threads](./agent.md#t3-code-threads)
  - agents.<name>.session: `new` | `continue` | `fresh` (default `new`) — `continue` runs the job as the next turn of the ticket's session of this profile; `new` and `fresh` start a new one. See [Sessions](./agent.md#sessions)
  - agents.<name>.context_entries: integer (default 2) — how many of the ticket's newest stored prompts and replies the job's prompt carries, each cut at 1,500 characters; `0` carries none. See [Context between phases and agents](./agent.md#context-between-phases-and-agents)
  - agents.<name>.full_history: boolean (default false) — the job's prompt carries every stored prompt and reply uncut and no comment excerpts, as before DEV-620; wins over `context_entries`
  - agents.<name>.host: optional string — `t3`, `claude` and `codex` profiles only: a host of `agent.hosts` the profile's jobs run on when this machine has no free slot. The load refuses an unknown host, and `host` on a profile of another runner or a `merge` profile. See [Agent hosts](./agent.md#agent-hosts)
  - agents.<name>.usage_fallback: optional entry `{ provider, model }` or an ordered list of them (`runner` is accepted for `provider`) — `t3` and headless runner profiles only, not `command`: the job runs on the first entry that is neither held nor out of [provider gate](./agent.md#provider-gate) slots while the profile's own provider is held or full, reviews too, however soon the hold ends (`avoid_author` keeps a review off the fix's provider). See [Provider usage holds](./agent.md#provider-usage-holds)
  - agents.<name>.avoid_author: optional list of providers — the profile doesn't run on the provider that wrote the ticket's last fix or research (its `fix_provider`): it leaves out `usage_fallback` entries on it, and runs on the first entry left when its own provider is it; with none left the job is refused. See [Reviews off the fix's provider](./agent.md#reviews-off-the-fixs-provider)
  - agents.<name>.quota_function: optional string — the quota function the profile's jobs spend their provider's limit for (letters, digits, `-`, `_`, `.`; compared without case). `lotar agent queue hold <provider> --function <name>` holds only that function's jobs on the provider; unset: no function hold applies. See [Quota function holds](./agent.md#quota-function-holds)
  - agents.<name>.queue: `normal` | `first` (default `normal`) — `first`: the profile's jobs start before every job of a profile without it in their queue, whatever the priority, and take their provider's next free `agent.provider_gate` slot and the load supervisor's next free place on the machine before any other tasks folder's waiting job (but one moved with `lotar agent queue move --first --machine`); merges and releases keep their order after them. Read when a job is queued. See [Queue order](./agent.md#queue-order) and [Provider gate](./agent.md#provider-gate)
  - agents.<name>.check_sandbox: optional map `{ command, outside }` — runs the repository's git hooks and `agent.merge` commands that LoTaR starts for the profile's jobs through `command` (`<command> /bin/sh -c '<check>'`), such as a `sandbox-exec` or `bwrap` script; `outside`: string[] — the hook names and exact commands that run without it. Unset or an empty `command`: they run as LoTaR does. macOS and Linux. See [A job's code in a sandbox](./agent.md#a-jobs-code-in-a-sandbox)
  - agents.<name>.light: boolean (default false) — the profile's jobs use almost no CPU on this machine, such as inbox triage (not reviews or fixes: they build and run checks here). The [memory gate](./agent.md#memory-gate)'s CPU load hold and the load supervisor don't hold or pause them; memory, swap and disk space still do. Never applies to a merge job
  - agents.<name>.wait_for_prerequisites: boolean (default true) — `false`: the profile's jobs start while their ticket has open prerequisites, and the ticket keeps its status, for a job that doesn't need them done, such as triage of a question. See [Agent job queueing](./automation.md#agent-job-queueing)
  - agents.<name>.continue_within_minutes: integer (default 55) — a `continue` job resumes the session only when its last turn ended less than this many minutes ago; otherwise it starts a new session with a handoff in its prompt. `0` never resumes. See [Sessions](./agent.md#sessions)
  - agents.<name>.tools.allowed / tools.disallowed: string[] — tools allowed or refused without `on_permission`, by the agent's name for them (trailing `*` matches a prefix); agents.<name>.mcp.allow: string[] — MCP servers whose tools are allowed. On `t3`, `tools.disallowed` works only for a Claude provider's threads in a worktree and has no effect on another provider's; nothing applies it on `amp`. See [Agent Jobs](./agent.md#permissions)
  - agents.<name>.command: string — the program to run. For the other runners it replaces the agent's command from harnessmux's `agents.toml` (and its pinned adapter) for this profile's jobs
  - agents.<name>.args: string[] — the program's arguments. For the other runners without `command` they go after the agent's command
  - agents.<name>.env: map — extra environment variables for the agent
  - `agents` can be set as a whole with `lotar config set agents '<json or yaml map>'` (project or `--global`); names may use letters, digits, `-`, `_` and `.`, and each runner must be one of the runners in [Agent Jobs](./agent.md#runners).
  - agents.<name>.mcp.lotar: boolean (default false) — give the job LoTaR's own MCP server, limited to ticket tools (not for `amp`, `t3` or `command`)
  - agents.<name>.max_budget_usd: number — the job's turn is cancelled and the job fails once the cost the agent reports passes it. See [Usage and cost](./agent.md#usage-and-cost)
  - agents.<name>.stall_timeout_seconds: integer — a job whose agent sends nothing for this many seconds fails as stalled; unset or `0`: no limit. See [Stalls and tickets that move on](./agent.md#stalls-and-tickets-that-move-on)
  - agents.<name>.max_runtime_minutes: integer — a job that runs longer than this many minutes is stopped and fails (`Ran too long: …`), so `job_failed` rules decide; time paused by the load supervisor or waiting on a question doesn't count; unset or `0`: no limit. See [Stalls and tickets that move on](./agent.md#stalls-and-tickets-that-move-on)
  - agents.<name>.instructions: string | { file: string } — added after `agent.instructions` (or the built-in instructions) for this profile
- scan.signal_words: string[] (default: [TODO, FIXME, HACK, BUG, NOTE])
- scan.ticket_patterns: string[] (regex patterns to detect ticket keys)
- scan.enable_ticket_words: boolean (built-in default: true) — issue-type words (and `BUG`) act as signal words when followed by `:`, `(`, `[`, a space-preceded dash, or in ALL CAPS (never when followed directly by `-` or `!(`). Bare ticket keys alone never create tasks.
- scan.enable_mentions: boolean (default: true) — when true, add code anchors under `references` for existing ticket keys found in source
- scan.strip_attributes: boolean (default: true) — when true, remove inline [key=value] attribute blocks from source after inserting the ticket key
- auto.identity: boolean (default true)
- auto.identity_git: boolean (default true)
- auto.set_reporter: boolean (default true)
- auto.reciprocal_relationships: boolean (default true). If true, adding a relationship also writes the matching side on the other task (Depends on ↔ Blocks, Parent ↔ Children, Related ↔ Related). When false, only the task you edit changes and `relationships check` does not report the missing side; removing a link still removes both sides. An archived task's side is never written (archived tasks are read-only), whatever this says.
- auto.link_mentions: boolean (default true). If true, ticket IDs newly written in a description or comment add a `related` link (on both tasks, following `auto.reciprocal_relationships`). Tasks already linked in any way, unknown IDs, the task itself, an archived task (while reciprocal links are on), IDs inside code and a task in a project git doesn't track (ignored or never added, such as a local scenario project) mentioned from a tracked project's task, or the other way round, are skipped (a clone would lack it); links are only added, never removed when the text changes.
- auto.assign_on_status: boolean (default true)
- auto.codeowners_assign: boolean (default true)
- auto.tags_from_path: boolean (default true)
- auto.branch_infer_type: boolean (default true)
- auto.branch_infer_status: boolean (default true)
- auto.branch_infer_priority: boolean (default true)
- auto.populate_members: boolean (default true)
- branch.type_aliases / branch.status_aliases / branch.priority_aliases: maps of branch token to configured label (default empty)
- sprints.defaults.length: optional positive duration in days or weeks (`14d`, `2w`, `3 weeks`); sprints.defaults.overdue_after: optional grace period of zero or more hours, days or weeks (`12h`, `1d`). Both are capped at ten years; see the recipes below. `config set` refuses another value; one saved in a config file gives a warning in `config validate`, and `sprint create` leaves it out with a warning
- sprints.defaults.capacity_points / capacity_hours: optional nonnegative numbers
- sprints.notifications.enabled: boolean (default true; global only)
- web_ui_path: optional global-only path (top-level spelling), for an external web bundle
- instance: optional global-only path (top-level spelling) to the repository or tasks folder of a `lotar serve` instance whose `config.yml` this folder resolves below its own and above home, for a folder no hub serves; read from the folder's own `.tasks/config.yml` only (`--config instance=...` is refused). `~/` is the home folder, a relative path starts at the repository holding this tasks folder. See [a folder the hub doesn't serve](./serve.md#a-folder-the-hub-doesnt-serve)
- repos: optional global-only map of repo name to path, naming other repositories' LoTaR for relationships such as `depends_on: [lotar:DEV-374]` (see [tasks in another repo](./task.md#tasks-in-another-repo)). A path is the repository (its `.tasks` folder is used) or the tasks folder itself; `~/` is the home folder and a relative path starts at the repository holding this tasks folder (for an entry of the home config, the repository the command runs in). Names use letters, digits, `.`, `_` and `-`. Paths are usually machine-specific, so `~/.lotar` is a good place; in a folder a [hub](serve.md#hub) serves, the server folder's entries apply too, also in a linked git worktree of that folder's repository, where a relative path that leads nowhere starts at the main checkout. For the same name, the repository's own entries win over the instance's, which win over the home config's; `--config 'repos={name: path}'` outranks them all for one command
- ui.theme: optional global-only default web UI theme, written `skin` or `skin:palette`. Skins and palettes (first = default): `classic` (lotar, ocean, forest, ember, violet, rose), `contrast`, `terminal` (amber, green, red, cyan, white), `matrix` (green, red, blue), `synthwave` (sunset, outrun, ice), `blueprint` (blue, green, sepia), `paper` (blue, black, red, green), `retro` (teal, plum, slate, desert), `candy` (bubblegum, mint, grape), and `custom` for the repository skin below. The ids `lotar`, `ocean`, `forest`, `ember`, `violet` and `rose` from before palettes still work (`classic:<id>`). Set it in the repository's config for everyone, or in your own `~/.lotar` (which wins) for yourself; people can still pick a theme per browser in Preferences
- ui.theme_file: optional global-only repository skin: a `.css` file (path relative to the repository) that sets theme variables, e.g. `:root { --color-accent: #c0392b; --font-heading: Georgia, serif; }` with dark-mode values under any selector or `@media (prefers-color-scheme: dark)` block mentioning `dark`. Only custom properties are used (no `url()`, `@import` or other rules); they apply when `ui.theme` (or a person's choice) is `custom`. The variable names are the ones in `view/styles.css` and `view/themes.css`
- ui.name: optional global-only name shown next to the logo and as the browser tab title (at most 40 characters). Without it the tab reads `<repository folder> · LoTaR`
- ui.logo / ui.logo_dark / ui.icon: optional global-only images for the header logo, its dark-mode version, and the browser tab icon. Paths are relative to the repository (the folder holding the tasks directory), e.g. `assets/app-icon.svg`; files outside it, symlinks out of it, and files that are not SVG/PNG/JPEG/WebP/GIF/ICO/AVIF images are never served. Images uploaded in Config → Appearance are stored in `.tasks/@branding/`. Without `ui.icon` the tab shows the repository's own icon when it has one: the first image named `favicon.svg`, `favicon.ico`, `favicon.png`, `icon.svg` or `icon.png` at the repository root or in `public/`, `static/`, `assets/`, `app/`, `src/`, `src/app/` or `web/`
- remotes: map (named remotes)
- remotes.<name>.provider: enum (jira|github)
- remotes.<name>.project: string (Jira project key)
- remotes.<name>.repo: string (GitHub owner/repo)
- remotes.<name>.filter: string (JQL or GitHub qualifiers; for Jira it replaces the default search `project = "<key>"`)
- remotes.<name>.push_tags: string[] (push only tasks with one of these tags; empty pushes every task)
- remotes.<name>.auth_profile: string (home profile name)
- remotes.<name>.mapping: map (local field name -> mapping)
- remotes.<name>.mapping.<field>.field: string (remote field name)
- remotes.<name>.mapping.<field>.values: map (local value -> remote value)
- remotes.<name>.mapping.<field>.set: string (force remote value)
- remotes.<name>.mapping.<field>.default: string (apply when local value is empty)
- remotes.<name>.mapping.<field>.add: string[] (append for list fields like tags/labels)
- remotes.<name>.mapping.<field>.when_empty: enum (skip|clear)
- Note: mapped local values for `status`, `priority`, and `type` are validated against the target project's `issue.states`/`issue.priorities`/`issue.types`. A remote value that maps to a local value outside those sets fails for that issue (recorded as a sync warning/failed entry listing the valid values) instead of being persisted silently — configure the project enums or extend the mapping values accordingly.
- auth_profiles: map (home config only; ignored in project configs)
- auth_profiles.<name>.provider: enum (jira|github)
- auth_profiles.<name>.method: string (basic|token|bearer|pat; default basic for Jira, token for GitHub)
- auth_profiles.<name>.token_env: string (env var name or literal token)
- auth_profiles.<name>.email_env: string (env var name or literal email)
- auth_profiles.<name>.base_url: string (Jira site URL)
- auth_profiles.<name>.api_url: string (API address override, such as GitHub Enterprise; GitHub defaults to https://api.github.com)

## Home and Project keys
Home/global/project schemas are not identical. Project values override inherited fields for that project; `project.name` is an optional label, not the folder identifier. `server.port`, `server.public_url`, `server.serve`, `server.trusted_services`, `default.project`, sprint defaults, `web_ui_path`, `repos` and `ui.*` (except `ui.custom_fields_from`) are global-only; the listed project automation flags can be overridden. See [config scope](./config.md) before copying fields between files.

Auth profiles are home-only: `auth_profiles` is ignored in project configs (secrets never live in the repo). Remotes can be configured globally or per-project; project remotes override/extend global remotes.

Project configs can also override any automation toggle inherited from global defaults. Supported keys: `auto.populate_members`, `auto.set_reporter`, `auto.reciprocal_relationships`, `auto.link_mentions`, `auto.assign_on_status`, `auto.codeowners_assign`, `auto.tags_from_path`, `auto.branch_infer_type`, `auto.branch_infer_status`, `auto.branch_infer_priority`, `auto.identity`, and `auto.identity_git`.

> Legacy: `issue.categories` is no longer read, and a canonical rewrite drops it. Model these labels with `custom_fields` (the dotted alias `custom.fields` remains accepted).

## Examples

These are three separate files, not one YAML document with duplicate keys. Spaces, not tabs, are required for indentation.

```yaml
# ~/.lotar (home config)
default:
  project: DEMO
```

```yaml
# .tasks/config.yml (global)
issue:
  states: [Todo, InProgress, NeedsReview, Done]
  priorities: [Low, Medium, High]
scan:
  signal_words: [TODO, FIXME]
  ticket_patterns: ["[A-Z]{2,}-\\d+"]
  enable_ticket_words: true
  enable_mentions: true

attachments:
  # Relative paths resolve under the tasks directory
  dir: "@attachments"
  # 0 disables uploads, -1 is unlimited, positive values are MiB
  max_upload_mb: 10

# Web UI look for everyone using this repository
ui:
  theme: terminal:green
  name: Acme Shop
  # Paths relative to the repository root
  logo: assets/logo.svg
  logo_dark: assets/logo-dark.svg
  icon: assets/app-icon.svg
  # Your own skin (theme variables only); pick it with theme: custom
  # theme_file: assets/lotar-theme.css

sync:
  reports_dir: "@reports"
  write_reports: true

agent:
  context_enabled: false
  instructions: "Follow the project's checked-in development guidance."
  worktree:
    enabled: true
    branch_prefix: "agent/"

# Automation rules live in a separate file:
# - Global: .tasks/automation.yml
# - Project: .tasks/<PROJECT>/automation.yml
# - Home: ~/.lotar.automation.yml

agents:
  myclaude: claude
  copilot-default:
    runner: copilot
  codex-default:
    runner: codex
```

```yaml
# .tasks/DEMO/config.yml (project)
project:
  name: Demo Service
issue:
  types: [Feature, Bug, Chore]
attachments:
  max_upload_mb: 25
scan:
  enable_mentions: false
auto:
  identity: true
  identity_git: true
  assign_on_status: true
default:
  tags: [oncall, sev]

remotes:
  jira-home:
    provider: jira
    project: DEMO
    auth_profile: jira.default
    mapping:
      title: summary
      status:
        field: status
        values:
          Todo: to-do
          Done: done
```

The remote example is configuration only. Before a real sync, configure its home auth profile as documented in [Sync](./sync.md); validation of YAML is not a credential or connectivity check.

## Duration and JSON Recipes

```bash
# Preview before persisting global sprint defaults
lotar config set sprints_defaults_length 2w --global --dry-run
lotar config set sprints_defaults_overdue_after 12h --global --dry-run
lotar config show --full --format=json | jq '.config.sprint_defaults'

# Read configured labels, including built-in values omitted from a partial show
lotar config show --project=DEMO --full --format=json | jq -r '.config.issue_priorities[]'
```

Nested YAML paths are not all exposed as dotted CLI mutation aliases: the sprint recipes deliberately use the shipped flat setter names. `config set`, its dry run, REST and MCP reject a sprint default duration outside that grammar (for example `not-a-duration`, `12h` as a length, `0w`, or more than ten years) without writing, and `--force` does not bypass it; an empty value clears the default. A malformed value already saved in a config file is still loaded so unrelated commands keep working: `lotar config validate` reports it as a warning, and sprint status treats an unusable length as unknown. A malformed duration in an environment variable (`LOTAR_SPRINTS_DEFAULT_LENGTH`, `LOTAR_SPRINTS_DEFAULT_OVERDUE_AFTER`) is ignored with a warning. Explicit sprint `--length`/`--overdue-after` values are not validated by this check. Use [sprint](./sprints.md) for length/grace inputs and [automation](./automation.md) for its separately validated cooldown grammar.

## Validation
- Values are checked against allowed enums.
- A key lotar doesn't read has no effect: every command loads the config without it and without a message, so a config written for a newer lotar still works. [`lotar config validate`](./config.md#validate) and [`lotar verify`](./verify.md) warn about each one, with its full path and the key it may stand for (`auto.identitiy`: `did you mean 'auto.identity'?`). A key set in the wrong file, such as `server.port` in a project config, gets a warning that it is global only (or project only).
- If `scan.ticket_patterns` include invalid regex or overlapping patterns, validation will report errors/warnings.
