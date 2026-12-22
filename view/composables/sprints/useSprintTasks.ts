import { onUnmounted, ref, type Ref } from 'vue'
import { api } from '../../api/client'
import type { SprintListItem, TaskDTO, TaskListResponse } from '../../api/types'
import { errorMessage } from '../../utils/errors'
import { recordId } from '../../utils/recordFolders'
import { normalizeTaskRecord } from '../../utils/sprintPlanning'
import { RECENT_PAGE_SIZE, loadSprintPageTasks } from '../../utils/sprintTaskLoading'
import { createTaskEventBatch } from '../../utils/taskEventBatch'
import { ensureCompletionPolicies, ensureCompletionPolicy, useCompletionPolicy } from '../useCompletionPolicy'
import { buildServerFilter } from '../useFilterBuilder'
import { useProjects } from '../useProjects'

/**
 * The sprint page's tasks: open and sprint tickets in full, the backlog's done tickets a page at a time. They are
 * the union of several queries with one shared limit, so they load here and not through `useTaskStore`.
 */
export function useSprintTasks(
    filter: Ref<Record<string, string>>,
    project: Ref<string>,
    sprints: Ref<SprintListItem[]>,
) {
    const tasks = ref<TaskDTO[]>([])
    const tasksLoading = ref(false)
    /** Why the last load failed; stays until one succeeds, so that a retry doesn't show the empty view meanwhile. */
    const tasksError = ref<string | null>(null)
    const initialized = ref(false)

    // DEV-21: shared per-project completion policy for row overdue styling and
    // the due smart filters; policies are ensured before each filtered refresh.
    const completion = useCompletionPolicy()

    function isRowOverdue(task: TaskDTO) {
        return completion.isTaskOverdue(task)
    }

    const filterTimer = ref<number | null>(null)
    let disposed = false
    let taskGeneration = 0
    // DEV-1365: a task event asks for just the changed tasks.
    const taskEvents = createTaskEventBatch(async ({ ids, full }) => {
        if (disposed) return
        if (full) await refreshTasks()
        else await refreshTaskRows(ids)
    })

    /** The server's filter for the page, and the due bucket in it. */
    function pageQuery() {
        const { serverFilter: payload, normalized } = buildServerFilter(filter.value, '')
        if (normalized.project) payload.project = normalized.project
        else if (project.value) payload.project = project.value
        return { payload, due: normalized.due || '' }
    }

    /** The server filters; the due bucket is checked again so that rows agree with their overdue styling. */
    function inDueBucket(rows: TaskDTO[], due: string): TaskDTO[] {
        // Shared DEV-21 predicate: server due buckets win (terminal tasks are
        // never overdue; a terminal task due today still matches 'today'), and
        // the local start-of-day derivation is only a fallback. Tasks without
        // a due bucket (no/unparseable due date, terminal past-due) match none
        // of the due filters — consistent with the server-side due query.
        const bucket = due.toLowerCase()
        return bucket ? rows.filter((task) => completion.dueBucketFor(task) === bucket) : rows
    }

    function scheduleTasksRefresh() {
        if (typeof window === 'undefined') {
            void refreshTasks()
            return
        }
        if (filterTimer.value !== null) {
            window.clearTimeout(filterTimer.value)
        }
        filterTimer.value = window.setTimeout(() => {
            filterTimer.value = null
            void refreshTasks()
        }, 300)
    }

    // DEV-1367: the backlog's done tickets load RECENT_PAGE_SIZE at a time, most recently modified first.
    const recentLimit = ref(RECENT_PAGE_SIZE)
    const unloadedDoneCount = ref(0)
    /** The project the tasks last loaded for: another one starts again at RECENT_PAGE_SIZE. */
    let recentLimitScope: string | null = null
    const { projects: projectList, refresh: refreshProjectList } = useProjects()

    /** Each project in scope with its done statuses; empty when any project's are unknown, so everything loads. */
    async function doneLabelsInScope(scope: string | undefined): Promise<Map<string, string[]>> {
        let prefixes = scope ? [scope] : projectList.value.map((item) => item.prefix)
        if (!scope && !prefixes.length) {
            try {
                await refreshProjectList()
            } catch {
                return new Map()
            }
            prefixes = projectList.value.map((item) => item.prefix)
        }
        await Promise.all(prefixes.map((prefix) => ensureCompletionPolicy(prefix)))
        const labels = new Map<string, string[]>()
        for (const prefix of prefixes) {
            const own = completion.doneLabelsFor(prefix)
            if (!own.length) return new Map()
            labels.set(prefix, own)
        }
        return labels
    }

    async function loadOlderDoneTasks() {
        recentLimit.value += RECENT_PAGE_SIZE
        await refreshTasks()
    }

    async function refreshTasks() {
        const generation = ++taskGeneration
        if (typeof window !== 'undefined' && filterTimer.value !== null) {
            window.clearTimeout(filterTimer.value)
            filterTimer.value = null
        }
        tasksLoading.value = true
        try {
            const { payload, due } = pageQuery()

            // DEV-1367: open and sprint tickets in full, the backlog's done tickets newest first. Load older raises the
            // limit; any change of the project in effect (route, filter picker) resets it, live refreshes keep it.
            const scope = payload.project ?? ''
            if (scope !== recentLimitScope) {
                recentLimitScope = scope
                recentLimit.value = RECENT_PAGE_SIZE
            }
            const { tasks: collected, unloaded } = await loadSprintPageTasks((query) => api.listTasks(query), payload, {
                doneLabels: await doneLabelsInScope(payload.project),
                // The query takes plain IDs, which repeat between a hub's folders.
                sprintIds: [...new Set(sprints.value.map((sprint) => recordId(sprint.id)))],
                recentLimit: recentLimit.value,
            })
            if (generation === taskGeneration) unloadedDoneCount.value = unloaded

            const normalized: TaskDTO[] = collected.map((task) => normalizeTaskRecord(task))
            // Resolve per-project completion policies first so the due smart filter
            // and row styling agree with the server buckets for this exact result.
            await ensureCompletionPolicies(normalized)
            const filtered = inDueBucket(normalized, due)
            if (generation === taskGeneration) {
                tasks.value = filtered
                tasksError.value = null
            }
        } catch (error: unknown) {
            if (generation === taskGeneration) {
                tasksError.value = errorMessage(error) || 'Failed to load sprint tasks'
                tasks.value = []
                unloadedDoneCount.value = 0
            }
        } finally {
            if (generation === taskGeneration) tasksLoading.value = false
            if (!initialized.value) {
                initialized.value = true
            }
        }
    }

    /** Ask for `ids` with the page's filter and patch, add or drop their rows (DEV-1365). */
    async function refreshTaskRows(ids: string[]) {
        // A full load that runs may have read these tasks before they changed: ask after it.
        if (tasksLoading.value) {
            for (const id of ids) taskEvents.add(id)
            return
        }
        // After a failed load there are no rows to patch: load them all.
        if (tasksError.value) {
            await refreshTasks()
            return
        }
        const generation = taskGeneration
        const { payload, due } = pageQuery()
        let response: TaskListResponse
        try {
            response = await api.listTasks({ ...payload, ids: ids.join(',') })
        } catch {
            if (!disposed) taskEvents.reloadAll()
            return
        }
        const rows = (Array.isArray(response.tasks) ? response.tasks : []).map((task) => normalizeTaskRecord(task))
        await ensureCompletionPolicies(rows)
        if (disposed) return
        if (generation !== taskGeneration) {
            for (const id of ids) taskEvents.add(id)
            return
        }
        const requested = new Set(ids.map((id) => id.toUpperCase()))
        const next = tasks.value.filter((task) => !requested.has(task.id.toUpperCase()))
        const positions = response.positions ?? {}
        const placed = inDueBucket(rows, due)
            .filter((task) => requested.has(task.id.toUpperCase()))
            .map((task) => ({ task, at: positions[task.id] ?? Number.MAX_SAFE_INTEGER }))
            .sort((a, b) => a.at - b.at)
        for (const { task, at } of placed) next.splice(Math.min(at, next.length), 0, task)
        tasks.value = next
    }

    /** Discard the loads that run: a write replaces what they read. */
    function supersedeTaskLoads() {
        ++taskGeneration
        tasksLoading.value = false
    }

    onUnmounted(() => {
        disposed = true
        ++taskGeneration
        if (typeof window !== 'undefined') {
            if (filterTimer.value !== null) {
                window.clearTimeout(filterTimer.value)
            }
            taskEvents.stop()
        }
    })

    return {
        tasks,
        tasksLoading,
        tasksError,
        initialized,
        unloadedDoneCount,
        isRowOverdue,
        /** A task changed elsewhere: refresh its row with the next batch. */
        taskChanged: (id: string | null) => taskEvents.add(id),
        refreshTasks,
        scheduleTasksRefresh,
        loadOlderDoneTasks,
        supersedeTaskLoads,
    }
}
