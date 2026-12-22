/**
 * Centralised task store — singleton shared by all pages.
 *
 * ## DEV-65 state contract
 *
 * The store is split into two layers:
 *
 * 1. **Entity layer** — `_map` is a normalized `Map<id, TaskDTO>` shared by
 *    every consumer. Entities are written only through guarded helpers:
 *    *live* writes (SSE DTOs, panel upserts, API mutation responses) always
 *    apply, while *response* writes (query refresh/fetchOne completions) are checked
 *    against a monotonic write clock and delete tombstones so a late response
 *    can never overwrite a newer entity published by SSE/panel, nor resurrect
 *    a task deleted after that request started.
 *
 * 2. **Query layer** — every server filter maps to a keyed query entry owning
 *    the ordered result: membership IDs, a per-query rank ledger preserving
 *    the DEV-57 server response order, the server total, status/error, and a
 *    request generation counter. Only the server decides membership: entity
 *    upserts (SSE/panel/fetchOne) never mutate query membership, and a query
 *    refresh REPLACES membership with the authoritative response. Completions
 *    from an older generation are rejected — including their status/error —
 *    so out-of-order responses cannot publish old query data.
 *
 * Consumers obtain a `TaskQueryHandle` via `getQuery(filter)`. Handles can be
 * `retain()`ed while their consumer is mounted; task SSE events then schedule
 * a debounced authoritative refresh of every retained query (per task since
 * DEV-692, see below), so tasks moving
 * in or out of a filter converge without any client-side predicate engine
 * (the server stays the only filter authority).
 *
 * DEV-274 coalescing: an invalidation never discards a refresh that is
 * already running. The running refresh publishes, and every invalidation that
 * arrived meanwhile collapses into ONE trailing refresh, so a steady stream of
 * events cannot keep a slow list in `loading` forever. Full-DTO events are
 * written to the entity map at once; the watcher's id-only echo of the same
 * write skips its single-task fetch.
 *
 * DEV-692 per-task refresh: list rows (`isListRow`) leave out the
 * description, comments and history; a row of the same `modified` as the
 * entity keeps the entity's copies. A task event or mutation does not reload
 * every retained query: each asks `list?ids=<changed ids>` (debounced; a burst
 * shares one request per query) and places the answered rows at the server's
 * `positions`, dropping requested tasks the server left out. A query reloads
 * in full instead while a full reload runs or is due, when its rows are not
 * one whole server answer (`exact`), with more than `MAX_PENDING_IDS` tasks
 * pending, or when the `ids=` request fails. A windowed query (DEV-1363) also
 * asks where its first unchanged row now stands and rebuilds its page from
 * that; when a place in it holds a task it never loaded, it asks once more
 * with the events that arrived meanwhile, then reloads the page.
 * SSE reconnects and the calendar day roll (`invalidateQueries`) always
 * reload in full.
 *
 * ## DEV-92 soft deletion
 *
 * Deleting is soft by default: the entity is tombstoned IN PLACE with
 * `deleted_at` (trash DTO) instead of being evicted; hard delete evicts and
 * tombstones as before. Each query renders only entities matching its
 * `deletion` filter mode (active/deleted/all), so a trash DTO in the shared
 * map can never leak into an active query's rows — or vice versa. Because
 * soft delete/restore preserve `modified`, deletion-state transitions stamp
 * a separate `deletionRevisions` clock; `applyResponseEntity` rejects any
 * response whose deletion state contradicts a transition newer than the
 * request, regardless of modified ordering. The `task_deleted` SSE event is
 * metadata-only for BOTH soft and hard deletes, so the handler marks
 * optimistically and reconciles through `GET include_deleted` (404 ⇒ hard).
 *
 * Causality rules for hard evidence: a tombstone blocks a response only
 * when stamped strictly AFTER the request started (`>`), so a fresh
 * post-delete query can hydrate a physically deleted and recreated ID;
 * confirmed-404 fetches never evict an entity whose revisions are newer
 * than the request; and mutation outcomes (remove/restore/update/add) apply
 * through the same lifecycle guards — a late response never flips a state
 * that a newer live write already decided. Public `upsert` is the
 * mutation-response channel: plain snapshots cannot resurrect a
 * hard-tombstoned ID or clear a live soft tombstone; authoritative clears
 * (`store.restore`, the panel `restored` emit) pass `{ restore: true }`,
 * and SSE DTOs use the internal always-live write path.
 */
import { errorText } from '../utils/errors'
import { computed, shallowRef, triggerRef, type ComputedRef, type ShallowRef, watch } from 'vue'
import type { ApiClient } from '../api/client'
import { api } from '../api/client'
import type {
    TaskCreate,
    TaskDTO,
    TaskDeleteResponse,
    TaskListFilter,
    TaskListResponse,
    TaskUpdate,
} from '../api/types'
import { isListRow } from '../api/types'
import { track } from '../utils/reactivity'
import { displayText, isDeletedTask, projectOf } from '../utils/text'
import { registerTaskQueryInvalidator } from './useCompletionPolicy'
import { features, type FeatureExtension } from '../features/registry'
import { useSse } from './useSse'

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

export type StoreStatus = 'idle' | 'loading' | 'ready' | 'error'

export interface TaskQueryHandle {
    /** Canonical key of the filter this query was created from. */
    readonly key: string
    /**
     * True once this query has published a good server snapshot. While a newly
     * adopted query is still pending (no snapshot), consumers can keep
     * rendering the previous query's rows instead of a false empty state.
     */
    readonly hasSnapshot: ShallowRef<boolean>
    /** Ordered membership IDs from the last authoritative server response. */
    readonly ids: ShallowRef<readonly string[]>
    /**
     * Authority order ledger (DEV-57): insertion rank of every task in the
     * server's global response order for THIS query. SSE/entity writes never
     * touch ranks; only a completed refresh rewrites them.
     */
    readonly ranks: ShallowRef<Map<string, number>>
    /** Total the server reported for this query. */
    readonly total: ShallowRef<number>
    /**
     * DEV-1400: while a refresh loads its pages, the rows it has received and the rows it will load; null when
     * no refresh runs or its first page hasn't answered yet.
     */
    readonly progress: ShallowRef<QueryProgress | null>
    readonly status: ShallowRef<StoreStatus>
    readonly error: ShallowRef<string | null>
    readonly lastSyncAt: ShallowRef<number>
    /** Members resolved against the entity map, in `ids` order. */
    readonly tasks: ComputedRef<TaskDTO[]>
    /**
     * Authoritative refresh: replaces membership with the full server response
     * (all pages, the first `rowLimit` rows of a capped query, or the one
     * page of a windowed query). Stale completions of earlier refreshes are
     * rejected.
     */
    refresh(opts?: QueryRefreshOptions): Promise<void>
    /**
     * DEV-1355: a capped query loads its next `count` rows after the ones it
     * has and raises its cap by as many; later refreshes keep the raised cap.
     * No-op for an uncapped query, or once every row is loaded.
     */
    loadMore(count: number): Promise<void>
    /**
     * Live subscription. Retained queries are refreshed (debounced) after task
     * SSE events so membership moves converge on every mounted consumer.
     */
    retain(): void
    release(): void
}

export interface QueryProgress {
    loaded: number
    total: number
}

export interface QueryRefreshOptions {
    /** Page size for the pagination loop (default 200). */
    pageSize?: number
}

export interface QueryOptions {
    /**
     * DEV-1355: load only the first `rowLimit` rows of the server's answer
     * (`total` still counts every match). A capped query has its own key, so
     * it never shares rows with an uncapped one; the latest `getQuery` call
     * sets the cap of later refreshes.
     */
    rowLimit?: number
    /**
     * DEV-1363: load only the rows `offset` to `offset + limit` of the server's
     * answer, in one request (`total` still counts every match). A windowed
     * query has its own key per window, so it never shares rows with another.
     * Takes precedence over `rowLimit`.
     */
    window?: { offset: number; limit: number }
}

export interface TaskStoreState {
    /**
     * Normalized entity map keyed by task ID. Shared by all queries; query
     * refreshes merge entities in but never clear unrelated entities.
     * Exposed as readonly for tests.
     */
    readonly _map: ShallowRef<Map<string, TaskDTO>>
    /** Monotonically increasing counter bumped on every entity mutation. */
    readonly version: ShallowRef<number>

    // -- Keyed queries ----------------------------------------------------------
    /** Get (or create) the keyed query handle for `filter`. */
    getQuery(filter?: TaskListFilter, opts?: QueryOptions): TaskQueryHandle

    // -- Fetch / refresh --------------------------------------------------------
    /**
     * Fetch or re-fetch a single task by ID and upsert it into the entity map.
     * On 404/410 the strict endpoint is retried with `include_deleted` (DEV-92)
     * before the task is considered hard-deleted; only a double miss evicts +
     * tombstones. Transient failures keep the entity and surface the message
     * through `fetchOneError`.
     */
    fetchOne(id: string, opts?: { includeDeleted?: boolean }): Promise<TaskDTO | null>
    /** Last transient fetchOne failure message (entity was retained). Cleared on the next call. */
    readonly fetchOneError: ShallowRef<string | null>
    /**
     * DEV-21: schedule a debounced authoritative refresh of every RETAINED
     * query (same primitive task SSE events use). Used when the server
     * calendar day rolls so embedded task_state metadata is refetched.
     */
    invalidateQueries(): void

    // -- Mutations (API + store) -----------------------------------------------
    add(payload: TaskCreate): Promise<TaskDTO>
    update(id: string, patch: TaskUpdate): Promise<TaskDTO>
    /**
     * DEV-92: soft-delete by default (entity is tombstoned in-place with
     * `deleted_at` and disappears from active queries); `hard: true` removes
     * the file and evicts + tombstones the entity. Returns the server's
     * deletion report (retained blobs / incoming relationships as warnings).
     */
    remove(id: string, opts?: { project?: string; hard?: boolean }): Promise<TaskDeleteResponse>
    /** DEV-92: restore a soft-deleted task (same `modified`; lifecycle only). */
    restore(id: string, project?: string): Promise<TaskDTO>
    /** DEV-4: archive a task (`archive = false` brings it back). */
    setArchived(id: string, archive: boolean, project?: string): Promise<TaskDTO>
    /**
     * DEV-92: restore a soft-deleted task (same `modified`; lifecycle only).
     * Ordinary `upsert` snapshots cannot clear a live tombstone — restore
     * flows (`store.restore`, the panel's restored emit) pass this flag.
     */
    upsert(task: TaskDTO, opts?: { restore?: boolean }): void
    /** DEV-995: the write clock; capture it when a request starts, for `applyResponse`. */
    requestClock(): number
    /**
     * DEV-995: write a response to a request started at `requestClock`
     * unless the store got a newer version or lifecycle change meanwhile.
     */
    applyResponse(task: TaskDTO, requestClock: number): void
    /** Remove the entity without an API call (SSE hard delete). Tombstones the ID. */
    evict(id: string): void
    /**
     * DEV-92: hard-tombstone probe for panel lifecycle watchers. Reactive only
     * in combination with `version` (tombstone writes bump it).
     */
    isHardDeleted(id: string): boolean

    // -- SSE lifecycle ---------------------------------------------------------
    connectSse(): void
    disconnectSse(): void
    readonly sseConnected: ShallowRef<boolean>

    /** Register a callback for task_error SSE events (file parse failures). */
    onTaskError(cb: (payload: { id: string; message: string }) => void): () => void
}

// ---------------------------------------------------------------------------
// Implementation
// ---------------------------------------------------------------------------

interface QueryEntry {
    key: string
    /** Immutable filter snapshot this query is authoritative for. */
    filter: TaskListFilter
    /** Per-query request generation; older completions are rejected. */
    generation: number
    liveHandles: number
    /** Currently running refreshes for this entry. */
    inFlight: number
    /** Generation of the running authoritative refresh, if any (DEV-274). */
    runningGeneration: number | null
    /** Invalidated while a refresh was running: owes one trailing refresh. */
    dirty: boolean
    /** True once a good server snapshot has been published. */
    hasSnapshot: ShallowRef<boolean>
    refreshTimer: ReturnType<typeof setTimeout> | null
    ids: ShallowRef<readonly string[]>
    ranks: ShallowRef<Map<string, number>>
    total: ShallowRef<number>
    progress: ShallowRef<QueryProgress | null>
    status: ShallowRef<StoreStatus>
    error: ShallowRef<string | null>
    lastSyncAt: ShallowRef<number>
    /** The last refresh loaded every page of the server's answer, in its order (DEV-692). */
    exact: boolean
    /** DEV-1355: most rows a refresh loads; unset loads every page. */
    rowLimit?: number
    /** DEV-1355: the `loadMore` on its way; a second call while it runs shares it. */
    moreInFlight: Promise<void> | null
    /** DEV-1363: the one page of rows this query loads; unset loads every page. */
    window?: { offset: number; limit: number }
    /** DEV-1363: the last `ids=` answer could not place the window's rows; the next miss reloads it. */
    windowMissed: boolean
    /** Tasks whose membership an `ids=` request will settle (DEV-692). */
    pendingIds: Set<string>
    idsTimer: ReturnType<typeof setTimeout> | null
    /** Per task: the latest `ids=` request that asked for it; older answers for it are dropped. */
    idRequests: Map<string, number>
    /** DEV-1365: when the latest live refresh (`ids=` or full) of this query started (Date.now()). */
    liveAt: number
}

// The server scans every task file per request, so full-list views fetch in
// large pages, and fetch the pages after the first concurrently.
const DEFAULT_PAGE_SIZE = 1000
const PAGE_CONCURRENCY = 4
const MAX_PAGES = 10_000
/** Debounce for SSE-triggered authoritative refreshes of retained queries. */
const LIVE_REFRESH_DEBOUNCE_MS = 250
/** DEV-1365: a retained query's live refreshes (`ids=` or full) start at most this often. */
const LIVE_REFRESH_MIN_INTERVAL_MS = 1000
/** Debounce for fswatcher task_updated (ID-only) single-task fetches. */
const FETCH_ONE_DEBOUNCE_MS = 150
/**
 * DEV-274: an API write emits its full DTO and then the file watcher's
 * id-only echo of the same write. Within this window after a full DTO for an
 * id, the echo's single-task fetch is redundant and skipped.
 */
const FULL_DTO_ECHO_MS = 2000
/**
 * DEV-692: an event refreshes each retained list by asking the server for
 * just the changed tasks (`ids=`). More pending tasks than this reload the
 * list in full instead.
 */
const MAX_PENDING_IDS = 50
/** DEV-692: list rows leave these out; a row keeps the entity's copy when it is the same version. */
const LIST_ROW_OMITS = ['description', 'comments', 'history'] as const
/** Paging params are per-request only; they must not fork the query key. */
const PAGING_KEYS = new Set(['limit', 'offset', 'page'])

function canonicalQueryKey(filter: TaskListFilter = {}): string {
    const source = filter as Record<string, unknown>
    const parts: string[] = []
    for (const key of Object.keys(source).sort()) {
        if (PAGING_KEYS.has(key)) continue
        const value = source[key]
        if (value === undefined || value === null || value === '') continue
        if (Array.isArray(value)) {
            const items = (value as unknown[]).map((item) => displayText(item)).sort()
            parts.push(`${key}=[${items.join(',')}]`)
        } else if (typeof value === 'object') {
            parts.push(`${key}=${JSON.stringify(value)}`)
        } else {
            parts.push(`${key}=${displayText(value)}`)
        }
    }
    return parts.length ? parts.join('&') : '*'
}

/** DEV-92 deletion visibility a query was created with. */
export type DeletionMode = 'active' | 'deleted' | 'all'

export function deletionModeOfFilter(filter?: TaskListFilter): DeletionMode {
    const value = filter?.deletion
    return value === 'deleted' || value === 'all' ? value : 'active'
}

export function matchesDeletionMode(task: TaskDTO, mode: DeletionMode): boolean {
    if (mode === 'all') return true
    const deleted = isDeletedTask(task)
    return mode === 'deleted' ? deleted : !deleted
}

/** DEV-4 archive visibility a query was created with. */
export type ArchivedMode = 'no' | 'yes' | 'all'

export function archivedModeOfFilter(filter?: TaskListFilter): ArchivedMode {
    const value = filter?.archived
    return value === 'yes' || value === 'all' ? value : 'no'
}

/** Whether a task renders for a query's deletion and archive visibility. */
export function matchesVisibility(task: TaskDTO, filter?: TaskListFilter): boolean {
    const archivedMode = archivedModeOfFilter(filter)
    const archived = Boolean(task.archived)
    if (archivedMode === 'no' && archived) return false
    if (archivedMode === 'yes' && !archived) return false
    return matchesDeletionMode(task, deletionModeOfFilter(filter))
}

function createTaskStore(client: ApiClient): TaskStoreState {
    const _map = shallowRef<Map<string, TaskDTO>>(new Map())
    const version = shallowRef(0)
    const sseConnected = shallowRef(false)
    const fetchOneError = shallowRef<string | null>(null)

    // ---- entity guards (DEV-65) ---------------------------------------------
    // Monotonic write clock: every entity write/delete stamps an increasing
    // revision. In-flight requests capture the clock at start and their
    // responses may only apply if nothing newer happened to that entity.
    let writeClock = 0
    const entityRevisions = new Map<string, number>()
    const tombstones = new Map<string, number>()
    // DEV-92 deletion lifecycle revisions: stamped whenever an entity's
    // deleted_at presence changes (soft-delete mark, restore, trash DTO). Soft
    // delete/restore preserve `modified`, so `compareModified` alone cannot
    // reject a stale response that carries a different deletion state; this
    // explicit freshness guard does.
    const deletionRevisions = new Map<string, number>()

    // ---- keyed queries -------------------------------------------------------
    const queries = new Map<string, QueryEntry>()

    // SSE connection handle
    let sseHandle: ReturnType<typeof useSse> | null = null
    const sseCleaners: Array<() => void> = []

    // Debounce tracker for single-task fetches: fswatcher task_updated
    // (ID-only) events fetch the strict task; task_deleted events reconcile
    // through the trash endpoint (the event is metadata-only for BOTH soft
    // and hard deletes, so only the server can distinguish them).
    const pendingFetches = new Map<string, { timer: ReturnType<typeof setTimeout>; includeDeleted: boolean }>()
    // DEV-274: when a full-DTO SSE event last updated each id (Date.now()).
    const fullDtoAppliedAt = new Map<string, number>()
    // DEV-1365: id-only events whose task a retained query's `ids=` answer
    // refreshes instead of `tasks/get`, each with the tick of its newest event.
    // Only a response requested after that tick answers it.
    const awaitedEntities = new Map<string, number>()
    let awaitTick = 0

    /** A response requested at tick `asOf` returned task `id`: it answers the events up to then. */
    function answerAwaited(id: string, asOf: number): void {
        if ((awaitedEntities.get(id) ?? Infinity) <= asOf) awaitedEntities.delete(id)
    }

    function noteFullDto(id: string) {
        const now = Date.now()
        for (const [key, at] of fullDtoAppliedAt) {
            if (now - at > FULL_DTO_ECHO_MS) fullDtoAppliedAt.delete(key)
        }
        fullDtoAppliedAt.set(id, now)
        awaitedEntities.delete(id)
        // A strict fetch queued by an earlier id-only event would only return
        // this DTO (or an older one) now.
        const pending = pendingFetches.get(id)
        if (pending && !pending.includeDeleted) {
            clearTimeout(pending.timer)
            pendingFetches.delete(id)
        }
    }

    function fullDtoJustApplied(id: string): boolean {
        const at = fullDtoAppliedAt.get(id)
        return at !== undefined && Date.now() - at <= FULL_DTO_ECHO_MS
    }

    function scheduleFetchOne(id: string, includeDeleted: boolean) {
        const existing = pendingFetches.get(id)
        if (existing) clearTimeout(existing.timer)
        pendingFetches.set(id, {
            timer: setTimeout(() => {
                pendingFetches.delete(id)
                void fetchOne(id, { includeDeleted })
            }, FETCH_ONE_DEBOUNCE_MS),
            includeDeleted,
        })
    }

    // Error listeners for task_error SSE events
    const errorListeners = new Set<(payload: { id: string; message: string }) => void>()

    // ---- helpers -----------------------------------------------------------

    // Inside `batchWrites` the writes of one answer share one change notice (DEV-1400).
    let batchDepth = 0
    let batchChanged = false

    function bump() {
        if (batchDepth > 0) {
            batchChanged = true
            return
        }
        version.value += 1
        triggerRef(_map)
    }

    /**
     * Run `write` with one change notice for all its writes: a page of 1,000 rows otherwise re-runs every
     * synchronous watcher of the task list 1,000 times (DEV-1400).
     */
    function batchWrites(write: () => void): void {
        batchDepth += 1
        try {
            write()
        } finally {
            batchDepth -= 1
            if (batchDepth === 0 && batchChanged) {
                batchChanged = false
                bump()
            }
        }
    }

    /** Live entity write (SSE DTO, panel upsert, API mutation response). */
    function writeEntity(task: TaskDTO): void {
        if (!task.id) return
        const previous = _map.value.get(task.id)
        const deletionTransitioned = !!previous && previous.deleted_at !== task.deleted_at
        _map.value.set(task.id, task)
        const revision = ++writeClock
        entityRevisions.set(task.id, revision)
        if (deletionTransitioned || !previous) deletionRevisions.set(task.id, revision)
        tombstones.delete(task.id)
        bump()
    }

    /**
     * Delete + tombstone. The tombstone revision prevents a stale in-flight
     * response from resurrecting the task.
     */
    function tombstoneEntity(id: string): void {
        if (!_map.value.has(id)) {
            if (!tombstones.has(id)) tombstones.set(id, ++writeClock)
            return
        }
        _map.value.delete(id)
        entityRevisions.delete(id)
        deletionRevisions.delete(id)
        tombstones.set(id, ++writeClock)
        bump()
    }

    /**
     * DEV-92: soft-delete mark. The entity stays in the map (trash queries
     * render it) but carries `deleted_at`, so active queries hide it. The
     * write bumps the entity + deletion revisions, which protects against
     * stale in-flight responses resurrecting an active row.
     */
    function markDeleted(id: string, deletedAt?: string | null): void {
        const existing = _map.value.get(id)
        if (isDeletedTask(existing)) {
            // Already soft-deleted: idempotent (repeat deletes keep the stamp).
            return
        }
        const stamp = typeof deletedAt === 'string' && deletedAt ? deletedAt : new Date().toISOString()
        if (existing) {
            writeEntity({ ...existing, deleted_at: stamp })
        } else {
            // Unknown locally: keep a minimal trash stub so active queries cannot
            // resurrect the row from a stale response; the reconciliation fetch /
            // authoritative refresh replaces it with the full DTO.
            writeEntity({ id, title: '', deleted_at: stamp } as TaskDTO)
        }
    }

    function compareModified(next: string | undefined, current: string | undefined): number {
        const a = next ? Date.parse(next) : NaN
        const b = current ? Date.parse(current) : NaN
        if (Number.isNaN(a) || Number.isNaN(b)) return 0
        return a < b ? -1 : a > b ? 1 : 0
    }

    /**
     * Apply an entity from an asynchronous RESPONSE, guarded against newer
     * writes that happened while the request was in flight:
     * - a tombstone stamped after the request started wins (no resurrection);
     * - an entity written live after the request started (SSE/panel) wins on
     *   ties and older response snapshots;
     * - an older response snapshot than what we already hold is dropped.
     */
    function applyResponseEntity(task: TaskDTO, requestClock: number): boolean {
        const id = task.id
        if (!id) return false
        // A tombstone stamped STRICTLY AFTER the request started makes the
        // response pre-delete evidence; an equal/older stamp means the request
        // was issued after the delete applied, so its snapshot is post-delete
        // (absence or a recreated task) and must be allowed through — `>=` here
        // would permanently block re-hydration of a physically deleted and
        // recreated ID when no other clock write happened in between.
        const tomb = tombstones.get(id)
        if (tomb !== undefined && tomb > requestClock) return false
        // DEV-92: a deletion lifecycle transition (soft delete / restore) that
        // happened after this request started wins over the response even when
        // `modified` is unchanged or newer — the response's deletion state is
        // stale by definition.
        const deletionRev = deletionRevisions.get(id)
        if (deletionRev !== undefined && deletionRev > requestClock) {
            const currentDeleted = isDeletedTask(_map.value.get(id))
            if (currentDeleted !== isDeletedTask(task)) return false
        }
        const existing = _map.value.get(id)
        if (existing?.modified) {
            // DEV-92 local tombstone stubs carry no `modified`; they are always
            // replaceable by an authoritative DTO (the deletion-state guard above
            // still shields the lifecycle).
            const existingRev = entityRevisions.get(id) ?? 0
            const cmp = compareModified(task.modified, existing.modified)
            if (existingRev > requestClock ? cmp <= 0 : cmp < 0) return false
            if (cmp === 0 && isListRow(task)) {
                writeEntity(withKeptDetails(task, existing))
                return true
            }
        }
        writeEntity(task)
        return true
    }

    /** A list row of the same version as `existing`, with the details only `existing` has (DEV-692). */
    function withKeptDetails(row: TaskDTO, existing: TaskDTO): TaskDTO {
        const merged: Record<string, unknown> = { ...row }
        const held = existing as unknown as Record<string, unknown>
        for (const key of LIST_ROW_OMITS) {
            if (merged[key] === undefined && held[key] !== undefined) merged[key] = held[key]
        }
        return merged as unknown as TaskDTO
    }

    /** True when a live write newer than `requestClock` touched the entity. */
    function hasNewerEntityWrite(id: string, requestClock: number): boolean {
        if (!_map.value.has(id)) return false
        if ((entityRevisions.get(id) ?? 0) > requestClock) return true
        if ((deletionRevisions.get(id) ?? 0) > requestClock) return true
        return false
    }

    /**
     * DEV-92: apply a MUTATION RESPONSE (remove/restore/update/add outcome) as
     * a live write, but never let a response that completed while a NEWER
     * lifecycle transition (or hard delete) landed flip the current state:
     * - a hard tombstone newer than the request blocks the write entirely;
     * - a deletion transition newer than the request blocks a DTO whose
     *   deleted_at presence disagrees with the current state (stale
     *   pre-delete active snapshot after a soft delete, or a stale restore
     *   DTO after a newer soft delete).
     * Content-only agreement still applies through the ordinary live write.
     */
    function applyMutationOutcome(task: TaskDTO, requestClock: number): boolean {
        const id = task.id
        if (!id) return false
        const tomb = tombstones.get(id)
        if (tomb !== undefined && tomb > requestClock) return false
        const deletionRev = deletionRevisions.get(id)
        if (deletionRev !== undefined && deletionRev > requestClock) {
            if (isDeletedTask(_map.value.get(id)) !== isDeletedTask(task)) return false
        }
        writeEntity(task)
        return true
    }

    /**
     * DEV-92: apply a soft-delete mutation outcome. If the entity was
     * restored/recreated by a newer live write while the request was in
     * flight, the late `deleted:true` response must not re-delete it.
     */
    function applySoftDeleteOutcome(id: string, requestClock: number): boolean {
        const tomb = tombstones.get(id)
        if (tomb !== undefined && tomb > requestClock) return false
        const deletionRev = deletionRevisions.get(id)
        if (deletionRev !== undefined && deletionRev > requestClock) {
            // A newer transition already decided the lifecycle; only honor our
            // outcome when it agrees (already deleted).
            return isDeletedTask(_map.value.get(id))
        }
        markDeleted(id)
        return true
    }

    /**
     * DEV-92: apply a hard-delete mutation outcome. A newer live write (e.g. a
     * recreated/restored entity that landed while the request was in flight)
     * wins over the late eviction.
     */
    function applyHardDeleteOutcome(id: string, requestClock: number): void {
        if (hasNewerEntityWrite(id, requestClock)) return
        tombstoneEntity(id)
    }

    function ensureQuery(filter: TaskListFilter = {}, opts: QueryOptions = {}): QueryEntry {
        const window = opts.window
            ? { offset: Math.max(0, Math.floor(opts.window.offset)), limit: Math.max(1, Math.floor(opts.window.limit)) }
            : undefined
        const capped = !window && typeof opts.rowLimit === 'number' && opts.rowLimit > 0
        const base = canonicalQueryKey(filter)
        const key = window ? `${base}#window=${window.offset}+${window.limit}` : capped ? `${base}#capped` : base
        let entry = queries.get(key)
        if (!entry) {
            entry = {
                key,
                filter: { ...filter },
                generation: 0,
                liveHandles: 0,
                inFlight: 0,
                runningGeneration: null,
                dirty: false,
                hasSnapshot: shallowRef(false),
                refreshTimer: null,
                ids: shallowRef<readonly string[]>([]),
                ranks: shallowRef<Map<string, number>>(new Map()),
                total: shallowRef(0),
                progress: shallowRef<QueryProgress | null>(null),
                status: shallowRef<StoreStatus>('idle'),
                error: shallowRef<string | null>(null),
                lastSyncAt: shallowRef(0),
                exact: false,
                pendingIds: new Set(),
                idsTimer: null,
                idRequests: new Map(),
                liveAt: 0,
                moreInFlight: null,
                window,
                windowMissed: false,
            }
            queries.set(key, entry)
        }
        if (capped) entry.rowLimit = opts.rowLimit
        return entry
    }

    function clearEntryTimer(entry: QueryEntry): void {
        if (entry.refreshTimer !== null) {
            clearTimeout(entry.refreshTimer)
            entry.refreshTimer = null
        }
    }

    /** Read through a call: invalidations during a refresh's awaits set `dirty` again, which narrowing cannot see. */
    function isDirty(entry: QueryEntry): boolean {
        return entry.dirty
    }

    /** True while the entry's current-generation refresh is still running. */
    function isRefreshRunning(entry: QueryEntry): boolean {
        return entry.runningGeneration !== null && entry.runningGeneration === entry.generation
    }

    function scheduleEntryRefresh(entry: QueryEntry): void {
        if (entry.refreshTimer !== null) return
        entry.refreshTimer = setTimeout(() => {
            entry.refreshTimer = null
            if (entry.liveHandles <= 0) return
            if (isRefreshRunning(entry)) {
                entry.dirty = true
                return
            }
            entry.liveAt = Date.now()
            void runQueryRefresh(entry)
        }, liveDelay(entry))
    }

    /** DEV-1365: wait for a burst to settle, and keep one second between a query's live refreshes. */
    function liveDelay(entry: QueryEntry): number {
        return Math.max(LIVE_REFRESH_DEBOUNCE_MS, entry.liveAt + LIVE_REFRESH_MIN_INTERVAL_MS - Date.now())
    }

    function scheduleIdsRefresh(entry: QueryEntry): void {
        if (entry.idsTimer !== null) return
        entry.idsTimer = setTimeout(() => {
            entry.idsTimer = null
            void runIdsRefresh(entry)
        }, liveDelay(entry))
    }

    /**
     * Invalidate one retained query (DEV-274). With no refresh running, a
     * debounced authoritative refresh is scheduled; events inside the window
     * share it. A running refresh is NOT superseded: it publishes, then the
     * entry runs one trailing refresh covering every invalidation that arrived
     * meanwhile. Superseding it instead would leave a list that takes longer
     * to load than the gap between events in `loading` forever.
     */
    function invalidateEntry(entry: QueryEntry): void {
        if (entry.liveHandles <= 0) return
        if (isRefreshRunning(entry)) {
            entry.dirty = true
            return
        }
        scheduleEntryRefresh(entry)
    }

    function invalidateRetainedQueries(): void {
        for (const entry of queries.values()) invalidateEntry(entry)
    }

    /** Refreshes the queries whose filter a feature's events affect (DEV-1292). */
    function invalidateQueriesOf({ affects }: FeatureExtension['taskQueries']): void {
        for (const entry of queries.values()) {
            if (affects(entry.filter)) invalidateEntry(entry)
        }
    }

    function clearPendingIds(entry: QueryEntry): void {
        if (entry.idsTimer !== null) {
            clearTimeout(entry.idsTimer)
            entry.idsTimer = null
        }
        entry.pendingIds.clear()
    }

    /**
     * DEV-692: tasks `ids` changed. Each retained query asks the server where
     * just those tasks stand in it (`ids=`, debounced so a burst shares one
     * request) instead of reloading every row. A query reloads in full when a
     * full reload is due anyway, when its rows are not one whole server
     * answer, or when too many tasks are pending. DEV-1365: tasks that change
     * while a full load runs wait for it and then share one `ids=` request; a
     * trailing full reload here kept a list that loads slower than agents
     * write reloading for good.
     */
    function invalidateTaskIds(ids: Iterable<string>): void {
        const changed = Array.from(new Set(Array.from(ids).filter(Boolean)))
        if (!changed.length) return
        for (const entry of queries.values()) {
            if (entry.liveHandles <= 0) continue
            const running = isRefreshRunning(entry)
            if (entry.dirty || entry.refreshTimer !== null || (!entry.exact && !running)) {
                clearPendingIds(entry)
                invalidateEntry(entry)
                continue
            }
            for (const id of changed) entry.pendingIds.add(id)
            if (entry.pendingIds.size > MAX_PENDING_IDS) {
                clearPendingIds(entry)
                invalidateEntry(entry)
                continue
            }
            // A running full load asks for the pending tasks once it has published.
            if (!running) scheduleIdsRefresh(entry)
        }
    }

    /**
     * DEV-1365: an id-only event's task. When a retained query's `ids=` request
     * will answer it, that answer updates the entity and no `tasks/get` goes
     * out; the task is fetched only if no query returns it.
     */
    function refreshEntitySoon(id: string): void {
        let queried = false
        for (const entry of queries.values()) {
            if (entry.liveHandles > 0 && entry.pendingIds.has(id)) queried = true
        }
        if (queried) awaitedEntities.set(id, ++awaitTick)
        else scheduleFetchOne(id, false)
    }

    /** True while a live query may still answer task `id`: it is pending there, or a full load is running or due. */
    function mayStillAnswer(id: string): boolean {
        for (const entry of queries.values()) {
            if (entry.liveHandles <= 0) continue
            if (entry.pendingIds.has(id) || entry.idRequests.has(id)) return true
            if (isRefreshRunning(entry) || entry.refreshTimer !== null || entry.dirty) return true
        }
        return false
    }

    /** Fetch the awaited tasks no query can answer any more (DEV-1365). */
    function settleAwaitedEntities(): void {
        for (const id of awaitedEntities.keys()) {
            if (mayStillAnswer(id)) continue
            awaitedEntities.delete(id)
            scheduleFetchOne(id, false)
        }
    }

    let idsRequestSeq = 0

    /** Drop request `seq`'s markers for `requested`; returns the upper-cased ids it still owned. */
    function retireIdRequests(entry: QueryEntry, requested: string[], seq: number): Set<string> {
        const owned = new Set<string>()
        for (const id of requested) {
            if (entry.idRequests.get(id) !== seq) continue
            entry.idRequests.delete(id)
            owned.add(id.toUpperCase())
        }
        return owned
    }

    async function runIdsRefresh(entry: QueryEntry): Promise<void> {
        try {
            await runIdsRequest(entry)
        } finally {
            settleAwaitedEntities()
        }
    }

    async function runIdsRequest(entry: QueryEntry): Promise<void> {
        if (isRefreshRunning(entry)) return // it asks for the pending tasks when it publishes
        const requested = Array.from(entry.pendingIds)
        entry.pendingIds.clear()
        if (!requested.length || entry.liveHandles <= 0) return
        if (!entry.exact || entry.refreshTimer !== null) {
            invalidateEntry(entry)
            return
        }
        // A window also asks where its first unchanged row stands now, to place its other rows (DEV-1363).
        const window = entry.window
        const changed = new Set(requested.map((id) => id.toUpperCase()))
        const anchor = window ? entry.ids.value.find((id) => !changed.has(id.toUpperCase())) : undefined
        if (window && !anchor) {
            invalidateEntry(entry)
            return
        }
        entry.liveAt = Date.now()
        const generation = entry.generation
        const requestClock = writeClock
        const asOf = awaitTick
        const seq = ++idsRequestSeq
        for (const id of requested) entry.idRequests.set(id, seq)
        const filter = Object.fromEntries(Object.entries(entry.filter).filter(([key]) => !PAGING_KEYS.has(key)))
        let response: TaskListResponse
        try {
            response = await client.listTasks({
                ...filter,
                ids: (anchor ? [...requested, anchor] : requested).join(','),
            })
        } catch {
            retireIdRequests(entry, requested, seq)
            if (generation === entry.generation) invalidateEntry(entry)
            return
        }
        // This request no longer answers its tasks; a newer request for one keeps its own marker.
        const settled = retireIdRequests(entry, requested, seq)
        // A full refresh started meanwhile answers these tasks too; a task it
        // leaves out falls back to `tasks/get` in settleAwaitedEntities.
        if (generation !== entry.generation || entry.liveHandles <= 0) return
        if (!settled.size) return
        const rows = (Array.isArray(response.tasks) ? response.tasks : []).filter(
            (task) => task.id && settled.has(task.id.toUpperCase()),
        )
        batchWrites(() => {
            for (const task of rows) {
                applyResponseEntity(task, requestClock)
                answerAwaited(task.id, asOf)
            }
        })
        const positions = response.positions ?? {}
        if (window && anchor) {
            const total = typeof response.total === 'number' ? response.total : entry.total.value
            const page =
                settled.size === changed.size
                    ? placeWindow(window, entry.ids.value, settled, positions, anchor, total)
                    : null
            if (!page) {
                // A task written after the events so far may stand in the gap:
                // ask again once, with the events that arrive meanwhile.
                if (entry.windowMissed || entry.pendingIds.size + requested.length > MAX_PENDING_IDS) {
                    clearPendingIds(entry)
                    invalidateEntry(entry)
                } else {
                    entry.windowMissed = true
                    for (const id of requested) entry.pendingIds.add(id)
                    scheduleIdsRefresh(entry)
                }
                return
            }
            entry.windowMissed = false
            entry.ids.value = page
            entry.ranks.value = new Map(page.map((id, index) => [id, index]))
            entry.total.value = total
            entry.lastSyncAt.value = Date.now()
            bump()
            return
        }
        const order = entry.ids.value.filter((id) => !settled.has(id.toUpperCase()))
        const placed = rows
            .map((task) => ({ id: task.id, at: positions[task.id] ?? Number.MAX_SAFE_INTEGER }))
            .sort((a, b) => a.at - b.at)
        for (const { id, at } of placed) order.splice(Math.min(at, order.length), 0, id)
        // A capped query keeps its first `rowLimit` rows; once rows are left out, changes reload them (DEV-1355).
        if (entry.rowLimit !== undefined && order.length > entry.rowLimit) order.length = entry.rowLimit
        entry.ids.value = order
        entry.ranks.value = new Map(order.map((id, index) => [id, index]))
        if (typeof response.total === 'number') entry.total.value = response.total
        if (entry.rowLimit !== undefined) entry.exact = order.length >= entry.total.value
        entry.lastSyncAt.value = Date.now()
        bump()
    }

    /**
     * DEV-1363: a window's rows after the `changed` tasks moved, or null when
     * the answer cannot tell. Unchanged tasks keep their order, so from the
     * anchor's new position on, the window's unchanged rows fill the places
     * the changed tasks leave free; a place nothing fills is a task this
     * window never loaded.
     */
    function placeWindow(
        window: { offset: number; limit: number },
        rows: readonly string[],
        changed: Set<string>,
        positions: Record<string, number>,
        anchor: string,
        total: number,
    ): string[] | null {
        const end = Math.min(window.offset + window.limit, total)
        const start = positions[anchor]
        if (end <= window.offset || start === undefined) return null
        const at = new Map<number, string>()
        for (const [id, position] of Object.entries(positions)) {
            if (changed.has(id.toUpperCase())) at.set(position, id)
        }
        let cursor = start
        for (const id of rows) {
            if (changed.has(id.toUpperCase())) continue
            while (at.has(cursor)) cursor++
            at.set(cursor++, id)
        }
        const page: string[] = []
        for (let position = window.offset; position < end; position++) {
            const id = at.get(position)
            if (id === undefined) return null
            page.push(id)
        }
        return page
    }

    async function runQueryRefresh(entry: QueryEntry, opts: QueryRefreshOptions = {}): Promise<void> {
        const generation = ++entry.generation
        const requestClock = writeClock
        const asOf = awaitTick
        // A full refresh answers pending `ids=` work too (DEV-692).
        clearPendingIds(entry)
        const rowLimit = entry.rowLimit
        const pageSize = Math.min(opts.pageSize ?? DEFAULT_PAGE_SIZE, rowLimit ?? Number.MAX_SAFE_INTEGER)
        entry.status.value = 'loading'
        entry.error.value = null
        entry.inFlight += 1
        // This request starts after every invalidation so far, so it answers
        // them: a pending debounce or owed trailing refresh is redundant.
        clearEntryTimer(entry)
        entry.dirty = false
        entry.runningGeneration = generation
        entry.windowMissed = false

        const ids = new Set<string>()
        const ranks = new Map<string, number>()

        try {
            const fetchPage = (offset: number) =>
                client.listTasks({
                    ...entry.filter,
                    limit: Math.min(pageSize, (rowLimit ?? Number.MAX_SAFE_INTEGER) - offset),
                    offset,
                })
            const applyBatch = (response: TaskListResponse) => {
                const batch = Array.isArray(response.tasks) ? response.tasks : []
                batchWrites(() => {
                    for (const task of batch) {
                        if (!task.id) continue
                        applyResponseEntity(task, requestClock)
                        answerAwaited(task.id, asOf)
                        ranks.set(task.id, ranks.size)
                        ids.add(task.id)
                    }
                })
                return batch.length
            }

            const window = entry.window
            const first = window
                ? await client.listTasks({ ...entry.filter, limit: window.limit, offset: window.offset })
                : await fetchPage(0)
            if (generation !== entry.generation) return
            let expectedTotal = first.total
            let currentOffset = applyBatch(first)
            const wanted = () => Math.min(expectedTotal, rowLimit ?? Number.MAX_SAFE_INTEGER)
            entry.progress.value = { loaded: ids.size, total: Math.max(wanted(), ids.size) }
            if (!window && currentOffset > 0 && wanted() > currentOffset) {
                // Remaining pages in parallel, applied in offset order so ranks
                // (the server's order) stay stable.
                const offsets: number[] = []
                for (let offset = currentOffset; offset < wanted() && offsets.length < MAX_PAGES; offset += pageSize) {
                    offsets.push(offset)
                }
                for (let index = 0; index < offsets.length; index += PAGE_CONCURRENCY) {
                    const responses = await Promise.all(offsets.slice(index, index + PAGE_CONCURRENCY).map(fetchPage))
                    if (generation !== entry.generation) return
                    for (const response of responses) {
                        expectedTotal = response.total
                        currentOffset += applyBatch(response)
                    }
                    entry.progress.value = { loaded: ids.size, total: Math.max(wanted(), ids.size) }
                }
            }

            if (generation !== entry.generation) return
            // A capped query that left rows out settles changes by reloading its rows, not by `ids=`.
            // A window places changed rows by `ids=` too (see `placeWindow`, DEV-1363).
            entry.exact =
                ids.size === ranks.size && (window !== undefined || rowLimit === undefined || ids.size >= expectedTotal)
            entry.ids.value = Array.from(ids)
            entry.ranks.value = ranks
            entry.total.value = expectedTotal || ids.size
            entry.lastSyncAt.value = Date.now()
            entry.hasSnapshot.value = true
            entry.status.value = 'ready'
            entry.progress.value = null
            bump()
            // Tasks that changed while this load ran (DEV-1365).
            if (entry.pendingIds.size) {
                if (entry.exact) scheduleIdsRefresh(entry)
                else {
                    clearPendingIds(entry)
                    entry.dirty = true
                }
            }
        } catch (err: unknown) {
            if (generation !== entry.generation) return
            entry.exact = false
            entry.progress.value = null
            entry.status.value = 'error'
            entry.error.value = errorText(err)
            if (entry.pendingIds.size) {
                clearPendingIds(entry)
                entry.dirty = true
            }
        } finally {
            entry.inFlight -= 1
            if (entry.runningGeneration === generation) entry.runningGeneration = null
            // Invalidations that arrived while this refresh ran get one
            // trailing refresh (debounced, so a burst still costs one run).
            if (isDirty(entry) && !isRefreshRunning(entry)) {
                entry.dirty = false
                if (entry.liveHandles > 0) scheduleEntryRefresh(entry)
            }
            settleAwaitedEntities()
        }
    }

    /** DEV-1355: append a capped query's next `count` rows (see `TaskQueryHandle.loadMore`). */
    function runLoadMore(entry: QueryEntry, count: number): Promise<void> {
        if (entry.moreInFlight) return entry.moreInFlight
        const loaded = entry.ids.value.length
        if (entry.rowLimit === undefined || count <= 0 || !entry.hasSnapshot.value || loaded >= entry.total.value) {
            return Promise.resolve()
        }
        entry.rowLimit = Math.max(entry.rowLimit, loaded + count)
        if (isRefreshRunning(entry)) {
            // The running refresh read the old cap: one trailing refresh loads the raised one.
            entry.dirty = true
            return Promise.resolve()
        }
        const generation = entry.generation
        const requestClock = writeClock
        const run = async () => {
            try {
                const response = await client.listTasks({ ...entry.filter, limit: count, offset: loaded })
                // A refresh started meanwhile reloads every row up to the raised cap.
                if (generation !== entry.generation) return
                const order = [...entry.ids.value]
                const seen = new Set(order)
                batchWrites(() => {
                    for (const task of Array.isArray(response.tasks) ? response.tasks : []) {
                        if (!task.id || seen.has(task.id)) continue
                        applyResponseEntity(task, requestClock)
                        seen.add(task.id)
                        order.push(task.id)
                    }
                })
                entry.ids.value = order
                entry.ranks.value = new Map(order.map((id, index) => [id, index]))
                if (typeof response.total === 'number') entry.total.value = response.total
                entry.exact = order.length >= entry.total.value
                entry.lastSyncAt.value = Date.now()
                bump()
            } catch (err: unknown) {
                if (generation === entry.generation) entry.error.value = errorText(err)
            } finally {
                entry.moreInFlight = null
            }
        }
        entry.moreInFlight = run()
        return entry.moreInFlight
    }

    function makeHandle(entry: QueryEntry): TaskQueryHandle {
        // DEV-92: the query's deletion mode filters which entities RENDER for
        // this handle. Membership still belongs to the server, but a trash DTO
        // in the shared map must never leak into an active query's rows (and
        // vice versa) during the window before the authoritative refresh lands.
        const tasks = computed<TaskDTO[]>(() => {
            track(version.value)
            const out: TaskDTO[] = []
            for (const id of entry.ids.value) {
                const task = _map.value.get(id)
                if (task && matchesVisibility(task, entry.filter)) out.push(task)
            }
            return out
        })
        return {
            key: entry.key,
            hasSnapshot: entry.hasSnapshot,
            ids: entry.ids,
            ranks: entry.ranks,
            total: entry.total,
            progress: entry.progress,
            status: entry.status,
            error: entry.error,
            lastSyncAt: entry.lastSyncAt,
            tasks,
            refresh: (opts?: QueryRefreshOptions) => runQueryRefresh(entry, opts),
            loadMore: (count: number) => runLoadMore(entry, count),
            retain: () => {
                entry.liveHandles += 1
            },
            release: () => {
                entry.liveHandles = Math.max(0, entry.liveHandles - 1)
                if (entry.liveHandles === 0) {
                    clearEntryTimer(entry)
                    clearPendingIds(entry)
                    entry.dirty = false
                    // Last owner left: an in-flight refresh must not publish either.
                    if (entry.inFlight > 0) entry.generation += 1
                    settleAwaitedEntities()
                }
            },
        }
    }

    function getQuery(filter: TaskListFilter = {}, opts?: QueryOptions): TaskQueryHandle {
        return makeHandle(ensureQuery(filter, opts))
    }

    // DEV-183: the server answers an old ID of a moved task with the task
    // under its new ID. The old ID no longer names a task of its own, so its
    // entry goes, unless a newer write decided otherwise meanwhile.
    function forgetMovedId(requested: string, answered: string, requestClock: number) {
        if (requested === answered || projectOf(requested) === projectOf(answered)) return
        if (!hasNewerEntityWrite(requested, requestClock)) tombstoneEntity(requested)
    }

    async function fetchOne(id: string, opts?: { includeDeleted?: boolean }): Promise<TaskDTO | null> {
        const requestClock = writeClock
        fetchOneError.value = null
        const isNotFound = (status: unknown) => status === 404 || status === 410
        try {
            const task = await client.getTask(id, undefined, { includeDeleted: opts?.includeDeleted })
            if (task.id) {
                applyResponseEntity(task, requestClock)
                forgetMovedId(id, task.id, requestClock)
                return task
            }
            return null
        } catch (err: unknown) {
            const status = (err as { status?: unknown } | null | undefined)?.status
            if (isNotFound(status) && !opts?.includeDeleted) {
                // DEV-92: the strict endpoint hides soft-deleted tasks. Before
                // declaring the task gone, ask the trash — a filesystem soft delete
                // surfaces here as an id-only task_updated whose strict fetch 404s.
                try {
                    const task = await client.getTask(id, undefined, { includeDeleted: true })
                    if (task.id) {
                        applyResponseEntity(task, requestClock)
                        forgetMovedId(id, task.id, requestClock)
                        return task
                    }
                    return null
                } catch (retryErr: unknown) {
                    const retryStatus = (retryErr as { status?: unknown } | null | undefined)?.status
                    if (isNotFound(retryStatus)) {
                        // Confirmed gone — unless a newer live write (restore/recreate)
                        // landed while the requests were in flight; a late 404 must not
                        // evict it.
                        if (!hasNewerEntityWrite(id, requestClock)) tombstoneEntity(id)
                    } else {
                        fetchOneError.value = errorText(retryErr)
                    }
                    return null
                }
            }
            if (isNotFound(status)) {
                // The task is gone: evict + tombstone so stale responses cannot
                // resurrect it — again, only when no newer truth arrived meanwhile.
                if (!hasNewerEntityWrite(id, requestClock)) tombstoneEntity(id)
            } else {
                // Transient failure (network/5xx): retain the entity and surface the
                // error instead of silently dropping data.
                fetchOneError.value = errorText(err)
            }
            return null
        }
    }

    // ---- mutations ----------------------------------------------------------

    async function add(payload: TaskCreate): Promise<TaskDTO> {
        const requestClock = writeClock
        const created = await client.addTask(payload)
        applyMutationOutcome(created, requestClock)
        invalidateTaskIds([created.id])
        return created
    }

    async function update(id: string, patch: TaskUpdate): Promise<TaskDTO> {
        const requestClock = writeClock
        const updated = await client.updateTask(id, patch)
        applyMutationOutcome(updated, requestClock)
        invalidateTaskIds([id, updated.id])
        return updated
    }

    async function remove(id: string, opts?: { project?: string; hard?: boolean }): Promise<TaskDeleteResponse> {
        const requestClock = writeClock
        const response = await client.deleteTask(id, opts)
        if (opts?.hard || response.hard) {
            applyHardDeleteOutcome(id, requestClock)
        } else {
            applySoftDeleteOutcome(id, requestClock)
        }
        invalidateTaskIds([id])
        return response
    }

    async function restore(id: string, project?: string): Promise<TaskDTO> {
        const requestClock = writeClock
        const restored = await client.restoreTask(id, project)
        // A soft delete that landed while the restore was in flight wins over
        // this late active DTO; otherwise the live write clears the tombstone.
        applyMutationOutcome(restored, requestClock)
        invalidateTaskIds([id, restored.id])
        return restored
    }

    async function setArchived(id: string, archive: boolean, project?: string): Promise<TaskDTO> {
        const requestClock = writeClock
        const updated = archive ? await client.archiveTask(id, project) : await client.unarchiveTask(id, project)
        applyMutationOutcome(updated, requestClock)
        invalidateTaskIds([id, updated.id])
        return updated
    }

    function upsert(task: TaskDTO, opts?: { restore?: boolean }) {
        if (!task.id) return
        const current = _map.value.get(task.id)
        // DEV-92 lifecycle guards for the mutation-response channel: an ordinary
        // late snapshot must never resurrect a hard-deleted ID or clear a live
        // soft-delete tombstone (restore/undelete flows pass `restore: true` —
        // SSE live DTOs use the internal write path and are always newest).
        if (!current && tombstones.has(task.id)) return
        if (current && isDeletedTask(current) && !isDeletedTask(task) && !opts?.restore) return
        writeEntity(task)
        // Local panel upserts must converge membership exactly like SSE events;
        // applying a query response never schedules (no recursion).
        invalidateTaskIds([task.id])
    }

    function applyResponse(task: TaskDTO, requestClock: number) {
        if (applyResponseEntity(task, requestClock)) invalidateTaskIds([task.id])
    }

    function evict(id: string) {
        tombstoneEntity(id)
        invalidateTaskIds([id])
    }

    // ---- SSE ----------------------------------------------------------------

    /**
     * DEV-1061: a loaded parent shows its children's status, and a child's
     * change does not touch the parent's file, so no event names the parent.
     * Refetch the loaded tasks that have `id` as a child.
     */
    function refreshParentsOf(id: string, payload: Partial<TaskDTO>) {
        const parents = new Set<string>()
        const named = payload.relationships?.parent
        if (named && _map.value.has(named)) parents.add(named)
        for (const [parentId, task] of _map.value) {
            if (parentId === id) continue
            if (
                task.relationships.children?.includes(id) ||
                task.child_progress?.children.some((child) => child.id === id)
            ) {
                parents.add(parentId)
            }
        }
        if (!parents.size) return
        invalidateTaskIds(parents)
        for (const parentId of parents) refreshEntitySoon(parentId)
    }

    /** task_* SSE payload: a full TaskDTO (API writes) or just `{ id }` (file watcher, deletes). */
    function handleSseEvent(kind: string, payload: Partial<TaskDTO> | null) {
        if (!payload) return
        const id = payload.id
        if (id) refreshParentsOf(id, payload)

        switch (kind) {
            case 'task_created': {
                // API-triggered: payload is full TaskDTO. Entity-only: membership is
                // decided by the authoritative refresh scheduled below.
                if (id && payload.title) {
                    writeEntity(payload as TaskDTO)
                    noteFullDto(id)
                }
                if (id) invalidateTaskIds([id])
                else invalidateRetainedQueries()
                break
            }
            case 'task_updated': {
                if (!id) break
                // API-triggered events include the full DTO (has title).
                // Filesystem-watcher events only include { id }.
                if (payload.title) {
                    writeEntity(payload as TaskDTO)
                    noteFullDto(id)
                }
                // Membership converges through the (coalesced) `ids=` request.
                invalidateTaskIds([id])
                // The watcher's echo of a write whose full DTO just arrived has
                // nothing newer to fetch (DEV-274); otherwise the `ids=` answer
                // or one debounced fetch refreshes the task.
                if (!payload.title && !fullDtoJustApplied(id)) refreshEntitySoon(id)
                break
            }
            case 'task_deleted': {
                if (id) {
                    fullDtoAppliedAt.delete(id)
                    awaitedEntities.delete(id)
                    // Cancel any pending fetch for this task.
                    const pending = pendingFetches.get(id)
                    if (pending) {
                        clearTimeout(pending.timer)
                        pendingFetches.delete(id)
                    }
                    // DEV-92: the event is metadata-only for BOTH soft and hard
                    // deletes. Optimistically mark soft-deleted so the row leaves
                    // active queries immediately, then reconcile against the server:
                    // a trash DTO confirms soft (authoritative stamp), 404 confirms
                    // hard (evict + tombstone).
                    markDeleted(id)
                    scheduleFetchOne(id, true)
                    invalidateTaskIds([id])
                } else {
                    invalidateRetainedQueries()
                }
                break
            }
            // config_updated / project_changed: views can listen separately if needed
        }
    }

    function connectSse() {
        if (sseHandle) return
        sseHandle = useSse(
            '/api/events',
            { ready: true },
            {
                // A reconnect may have missed events: refresh every retained query
                // from the authoritative server before trusting membership again.
                onReconnect: () => invalidateRetainedQueries(),
            },
        )
        sseConnected.value = true

        const kinds = ['task_created', 'task_updated', 'task_deleted'] as const
        for (const kind of kinds) {
            const handler = (ev: MessageEvent) => {
                if (!ev.data) return
                try {
                    handleSseEvent(kind, JSON.parse(String(ev.data)) as Partial<TaskDTO> | null)
                } catch {
                    /* ignore malformed */
                }
            }
            sseHandle.on(kind, handler)
            sseCleaners.push(() => sseHandle?.off(kind, handler))
        }

        // Forward task_error events to registered listeners
        const errorHandler = (ev: MessageEvent) => {
            if (!ev.data) return
            try {
                const data = JSON.parse(String(ev.data)) as { id?: string; message?: string } | null
                if (data?.id && data.message) {
                    const event = { ...data, id: data.id, message: data.message }
                    for (const cb of errorListeners) cb(event)
                }
            } catch {
                /* ignore malformed */
            }
        }
        sseHandle.on('task_error', errorHandler)
        sseCleaners.push(() => sseHandle?.off('task_error', errorHandler))

        const followed = new Set<FeatureExtension>()
        const stopFollowing = watch(
            features,
            (registered) => {
                for (const feature of registered) {
                    if (followed.has(feature)) continue
                    followed.add(feature)
                    const invalidate = () => invalidateQueriesOf(feature.taskQueries)
                    for (const kind of feature.taskQueries.events) {
                        sseHandle?.on(kind, invalidate)
                        sseCleaners.push(() => sseHandle?.off(kind, invalidate))
                    }
                }
            },
            { immediate: true },
        )
        sseCleaners.push(stopFollowing)
    }

    function onTaskError(cb: (payload: { id: string; message: string }) => void): () => void {
        errorListeners.add(cb)
        return () => {
            errorListeners.delete(cb)
        }
    }

    function disconnectSse() {
        sseCleaners.splice(0).forEach((fn) => fn())
        if (sseHandle) {
            sseHandle.close()
            sseHandle = null
        }
        sseConnected.value = false
        // Clear pending debounced fetches
        for (const entry of pendingFetches.values()) clearTimeout(entry.timer)
        pendingFetches.clear()
        fullDtoAppliedAt.clear()
        awaitedEntities.clear()
    }

    return {
        _map,
        version,
        fetchOneError,
        getQuery,
        fetchOne,
        invalidateQueries: invalidateRetainedQueries,
        add,
        update,
        remove,
        restore,
        setArchived,
        upsert,
        requestClock: () => writeClock,
        applyResponse,
        evict,
        isHardDeleted: (id: string) => tombstones.has(id),
        connectSse,
        disconnectSse,
        sseConnected,
        onTaskError,
    }
}

// ---------------------------------------------------------------------------
// Singleton
// ---------------------------------------------------------------------------

let _instance: TaskStoreState | null = null

export function useTaskStore(): TaskStoreState {
    if (!_instance) {
        _instance = createTaskStore(api)
        // DEV-21: the shared completion policy refreshes retained task queries
        // when the server calendar day rolls (stale task_state metadata).
        const store = _instance
        registerTaskQueryInvalidator(() => store.invalidateQueries())
    }
    return _instance
}

/** For tests: reset the singleton so each test gets a clean store. */
export function _resetTaskStore() {
    if (_instance) {
        _instance.disconnectSse()
    }
    _instance = null
}

/** For tests: create an isolated store with a custom client. */
export function _createTestTaskStore(client: ApiClient): TaskStoreState {
    return createTaskStore(client)
}
