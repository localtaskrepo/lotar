// DTO shapes aligned with crates/lotar-core/src/api_types.rs and crates/lotar-agent/src/api_types.rs
import type {
    AgentCapabilities,
    AgentDiskGateConfig,
    AgentHostConfig,
    AgentInstructionsValue,
    AgentJob,
    AgentJobHistoryConfig,
    AgentJobLimitsConfig,
    AgentJobLogEntry,
    AgentMemoryGateConfig,
    AgentMergeConfig,
    AgentModelName,
    AgentPlannerConfig,
    AgentProviderGateConfig,
    AgentProviderHealthConfig,
    AgentStallConfig,
    AgentWorktreeConfig,
    DroppedJob,
    JobOutcome,
} from './agentTypes'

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
/** Several links of one task, added all or none (`POST /api/relationships/add`). */
export interface RelationshipAddRequest {
    source: string
    links: { kind: RelationshipField; target: string }[]
}
export interface RelationshipAddResponse extends RelationshipMutationResponse {
    links: { kind: RelationshipField; target: string; added: boolean }[]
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
    /** The task's status as its project configures it, when only the letter case differs (DEV-2377). */
    configured_status?: string
}

/** One match of `/api/tasks/suggest`. */
export interface TaskSuggestion {
    id: string
    title: string
    /** Earlier IDs of a moved task, oldest first. */
    moved_from?: string[]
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
 * `parent` names it, and how many are finished: in a done state of their own
 * project or one of its `issue.wont_do_states` (DEV-1061).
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
    /** `status` as its project configures it, when only the letter case differs (DEV-2377). */
    configured_status?: string
    /** Finished: a done state of its project, or one of its `issue.wont_do_states`. */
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
    /** The server is a hub: without a project, requests act on `repository` only (DEV-1580). */
    hub?: boolean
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

export type TaskReferenceKind = 'jira' | 'github' | 'attachment'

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
    /** The checkout of the repository whose files are meant; the one the instance works on without it. */
    worktree?: string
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
    /** The checkout of the repository whose files are meant; the one the instance works on without it. */
    worktree?: string
}

export interface FileReferenceAddResponse {
    task: TaskDTO
    added: boolean
}

export interface FileReferenceRemoveRequest {
    id: string
    path: string
    /** The checkout of the repository whose files are meant; the one the instance works on without it. */
    worktree?: string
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
    /** The project's prefix in any letter case, or its name. */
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
    /** With `assignee`: the rules this change fires don't set another one (DEV-1596). */
    keep_assignee?: boolean | null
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
    /** Page of list rows, `[]` when the page is empty. Servers before DEV-2138 left it out then, so reads still check. */
    tasks: TaskDTO[]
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
    /** Its type is one of its project's `issue.bug_types`; absent when false. */
    bug?: boolean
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
    /** Closed in a done status that its project's `issue.wont_do_states` doesn't list. */
    completed: number
    /** Closed in a done status that its project's `issue.wont_do_states` lists; not in `completed` or any duration. */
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
    /** The types of the matching tasks that are bugs by their project's `issue.bug_types`. */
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
    tasks: SprintBacklogItem[]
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
 * The sprint times given as a date without a time, as `YYYY-MM-DD`. Their
 * timestamps are midnight in the server's zone, which can be another day here:
 * show these (`utils/sprintDates.ts`). A time given with a time is left out.
 */
export interface SprintDates {
    planned_start?: string
    planned_end?: string
    actual_start?: string
    actual_end?: string
    computed_end?: string
}

/**
 * Optional members are omitted (not `null`) by the server when unset and
 * omitted when empty for `warnings`.
 */
export interface SprintListItem {
    /** Unique in its folder only; the API client makes it unique (`utils/recordFolders.ts`). */
    id: number
    /** On a hub: the served folder that holds it, as `?folder=` takes it. */
    folder?: string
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
    dates?: SprintDates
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
    missing_sprints?: number[]
    integrity?: SprintIntegrityDiagnostics
    /** On a hub: every served folder, in the order the records are listed. */
    folders?: RecordFolder[]
}

/** A folder a hub serves, with its projects: its sprints and releases hold these projects' tickets. */
export interface RecordFolder {
    /** Its tasks folder, as `?folder=` takes it. */
    folder: string
    projects: string[]
    /** On the sprint list: sprint IDs its tickets name that have no sprint there; omitted when empty. */
    missing_sprints?: number[]
}

/** A release (DEV-393) with counts over its tickets. */
export interface ReleaseListItem {
    /** Unique in its folder only; the API client makes it unique (`utils/recordFolders.ts`). */
    id: number
    /** On a hub: the served folder that holds it, as `?folder=` takes it. */
    folder?: string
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
    /** On a hub: every served folder, in the order the records are listed. */
    folders?: RecordFolder[]
}

export interface ReleaseGetResponse {
    status: string
    release: ReleaseListItem
    /** How many of the release's tickets the query selects; all of them without one. */
    total: number
    /** One page of those tickets, as list rows. */
    tasks: TaskDTO[]
    history: TaskHistoryEntry[]
}

/** Which of a release's tickets to read, in the web search syntax; every ticket without `limit`. */
export interface ReleaseTasksQuery {
    query?: string
    limit?: number
    offset?: number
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
    /** Only for a move: the one release the tickets leave. Without it they leave all their other releases. */
    from?: ReleaseSelector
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
    /** Open tickets in no release, as list rows. */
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
    dates?: SprintDates
}

export interface SprintSummary {
    id: number
    label?: string | null
    status: string
    goal?: string | null
    starts_at?: string | null
    ends_at?: string | null
    computed_end?: string | null
    /** Left out while the sprint is open. */
    closed_at?: string | null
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
    /** Start of the day counted, with the server's UTC offset; its date part is that day. */
    date: string
    /** The remaining fields are left out on the days after today of an open sprint. */
    remaining_tasks?: number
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

/** Null or an empty value clears a field that may be null; the stored question has the empty value. */
export interface QuestionOptionSet {
    status?: string
    assignee?: string | null
    reporter?: string | null
    priority?: string
    type?: string
    due_date?: string | null
    effort?: string | null
    /** Replaces the task's tags. */
    tags?: string[] | null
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

/** `POST /api/tasks/comment/update`. */
export interface TaskCommentUpdateRequest {
    id: string
    /** Starting at 0, counting deleted comments. */
    index: number
    text: string
    /** DEV-2310: the comment's text as loaded: 409, with nothing written, when it has another one by then. */
    expected_text?: string | null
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
    error?: { code: string; message: string; details?: ApiErrorDetails }
    /** What automation rules changed while the request ran; left out when nothing. */
    rule_changes?: RuleChange[]
}

/** One field an automation rule changed on a ticket (DEV-1779). */
export interface RuleChange {
    id: string
    rule: string
    field: string
    old?: string
    new?: string
}

/** `/api/tasks/update` and `/api/tasks/status`: the task, and what the change meant for its agent job. */
export interface TaskChangeResponse extends ApiEnvelope<TaskDTO> {
    deferred?: JobOutcome
    dropped_job?: DroppedJob
}

/** `error.details`: which service error the answer names. Read `reason`, not the message text. */
export type ApiErrorDetails =
    | { reason: 'validation' | 'conflict' | 'serialization' | 'index' | 'config' | 'message'; message: string }
    | { reason: 'invalid_task_id' | 'task_not_found' | 'job_not_found'; id: string }
    /** `status`: how the job ended. */
    | { reason: 'job_ended'; id: string; status: string }
    | { reason: 'sprint_not_found'; sprint: number }
    | { reason: 'release_not_found'; release: number }
    | { reason: 'project_not_found'; project: string }
    /** `busy`: another writer holds the storage lock; the same request can succeed later. */
    | { reason: 'io'; message: string; busy?: boolean }
    | { reason: 'sprint_cleanup_failed'; sprint: number; source: ApiErrorDetails }
    | { reason: 'partly_changed'; changed: string[]; id: string; source: ApiErrorDetails }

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
    /** Statuses of a ticket closed without the work (DEV-1856); null/absent when unset. */
    issue_wont_do_states?: string[] | null
    /** Types that count as bugs in Insights (DEV-1875); null/absent when unset: the type Bug. */
    issue_bug_types?: string[] | null
    /** Statuses only the reporter and reviewers move a ticket out of (DEV-2551); null/absent when unset: NeedsReview and Review. */
    review_states?: string[] | null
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
    /** Which waiting tickets are announced, as a `lotar list` query (DEV-2571). */
    notifications_waiting_filter?: string | null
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
    agent_provider_health?: AgentProviderHealthConfig
    agent_planner?: Record<string, AgentPlannerConfig>
    agent_job_history?: AgentJobHistoryConfig
    agent_job_limits?: AgentJobLimitsConfig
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
    /** Statuses of a ticket closed without the work (DEV-1856); null/absent = off. */
    issue_wont_do_states?: string[] | null
    /** Types that count as bugs in Insights (DEV-1875); null/absent = the type Bug. */
    issue_bug_types?: string[] | null
    /** Statuses only the reporter and reviewers move a ticket out of (DEV-2551); null/absent = NeedsReview and Review. */
    review_states?: string[] | null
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
    /** Which waiting tickets are announced, as a `lotar list` query (DEV-2571). */
    notifications_waiting_filter?: string | null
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
    /** Statuses of a ticket closed without the work (DEV-1856); null/absent = inherit the global setting. */
    issue_wont_do_states?: string[] | null
    /** Types that count as bugs in Insights (DEV-1875); null/absent = inherit the global setting. */
    issue_bug_types?: string[] | null
    /** Statuses only the reporter and reviewers move a ticket out of (DEV-2551); null/absent = inherit the global setting. */
    review_states?: string[] | null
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
    /** Which waiting tickets are announced, as a `lotar list` query (DEV-2571). */
    notifications_waiting_filter?: string | null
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
    /** The version of the scope's config file, also when there is none: `expected_version` of a save. */
    version: string
}

/** Settings to save: a list as an array, everything else as text; a blank text clears the setting. */
export type ConfigSetValues = Record<string, string | string[]>

export interface ConfigSetRequest {
    values: ConfigSetValues
    project?: string
    global?: boolean
    /** The `version` that was loaded: 409 when the file changed since. */
    expected_version?: string
}

export interface ConfigSetResponse {
    updated: boolean
    warnings: string[]
    info: string[]
    errors: string[]
    /** The version of the config file after this save. */
    version: string
}

export interface AutomationInspectResponse {
    scope: string
    source: string
    scope_exists: boolean
    scope_yaml: string
    /** Left out when the rules that run are `scope_yaml` itself (DEV-1366). */
    effective_yaml?: string
    /** The version of the scope's file, also when there is none: `expected_version` of a save. */
    version: string
}

export interface AutomationSetRequest {
    yaml: string
    project?: string
    /** The `version` that was loaded: 409 when the file changed since. */
    expected_version?: string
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
    /** The entry's `comment`; without it, every comment on the line. */
    comment?: number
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
    /** Which comment on the line this is, counting from 1. */
    comment: number
    title: string
    annotation: string
    code_reference: string
    existing_key?: string | null
    task_id?: string | null
    original_line?: string | null
    updated_line?: string | null
    message?: string | null
}

/** A file the scan read only in part; `lines`: where reading stopped, one per unread part. */
export interface ScanPartialFile {
    file: string
    lines: number[]
}

/** A supported file the scan could not read, such as one that isn't UTF-8. */
export interface ScanUnreadFile {
    file: string
    reason: string
}

export interface ScanResponse {
    status: string
    dry_run: boolean
    project?: string | null
    summary: ScanSummary
    warnings: string[]
    info: string[]
    /** Absent when every file was read to its end. */
    partial_files?: ScanPartialFile[]
    /** Absent when every supported file could be read. */
    unread_files?: ScanUnreadFile[]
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
    /** On a hub: the served folder that holds it, as `?folder=` takes it. */
    folder?: string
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
    /** Left out when the report has none. */
    entries?: SyncReportEntry[]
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

/**
 * The `waiting_for_you` SSE event (DEV-1480): the tickets in every folder the server serves in a status their
 * project's `issue.waiting_states` lists, assigned to the server's user. Sent when a stream opens and whenever a task or
 * config change alters it.
 */
export interface WaitingForYouEvent {
    /** The server's user, as `@me` resolves; absent when it can't be found (the count is then 0). */
    assignee?: string
    count: number
    /** Every project's configured waiting statuses, each once; empty when none is set (no badge). */
    statuses: string[]
}

/** `POST /api/push/key` (DEV-2515): the key a browser subscribes with. */
export interface PushKey {
    /** The server's VAPID public key, base64url. */
    public_key: string
}

/** How one device is told about a kind of event (DEV-2529). */
export type PushLevel = 'sound' | 'silent' | 'off'

/** What one device is told about. */
export interface PushOptions {
    /** A ticket starts waiting for you. */
    waiting: PushLevel
    /** A ticket you follow changes. */
    followed: PushLevel
    /** A ticket is assigned to you. */
    assigned: PushLevel
    /** An agent job fails. */
    job_failed: PushLevel
    /** The agent queue stalls. */
    queue_stalled: PushLevel
    /** A sync or automation rule fails. */
    failure: PushLevel
    /** An automation rule's `notify` action. */
    automation: PushLevel
    /** Notifications stay on screen until dismissed, where the browser can do it. */
    keep_on_screen: boolean
}

/** Whether this server notifies one browser, and of what: the answer of the other `/api/push/` endpoints. */
export interface PushDevice {
    subscribed: boolean
    /** The defaults for a browser that isn't subscribed. */
    options: PushOptions
}

/** `POST /api/push/options`: what a subscribed browser is told about from now on. */
export interface PushOptionsRequest {
    endpoint: string
    options: PushOptions
}

/** `POST /api/push/follow`: follow or unfollow a ticket. */
export interface PushFollowRequest {
    id: string
    following: boolean
}

/** `GET` and `POST /api/push/follow`. */
export interface PushFollow {
    following: boolean
    /** Whether any device has notifications on, so that following tells somebody. */
    devices: boolean
}

/** `POST /api/push/subscribe`: a browser's `PushSubscription.toJSON()`. */
export interface PushSubscribeRequest {
    endpoint: string
    keys: { p256dh: string; auth: string }
}

/** `POST /api/push/unsubscribe` and `POST /api/push/test`: the subscription they are for. */
export interface PushEndpointRequest {
    endpoint: string
}

/** `GET /api/capabilities` (DEV-1214): what this server can do, so the UI shows only the features it has. */
export interface ServerCapabilities {
    agents: AgentCapabilities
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

/** A `task_created`, `task_updated` or `task_deleted` event: the task's fields (when the API wrote it) and who did it. */
export type TaskEvent = Partial<TaskDTO> & { triggered_by?: string }

/** A `task_restored` event may nest the task. */
export type TaskRestoredEvent = TaskEvent & { task?: Partial<TaskDTO> }

/** A `task_order_changed` event: the new order of one sprint, or of the backlog without `sprint_id`. */
export interface TaskOrderChangedEvent {
    tasks: string[]
    sprint_id?: number | null
}

/** A `sync_started`, `sync_progress`, `sync_completed` or `sync_failed` event; the fields depend on the kind. */
export interface SyncEvent {
    run_id?: string
    direction?: string
    remote?: string
    project?: string | null
    dry_run?: boolean
    started_at?: string
    finished_at?: string
    summary?: SyncResponse['summary']
    entry?: SyncReportEntry
    report?: SyncReportMeta
    error?: string
}
