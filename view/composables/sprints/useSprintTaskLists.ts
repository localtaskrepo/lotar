import { computed, onMounted, onUnmounted, reactive, ref, watch, type Ref } from 'vue'
import { api } from '../../api/client'
import type { SprintListItem, TaskDTO } from '../../api/types'
import { errorMessage } from '../../utils/errors'
import { onPreferencesChanged, readTasksPageSizePreference } from '../../utils/preferences'
import { folderOfTasks } from '../../utils/recordFolders'
import { clampPageOffset, pageOffset, pageSlice } from '../../utils/sprintPlanning'
import { storageGetFlag, storageGetJson, storageSetFlag, storageSetJson } from '../../utils/storage'
import { colKeyToSortBy, compareTaskIds, sortTasks as sortTasksByContract } from '../../utils/taskSort'
import { removeKey } from '../../utils/text'
import type { ColKey as ColumnKey } from '../useColumns'
import { SPRINT_COLUMNS } from './useSprintColumns'

const sortStorageKey = 'lotar.sprints.sort'

function loadStoredSort(): { key: ColumnKey | null; dir: 'asc' | 'desc' } | null {
    const parsed = storageGetJson(sortStorageKey) as { key?: ColumnKey; dir?: 'asc' | 'desc' } | null
    if (parsed && (!parsed.key || SPRINT_COLUMNS.includes(parsed.key))) {
        return {
            key: parsed.key ?? null,
            dir: parsed.dir === 'asc' ? 'asc' : 'desc',
        }
    }
    return null
}

/** The saved manual sprint order: positive sprint ids, anything else dropped. */
function storedSprintOrder(): number[] {
    const stored = storageGetJson('lotar.sprints.manualOrder')
    return Array.isArray(stored)
        ? stored.filter((id): id is number => typeof id === 'number' && Number.isInteger(id) && id > 0)
        : []
}

/** The backlog order with one folder's part replaced: on a hub, each folder orders its own backlog. */
function mergeOrder(current: string[], ids: string[]): string[] {
    const folder = folderOfTasks(ids)
    if (!folder) return ids
    const rest = [...ids].reverse()
    const merged = current.flatMap((id) => (folderOfTasks([id]) === folder ? (rest.pop() ?? []) : id))
    return [...merged, ...rest.reverse()]
}

/** The page's lists (each sprint and, as `null`, the backlog): which tasks, in which order, on which page. */
export function useSprintTaskLists(options: {
    tasks: Ref<TaskDTO[]>
    visibleSprints: Ref<SprintListItem[]>
    versionFields: Ref<string[]>
    hideReorderHint: () => void
}) {
    const { tasks, visibleSprints, versionFields, hideReorderHint } = options

    const sortState = loadStoredSort()
    const backlogManualOrder = ref(storageGetFlag('lotar.sprints.backlogManualOrder', false))
    const manualSprints = ref<number[]>(storedSprintOrder())
    const backlogOrder = ref<string[]>([])
    const backlogOrderLoading = ref(false)
    /** Why the last load of the backlog order failed; stays until one succeeds. */
    const backlogOrderError = ref<string | null>(null)
    const orderGenerations = new Map<number | null, number>()
    let disposed = false
    function advanceOrderGeneration(sprint: number | null) {
        const generation = (orderGenerations.get(sprint) ?? 0) + 1
        orderGenerations.set(sprint, generation)
        return generation
    }
    const isSprintManual = (id: number) => manualSprints.value.includes(id)
    function toggleSprintManual(id: number) {
        manualSprints.value = isSprintManual(id)
            ? manualSprints.value.filter((value) => value !== id)
            : [...manualSprints.value, id]
        removeKey(sprintTaskOffsets, id)
    }
    watch(manualSprints, (value) => storageSetJson('lotar.sprints.manualOrder', value))
    watch([backlogManualOrder, manualSprints], hideReorderHint)
    const sort = reactive<{ key: ColumnKey | null; dir: 'asc' | 'desc' }>(
        sortState ?? {
            key: 'modified',
            dir: 'desc',
        },
    )

    watch(
        sort,
        (value) => {
            storageSetJson(sortStorageKey, value)
            // DEV-105: a different ordering invalidates every saved page position.
            resetAllPagingOffsets()
        },
        { deep: true },
    )

    /** Sort every automatic list by `key`; the list whose header was used leaves its manual order. */
    function sortContainer(key: ColumnKey, sprint: number | null) {
        hideReorderHint()
        if (sprint === null) backlogManualOrder.value = false
        else manualSprints.value = manualSprints.value.filter((id) => id !== sprint)
        if (sort.key === key) {
            sort.dir = sort.dir === 'asc' ? 'desc' : 'asc'
        } else {
            sort.key = key
            sort.dir = 'asc'
        }
    }

    function ariaSort(key: ColumnKey) {
        if (sort.key !== key) return 'none'
        return sort.dir === 'asc' ? 'ascending' : 'descending'
    }

    function sortGlyph(key: ColumnKey) {
        if (!colKeyToSortBy(key)) return ''
        if (sort.key !== key) return '⇅'
        return sort.dir === 'asc' ? '▲' : '▼'
    }

    function isContainerManual(sprint: number | null) {
        return sprint === null ? backlogManualOrder.value : isSprintManual(sprint)
    }

    const tasksBySprint = computed(() => {
        const map = new Map<number, TaskDTO[]>()
        tasks.value.forEach((task) => {
            const memberships = Array.isArray(task.sprints) ? task.sprints : []
            memberships.forEach((id) => {
                let sprintTasks = map.get(id)
                if (!sprintTasks) {
                    sprintTasks = []
                    map.set(id, sprintTasks)
                }
                sprintTasks.push(task)
            })
        })
        return map
    })

    const backlogTasks = computed(() =>
        tasks.value.filter((task) => !(Array.isArray(task.sprints) && task.sprints.length > 0)),
    )

    const sortedBacklogTasks = computed(() => {
        if (!backlogManualOrder.value) return sortTasks(backlogTasks.value)
        const positions = new Map(backlogOrder.value.map((id, index) => [id, index]))
        return [...backlogTasks.value].sort((a, b) => {
            const difference = (positions.get(a.id) ?? Infinity) - (positions.get(b.id) ?? Infinity)
            if (difference) return difference
            return compareTaskIds(a.id, b.id)
        })
    })

    // DEV-105: one shared page size (the tasks preference) drives the backlog and
    // every sprint table; each list keeps its own independent offset.
    const tasksPageSize = ref(readTasksPageSizePreference())
    const backlogOffset = ref(0)
    watch(backlogManualOrder, (value) => {
        storageSetFlag('lotar.sprints.backlogManualOrder', value)
        backlogOffset.value = 0
    })
    const sprintTaskOffsets = reactive<Record<number, number>>({})

    const backlogTotalCount = computed(() => sortedBacklogTasks.value.length)
    const backlogPageStart = computed(() => (backlogTotalCount.value ? backlogOffset.value + 1 : 0))
    const backlogPageEnd = computed(() => Math.min(backlogOffset.value + tasksPageSize.value, backlogTotalCount.value))

    const pagedBacklogTasks = computed(() =>
        pageSlice(sortedBacklogTasks.value, backlogOffset.value, tasksPageSize.value),
    )

    function clampBacklogOffset() {
        backlogOffset.value = clampPageOffset(backlogOffset.value, backlogTotalCount.value, tasksPageSize.value)
    }

    function sprintTaskOffset(id: number): number {
        return sprintTaskOffsets[id] ?? 0
    }

    function goToBacklogPage(page: number) {
        backlogOffset.value = pageOffset(backlogTotalCount.value, page, tasksPageSize.value)
    }

    function goToSprintPage(id: number, page: number) {
        sprintTaskOffsets[id] = pageOffset(getSortedTasksForSprint(id).length, page, tasksPageSize.value)
    }

    // The slice happens AFTER getSortedTasksForSprint, so ordering, membership,
    // drag semantics, and multi-sprint participation are untouched by paging.
    function getPagedTasksForSprint(id: number): TaskDTO[] {
        return pageSlice(getSortedTasksForSprint(id), sprintTaskOffset(id), tasksPageSize.value)
    }

    function resetAllPagingOffsets() {
        backlogOffset.value = 0
        Object.keys(sprintTaskOffsets).forEach((key) => {
            removeKey(sprintTaskOffsets, Number(key))
        })
    }

    // Clamp when arrays shrink (e.g. the last page was deleted) and evict offsets
    // whose sprint no longer has any tasks.
    function clampSprintOffsets() {
        Object.entries(sprintTaskOffsets).forEach(([key, offset]) => {
            const id = Number(key)
            const total = getSortedTasksForSprint(id).length
            if (total <= 0) {
                removeKey(sprintTaskOffsets, id)
                return
            }
            const clamped = clampPageOffset(offset, total, tasksPageSize.value)
            if (clamped !== offset) sprintTaskOffsets[id] = clamped
        })
    }

    watch(
        tasks,
        () => {
            clampBacklogOffset()
            clampSprintOffsets()
        },
        { deep: true },
    )

    // DEV-105: drop page positions for sprints that left the visible window.
    watch(visibleSprints, (list) => {
        const visibleIds = new Set(list.map((sprint) => sprint.id))
        Object.keys(sprintTaskOffsets)
            .map(Number)
            .filter((id) => !visibleIds.has(id))
            .forEach((id) => {
                removeKey(sprintTaskOffsets, id)
            })
    })

    async function refreshBacklogOrder() {
        const generation = advanceOrderGeneration(null)
        backlogOrderLoading.value = true
        try {
            const response = await api.getBacklogOrder()
            if (!disposed && generation === orderGenerations.get(null)) applyTaskOrder(null, response.tasks)
        } catch (error: unknown) {
            if (!disposed && generation === orderGenerations.get(null))
                backlogOrderError.value = errorMessage(error) || 'Failed to load backlog order'
        } finally {
            if (!disposed && generation === orderGenerations.get(null)) backlogOrderLoading.value = false
        }
    }

    function applyTaskOrder(sprint: number | null, ids: string[]) {
        if (sprint === null) {
            backlogOrder.value = mergeOrder(backlogOrder.value, ids)
            backlogOrderError.value = null
        } else {
            const positions = new Map(ids.map((id, index) => [id, index]))
            tasks.value = tasks.value.map((task) => {
                const position = positions.get(task.id)
                return position === undefined
                    ? task
                    : { ...task, sprint_order: { ...task.sprint_order, [sprint]: position + 1 } }
            })
        }
    }

    /** Discard the order load that runs for a list: a reorder replaces it. Returns the generation to compare later. */
    function supersedeOrderLoads(sprint: number | null) {
        const generation = advanceOrderGeneration(sprint)
        // A superseded backlog-order load can no longer clear its own flag.
        if (sprint === null) backlogOrderLoading.value = false
        return generation
    }

    const isLatestOrder = (sprint: number | null, generation: number) => generation === orderGenerations.get(sprint)

    function getTasksForSprint(id: number) {
        return tasksBySprint.value.get(id) ?? []
    }

    // DEV-114: automatic ordering uses the shared task sort contract (the same
    // comparator as standalone task tables and the backend), including effort
    // units, missing-value placement, numeric sprint memberships, canonical ID
    // tie-breaks and version fields (DEV-390). Manual order is handled
    // separately by the callers.
    function sortTasks(list: TaskDTO[] | undefined | null) {
        const arr = Array.isArray(list) ? [...list] : []
        if (!sort.key) return arr
        const sortBy = colKeyToSortBy(sort.key)
        if (!sortBy) return arr
        return sortTasksByContract(arr, sortBy, sort.dir, { versionFields: versionFields.value })
    }

    function getSortedTasksForSprint(id: number) {
        if (isSprintManual(id))
            return [...getTasksForSprint(id)].sort(
                (a, b) =>
                    (a.sprint_order?.[id] ?? Infinity) - (b.sprint_order?.[id] ?? Infinity) ||
                    compareTaskIds(a.id, b.id),
            )
        return sortTasks(getTasksForSprint(id))
    }

    let stopPreferencesListener: (() => void) | null = null
    onMounted(() => {
        stopPreferencesListener = onPreferencesChanged((key) => {
            if (key !== 'lotar.preferences.tasks.pageSize') return
            tasksPageSize.value = readTasksPageSizePreference()
            resetAllPagingOffsets()
        })
    })
    onUnmounted(() => {
        disposed = true
        stopPreferencesListener?.()
        stopPreferencesListener = null
    })

    return {
        sort,
        sortContainer,
        ariaSort,
        sortGlyph,
        backlogManualOrder,
        isSprintManual,
        isContainerManual,
        toggleSprintManual,
        backlogOrderLoading,
        backlogOrderError,
        refreshBacklogOrder,
        supersedeOrderLoads,
        isLatestOrder,
        applyTaskOrder,
        getTasksForSprint,
        sortedBacklogTasks,
        tasksPageSize,
        sprintTaskOffsets,
        sprintTaskOffset,
        getPagedTasksForSprint,
        goToSprintPage,
        backlogOffset,
        backlogTotalCount,
        backlogPageStart,
        backlogPageEnd,
        pagedBacklogTasks,
        goToBacklogPage,
        resetAllPagingOffsets,
    }
}
