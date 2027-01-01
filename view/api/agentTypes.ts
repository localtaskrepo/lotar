// Agent job DTO shapes aligned with crates/lotar-agent/src/api_types.rs

/** Inline instructions text, or a file reference; null/absent = built-in. */
export type AgentInstructionsValue = string | { file: string } | null | undefined

export interface AgentWorktreeConfig {
    enabled: boolean
    dir?: string | null
    /** Folder for the worktrees' build output: `target/` links to `<build_root>/<repo>/<ticket>` (DEV-762). */
    build_root?: string | null
    branch_prefix: string
    max_parallel_jobs?: number | null
    cleanup_on_done?: boolean
    cleanup_on_failure?: boolean
    cleanup_on_cancel?: boolean
    cleanup_delete_branches?: boolean
    /** Git-ignored files don't block cleanup (default true). */
    cleanup_ignored_files?: boolean
    /** Paths in the worktree deleted when a job ends, if git ignores them (build output). */
    cleanup_paths?: string[]
    /** Command, program first, run in a ticket's worktrees when a job leaves it waiting (DEV-712). */
    waiting_run?: string[]
}

/** `agent.memory_gate` (DEV-623, DEV-978, global only): new jobs wait while the machine is short of memory or its CPU load is high. */
export interface AgentMemoryGateConfig {
    /** Unset: on on macOS, off elsewhere. */
    enabled?: boolean
    max_swap_percent: number
    /** Free memory in percent under which macOS pressure warn holds (DEV-1416). */
    warn_min_free_percent: number
    /** 5-minute load average per CPU core over which new jobs wait; 0: off. */
    max_load_per_core: number
    settle_seconds: number
}

/** `agent.disk_gate` (DEV-837, global only): new worktree jobs wait while free disk is under the floor. */
export interface AgentDiskGateConfig {
    /** 0: off. */
    min_free_gb: number
    idle_hours: number
    /** Free GB under which idle builds are removed without holding jobs (DEV-1083); 0 or under the floor: the floor. */
    clean_below_gb: number
}

/** `agent.stall` (DEV-1479, global only): when the queue counts as stalled. */
export interface AgentStallConfig {
    /** Fewer running jobs than this while work could start is a stall; 0: off. */
    running: number
    minutes: number
}

/** `agent.provider_gate` (DEV-987, global only): paces each provider's jobs. */
export interface AgentProviderGateConfig {
    /** Jobs on one provider at once, machine-wide; 0: off. */
    max_parallel_jobs: number
    /** A fresh usage reading at or over this percent holds the provider; 0: off. */
    max_used_percent: number
    /** Within this many hours of a window's reset only 100% or a rejection holds the provider (DEV-1403); 0: the reserve always holds. */
    reserve_window_hours: number
}

/** `agent.provider_health` (DEV-1382): when failing jobs hold a provider. */
export interface AgentProviderHealthConfig {
    /** Failures within `window` that hold the provider; 0: off. */
    failures: number
    /** Minutes a failure counts. */
    window: number
    /** Minutes the first hold lasts. */
    hold: number
}

/** `agent.planner.<provider>` (DEV-1457): the budget planner's entry. */
export interface AgentPlannerConfig {
    /** The tickets it may start, as a search. */
    eligible: string
    /** How it starts a ticket; at least one is set. */
    start: { tag?: string; assign?: string }
    /** Percent of the window kept unspent. */
    reserve: number
    window: string
    /** Searches whose tickets start first. */
    first?: string[]
    dollars_per_percent?: number
}

/** `agent.hosts.<name>` (DEV-901, the user's home config only): a second machine T3 jobs run on over ssh. */
export interface AgentHostConfig {
    ssh: string
    t3_environment: string
    max_jobs: number
    /** `HH:MM-HH:MM` in `timezone`; unset: always. */
    hours?: string | null
    timezone?: string | null
    /** Shell command that wakes the host. */
    wake?: string | null
    /** Repositories whose jobs may run there (DEV-977), as paths; unset: any. */
    repos?: string[]
    /** Text added to the prompt of the host's agents (DEV-1515). */
    note?: string | null
}

/** `agent.job_limits` (DEV-2516): what an agent job may change. */
export interface AgentJobLimitsConfig {
    enabled: boolean
    /** Tags a job neither sets nor removes. */
    tags?: string[]
    /** Ticket fields a job doesn't change. */
    fields: string[]
    /** What the jobs of a profile may do beyond that. */
    allow?: Record<string, ('tickets' | 'tags' | 'fields' | 'agents' | 'workspace')[]>
}

/** `agent.job_history` (DEV-693, global only): how long job logs are kept. */
export interface AgentJobHistoryConfig {
    keep_days: number
    /** 0: no size limit. */
    max_mb: number
}

/** `agent.merge` (DEV-605): lotar merges a merge job's branch itself; absent = the merge agent merges. */
export interface AgentMergeConfig {
    checks?: string[]
    install?: string | null
    push?: boolean
    finding_check?: string | null
    ci?: AgentMergeCiConfig | null
    /** The cores of the machine's check lock the checks take (DEV-1078); absent: all of them. */
    check_cores?: number | null
    /** The most waiting tickets that share one run of the checks on this machine (DEV-2243); absent: 8, 1: none. */
    group_size?: number | null
}

/** `agent.merge.ci` (DEV-1079): the merge's checks run on GitHub Actions from a temporary `merge/<ticket>` branch. */
export interface AgentMergeCiConfig {
    workflow: string
    /** The checks of `checks` the workflow runs; empty: all. */
    covers?: string[]
    /** Default 120. */
    timeout_minutes?: number | null
    /** Default `gh`. */
    gh?: string | null
}

/** A name in `agent.models`: one model ID, or one per runner with `default` for the others. */
export type AgentModelName = string | Record<string, string>

export interface AgentJob {
    id: string
    ticket_id: string
    project?: string
    runner: string
    agent?: string | null
    status: string
    created_at: string
    /** When the job was queued, for a job that waited in the queue (DEV-882). */
    queued_at?: string | null
    /** Last recorded activity before the job's LoTaR owner was found dead. */
    orphaned_since?: string
    /** When the job's inactivity timeout fired. */
    stalled_since?: string
    started_at?: string | null
    finished_at?: string | null
    exit_code?: number | null
    last_message?: string | null
    /** When the agent reported last_message: its last progress, reply or tool start or failure (DEV-1362) */
    last_message_at?: string | null
    summary?: string | null
    session_id?: string | null
    worktree_path?: string | null
    worktree_branch?: string | null
    /** Model the run was asked to use, when one was set. */
    model?: string | null
    /** Reasoning effort the run was asked to use, when one was set. */
    effort?: string | null
    /** What the job used, as its agent reports it. */
    usage?: AgentJobUsage | null
    /** The agent's permission request that waits for an answer (profile `on_permission: ask`). */
    question?: AgentJobQuestion | null
    /** The agent host (`agent.hosts`) the job runs or ran on; missing: this machine. */
    host?: string
}

/** A permission request of a job's agent, waiting for an answer. */
export interface AgentJobQuestion {
    request: string
    title: string
    options: AgentJobQuestionOption[]
}

export interface AgentJobQuestionOption {
    id: string
    name: string
    /** allow_once, allow_always, reject_once or reject_always. */
    kind: string
}

/** Usage an agent reports for a job; missing values were not reported. */
export interface AgentJobUsage {
    /** All input tokens, including cached ones. */
    input_tokens?: number
    cached_input_tokens?: number
    cache_write_tokens?: number
    provider?: string
    list_price_cost_usd?: number
    output_tokens?: number
    cost_usd?: number
    turns?: number
    premium_requests?: number
    lines_added?: number
    lines_removed?: number
    /** Tokens in the agent's context window, as it last reported. */
    context_used?: number
    /** The context window's size, as the agent last reported. */
    context_size?: number
}

/** Agent jobs summed from the usage history (DEV-1293): a group's or the whole report's totals. */
export interface AgentUsageTotals {
    jobs: number
    completed: number
    failed: number
    cancelled: number
    /** Paused jobs, for any reason; `usage_limit_pauses` of them on a provider's usage limit. */
    paused: number
    usage_limit_pauses: number
    /** Jobs lotar marked stalled (no output for `stall_timeout_seconds`). */
    stalled: number
    /** Jobs that took over a T3 Code thread that ran again without a job. */
    takeovers: number
    review_jobs: number
    fix_jobs: number
    merge_jobs: number
    /** Fix jobs that ended after a review of the same ticket: its review → fix rounds (a ticket's first fix job is often its implementation). */
    rework_jobs: number
    /** Distinct tickets. */
    tickets: number
    /** Jobs where an agent ran: they reported a turn, tokens or a cost. A merge that needed no agent counts in `jobs` only. */
    agent_jobs: number
    /** Jobs that reported token counts: the token sums cover only these. */
    metered_jobs: number
    /** All input tokens, including cached ones and cache writes. */
    input_tokens: number
    cached_input_tokens: number
    cache_write_tokens: number
    output_tokens: number
    turns: number
    /** USD as the agents reported it, of the `reported_cost_jobs` that reported one. */
    cost_usd: number
    reported_cost_jobs: number
    /** USD at the configured list prices, of the `priced_jobs` that had one: today's prices from the job's tokens, else the price saved when the job ended. */
    list_price_cost_usd: number
    priced_jobs: number
    /** Seconds jobs waited in the queue and ran. */
    queued_secs: number
    running_secs: number
}

/** One group of an agent usage report; `split` is the second grouping's value when one was asked. */
export interface AgentUsageRow extends AgentUsageTotals {
    key: string
    /** The name of a sprint or release key: the sprint's label or "Sprint 3", the release's version. */
    label?: string
    split?: string
    /** The name of a sprint or release split. */
    split_label?: string
}

export type AgentUsageDimension =
    | 'day'
    | 'week'
    | 'project'
    | 'ticket'
    | 'profile'
    | 'kind'
    | 'runner'
    | 'provider'
    | 'model'
    | 'outcome'
    | 'sprint'
    | 'release'

/** `GET /api/agent-usage`. */
export interface AgentUsageReport {
    group: AgentUsageDimension
    split?: AgentUsageDimension
    totals: AgentUsageTotals
    rows: AgentUsageRow[]
}

export interface AgentUsageQuery {
    group?: AgentUsageDimension
    split?: AgentUsageDimension
    project?: string
    ticket?: string
    /** RFC 3339 time or a day (YYYY-MM-DD). */
    since?: string
    /** RFC 3339 time or a day; a day counts in full. */
    until?: string
}

export interface AgentJobCreateRequest {
    ticket_id: string
    prompt: string
    runner?: string
    agent?: string
    /** Overrides the profile's model for this run. */
    model?: string
    /** Overrides the profile's reasoning effort for this run. */
    effort?: string
    /** Overrides the profile's provider for this run (t3 runner). */
    provider?: string
    /** `continue` runs the job as the next turn of the ticket's last T3 Code thread; `fresh` starts a new thread on its branch when that holds unmerged work. */
    session?: 'new' | 'continue' | 'fresh'
    /** Overrides the profile's thread_name for this run (t3 runner): the thread's title, with the ticket's `${{...}}` templates filled in when the job starts. */
    thread_name?: string
}

export interface AgentJobCreateResponse {
    job: AgentJob
}

export interface AgentJobStatusResponse {
    job: AgentJob
}

export interface AgentQueueStats {
    running: number
    queued: number
    max_parallel?: number | null
}

export interface AgentQueuedTicket {
    ticket_id: string
    project?: string
    /** Agent profile; empty for a bare runner */
    agent: string
    runner?: string | null
    queued_at: string
    attempts: number
    not_before?: string | null
    /** release, merge, review, fix, another profile's name, or run for a bare runner (DEV-786) */
    kind: string
    /** The ticket's priority when the entry was queued (DEV-786) */
    priority?: string | null
    /** Moved by hand, or a paused job's retry: it keeps its place (DEV-786) */
    pinned: boolean
    /** Moved to the front of this machine: it takes the next free place before other folders' jobs (DEV-2143) */
    machine?: boolean
    /** A worker is starting its job: it can't be moved (DEV-786) */
    starting: boolean
    /** What the ticket waits for: a free slot, its ticket's running job, memory, a paused queue, a worker */
    waits_for: string
    /** A queue pause or a usage limit's reset holds the entry back; the pause tries again or the limit resets then (DEV-1362) */
    held_until?: string | null
    /** The provider its job would run on: the entry's own, else its profile's, else its runner; the usage fallback's when avoid_author keeps the job off its profile's (DEV-1362, DEV-1843) */
    provider?: string | null
    /** The model its job would run: the entry's own, else its profile's; the usage fallback's when avoid_author moves the job there (DEV-1362, DEV-1843) */
    model?: string | null
}

export interface AgentParkedTicket {
    ticket_id: string
    project?: string
    agent: string
    parked_at: string
    status?: string | null
}

export interface AgentProviderHold {
    provider: string
    /** The quota function the hold applies to (DEV-1010); unset: every job on the provider */
    function?: string
    /** Why the provider or function is held, as the hold was set */
    reason?: string
    since: string
    until: string
}

export interface AgentProviderHoldRequest {
    provider: string
    until: string
    /** Hold only the jobs of this quota function (DEV-1010) */
    function?: string
    reason?: string
}

export type AgentProviderHoldsRequest = AgentProviderHoldRequest | { holds: AgentProviderHoldRequest[] }

export interface AgentMemoryHold {
    reason: string
    since: string
}

/** An open pause of the agent queue (DEV-604): `usage` ones are also in `provider_holds` */
export interface AgentQueuePause {
    reason: 'signing' | 'disk' | 'auth' | 'network' | 'runner' | 'usage'
    provider?: string
    /** The runner of a `runner` pause (DEV-1871) */
    runner?: string
    function?: string
    message: string
    since: string
    /** When one held job tries again; a usage hold's deadline */
    next_try_at: string
    job_id?: string
    ticket_id?: string
}

/** A running job the load supervisor paused (DEV-1241) */
export interface AgentLoadPaused {
    job_id: string
    ticket_id: string
    since: string
    why: string
}

/** How many jobs the load supervisor lets this machine run now (DEV-1233) */
export interface AgentLoadAllowance {
    jobs: number
    why: string
    adjusted_at: string
    overloaded_since?: string
}

/** The machine's check lock while a run holds it (DEV-1076) */
export interface AgentCheckLock {
    /** What runs, where and since when; after a minute, how long it held it */
    held_by: string
    next?: string
}

export interface AgentQueueOverview {
    provider_holds?: AgentProviderHold[]
    memory_hold?: AgentMemoryHold
    /** The memory reading failed: the queue doesn't wait for memory or CPU (DEV-1326) */
    memory_error?: string
    disk_hold?: AgentMemoryHold
    pauses?: AgentQueuePause[]
    /** The server's own folder only: the load supervisor and check lock are the machine's (DEV-1326) */
    load_paused?: AgentLoadPaused[]
    load_allowance?: AgentLoadAllowance
    check_lock?: AgentCheckLock
    worker_state: 'active' | 'stopped' | 'idle'
    reason?: string | null
    /** In start order: priority, kind, arrival; moved entries keep their place (DEV-786) */
    pending: AgentQueuedTicket[]
    waiting_for_prerequisites: AgentParkedTicket[]
}

/** GET /api/status (DEV-881): this instance's jobs, queue and waiting tickets; every link absolute */
export interface StatusFeed {
    version: number
    instance: { name: string; url: string }
    generated_at: string
    running: StatusRunningJob[]
    queue: StatusQueue
    waiting: StatusWaitingTicket[]
    /** DEV-1480: tickets in a status their project's `issue.waiting_states` lists, by assignee, unassigned under `""`; assignees with none are left out, empty when no list is set. */
    waiting_count: Record<string, number>
    jobs_24h: StatusJobActivity
    hosts: StatusAgentHost[]
    /** This machine's gates that hold new jobs (DEV-1477). */
    machine: StatusMachine
    /** Each provider with running jobs, recent failures or a failure hold on this machine (version 5, DEV-1595). */
    providers: StatusProvider[]
    questions_24h: Record<string, number>
    /** The agent queues' stall, once it lasted `agent.stall.minutes` (version 3, DEV-1479). */
    stall: QueueStall | null
    /** Runaway agent work (DEV-1478): looping profiles, then tickets with many jobs */
    odd: StatusOdd[]
}

/** A stall of the agent queues (DEV-1479): work that could start waits while fewer jobs run than `threshold`. */
export interface QueueStall {
    since: string
    minutes: number
    running: number
    threshold: number
    queued: number
    waits: { waits_for: string; count: number }[]
    holds: { provider: string; until: string }[]
    checked_at: string
}

export interface StatusOdd {
    kind: 'profile_loop' | 'ticket_jobs'
    profile?: string
    ticket_id?: string
    /** Runs in the last hour (profile_loop), jobs in 24 h (ticket_jobs) */
    count: number
    /** Usual runs per hour over the 23 hours before (profile_loop) */
    usual?: number
    text: string
    /** The Agents page filtered to the profile or ticket */
    url: string
}

export interface StatusJobActivity {
    profiles: Record<string, StatusJobProfile>
    runs_by_ticket: Record<string, number>
    failed_jobs: StatusFailedJob[]
}

export interface StatusJobProfile {
    finished: number
    failed: number
    cancelled: number
    cost_usd: number
    /** 24 one-hour buckets ending at generated_at, most recent first */
    runs_per_hour: number[]
}

export interface StatusFailedJob {
    ticket_id: string
    profile: string
    finished_at: string
    job_url: string
}

export interface StatusAgentHost {
    name: string
    hours: string | null
    timezone: string | null
    /** It has a `wake` command: switched on only when needed, so being off is normal (DEV-2575). */
    on_demand: boolean
    within_hours: boolean
    reachable: boolean | null
    /** When the server last found the host ready; absent when it hasn't since it started (DEV-1477). */
    last_seen_at?: string
    running_job_ids: string[]
}

/** This machine's gates (DEV-1477): each reading against the limit that holds new jobs here. */
export interface StatusMachine {
    /** The 1-minute load average against `max_load_per_core` times the cores. */
    load: StatusGate
    /** Free memory in percent of RAM against `warn_min_free_percent`. */
    memory: StatusGate
    /** Free GB on the fullest job worktree or build root volume against `min_free_gb`. */
    disk: StatusGate
    /** How many jobs the load supervisor lets this machine run now; absent while it doesn't read the load. */
    allowance?: AgentLoadAllowance
    /** Swap in use in percent against `max_swap_percent`; absent without swap or with the gate off (DEV-1595). */
    swap_percent?: number
    /** The 5-minute load average per core against `max_load_per_core`; absent while the load isn't read (DEV-1595). */
    load_per_core?: number
}

/** One provider on this machine (DEV-1595). */
export interface StatusProvider {
    provider: string
    /** Its jobs that count toward `max_parallel_jobs`: not those on an agent host. */
    running: number
    /** Its failures within `agent.provider_health.window`, not yet counted into a hold. */
    failures: number
    /** When its failure hold ends; absent while it isn't held for failures. */
    held_until?: string
}

export interface StatusGate {
    /** False while the gate is switched off. */
    enabled: boolean
    /** The reading; absent when off or unknown. */
    value?: number
    /** The limit the reading is held against; absent when off. */
    limit?: number
    holds: boolean
    /** More of the reading: CPU use, swap, or why it holds. */
    detail?: string
    /** Why the reading failed. */
    error?: string
}

export interface StatusRunningJob {
    job_id: string
    ticket_id: string
    title: string
    profile: string
    runner: string
    started_at: string
    /** Since when the agent's session has been starting; absent once it runs. */
    starting_since?: string
    job_url: string
    ticket_url: string
}

export interface StatusQueue {
    count: number
    held: boolean
    held_reason?: string | null
    entries: StatusQueueEntry[]
}

export interface StatusQueueEntry {
    ticket_id: string
    profile: string
    queued_at: string
    waits_for: string
    ticket_url: string
}

export interface StatusWaitingTicket {
    ticket_id: string
    title: string
    /** The configured waiting or blocked status it is in. */
    status: string
    assignee?: string | null
    since: string
    ticket_url: string
}

export type AgentQueueMove = 'first' | 'machine' | 'up' | 'down' | 'last'

export interface AgentQueueMoveRequest {
    ticket_id: string
    /** The entry's profile, needed when the ticket is queued for several */
    agent?: string | null
    to: AgentQueueMove
}

export interface AgentQueueMoveResponse {
    entry: AgentQueuedTicket
    /** The entry's place in the start order, from 1 */
    position: number
    total: number
    /** The queue after the move, as GET /api/jobs lists it */
    queue: AgentQueueOverview
}

export interface AgentFolderQueue {
    queue_stats: AgentQueueStats
    queue: AgentQueueOverview
}

/** One provider window's newest usage reading, as `lotar usage` lists it (DEV-862, DEV-1475). */
export interface ProviderUsageReading {
    /** `claude`, `codex`, `antigravity`, `antigravity-3p` or the runner's name. */
    provider: string
    /** The login (`CLAUDE_CONFIG_DIR` or `CODEX_HOME`); null for the default one. */
    account: string | null
    /** `five_hour`, `seven_day`, …; null when a paused job's text names none. */
    window: string | null
    /** `allowed`, `allowed_warning` or `rejected`. */
    status: string
    /** How much of the window is used, 0 to 100; null when only the status is known. */
    used_percent: number | null
    /** RFC 3339 UTC time when the window resets. */
    resets_at: string | null
    /** RFC 3339 UTC time when lotar got the reading. */
    read_at: string
    /** The job whose agent reported it. */
    job_id: string | null
}

/** `GET /api/usage` (DEV-1475): each provider window's newest reading. A `usage_changed` SSE event makes it stale. */
export interface ProviderUsageResponse {
    readings: ProviderUsageReading[]
}

/** The `agent_queue_changed` SSE event (DEV-1005): a served folder's queue changed, so the `GET /api/jobs` snapshot is stale. */
export interface AgentQueueChangedEvent {
    /** The queue's key in `GET /api/jobs` `queues`: `.` for the server's own folder. */
    repo: string
}

/** The agent job features of this build. */
export interface AgentCapabilities {
    /** Whether this server runs agent jobs at all. */
    enabled: boolean
    /** The runners a profile can name and this build can run (`t3` only with the T3 Code runner built in). */
    runners: string[]
    /** Each of `runners` as people know it, such as `Claude Code` for `claude`. */
    runner_labels: Record<string, string>
    /** The reasoning efforts a profile can name, lowest first. */
    efforts: string[]
    /** The kinds of jobs lotar tells apart by the profile's name, in the queue's order. */
    kinds: AgentKindInfo[]
    /** What can hold the queue's work back, as the queue calls it. */
    holds: AgentHoldLabel[]
    /** Optional agent features of this build: `holds`, `hosts`, `t3`, `transcript`. */
    features: string[]
}

export interface AgentJobListResponse {
    jobs: AgentJob[]
    queue_stats?: AgentQueueStats | null
    /** The agent queue of every process (DEV-771) */
    queue?: AgentQueueOverview | null
    /** Per-repository snapshots in hub mode. "." is the server's own queue. */
    queues?: Record<string, AgentFolderQueue>
    /** The agent queues' stall, as `/api/status` reports it; absent when there is none (DEV-1479). */
    stall?: QueueStall
    /** Jobs per status among those the filters match, before paging; only with `limit` (DEV-1325). */
    status_counts?: Record<string, number>
    /** The `before` cursor of the next page; absent on the last one. */
    next_before?: string
    /** Every agent profile that ran a job, to filter by; only with `limit`. */
    agents?: string[]
    /** Every project of a job (its own, else its ticket's prefix), to filter by; only with `limit` (DEV-1360). */
    projects?: string[]
    /** Every provider of a job (its usage's provider, else its runner), to filter by; only with `limit` (DEV-1360). */
    providers?: string[]
    /** Every model a job was asked to use, to filter by; only with `limit` (DEV-1360). */
    models?: string[]
    /** Title, status and assignee of the listed and queued jobs' tickets; with `tickets=true`. */
    tickets?: Record<string, AgentJobTicket>
    /** The T3 Code link each listed t3 job's log records, by job ID; with `threads=true` (DEV-1360). */
    thread_links?: Record<string, string>
}

/** Query of `GET /api/jobs`. Without `limit` it lists every job (DEV-1325). */
export interface AgentJobListQuery {
    /** One status or several, comma-separated. */
    status?: string
    ticket_id?: string
    /** With `ticket_id`: also the jobs of its children and theirs, the ticket trace (DEV-1360). */
    children?: boolean
    /** Only the jobs of this project's tickets. */
    project?: string
    /** Only the jobs of this provider: the usage's provider, else the runner. */
    provider?: string
    /** Only the jobs asked to use this model. */
    model?: string
    /** Only jobs created at or after this RFC 3339 time. */
    since?: string
    /** Add `thread_links`: the T3 Code link of each listed t3 job. */
    threads?: boolean
    /** Only running and queued jobs. */
    active?: boolean
    /** Agent profile name, with or without the leading `@`. */
    agent?: string
    /** Text in the ticket id or title, agent, runner, summary or last message. */
    q?: string
    /** Jobs per page; 0 reads only the queue. */
    limit?: number
    /** `next_before` of the previous page. */
    before?: string
    /** `failed_first`: failed and cancelled jobs first, each group newest first (DEV-1327); `oldest_first`: a
     * ticket trace's order, `before` then reads the newer jobs (DEV-1360). */
    order?: 'newest' | 'failed_first' | 'oldest_first'
    /** Add the tickets' titles and statuses. */
    tickets?: boolean
}

export interface AgentJobTicket {
    title: string
    status: string
    assignee?: string
}

export interface AgentJobCancelRequest {
    id: string
}

export interface AgentJobCancelResponse {
    cancelled: boolean
    job?: AgentJob | null
}

export interface AgentJobCancelAllResponse {
    cancelled: number
    jobs: AgentJob[]
}

/** One tool call of a job: an `agent_job_tool` entry at its start (`running`) and one at its end, same `id`. */
export interface AgentJobTool {
    id: string
    /** ACP tool kind: execute, read, edit, search, fetch, think, other, … */
    kind?: string
    title: string
    status: 'running' | 'completed' | 'failed'
    /** The input for people: the command, the path, the query. */
    input?: string
    /** The tool's arguments as JSON, cut at 1 KB; end entry only. */
    raw_input?: string
    paths?: string[]
    /** Text output, ANSI codes removed, cut at 4 KB. */
    output?: string
    /** The output's full size in bytes, only when `output` was cut. */
    output_bytes?: number
    started_at?: string
    finished_at?: string
}

/** One step of an agent's plan (its to-do list), on an `agent_job_plan` entry (DEV-774). */
export interface AgentJobPlanEntry {
    content: string
    /** pending, in_progress or completed. */
    status: string
    /** high, medium or low; empty when the agent gives none. */
    priority: string
}

export interface AgentJobLogEntry {
    kind: string
    /** Stable per-job identity: positive, starts at 1, strictly monotonic for the
     * job's lifetime, never reused after in-memory truncation. Identical to the
     * `sequence` on the corresponding SSE `agent_job_*` event. */
    sequence: number
    at: string
    /** Always sent; null when the entry has no text. */
    message: string | null
    /** The tool call of an `agent_job_tool` entry. */
    tool?: AgentJobTool | null
    /** The whole plan of an `agent_job_plan` entry; empty when the agent cleared it. */
    plan?: AgentJobPlanEntry[] | null
    /** The turn of an `agent_job_transcript` entry (DEV-909). */
    transcript?: AgentJobTranscriptRef | null
}

/** The turn a job sent to its harnessmux session, on an `agent_job_transcript` log entry (DEV-909). */
export interface AgentJobTranscriptRef {
    /** `harnessmux`. */
    source: string
    /** The harnessmux session name. */
    session: string
    /** The harnessmux agent the session runs. */
    agent: string
    /** The agent's own session id (ACP session id, T3 Code thread id). */
    agent_session?: string
    /** The turn number harnessmux gave the job's prompt. */
    turn: number
    /** The reference's format: 1. */
    format: number
    /** A T3 Code thread's link. */
    link?: string
}

/** `GET /api/jobs/transcript` (DEV-909). */
export interface AgentJobTranscriptResponse {
    transcript: AgentJobTranscript
}

/** The conversation of a job's turns, read from its harnessmux event log, a page at a time (DEV-909). */
export interface AgentJobTranscript {
    /** `expired`: the session's event log is gone; `unsupported`: no session named, another format, or no turn in the job. */
    state: 'ok' | 'expired' | 'unsupported'
    /** `reference`: the job log names the turns; `time_window`: an older log, the turns that started while the job ran. */
    source?: 'reference' | 'time_window'
    /** The harnessmux session name. */
    session?: string
    agent?: string
    /** The job's turns in the session. */
    turns?: number[]
    /** The session's turn count. */
    session_turns?: number
    /** The T3 Code thread's link of a t3 job. */
    link?: string
    /** Whether the turns hold tool calls: a t3 session written by harnessmux 0.2.0 has none. */
    tool_events: boolean
    /** The page, shaped like job log entries; `sequence` is the harnessmux `seq`. */
    events: AgentJobLogEntry[]
    /** The `after` for the next page; none on the last page. */
    next_after?: number
    /** Why the state isn't `ok`. */
    reason?: string
}

export interface AgentJobLogsResponse {
    job: AgentJob
    events: AgentJobLogEntry[]
}

/** `GET /api/jobs/t3-thread` (DEV-849). */
export interface AgentJobT3ThreadResponse {
    thread: AgentJobT3Thread
}

/** A t3 job's T3 Code thread and its state now: T3 Code's state, not the job's or the ticket's. */
export interface AgentJobT3Thread {
    thread_id?: string
    /** The thread's web link in T3 Code, as the job recorded it. */
    link?: string
    environment_id?: string
    state: 'running' | 'waiting' | 'finished' | 'failed' | 'stopped' | 'unknown' | 'unavailable'
    /** The thread's status as T3 Code names it; when a milestone gives the state, the settled run's outcome, or none for a question. */
    t3_status?: string
    /** Why the state is unavailable. */
    reason?: string
    /** When T3 Code last changed the thread; when a milestone gives the state, when lotar logged it. */
    updated_at?: string
    /** When lotar asked T3 Code. */
    checked_at: string
}

/** `GET /api/jobs/inputs` (DEV-767): `null` when the job's log has no record. */
export interface AgentJobInputsResponse {
    inputs: AgentJobRunInputs | null
}

/** The prompt and settings a job's run started with; env, MCP env and headers are names only. */
export interface AgentJobRunInputs {
    at: string
    /** The first turn's prompt, exactly as the agent got it. */
    prompt: string
    /** The prompt's parts in order, covering all of it. */
    sections: AgentJobPromptSection[]
    instructions_source: AgentJobInstructionsSource
    settings: AgentJobRunSettings
    /** Environment variable names the agent's process got. */
    env: string[]
}

export interface AgentJobPromptSection {
    heading: string
    /** Offset in Unicode code points. */
    start: number
    /** Length in Unicode code points. */
    length: number
}

export interface AgentJobInstructionsSource {
    base?: AgentJobInstructionsOrigin
    profile?: AgentJobInstructionsOrigin
}

export interface AgentJobInstructionsOrigin {
    /** `builtin`, `inline` or `file`. */
    kind: string
    path?: string
}

export interface AgentJobRunSettings {
    runner: string
    agent_profile?: string
    harness_agent?: string
    model?: string
    effort?: string
    provider?: string
    permissions?: string
    on_permission?: string
    rules: AgentJobRunRules
    options?: Record<string, string>
    add_dirs?: string[]
    mcp_servers?: AgentJobMcpServer[]
    cwd?: string
    title?: string
    command?: string
    args?: string[]
    session?: AgentJobRunSession
}

export interface AgentJobRunRules {
    deny_commands?: string[]
    allow_tools?: string[]
    deny_tools?: string[]
    confine_writes: boolean
}

export interface AgentJobMcpServer {
    name: string
    command?: string
    args?: string[]
    url?: string
    /** Names only. */
    env?: string[]
    /** Names only. */
    headers?: string[]
    tools?: string[]
}

export interface AgentJobRunSession {
    name: string
    /** `new`, `resumed` or `taken_over` (a takeover of a T3 Code thread that ran again). */
    mode: string
    /** The profile's `session`: `new`, `continue` or `fresh`. */
    configured?: string
}

export interface AgentJobMessageRequest {
    id: string
    message: string
}

export interface AgentJobAnswerRequest {
    id: string
    /** `AgentJob.question.request`. */
    request: string
    /** One of `AgentJob.question.options[].id`. */
    option: string
}

export interface AgentJobMessageResponse {
    accepted: boolean
    job: AgentJob
}

// Agent profiles
export interface AgentProfileInfo {
    name: string
    runner: string
    description?: string | null
    /** Model the profile asks its CLI for, when set: a name in `agent.models` resolved to its model ID. */
    model?: string | null
    /** The `agent.models` name the profile's `model` uses, when it uses one. */
    model_name?: string | null
    /** Where `model` came from when it is a name: `agent.models`, or the `LOTAR_MODEL_<NAME>` variable that overrides it. */
    model_source?: string | null
    /** Reasoning effort the profile asks for, when set. */
    effort?: string | null
    /** Provider the profile runs its model on (t3 runner), when set. */
    provider?: string | null
    /** `read-only`, `workspace` or `full`. */
    permissions: string
}

export interface AgentProfilesResponse {
    profiles: AgentProfileInfo[]
    /** Agent CLIs found on the server's PATH (claude, codex, copilot, gemini). */
    installed_runners: string[]
    /** Project the profiles were resolved for (the default project when none was asked for); null when no project resolves or the default project has no folder. */
    project: string | null
}

/** Body of `POST /api/agents/profiles`. */
export interface AgentProfileCreateRequest {
    name: string
    runner: string
    project?: string
    global?: boolean
    model?: string
    effort?: string
    /** T3 Code provider instance for the t3 runner, such as `claudeAgent`. */
    provider?: string
    permissions?: string
}

/** A kind of agent job, as a queue entry's `kind` names it. */
export interface AgentKindInfo {
    name: string
    /** Whether it finishes started work, so it starts ahead of other jobs of the same priority. */
    starts_first: boolean
}

/** The name of one reason the queue holds work back. */
export interface AgentHoldLabel {
    kind: 'memory' | 'memory-error' | 'disk' | 'load' | 'provider' | 'pause' | 'load-paused' | 'check-lock'
    label: string
    /** The same in the fewest words, for a narrow screen. */
    short_label: string
}

/**
 * A status/assignee change held back while an agent job runs on the ticket
 * (DEV-320): `/api/tasks/update` and `/api/tasks/status` answer it next to
 * `data` (unchanged), and the job's end applies it in place of the end
 * rules' `set`. An empty `assignee` clears the assignee.
 */
export interface JobOutcome {
    job_id: string
    status?: string
    assignee?: string
    /** Fields set back to the ticket's current value: their recorded change was dropped. */
    cleared?: ('status' | 'assignee')[]
    /** The rules the applied change fires don't set another assignee (DEV-1596). */
    keep_assignee?: boolean
}

/**
 * A queued job a status or assignee change took off the queue before it
 * started (DEV-1648), answered as `dropped_job` next to `data`. `job_id` is
 * left out for an entry of the queue file, which has no job yet.
 */
export interface DroppedJob {
    job_id?: string
    message: string
}
