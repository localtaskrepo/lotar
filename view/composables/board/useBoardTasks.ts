import { computed, onUnmounted, shallowRef, watch, type Ref } from 'vue'
import type { TaskDTO, TaskListFilter } from '../../api/types'
import {
    ensureCompletionPolicy,
    normalizeStatusKey,
    projectStatusesFor,
    useCompletionPolicy,
} from '../useCompletionPolicy'
import { buildServerFilter } from '../useFilterBuilder'
import { serializeFilterToken } from '../useFilterGrammar'
import { useTaskStore, type TaskQueryHandle } from '../useTaskStore'

// DEV-1355: tickets in done statuses load per status, capped to the most
// recently modified DONE_PAGE_SIZE (more on "Show more"); the server's total
// counts the rest. One query per status, across the board's projects, keyed
// by the status's normalized key (a column's `norm`).
export const DONE_PAGE_SIZE = 100

export type BoardTasks = ReturnType<typeof useBoardTasks>

/** The board's tickets: its task queries, their loading state, and the reload after a filter change. */
export function useBoardTasks(
    project: Ref<string>,
    filter: Ref<Record<string, string>>,
    options: { projects: Ref<readonly { prefix: string }[]>; loadingConfig: Ref<boolean> },
) {
    const { projects, loadingConfig } = options
    const store = useTaskStore()
    // DEV-65: read the board's keyed query so other consumers (panel, routes in
    // flight) cannot overwrite this board's results, and so SSE-triggered
    // authoritative refreshes keep this membership current while mounted.
    const boardQuery = shallowRef<TaskQueryHandle | null>(null)
    let activeQueryHandle: TaskQueryHandle | null = null
    /** Switch to `handle` unless a query with its key is already active; returns the active query. */
    function adoptQuery(handle: TaskQueryHandle): TaskQueryHandle {
        if (activeQueryHandle?.key === handle.key) return activeQueryHandle
        activeQueryHandle?.release()
        activeQueryHandle = handle
        handle.retain()
        boardQuery.value = handle
        return handle
    }
    const doneQueries = shallowRef<Map<string, TaskQueryHandle>>(new Map())
    // Projects whose done statuses are unknown load in full, one query each.
    const fullQueries = shallowRef<Map<string, TaskQueryHandle>>(new Map())
    const allQueries = computed(() =>
        [boardQuery.value, ...doneQueries.value.values(), ...fullQueries.value.values()].filter(
            (query) => query !== null,
        ),
    )
    const loadingTasks = computed(() => allQueries.value.some((query) => query.status.value === 'loading'))
    const loadError = computed(() => allQueries.value.map((query) => query.error.value).find(Boolean) ?? null)
    /** DEV-1400: the tickets the running loads have received, of those they will load; null when nothing pages. */
    const loadProgress = computed(() => {
        let loaded = 0
        let total = 0
        for (const query of allQueries.value) {
            const progress = query.progress.value
            if (!progress) continue
            loaded += progress.loaded
            total += progress.total
        }
        return total > loaded ? { loaded, total } : null
    })
    /** Each done status's loaded tickets and the server's total. */
    const doneColumns = computed(() => {
        const out = new Map<string, { rows: TaskDTO[]; total: number }>()
        for (const [key, handle] of doneQueries.value)
            out.set(key, { rows: handle.tasks.value, total: handle.total.value })
        return out
    })
    const items = computed(() => {
        const open = boardQuery.value?.tasks.value ?? []
        if (!doneQueries.value.size && !fullQueries.value.size) return open
        // A ticket that just changed status can sit in two queries until both refresh.
        const seen = new Set<string>()
        const out: TaskDTO[] = []
        const add = (tasks: readonly TaskDTO[]) => {
            for (const task of tasks) {
                if (seen.has(task.id)) continue
                seen.add(task.id)
                out.push(task)
            }
        }
        add(open)
        for (const { rows } of doneColumns.value.values()) add(rows)
        for (const query of fullQueries.value.values()) add(query.tasks.value)
        return out
    })
    // DEV-21: shared per-project completion policy (terminal statuses, due
    // buckets) resolved from server config; never re-inferred client-side.
    const completion = useCompletionPolicy({ tasks: () => items.value })

    // -- Initial loading --------------------------------------------------------
    // Per-current-handle first load: the loader covers the loading, queued-idle,
    // and config phases of a key without a snapshot. A background refresh of an
    // established key (hasSnapshot) keeps the grid mounted.
    const initialLoading = computed(() => {
        const query = boardQuery.value
        if (!query || query.hasSnapshot.value || query.error.value) return false
        return loadingConfig.value || query.status.value === 'loading' || query.status.value === 'idle'
    })

    /**
     * How the board loads done statuses (DEV-1355): each done status of its
     * projects (all projects: their union, each asked once across projects), and
     * the projects that load in full so nothing is hidden: those whose done
     * statuses are unknown (config failed, or none configured), and those that
     * use another project's done status as an open one.
     */
    async function boardDonePlan(scope: string | undefined): Promise<{ statuses: string[]; fullProjects: string[] }> {
        const prefixes = scope ? [scope] : projects.value.map((item) => item.prefix)
        await Promise.all(prefixes.map((prefix) => ensureCompletionPolicy(prefix)))
        const labels = new Map<string, string>()
        for (const prefix of prefixes) {
            for (const label of completion.doneLabelsFor(prefix)) {
                if (!labels.has(normalizeStatusKey(label))) labels.set(normalizeStatusKey(label), label)
            }
        }
        const fullProjects = prefixes.filter((prefix) => {
            const done = new Set(completion.doneLabelsFor(prefix).map((label) => normalizeStatusKey(label)))
            if (!done.size) return true
            return (projectStatusesFor(prefix) ?? []).some((status) => {
                const key = normalizeStatusKey(status)
                return labels.has(key) && !done.has(key)
            })
        })
        return { statuses: [...labels.values()], fullProjects }
    }

    /** Retain the queries new in `next`, release those it dropped. */
    function swapQueries(current: Map<string, TaskQueryHandle>, next: Map<string, TaskQueryHandle>) {
        for (const [key, handle] of current) {
            if (next.get(key)?.key !== handle.key) handle.release()
        }
        for (const [key, handle] of next) {
            if (current.get(key)?.key !== handle.key) handle.retain()
        }
    }
    function setDoneQueries(next: Map<string, TaskQueryHandle>, full: Map<string, TaskQueryHandle> = new Map()) {
        swapQueries(doneQueries.value, next)
        swapQueries(fullQueries.value, full)
        doneQueries.value = next
        fullQueries.value = full
    }

    let boardTasksSeq = 0
    // The server filter of the latest load, so a filter change that doesn't change it asks nothing (DEV-1396).
    let boardTasksKey = ''

    async function refreshBoardTasks(snapshot?: Record<string, string>) {
        const seq = ++boardTasksSeq
        // Without a project the query spans every project (DEV-1291).
        const raw = snapshot ?? filter.value
        const { serverFilter } = buildServerFilter(raw, project.value)
        boardTasksKey = JSON.stringify(serverFilter)
        const plan = await boardDonePlan(serverFilter.project || undefined)
        if (seq !== boardTasksSeq) return
        if (!plan.statuses.length) {
            setDoneQueries(new Map())
            // Refresh failures surface through the query's error state (loadError);
            // previously they were swallowed by the shared status with stale rows left behind.
            await adoptQuery(store.getQuery(serverFilter)).refresh()
            return
        }
        // Open statuses load in full; each done status the filter allows, capped
        // to its first page on every load (later pages on request). Projects that
        // load in full are left out of both, so their tickets load once.
        const fallback = plan.fullProjects.map((prefix) => `-${serializeFilterToken('project', prefix)}`)
        const scoped = (filter: TaskListFilter, tokens: string[]): TaskListFilter => {
            const query = [filter.query, ...tokens].filter(Boolean).join(' ')
            return query ? { ...filter, query } : filter
        }
        const exclusions = plan.statuses.map((label) => `-${serializeFilterToken('status', label)}`)
        const openFilter = scoped(serverFilter, [...exclusions, ...fallback])
        const wanted = serverFilter.status?.map((status) => normalizeStatusKey(status))
        const next = new Map<string, TaskQueryHandle>()
        for (const label of plan.statuses) {
            const key = normalizeStatusKey(label)
            if (wanted && !wanted.includes(key)) continue
            // Newest first; without a project the server matches the status in every project.
            const doneFilter: TaskListFilter = {
                ...scoped(serverFilter, fallback),
                status: [label],
                sort_by: 'modified',
                order: 'desc',
            }
            next.set(key, store.getQuery(doneFilter, { rowLimit: DONE_PAGE_SIZE }))
        }
        const full = new Map<string, TaskQueryHandle>()
        for (const prefix of plan.fullProjects) full.set(prefix, store.getQuery({ ...serverFilter, project: prefix }))
        setDoneQueries(next, full)
        const open = adoptQuery(store.getQuery(openFilter))
        await Promise.all([open, ...next.values(), ...full.values()].map((query) => query.refresh()))
    }

    let filterDebounce: ReturnType<typeof setTimeout> | null = null

    watch(
        filter,
        (value) => {
            if (filterDebounce) clearTimeout(filterDebounce)
            const snapshot = { ...value }
            filterDebounce = setTimeout(() => {
                // The filter bar's first value arrives as the board loads with it already.
                if (JSON.stringify(buildServerFilter(snapshot, project.value).serverFilter) === boardTasksKey) return
                refreshBoardTasks(snapshot).catch((err: unknown) => {
                    console.warn('Failed to refresh board after filter change', err)
                })
            }, 150)
        },
        { deep: true },
    )

    onUnmounted(() => {
        boardTasksSeq += 1
        if (filterDebounce) {
            clearTimeout(filterDebounce)
            filterDebounce = null
        }
        activeQueryHandle?.release()
        activeQueryHandle = null
        boardQuery.value = null
        setDoneQueries(new Map())
    })

    return {
        items,
        doneQueries,
        doneColumns,
        loadingTasks,
        loadError,
        loadProgress,
        initialLoading,
        completion,
        refreshBoardTasks,
    }
}
