// DTO shapes aligned with crates/lotar-core/src/api_types.rs and crates/lotar-agent/src/api_types.rs
export type TaskStatus = string
export type Priority = string
export type TaskType = string

export type RelationshipKind = 'dependency' | 'hierarchy' | 'related' | 'fixes' | 'duplicate'
export type RelationshipField = 'depends_on' | 'blocks' | 'related' | 'parent' | 'children' | 'fixes' | 'duplicate_of'
export interface RelationshipGraphRequest {
    project?: string
    task_id?: string
    depth?: number
    max_nodes?: number
    relationship_kinds?: RelationshipKind[]
    include_isolated?: boolean
    filters?: Record<string, string>
}
export type RelationshipTaskSummary = Pick<
    TaskDTO,
    | 'id'
    | 'title'
    | 'status'
    | 'task_state'
    | 'priority'
    | 'task_type'
    | 'reporter'
    | 'assignee'
    | 'effort'
    | 'tags'
    | 'sprints'
    | 'due_date'
    | 'created'
    | 'modified'
    | 'custom_fields'
>
export interface RelationshipNode {
    id: string
    title: string | null
    status: string | null
    project: string
    state: 'active' | 'external' | 'deleted' | 'missing' | 'ambiguous' | 'unreadable'
    is_done: boolean
    matches_filter: boolean
    task?: RelationshipTaskSummary
}
export interface RelationshipProvenance {
    task_id: string
    field: string
    value: string
}
export interface RelationshipEdge {
    source: string
    target: string
    kind: RelationshipKind
    provenance: RelationshipProvenance[]
}
export interface RelationshipIssue {
    id?: string
    code: string
    severity: string
    message: string
    tasks: string[]
    repairable: boolean
}
export interface RelationshipGraphResponse {
    nodes: RelationshipNode[]
    edges: RelationshipEdge[]
    issues: RelationshipIssue[]
    revision: string
    complete: boolean
    truncated: boolean
}
export interface RelationshipCheckResponse {
    issues: RelationshipIssue[]
    revision: string
    complete: boolean
}
/** A task in another repo's LoTaR (DEV-386): resolved fields, or why it is unresolved. */
export interface CrossRepoTask {
    reference: string
    title?: string
    status?: string
    done?: boolean
    url?: string
    unresolved?: string
}
export interface RelationshipMutationRequest {
    source: string
    target: string
    kind: RelationshipField
    operation: 'add' | 'remove' | 'change_kind'
    from_kind?: RelationshipField
    expected_current?: string
}
export interface RelationshipMutationResponse {
    changed: boolean
    changed_tasks: string[]
    revision: string
}
export interface RelationshipRepairRequest {
    project?: string
    issue_ids?: string[]
    apply?: boolean
    revision?: string
}
export interface RelationshipRepairResponse {
    applied: boolean
    changed_tasks: string[]
    revision: string
    issues: RelationshipIssue[]
}

export type TaskDueBucket = 'today' | 'soon' | 'later' | 'overdue'

/**
 * Server-computed runtime completion/due metadata (DEV-21). Populated by all
 * actual get/list/mutation/SSE task payloads using the actual root/project
 * policy and the server's local calendar day; never persisted in task YAML.
 * `due_bucket` is null for tasks without a due date and for terminal tasks
 * that are past due (only Overdue excludes done; a done task due today can
 * still be 'today').
 *
 * `done_states` embeds the ORDERED actual-root terminal policy that produced
 * `is_done`/`due_bucket`. Real payloads always include all four fields; the
 * field stays optional only so legacy test fixtures may omit metadata.
 * Homonymous project prefixes across storage roots can resolve DIFFERENT
 * policies, so the embedded set — not a config/show lookup by id prefix — is
 * authoritative for classifying THIS task.
 */
export interface TaskRuntimeState {
    done_states?: string[]
    is_done: boolean
    due_bucket: TaskDueBucket | null
    /** Server-local calendar day (YYYY-MM-DD) this state was computed for. */
    calendar_day: string
}

/**
 * A task. `GET /api/tasks/get`, SSE payloads and mutation responses send all
 * of it; `GET /api/tasks/list` rows (DEV-692, `TaskListRow` in
 * crates/lotar-core/src/api_types.rs) leave out `description`, `comments`
 * and `history` (unless `include=history`) and carry the summary fields
 * instead. The task store holds both kinds; see {@link isListRow}.
 */
export interface TaskDTO {
    id: string
    /** The task's web link `<server.public_url>/task/<ID>`; absent while no public URL is set. */
    url?: string
    title: string
    status: TaskStatus
    priority: Priority
    task_type: TaskType
    reporter?: string | null
    assignee?: string | null
    created: string
    modified: string
    /**
     * DEV-92 soft-deletion tombstone timestamp (RFC3339). Absent while the
     * task is active; set when the task is in the trash. Soft delete and
     * restore do NOT change `modified` — presence/absence of this field is
     * the deletion lifecycle signal, never modified ordering.
     */
    deleted_at?: string | null
    /** DEV-4: the task is in its project's @archive folder and read-only. */
    archived?: boolean
    /** DEV-183: earlier IDs of a task moved between projects, oldest first. */
    moved_from?: string[]
    /** Optional runtime completion metadata; may be omitted in test fixtures. */
    task_state?: TaskRuntimeState
    due_date?: string | null
    effort?: string | null
    subtitle?: string | null
    description?: string | null
    tags: string[]
    relationships: TaskRelationships
    /** Absent in list rows (DEV-692). */
    comments?: TaskComment[]
    references: ReferenceEntry[]
    /** Acceptance criteria entries; omitted when empty. */
    acceptance_criteria?: string[]
    sprints: number[]
    sprint_order?: Record<number, number>
    /** Releases the task belongs to (DEV-393); a task can be in several. */
    releases: number[]
    /** Absent in list rows unless the list asked for `include=history` (DEV-692). */
    history?: TaskHistoryEntry[]
    custom_fields: Record<string, unknown>
    /**
     * Its children with their status and how many are finished (DEV-1061);
     * absent without readable children.
     */
    child_progress?: ChildProgress
    /** List rows only (DEV-692): number of comments. */
    comment_count?: number
    /** List rows only (DEV-692): number of history entries. */
    history_count?: number
    /** List rows only (DEV-692): the newest question no answer points to. */
    open_question?: TaskComment
    /**
     * List rows only (DEV-692): when the task entered its current status —
     * the latest change into it, else `created` when its status never
     * changed, else the latest status change.
     */
    status_since?: string
    /**
     * List rows with `include=history` only: when and by whom each comment
     * was written (comments record no history entry, DEV-1035).
     */
    comment_activity?: CommentActivity[]
}

/** A comment's time and author, without its text (DEV-1035). */
export interface CommentActivity {
    date: string
    author?: string
}

/**
 * A task's children, the IDs in its `children` list plus every task whose
 * `parent` names it, and how many are finished: done in their own project or
 * won't do (DEV-1061).
 */
export interface ChildProgress {
    done: number
    total: number
    children: ChildStatus[]
}

/** One child of a task (DEV-1061). */
export interface ChildStatus {
    /** The child's current ID, after moves. */
    id: string
    title: string
    status: string
    /** Finished: a done state of its project, or won't do. */
    done: boolean
    /** A child in another repo (`repo:ID`, DEV-1063): its web link there. */
    url?: string
    /** A child in another repo that cannot be read now, and why; it counts as open. */
    unresolved?: string
}

/** A `GET /api/tasks/list` row (DEV-692) rather than a whole task. */
export function isListRow(task: TaskDTO | null | undefined): boolean {
    return !!task && typeof task.comment_count === 'number'
}

/**
 * Typed external reference entry aligned with `ReferenceEntry` in
 * crates/lotar-core/src/types.rs. Each entry carries exactly one kind: `code` and `file` are
 * repository-relative paths (`code` carries a `#N[-M]` line anchor),
 * `attachment` is a managed attachments-store blob name, and
 * `link`/`jira`/`github` are external values. The file-ish kinds are
 * distinct on purpose (DEV-61): managed blobs are never stored under
 * `file` and repository files never under `attachment`.
 */
export interface ReferenceEntry {
    code?: string | null
    link?: string | null
    file?: string | null
    attachment?: string | null
    jira?: string | null
    github?: string | null
}

export interface AttachmentUploadRequest {
    id: string
    filename: string
    content_base64: string
}

export interface AttachmentUploadResponse {
    stored_path: string
    attached: boolean
    task: TaskDTO
    /** Camera, location and other personal metadata was removed (DEV-216). */
    metadata_removed?: boolean
    /** The upload worked, but something looks off (e.g. a fake image). */
    warnings?: string[]
}

/** Repository branding for the web UI (DEV-218). */
export interface BrandingResponse {
    theme?: string
    /** `home` (~/.lotar) or `repository` (.tasks/config.yml); absent = built-in. */
    theme_source?: 'home' | 'repository'
    /** The repository's ui.theme when ~/.lotar overrides it. */
    repository_theme?: string
    /** Path of a usable repository skin (ui.theme_file); theme `custom`. */
    theme_file?: string
    name?: string
    /** The repository's folder name; the tab title without `name`. */
    repository?: string
    logo?: string
    logo_dark?: string
    icon?: string
    /** Without ui.icon: the repository's own icon file that `icon` shows. */
    detected_icon?: string
    problems?: string[]
    /** A commit's web page without the hash, from the git remote (DEV-490). */
    commit_url?: string
}

export interface BrandingUploadResponse {
    /** Repository-relative path for ui.logo / ui.logo_dark / ui.icon. */
    path: string
}

export interface BrandingUploadRequest {
    /** An image slot, or `theme` for a skin (.css). */
    image: 'logo' | 'logo-dark' | 'icon' | 'theme'
    filename: string
    content_base64: string
}

export interface AttachmentReorderRequest {
    id: string
    /** Every attachment of the task (stored names), once, in the new order. */
    attachments: string[]
}

export interface AttachmentInfoRequest {
    project?: string
    attachments: string[]
}

export interface AttachmentInfo {
    attachment: string
    size: number
    width?: number
    height?: number
}

export interface AttachmentInfoResponse {
    items: AttachmentInfo[]
}

export interface FileResolveRequest {
    /** Directory of the repository file the references appear in. */
    base?: string
    /** Project whose repository the names refer to; the server's own when unset (DEV-1019). */
    project?: string
    references: string[]
}

export interface FileResolveItem {
    reference: string
    /** Repository-relative path with `/` separators. */
    path: string
}

export interface FileResolveResponse {
    items: FileResolveItem[]
}

export interface AttachmentRemoveRequest {
    id: string
    stored_path: string
}

export interface AttachmentRemoveResponse {
    task: TaskDTO
    deleted: boolean
    still_referenced: boolean
}

export interface LinkReferenceAddRequest {
    id: string
    url: string
}

export interface LinkReferenceAddResponse {
    task: TaskDTO
    added: boolean
}

export interface LinkReferenceRemoveRequest {
    id: string
    url: string
}

export interface LinkReferenceRemoveResponse {
    task: TaskDTO
    removed: boolean
}

export type TaskReferenceKind = 'jira' | 'github'

export interface GenericReferenceAddRequest {
    id: string
    kind: TaskReferenceKind
    value: string
}

export interface GenericReferenceAddResponse {
    task: TaskDTO
    added: boolean
}

export interface GenericReferenceRemoveRequest {
    id: string
    kind: TaskReferenceKind
    value: string
}

export interface GenericReferenceRemoveResponse {
    task: TaskDTO
    removed: boolean
}

export interface CodeReferenceAddRequest {
    id: string
    code: string
}

export interface CodeReferenceAddResponse {
    task: TaskDTO
    added: boolean
}

export interface CodeReferenceRemoveRequest {
    id: string
    code: string
}

export interface CodeReferenceRemoveResponse {
    task: TaskDTO
    removed: boolean
}

export interface FileReferenceAddRequest {
    id: string
    /** Repository-relative file path (never a managed attachments-store blob). */
    path: string
}

export interface FileReferenceAddResponse {
    task: TaskDTO
    added: boolean
}

export interface FileReferenceRemoveRequest {
    id: string
    path: string
}

export interface FileReferenceRemoveResponse {
    task: TaskDTO
    removed: boolean
}

export interface ReferenceSnippetLine {
    number: number
    text: string
}

export interface TaskRelationships {
    depends_on?: string[]
    blocks?: string[]
    related?: string[]
    parent?: string
    children?: string[]
    fixes?: string[]
    duplicate_of?: string
}

export interface ReferenceSnippet {
    path: string
    start_line: number
    end_line: number
    highlight_start: number
    highlight_end: number
    lines: ReferenceSnippetLine[]
    has_more_before: boolean
    has_more_after: boolean
    total_lines: number
}

export interface TaskHistoryEntry {
    at: string
    actor?: string | null
    changes: TaskHistoryChange[]
}

export interface TaskHistoryChange {
    field: string
    old?: string | null
    new?: string | null
}

export interface ActivityFeedChange {
    field: string
    kind: string
    old?: string | null
    new?: string | null
}

export interface ActivityFeedHistoryEntry {
    at: string
    actor?: string | null
    changes: ActivityFeedChange[]
}

export interface ActivityFeedItem {
    commit: string
    author: string
    email: string
    date: string
    message: string
    task_id: string
    task_title?: string | null
    history: ActivityFeedHistoryEntry[]
}

export interface TaskCreate {
    title: string
    project?: string
    /**
     * Initial status; validated against the target project's issue_states and
     * stored atomically with creation. When omitted, branch inference or the
     * project default applies. No add-then-status follow-up is needed.
     */
    status?: TaskStatus
    priority?: Priority
    task_type?: TaskType
    reporter?: string
    assignee?: string
    due_date?: string
    effort?: string
    description?: string
    tags?: string[]
    acceptance_criteria?: string[]
    relationships?: TaskRelationships
    custom_fields?: Record<string, unknown>
    sprints?: number[]
    /** Release ids to add the new task to (DEV-393). */
    releases?: number[]
    /**
     * Report a problem once (DEV-317): a stable key for it. The response then
     * carries `finding`, and `data` may be an existing ticket.
     */
    finding?: string
    /**
     * With `finding`: join today's ticket of this bundle, or start it
     * (DEV-800). One word of letters, digits, `-` or `_`.
     */
    bundle?: string
}

/** An open ticket whose title is like a new ticket's (DEV-562). */
export interface SimilarTask {
    id: string
    title: string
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
}

/** How `/api/tasks/add` handled a `finding` report. */
export interface FindingReport {
    created: boolean
    /** `bundled`: the report joined today's bundle ticket (DEV-800). */
    state: 'new' | 'recurred' | 'open' | 'suppressed' | 'bundled'
    /** The new ticket, or the existing one that already reports the finding. */
    id: string
}

/**
 * Patch payload with tri-state field semantics: omitted = no-op, null = clear
 * (where clearing is allowed), value = set. Empty strings clear clearable
 * scalars and empty arrays/maps clear collections. `title`, `status`,
 * `priority`, and `task_type` cannot be cleared; null is treated as omitted.
 * Enum strings are validated server-side against the task's project config.
 * `tags`, `acceptance_criteria`, `relationships`, `custom_fields`, and
 * `sprints` replace the whole value when set.
 */
/** DEV-183: move a task to another project. Unset values keep the current
 * one when the target allows it, else the target's default. */
export interface TaskMoveRequest {
    id: string
    project: string
    status?: string
    task_type?: string
    priority?: string
    reporter?: string
    assignee?: string
    /** `null` or an empty string drops a field. */
    custom_fields?: Record<string, unknown>
    dry_run?: boolean
}

export interface TaskMoveChange {
    field: string
    old?: string
    new?: string
}

export interface TaskMoveResponse {
    from: string
    to: string
    changes?: TaskMoveChange[]
    dry_run?: boolean
    task: TaskDTO
}

export interface TaskUpdate {
    title?: string
    status?: TaskStatus
    priority?: Priority
    task_type?: TaskType
    /** Supports @me; null or empty string clears. */
    reporter?: string | null
    /** Supports @me; null or empty string clears. */
    assignee?: string | null
    /** Null or empty string clears. */
    due_date?: string | null
    /** Null or empty string clears. */
    effort?: string | null
    /** Null or empty string clears. */
    description?: string | null
    /** Replaces the list; null or [] clears. */
    tags?: string[] | null
    /** Replaces the list; null or [] clears. */
    acceptance_criteria?: string[] | null
    /** Replaces the map; null or {} clears. */
    relationships?: TaskRelationships | null
    /** Replaces the whole map; null or {} clears all fields. */
    custom_fields?: Record<string, unknown> | null
    /** Replaces sprint memberships; null or [] clears them. */
    sprints?: number[] | null
    /** Replaces release memberships; null or [] clears them (DEV-393). */
    releases?: number[] | null
    /**
     * DEV-301: the `modified` value the caller loaded. If the task changed
     * since, the server answers 409 and writes nothing.
     */
    expected_modified?: string | null
}

/**
 * Server-side sort key for task list/export queries: one of the CLI sort
 * fields (`priority`, `status`, `effort`, `due`, `created`, `modified`,
 * `assignee`, `reporter`, `type`, `project`, `id`, `title`, `tags`,
 * `sprints`) or `custom:<name>` for a custom field (the CLI accepts
 * `field:<name>` as an alias). Omitted defaults to `modified`. Ties break by
 * natural task ID ASC (A-2 before A-10).
 */
export type TaskSortBy = string

/** Sort direction for task queries; `desc` is the default. */
export type TaskSortOrder = 'asc' | 'desc'

export interface TaskListFilter {
    status?: TaskStatus[]
    priority?: Priority[]
    task_type?: TaskType[]
    project?: string
    tags?: string[]
    q?: string
    /** Any-of assignee equality filter; `__none__` requests unassigned tasks. */
    assignee?: string | string[]
    assignee_none?: boolean
    /** Sprint id CSV; a raw string is forwarded when tokens are invalid so the strict server parser rejects the query. */
    sprints?: number[] | string
    /** Release selectors CSV (DEV-393): a version or range, `#id`, label, or `none`. */
    releases?: string
    custom_fields?: Record<string, string | string[]>
    /** Server-side sort key; see {@link TaskSortBy}. */
    sort_by?: TaskSortBy
    /** Sort direction applied to `sort_by`; invalid raw values are forwarded so the strict server parser rejects the query. */
    order?: TaskSortOrder | (string & {})
    /** Smart due bucket: `today` | `soon` | `later` | `overdue`. */
    due?: string
    /** Smart recency window: `7d`. */
    recent?: string
    /** CSV of missing-field filters: `effort`, `due`. */
    needs?: string
    /** CSV of kinds tasks must carry: `attachment`, `image`, `link`, `tag` (at least one tag), `question` (an unanswered question comment), `sprint` (in any sprint). */
    has?: string
    /** CSV of agent job states: `running`, `queued`, `waiting`, `paused`. */
    agent?: string
    /** Filters and search text in the web search-box syntax (same as `lotar list`). */
    query?: string
    /** Due from today through today + N days, inclusive. */
    due_within?: number | string
    /** Inclusive effort bounds such as `2h`, `1d` or `3pt`; tasks without an effort are left out. */
    effort_min?: string
    effort_max?: string
    /**
     * DEV-92 deletion visibility: `active` (default, server-side), `deleted`
     * (trash only), or `all`. Part of the canonical query key, so each
     * visibility mode owns its own query entry.
     */
    deletion?: 'active' | 'deleted' | 'all'
    /** DEV-4 archive visibility: `no` (default) leaves archived tasks out, `yes` only them, `all` both. */
    archived?: 'no' | 'yes' | 'all'
    /** DEV-692: `history` keeps each row's history (Insights). */
    include?: 'history'
    /** DEV-692: comma-separated task IDs (at most 100); the answer carries their `positions`. */
    ids?: string
    [key: string]: unknown
}

/** Response of POST /api/tasks/delete (soft by default, `hard` on request). */
export interface TaskDeleteResponse {
    deleted: boolean
    hard: boolean
    /** Retained attachment blobs / incoming relationships the server detected. */
    warnings: string[]
}

export interface TaskListResponse {
    total: number
    limit: number
    offset: number
    /** Page of list rows; omitted (not `[]`) by the server when the page is empty — treat missing as empty. */
    tasks?: TaskDTO[]
    /** With `ids` (DEV-692): each returned task's index in the full filtered order. */
    positions?: Record<string, number>
}

/** `GET /api/insights` (DEV-1364): the Insights page's numbers, computed on the server. Times are epoch ms. */
/** Any /api/tasks/list filter plus the period. */
export interface InsightsQuery extends TaskListFilter {
    /** 7d, 30d, 90d, 180d, 365d or all (default 30d); or `from` and `to` (YYYY-MM-DD, `to` included). */
    period?: string
    from?: string
    to?: string
    /** IANA time zone for days, weeks and months; default the server's. */
    tz?: string
}

export interface InsightsRange {
    start: number
    end: number
}

export interface InsightsBucket extends InsightsRange {
    /** Only part of the bucket lies inside the range. */
    partial: boolean
}

/** An open task without history, comments or description. */
export interface InsightsOpenTask {
    id: string
    title: string
    status: string
    priority: string
    task_type: string
    assignee?: string
    /** Epoch ms; null when the stored creation time doesn't parse. */
    created: number | null
    due_date?: string
    /** From today in the request's time zone; absent without a (parseable) due date. */
    due_bucket?: TaskDueBucket
    effort?: string
    /** Absent when empty. */
    tags?: string[]
    /** Work in progress only (now in an active status): its first move into an active status, or its creation. */
    started_at?: number
    /** In a status its project's `issue.waiting_states` or `issue.blocked_states` lists; absent when false. */
    waiting?: boolean
    /** Waiting work only: its last move into a waiting status from one that isn't, or its creation. */
    waiting_since?: number
}

export interface InsightsCompletedTask {
    id: string
    title: string
    assignee?: string
    /** Who made the last move into done, from history. */
    closed_by?: string
    done_at: number
    cycle_days?: number
}

export interface InsightsPeriodStats {
    created: number
    /** Closed in a done status other than a won't-do one. */
    completed: number
    /** Closed as won't do (WontDo, Won't fix, Cancelled, Rejected, Declined); not in `completed` or any duration. */
    wont_do: number
    lead_p50: number | null
    cycle_p50: number | null
    /** From 5 completed tasks on. */
    cycle_p85: number | null
    with_due: number
    on_time: number
    bugs_reported: number
    bugs_fixed: number
    bug_fix_p50: number | null
    reopened: number
    /** Active time of the completed tasks over their lead time, 0 to 1; null without completed time. */
    flow_efficiency: number | null
}

export interface InsightsSeries {
    created: number[]
    completed: number[]
    bugs_reported: number[]
    bugs_fixed: number[]
    open: number[]
    open_bugs: number[]
}

/** Completed tasks of one group; `key` is `""` for none. */
export interface InsightsGroup {
    key: string
    count: number
    series: number[]
    cycle_p50: number | null
}

/** Only `human` counts as a person; `queue` is an `@` assignee. */
export type InsightsActorKind = 'human' | 'agent' | 'automation' | 'queue'

export interface InsightsCount {
    key: string
    count: number
}

export interface InsightsResponse {
    total: number
    /** When today ends in the request's time zone (epoch ms): the open tasks' due buckets change then. */
    day_end: number
    range: InsightsRange
    /** None for all time. */
    previous?: InsightsRange
    unit: 'day' | 'week' | 'month'
    buckets: InsightsBucket[]
    open: InsightsOpenTask[]
    /** Open tasks not changed for 14 days. */
    stale_open: number
    /** Completed in `range`, newest first. */
    completed: InsightsCompletedTask[]
    bug_types: string[]
    current: InsightsPeriodStats
    previous_stats?: InsightsPeriodStats
    series: InsightsSeries
    /** Cycle times of the completed tasks in bins: <1d, 1-3d, 3-7d, 1-2w, 2-4w, 1-3mo, 3mo+. */
    cycle_histogram: number[]
    completed_by: {
        task_type: InsightsGroup[]
        priority: InsightsGroup[]
        /** By current assignee. */
        assignee: InsightsGroup[]
        project: InsightsGroup[]
        /** By who made the last move into done. */
        closer: InsightsGroup[]
    }
    /** `days`: average over the completed tasks that passed through the status; `share`: of all completed. */
    time_in_status: Array<{ status: string; days: number; share: number }>
    /** History entries and comments per actor in `range`; `""` for none. */
    activity: InsightsCount[]
    /** What each named actor, closer and assignee is; a name not listed is a person. */
    actor_kinds: Record<string, InsightsActorKind>
}

export interface SprintBacklogItem {
    id: string
    title: string
    status: string
    priority: string
    assignee?: string
    due_date?: string
    tags?: string[]
}

export interface TaskOrderRequest {
    task: string
    /** Omitted/null selects backlog; otherwise a positive sprint ID. */
    sprint?: number | null
    before?: string | null
    after?: string | null
    allow_closed?: boolean
}

export interface TaskOrderResponse {
    status: string
    tasks: string[]
    changed: boolean
    sprint_id?: number
}

export interface SprintBacklogResponse {
    status: string
    count: number
    truncated: boolean
    tasks?: SprintBacklogItem[]
    missing_sprints?: number[]
    integrity?: SprintIntegrityDiagnostics
}

export interface SprintAssignmentRequest {
    sprint?: number | string
    tasks: string[]
    allow_closed?: boolean
    cleanup_missing?: boolean
    force_single?: boolean
    /** Also act on the tasks this search selects, in the web search syntax (e.g. `status:todo tag:ui`). */
    query?: string
}

export interface SprintAssignmentResponse {
    status: string
    action: 'add' | 'remove'
    sprint_id: number
    sprint_label?: string | null
    modified: string[]
    unchanged: string[]
    replaced?: SprintReassignment[]
    messages?: string[]
    integrity?: SprintIntegrityDiagnostics
}

export interface SprintReassignment {
    task_id: string
    previous: number[]
}

export interface SprintDeleteRequest {
    sprint: number
    cleanup_missing?: boolean
}

export interface SprintDeleteResponse {
    status: string
    deleted: boolean
    sprint_id: number
    sprint_label?: string
    removed_references: number
    updated_tasks: number
    integrity?: SprintIntegrityDiagnostics
}

/**
 * Optional fields accept `null`, treated as omitted (no clear); the server
 * skips unset values when serializing sprint responses.
 */
export interface SprintCreateRequest {
    label?: string | null
    goal?: string | null
    plan_length?: string | null
    ends_at?: string | null
    starts_at?: string | null
    capacity_points?: number | null
    capacity_hours?: number | null
    overdue_after?: string | null
    notes?: string | null
    skip_defaults?: boolean
}

export interface SprintCreateResponse {
    status: string
    sprint: SprintListItem
    /** Omitted when empty. */
    warnings?: string[]
    /** Defaults applied from configuration; omitted when empty. */
    applied_defaults?: string[]
}

/**
 * Single-value optional fields accept `null` treated as omitted (no clear);
 * `capacity_points`/`capacity_hours`/`actual_started_at`/`actual_closed_at`
 * are double-options where `null` explicitly clears the stored value.
 */
export interface SprintUpdateRequest {
    sprint: number
    label?: string | null
    goal?: string | null
    plan_length?: string | null
    ends_at?: string | null
    starts_at?: string | null
    capacity_points?: number | null
    capacity_hours?: number | null
    overdue_after?: string | null
    notes?: string | null
    actual_started_at?: string | null
    actual_closed_at?: string | null
}

export interface SprintUpdateResponse {
    status: string
    sprint: SprintListItem
    /** Omitted when empty. */
    warnings?: string[]
}

export interface SprintCleanupMetric {
    sprint_id: number
    count: number
}

export interface SprintCleanupSummary {
    removed_references: number
    updated_tasks: number
    /** Omitted when empty. */
    removed_by_sprint?: SprintCleanupMetric[]
    /** Omitted when empty. */
    remaining_missing?: number[]
}

export interface SprintIntegrityDiagnostics {
    /** Omitted when empty. */
    missing_sprints?: number[]
    tasks_with_missing?: number
    auto_cleanup?: SprintCleanupSummary
}

/**
 * Optional members are omitted (not `null`) by the server when unset and
 * omitted when empty for `warnings`.
 */
export interface SprintListItem {
    id: number
    label?: string
    display_name: string
    created?: string
    modified?: string
    state: 'pending' | 'active' | 'overdue' | 'complete'
    planned_start?: string
    planned_end?: string
    actual_start?: string
    actual_end?: string
    computed_end?: string
    goal?: string
    plan_length?: string
    overdue_after?: string
    notes?: string
    capacity_points?: number
    capacity_hours?: number
    warnings?: string[]
}

export interface SprintListResponse {
    status: string
    total: number
    count: number
    limit: number
    offset: number
    sprints: SprintListItem[]
    missing_sprints: number[]
    integrity?: SprintIntegrityDiagnostics
}

/** A release (DEV-393) with counts over its tickets. */
export interface ReleaseListItem {
    id: number
    /** Stored without a leading `v` (`0.15.0`). */
    version: string
    label?: string
    display_name: string
    notes?: string
    /** `YYYY-MM-DD`. */
    planned_date?: string
    /** RFC 3339 or `YYYY-MM-DD`; absent while planned. */
    released_at?: string
    state: 'planned' | 'released'
    /** Planned for a day before today and not released. */
    overdue: boolean
    task_count: number
    done_count: number
    open_count: number
    created?: string
    modified?: string
}

/** A release named by id (`3`) or by `#3`, version or label. */
export type ReleaseSelector = number | string

export interface ReleaseListResponse {
    status: string
    total: number
    /** In version order. */
    releases: ReleaseListItem[]
}

export interface ReleaseGetResponse {
    status: string
    release: ReleaseListItem
    tasks: TaskDTO[]
    history: TaskHistoryEntry[]
}

export interface ReleaseCreateRequest {
    /** `0.15.0` or `v0.15.0` (stored without the `v`). */
    version: string
    label?: string
    notes?: string
    /** `YYYY-MM-DD`. */
    planned_date?: string
    /** RFC 3339 or `YYYY-MM-DD`; set for a release that is already out. */
    released_at?: string
}

/** Fields left out stay as they are; an empty string clears one. */
export interface ReleaseUpdateRequest {
    release: ReleaseSelector
    version?: string
    label?: string
    notes?: string
    planned_date?: string
    released_at?: string
}

/** Mark a release released (at `at`, default now), reopen it, or delete it. */
export interface ReleaseActionRequest {
    release: ReleaseSelector
    at?: string
}

export interface ReleaseMutationResponse {
    status: string
    release: ReleaseListItem
    /** False when the request changed nothing. */
    changed: boolean
}

export interface ReleaseDeleteResponse {
    status: string
    deleted: boolean
    release_id: number
    /** Tickets the release was taken off. */
    removed_from: string[]
}

export interface ReleaseAssignmentRequest {
    release: ReleaseSelector
    tasks: string[]
    /** Also act on the tasks this search selects, in the web search syntax. */
    query?: string
}

export interface ReleaseAssignmentResponse {
    status: string
    action: 'add' | 'move' | 'remove'
    release_id: number
    release_version: string
    modified: string[]
    unchanged: string[]
}

export interface ReleaseBacklogResponse {
    status: string
    total: number
    count: number
    limit: number
    offset: number
    /** Open tickets in no release. */
    tasks: TaskDTO[]
    /** With `ids` (DEV-1365): the named tickets as list rows, wherever they stand; omitted when empty. */
    named?: TaskDTO[]
    /** With `ids`: the backlog index of each named ticket in it; omitted when empty. */
    positions?: Record<string, number>
}

export interface ProjectListResponse {
    total: number
    limit: number
    offset: number
    projects: ProjectDTO[]
}

export interface SprintStatusWarningPayload {
    code: string
    message: string
}

export interface SprintReviewLifecyclePayload {
    status: string
    state: string
    planned_start?: string | null
    planned_end?: string | null
    actual_start?: string | null
    actual_end?: string | null
    computed_end?: string | null
}

export interface SprintSummary {
    id: number
    label?: string | null
    status: string
    goal?: string | null
    starts_at?: string | null
    ends_at?: string | null
    computed_end?: string | null
    has_warnings?: boolean
}

export interface SprintDetail {
    id: number
    status: string
    label?: string | null
    goal?: string | null
    starts_at?: string | null
    ends_at?: string | null
    computed_end?: string | null
    has_warnings?: boolean
    status_warnings?: SprintStatusWarningPayload[]
    sprint: Record<string, unknown>
}

export interface SprintReviewTask {
    id: string
    title: string
    status: string
    assignee?: string | null
}

export interface SprintReviewStatusMetric {
    status: string
    count: number
    done?: boolean
}

export interface SprintStatsCountsPayload {
    committed: number
    done: number
    remaining: number
    completion_ratio: number
}

export interface SprintStatsEffortPayload {
    committed: number
    done: number
    remaining: number
    completion_ratio: number
    capacity?: number | null
    capacity_commitment_ratio?: number | null
    capacity_consumed_ratio?: number | null
}

export interface SprintStatsMetricsPayload {
    tasks: SprintStatsCountsPayload
    hours?: SprintStatsEffortPayload | null
    points?: SprintStatsEffortPayload | null
    status_breakdown: SprintReviewStatusMetric[]
}

export interface SprintStatsTimelinePayload {
    planned_start?: string | null
    actual_start?: string | null
    planned_end?: string | null
    computed_end?: string | null
    actual_end?: string | null
    planned_duration_days?: number | null
    actual_duration_days?: number | null
    elapsed_days?: number | null
    remaining_days?: number | null
    overdue_days?: number | null
}

export interface SprintSummaryReportMetrics {
    tasks: SprintStatsCountsPayload
    hours?: SprintStatsEffortPayload | null
    points?: SprintStatsEffortPayload | null
    blocked?: number
}

export interface SprintSummaryReportResponse {
    status: string
    sprint: SprintDetail
    lifecycle: SprintReviewLifecyclePayload
    metrics: SprintSummaryReportMetrics
    timeline: SprintStatsTimelinePayload
    blocked_tasks: SprintReviewTask[]
}

export interface SprintBurndownTotalsPayload {
    tasks: number
    points?: number | null
    hours?: number | null
}

export interface SprintBurndownPointPayload {
    date: string
    remaining_tasks: number
    ideal_tasks: number
    remaining_points?: number | null
    ideal_points?: number | null
    remaining_hours?: number | null
    ideal_hours?: number | null
}

export interface SprintBurndownResponse {
    status: string
    sprint: SprintDetail
    lifecycle: SprintReviewLifecyclePayload
    totals: SprintBurndownTotalsPayload
    series: SprintBurndownPointPayload[]
}

export interface SprintVelocityEntryPayload {
    summary: SprintSummary
    lifecycle: SprintReviewLifecyclePayload
    start?: string | null
    end?: string | null
    actual_start?: string | null
    actual_end?: string | null
    duration_days?: number | null
    window?: string | null
    committed: number
    completed: number
    completion_ratio?: number | null
    capacity?: number | null
    capacity_commitment_ratio?: number | null
    capacity_consumed_ratio?: number | null
    relative: string
    status_warnings?: SprintStatusWarningPayload[]
}

export interface SprintVelocityResponse {
    status: string
    metric: string
    count: number
    truncated: boolean
    include_active?: boolean
    skipped_incomplete?: boolean
    average_velocity?: number | null
    average_completion_ratio?: number | null
    entries: SprintVelocityEntryPayload[]
}

export interface ProjectDTO {
    name: string
    prefix: string
}
export interface ProjectCreateRequest {
    name: string
    prefix?: string
    values?: Record<string, string>
}
// The distinct values a project's tasks hold, for suggestions (DEV-545).
export interface TaskValuesDTO {
    people: string[]
    tags: string[]
    custom_fields: Record<string, string[]>
}
export interface ProjectStatsDTO {
    name: string
    open_count: number
    done_count: number
    recent_modified?: string | null
    tags_top: string[]
}

// Task/sprint domain errors: invalid input/identity/safety = 400 INVALID_ARGUMENT,
// missing resource = 404 NOT_FOUND, storage/serialization/index = 500 INTERNAL.
/** A task comment; keys a newer server adds pass through unchanged. */
export interface TaskComment {
    date: string
    /** Who wrote it (the history's actor); absent on comments written before DEV-327. */
    author?: string
    /** The comment; question, answer and review comments keep their options, choice or verdict and findings here in prose too. */
    text: string
    /** DEV-488: the comment asks a question answered by choosing an option. */
    question?: CommentQuestion
    /** DEV-488: the comment answers the question asked at `answer.to`. */
    answer?: CommentAnswer
    /** DEV-489: the comment reports a review's verdict and findings. */
    review?: CommentReview
    /** A hand-off report (DEV-490); `text` stays the prose summary. */
    report?: CommentReport
    /** DEV-1356: the agent job whose agent posted the comment on its own ticket. */
    job?: string
    /** DEV-809: when the comment was deleted. It stays in the list so indexes don't shift; views leave it out and a deleted question is withdrawn. */
    deleted_at?: string
    [key: string]: unknown
}

/** DEV-488: a question answered by choosing an option. */
export interface CommentQuestion {
    options: QuestionOption[]
    /** Key of the recommended option. */
    recommended?: string
    /** Several options may be chosen; absent means false. */
    multiple?: boolean
    /** A free-text answer is allowed; absent means true. */
    other?: boolean
}

export interface QuestionOption {
    key: string
    label: string
    /** Fields choosing this option sets, as an automation `set:`. */
    set?: QuestionOptionSet
}

export interface QuestionOptionSet {
    status?: string
    assignee?: string
    reporter?: string
    priority?: string
    type?: string
    due_date?: string
    effort?: string
    /** Replaces the task's tags. */
    tags?: string[]
}

export interface CommentAnswer {
    /** The question comment's `date`. */
    to: string
    /** Chosen option keys; absent for a free-text answer. */
    choice?: string[]
    note?: string
    /** DEV-1444: a relayed answer's source, e.g. the inbox ticket or thread the answerer gave it in. */
    via?: string
    /** DEV-1444: who relayed the answer, e.g. an agent. Neither field: the answer was given here. */
    relayed_by?: string
}

/** DEV-489: a review's result; `pass` lets the work go on, `block` sends it back. */
export interface CommentReview {
    verdict: 'pass' | 'block'
    /** The commit reviewed. */
    commit?: string
    findings?: ReviewFinding[]
}

export interface ReviewFinding {
    summary: string
    file?: string
    /** Line in `file`, starting at 1. */
    line?: number
    /** Must be fixed before the work goes on; absent means false. */
    blocking?: boolean
}

/** Response from `POST /api/tasks/comment`. */
export interface TaskCommentResponse extends ApiEnvelope<TaskDTO> {
    /** Present and true when the question was already open. */
    skipped?: boolean
    /** Date of the identical open question. */
    open_question?: string
}

/** `POST /api/tasks/comment` with `answer`: `to` defaults to the last open question. */
export interface CommentAnswerInput {
    to?: string
    choice?: string[]
    note?: string
    via?: string
    relayed_by?: string
}

/** A hand-off report: every part is optional. */
export interface CommentReport {
    commits?: ReportCommit[]
    /** DEV-1353: commits dropped on purpose (e.g. a review blocked them); `what` says why. Whether the work landed skips them. */
    dropped?: ReportCommit[]
    checks?: ReportCheck[]
    /** The next step. */
    next?: string
}

export interface ReportCommit {
    hash: string
    /** What the commit is. */
    what?: string
}

export type ReportCheckResult = 'passed' | 'failed' | 'not_run'

export interface ReportCheck {
    command: string
    result: ReportCheckResult
    /** Why it failed or did not run. */
    reason?: string
}

/** `GET /api/config/show`: the scope's configuration as stored (its shape depends on the scope) plus computed completion fields. */
export type ConfigShowResponse = Record<string, unknown>

export interface ApiEnvelope<T> {
    data: T
    meta?: unknown
    error?: { code: string; message: string }
}

export type ConfigSource = 'project' | 'global' | 'built_in'

export type DoneStatesMode = 'explicit' | 'inferred'

export type SyncProvider = 'jira' | 'github'
export type SyncWhenEmpty = 'skip' | 'clear'

export interface SyncFieldMappingDetail {
    field?: string | null
    values?: Record<string, string>
    set?: string | null
    default?: string | null
    add?: string[]
    when_empty?: SyncWhenEmpty | null
}

export type SyncFieldMapping = string | SyncFieldMappingDetail

export interface SyncRemoteConfig {
    provider: SyncProvider
    project?: string | null
    repo?: string | null
    filter?: string | null
    push_tags?: string[]
    auth_profile?: string | null
    mapping?: Record<string, SyncFieldMapping>
}

export interface SyncAuthProfile {
    provider?: SyncProvider | null
    method?: string | null
    token_env?: string | null
    email_env?: string | null
    base_url?: string | null
    api_url?: string | null
}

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

export interface SprintDefaultsConfig {
    capacity_points?: number | null
    capacity_hours?: number | null
    length?: string | null
    overdue_after?: string | null
}

/** Properties of one tag (DEV-20); unknown keys from newer servers are kept. */
export interface TagProperties {
    /** `#rgb`, `#rrggbb` or a named colour. */
    color?: string | null
    [key: string]: unknown
}

/** Properties of one custom field (DEV-373); unknown keys from newer servers are kept. */
/** Which custom fields the web UI offers (DEV-485). */
export type CustomFieldsFrom = 'config' | 'scanned' | 'both'

export interface CustomFieldProperties {
    /** `text` (the default) or `version`. */
    type?: CustomFieldTypeName | null
    [key: string]: unknown
}

export type CustomFieldTypeName = 'text' | 'version'

export interface ResolvedConfigDTO {
    /** Project-only named reviewers; empty keeps reporter-only review authorization. */
    review_reviewers: string[]
    server_port: number
    /** The web UI's public address (`server.public_url`), when set. */
    server_public_url?: string | null
    default_project: string
    attachments_dir: string
    attachments_max_upload_mb: number
    sync_reports_dir: string
    sync_write_reports: boolean
    default_assignee?: string | null
    default_reporter?: string | null
    default_tags: string[]
    default_priority: string
    default_status?: string | null
    issue_states: string[]
    issue_types: string[]
    issue_priorities: string[]
    /** Raw inherited explicit done-state list; null/absent when unset. */
    issue_done_states?: string[] | null
    /** Statuses that wait for the assignee (DEV-1480); null/absent when unset. */
    issue_waiting_states?: string[] | null
    /** Statuses that wait for something other than a person (DEV-1482); null/absent when unset. */
    issue_blocked_states?: string[] | null
    /** Status roles (DEV-1495): statuses an agent works, reviews or merges in; null/absent when unset. */
    issue_work_states?: string[] | null
    issue_review_states?: string[] | null
    issue_merging_states?: string[] | null
    /** Server-resolved terminal statuses; always present. */
    effective_done_states: string[]
    /** Whether the effective list came from an explicit setting or inference. */
    done_states_mode: DoneStatesMode
    /** Server-local calendar day (YYYY-MM-DD) at resolution time. */
    task_calendar_day: string
    tags: string[]
    custom_fields: string[]
    auto_set_reporter: boolean
    /** DEV-16: write the other side of relationships (default true). */
    auto_reciprocal_relationships?: boolean
    /** DEV-7: ticket IDs mentioned in descriptions and comments add related links (default true). */
    auto_link_mentions?: boolean
    auto_assign_on_status: boolean
    auto_codeowners_assign: boolean
    auto_tags_from_path: boolean
    auto_branch_infer_type: boolean
    auto_branch_infer_status: boolean
    auto_branch_infer_priority: boolean
    auto_identity: boolean
    auto_identity_git: boolean
    scan_signal_words: string[]
    scan_ticket_patterns?: string[] | null
    scan_enable_ticket_words: boolean
    scan_enable_mentions: boolean
    scan_strip_attributes: boolean
    branch_type_aliases: Record<string, string>
    branch_status_aliases: Record<string, string>
    branch_priority_aliases: Record<string, string>
    /** Per-tag properties such as colours (DEV-20). */
    tag_properties?: Record<string, TagProperties>
    custom_field_properties?: Record<string, CustomFieldProperties>
    ui_custom_fields_from?: CustomFieldsFrom
    /** `config show` only: the field names the pickers offer, per `ui_custom_fields_from`. */
    custom_fields_offered?: string[]
    // Always sent by the server; optional so partial fixtures stay valid.
    members?: string[]
    strict_members?: boolean
    auto_populate_members?: boolean
    agent_context_enabled?: boolean
    agent_context_extension?: string
    agent_logs_dir?: string | null
    agent_instructions?: AgentInstructionsValue
    agent_worktree?: AgentWorktreeConfig
    agent_merge?: AgentMergeConfig | null
    agent_memory_gate?: AgentMemoryGateConfig
    agent_disk_gate?: AgentDiskGateConfig
    agent_stall?: AgentStallConfig
    agent_provider_gate?: AgentProviderGateConfig
    agent_job_history?: AgentJobHistoryConfig
    agent_model_prices?: Record<string, { input?: number; cache_read?: number; cache_write?: number; output?: number }>
    /** `agent.providers` (DEV-1208): changes to and additions of the built-in providers. */
    agent_providers?: Record<
        string,
        {
            aliases?: string[]
            models?: string[]
            account_env?: string
            t3_instance?: string
            split_cache_tokens?: boolean
            claude_settings?: boolean
            usage_groups?: Record<string, string[]>
            usage_reader?: 'agent' | 'agy' | 'codex_sessions'
        }
    >
    /** `agent.models` as jobs resolve it: a `LOTAR_MODEL_<NAME>` override replaces its name's value. */
    agent_models?: Record<string, AgentModelName>
    agent_hosts?: Record<string, AgentHostConfig>
    /** Assignable agent profiles, `extends` resolved, abstract ones left out (DEV-1369); `env` redacted. */
    agent_profiles?: Record<string, Record<string, unknown>>
    /** Every agent profile as written, with `extends` and `abstract` (DEV-1369); `env` redacted. */
    agent_profiles_written?: Record<string, Record<string, unknown>>
    sprint_defaults?: SprintDefaultsConfig
    sprint_notifications?: { enabled: boolean }
    remotes?: Record<string, SyncRemoteConfig>
}

/** A name in `agent.models`: one model ID, or one per runner with `default` for the others. */
export type AgentModelName = string | Record<string, string>

export interface GlobalConfigRaw {
    server_port: number
    /** The web UI's public address (`server.public_url`), when set. */
    server_public_url?: string | null
    default_project: string
    attachments_dir: string
    attachments_max_upload_mb: number
    sync_reports_dir: string
    sync_write_reports: boolean
    issue_states: string[]
    issue_types: string[]
    issue_priorities: string[]
    /** Explicit done states; null/absent = automatic legacy inference. */
    issue_done_states?: string[] | null
    /** Statuses that wait for the assignee (DEV-1480); null/absent = none. */
    issue_waiting_states?: string[] | null
    /** Statuses that wait for something other than a person (DEV-1482); null/absent = none. */
    issue_blocked_states?: string[] | null
    /** Status roles (DEV-1495): statuses an agent works, reviews or merges in; null/absent = off. */
    issue_work_states?: string[] | null
    issue_review_states?: string[] | null
    issue_merging_states?: string[] | null
    tags: string[]
    default_assignee?: string | null
    default_reporter?: string | null
    default_tags: string[]
    auto_set_reporter: boolean
    /** DEV-16: write the other side of relationships (default true). */
    auto_reciprocal_relationships?: boolean
    /** DEV-7: ticket IDs mentioned in descriptions and comments add related links (default true). */
    auto_link_mentions?: boolean
    auto_assign_on_status: boolean
    auto_codeowners_assign: boolean
    auto_tags_from_path: boolean
    auto_branch_infer_type: boolean
    auto_branch_infer_status: boolean
    auto_branch_infer_priority: boolean
    default_priority: string
    default_status?: string | null
    custom_fields: string[]
    auto_identity: boolean
    auto_identity_git: boolean
    scan_signal_words: string[]
    scan_ticket_patterns?: string[] | null
    scan_enable_ticket_words: boolean
    scan_enable_mentions: boolean
    scan_strip_attributes: boolean
    branch_type_aliases: Record<string, string>
    branch_status_aliases: Record<string, string>
    branch_priority_aliases: Record<string, string>
    /** Per-tag properties such as colours (DEV-20). */
    tag_properties?: Record<string, TagProperties>
    custom_field_properties?: Record<string, CustomFieldProperties>
    ui_custom_fields_from?: CustomFieldsFrom
    /** Global-only external web bundle path; absent when unset. */
    web_ui_path?: string | null
    ui_theme?: string | null
    ui_name?: string | null
    ui_logo?: string | null
    ui_logo_dark?: string | null
    ui_icon?: string | null
    ui_theme_file?: string | null
    remotes?: Record<string, SyncRemoteConfig>
    auth_profiles?: Record<string, SyncAuthProfile>
}

export interface ProjectConfigRaw {
    /** Project-only reviewer literals; absent/null means reporter-only. */
    review_reviewers?: string[] | null
    project_name?: string
    attachments_dir?: string
    attachments_max_upload_mb?: number
    sync_reports_dir?: string
    sync_write_reports?: boolean
    issue_states?: string[]
    issue_types?: string[]
    issue_priorities?: string[]
    /** Explicit done states; null/absent = inherit the global setting. */
    issue_done_states?: string[] | null
    /** Waiting statuses; null/absent = inherit the global setting. */
    issue_waiting_states?: string[] | null
    /** Blocked statuses; null/absent = inherit the global setting. */
    issue_blocked_states?: string[] | null
    /** Status roles (DEV-1495): statuses an agent works, reviews or merges in; null/absent = inherit the global setting. */
    issue_work_states?: string[] | null
    issue_review_states?: string[] | null
    issue_merging_states?: string[] | null
    tags?: string[]
    default_assignee?: string | null
    default_reporter?: string | null
    default_tags?: string[]
    default_priority?: string | null
    default_status?: string | null
    custom_fields?: string[]
    members?: string[]
    strict_members?: boolean
    auto_populate_members?: boolean
    auto_set_reporter?: boolean
    /** DEV-16: write the other side of relationships (default true). */
    auto_reciprocal_relationships?: boolean
    /** DEV-7: ticket IDs mentioned in descriptions and comments add related links (default true). */
    auto_link_mentions?: boolean
    auto_assign_on_status?: boolean
    auto_codeowners_assign?: boolean
    auto_tags_from_path?: boolean
    auto_branch_infer_type?: boolean
    auto_branch_infer_status?: boolean
    auto_branch_infer_priority?: boolean
    auto_identity?: boolean
    auto_identity_git?: boolean
    agent_context_enabled?: boolean
    agent_context_extension?: string
    agent_logs_dir?: string
    agent_instructions?: AgentInstructionsValue
    agent_worktree?: Partial<AgentWorktreeConfig>
    agent_merge?: AgentMergeConfig | null
    scan_signal_words?: string[]
    scan_ticket_patterns?: string[]
    scan_enable_ticket_words?: boolean
    scan_enable_mentions?: boolean
    scan_strip_attributes?: boolean
    branch_type_aliases?: Record<string, string>
    branch_status_aliases?: Record<string, string>
    branch_priority_aliases?: Record<string, string>
    tag_properties?: Record<string, TagProperties> | null
    custom_field_properties?: Record<string, CustomFieldProperties> | null
    ui_custom_fields_from?: CustomFieldsFrom | null
    remotes?: Record<string, SyncRemoteConfig>
    auth_profiles?: Record<string, SyncAuthProfile>
}

export interface ConfigInspectResult {
    effective: ResolvedConfigDTO
    global_effective: ResolvedConfigDTO
    global_raw: GlobalConfigRaw
    auth_profiles: Record<string, SyncAuthProfile>
    project_raw?: ProjectConfigRaw | null
    has_global_file: boolean
    project_exists: boolean
    sources: Record<string, ConfigSource>
}

export interface ConfigSetResponse {
    updated: boolean
    warnings: string[]
    info: string[]
    errors: string[]
}

export interface AutomationInspectResponse {
    scope: string
    source: string
    scope_exists: boolean
    scope_yaml: string
    /** Left out when the rules that run are `scope_yaml` itself (DEV-1366). */
    effective_yaml?: string
}

export interface AutomationSetRequest {
    yaml: string
    project?: string
}

export interface AutomationSetResponse {
    updated: boolean
    warnings: string[]
    info: string[]
    errors: string[]
}

export interface ScanTarget {
    file: string
    line: number
}

export interface ScanRequest {
    paths?: string[]
    include?: string[]
    exclude?: string[]
    project?: string
    dry_run?: boolean
    strip_attributes?: boolean
    /** Relocate drifted anchors and remove dead ones within `paths`; reported in `info`. */
    reanchor?: boolean
    modified_only?: boolean
    targets?: ScanTarget[]
}

export interface ScanSummary {
    created: number
    updated: number
    skipped: number
    failed: number
}

export interface ScanEntry {
    status: 'created' | 'updated' | 'skipped' | 'failed' | (string & {})
    action: 'create' | 'refresh' | 'skip' | (string & {})
    file: string
    line: number
    title: string
    annotation: string
    code_reference: string
    existing_key?: string | null
    task_id?: string | null
    original_line?: string | null
    updated_line?: string | null
    message?: string | null
}

export interface ScanResponse {
    status: string
    dry_run: boolean
    project?: string | null
    summary: ScanSummary
    warnings: string[]
    info: string[]
    entries: ScanEntry[]
}

export interface SyncRequest {
    remote: string
    project?: string
    task_id?: string
    auth_profile?: string
    dry_run?: boolean
    include_report?: boolean
    write_report?: boolean
    client_run_id?: string
}

export interface SyncValidateRequest {
    remote?: string
    project?: string
    auth_profile?: string
    remote_config?: SyncRemoteConfig
}

export interface SyncSummary {
    created: number
    updated: number
    skipped: number
    failed: number
}

export type SyncReportStatus = 'created' | 'updated' | 'skipped' | 'failed'

export interface SyncReportEntry {
    status: SyncReportStatus
    at: string
    task_id?: string | null
    reference?: string | null
    title?: string | null
    message?: string | null
    fields?: string[]
}

export interface SyncReportMeta {
    id: string
    created_at: string
    status: string
    direction: 'push' | 'pull'
    provider: SyncProvider
    remote: string
    project?: string | null
    dry_run: boolean
    summary: SyncSummary
    warnings?: string[]
    info?: string[]
    entries_total: number
    stored_path?: string | null
}

export interface SyncReport {
    id: string
    created_at: string
    status: string
    direction: 'push' | 'pull'
    provider: SyncProvider
    remote: string
    project?: string | null
    dry_run: boolean
    summary: SyncSummary
    warnings?: string[]
    info?: string[]
    entries: SyncReportEntry[]
}

export interface SyncReportListResponse {
    total: number
    limit: number
    offset: number
    reports: SyncReportMeta[] // Always present, including [] for an empty scope.
}

export interface SyncResponse {
    /** `ok`, or `partial` when some items failed. */
    status: 'ok' | 'partial' | (string & {})
    direction: 'push' | 'pull'
    provider: SyncProvider
    remote: string
    project?: string | null
    dry_run: boolean
    summary: SyncSummary
    warnings?: string[]
    info?: string[]
    run_id: string
    report?: SyncReportMeta | null
    report_entries?: SyncReportEntry[]
}

export interface SyncValidateResponse {
    status: string
    provider: SyncProvider
    remote: string
    project?: string | null
    repo?: string | null
    filter?: string | null
    checked_at: string
    warnings?: string[]
    info?: string[]
}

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
    /** A worker is starting its job: it can't be moved (DEV-786) */
    starting: boolean
    /** What the ticket waits for: a free slot, its ticket's running job, memory, a paused queue, a worker */
    waits_for: string
    /** A queue pause or a usage limit's reset holds the entry back; the pause tries again or the limit resets then (DEV-1362) */
    held_until?: string | null
    /** The provider its job would run on: the entry's own, else its profile's, else its runner (DEV-1362) */
    provider?: string | null
    /** The model its job would run: the entry's own, else its profile's (DEV-1362) */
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
    reason: 'signing' | 'disk' | 'auth' | 'usage'
    provider?: string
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

export type AgentQueueMove = 'first' | 'up' | 'down' | 'last'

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

/**
 * The `waiting_for_you` SSE event (DEV-1480): the tickets in the server's folder in a status their project's
 * `issue.waiting_states` lists, assigned to the server's user. Sent when a stream opens and whenever a task or
 * config change alters it.
 */
export interface WaitingForYouEvent {
    /** The server's user, as `@me` resolves; absent when it can't be found (the count is then 0). */
    assignee?: string
    count: number
    /** Every project's configured waiting statuses, each once; empty when none is set (no badge). */
    statuses: string[]
}

/** `GET /api/capabilities` (DEV-1214): what this server can do, so the UI shows only the features it has. */
export interface ServerCapabilities {
    agents: AgentCapabilities
}

/** The agent job features of this build. */
export interface AgentCapabilities {
    /** Whether this server runs agent jobs at all. */
    enabled: boolean
    /** The runners a profile can name and this build can run (`t3` only with the T3 Code runner built in). */
    runners: string[]
    /** The reasoning efforts a profile can name, lowest first. */
    efforts: string[]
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

/** Everything that happened on a task, oldest first (DEV-518). */
export interface TaskTimeline {
    task_id: string
    entries: TaskTimelineEntry[]
}

export type TaskTimelineEntry =
    | { kind: 'change'; at: string; actor?: string | null; changes: TaskHistoryChange[] }
    | { kind: 'comment'; at: string; index: number; comment: TaskComment }
    | { kind: 'commit'; at: string; commit: string; author: string; email: string; message: string }
    | { kind: 'job'; at: string; job: AgentJob; thread?: AgentJobLogEntry[] | null }
    /** A status note from the ticket's event log, kept outside git (DEV-1027). */
    | { kind: 'event'; at: string; actor?: string | null; text: string }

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
    /** Project the profiles were resolved for (the default project when none was asked for); null when no project resolves. */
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

// Automation simulation
export interface AutomationSimulateRequest {
    ticket_id: string
    event: string
    /** Accepted but ignored: scope follows the ticket's project prefix. */
    project?: string | null
    /** DEV-241: simulate this rule (as in automation.yml) instead of the saved ones. */
    rule?: Record<string, unknown>
}

/** DEV-241: run rules' manual actions (`on.manual`) on the tasks they match now. */
export interface AutomationRunRequest {
    /** Rule names; empty runs every rule with a manual action. */
    rules?: string[]
    /** Only tasks matching this query (task list search syntax). */
    query?: string
    dry_run?: boolean
}

export interface AutomationRunEntry {
    rule: string
    task: string
    actions: AutomationSimulatedAction[]
    warnings?: string[]
    error?: string
}

export interface AutomationRunResponse {
    dry_run: boolean
    rules: string[]
    checked: number
    entries: AutomationRunEntry[]
}

export interface AutomationSimulatedAction {
    action: string
    description: string
}

export interface AutomationSimulatedRule {
    /** The rule's name, or `Rule <position>` when it has none. */
    name: string
    /** What this rule would do, on top of the rules before it. */
    actions: AutomationSimulatedAction[]
    /** This rule's part of the response's warnings. */
    warnings: string[]
}

/**
 * The server always serializes all six keys (hand-built JSON):
 * `rules` lists every rule the event fires, in file order (empty when no
 * rule matched); `actions` holds all their actions in the same order;
 * `task_after` is `null` when no rule matched and otherwise shows the
 * ticket after all of them; `task_before` is always a task object; `warnings`
 * lists preview parts only decided when the rule runs, the fields a change
 * event has to change, and (when nothing matched) rules that need several
 * fields to change in the same update (may be empty).
 */
export interface AutomationSimulateResponse {
    matched: boolean
    rules: AutomationSimulatedRule[]
    actions: AutomationSimulatedAction[]
    task_before: TaskDTO
    task_after: TaskDTO | null
    warnings: string[]
}
