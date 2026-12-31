import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import type { TaskDTO } from '../../api/types'
import { errorMessage } from '../../utils/errors'
import { readTasksPageSizePreference } from '../../utils/preferences'
import { projectOf } from '../../utils/text'
import { useReleases } from '../useReleases'
import { useTaskPanelController } from '../useTaskPanelController'
import { useReleaseAssignment } from './useReleaseAssignment'
import { useReleaseBacklog } from './useReleaseBacklog'
import { useReleaseDialogs } from './useReleaseDialogs'
import { useReleaseFilters } from './useReleaseFilters'
import { useReleaseLifecycle } from './useReleaseLifecycle'
import { useReleaseLiveUpdates } from './useReleaseLiveUpdates'
import { useReleaseSelection } from './useReleaseSelection'
import { useReleaseTickets } from './useReleaseTickets'

/** The state of the Releases page, shared by its sections. */
export function useReleaseBoard() {
    const { releases: allReleases, refresh: refreshReleases } = useReleases()
    const { openTaskPanel } = useTaskPanelController()
    const pageSize = readTasksPageSizePreference()

    const filters = useReleaseFilters(allReleases)
    const selection = useReleaseSelection(filters)
    const tickets = useReleaseTickets({ filters, pageSize, onGone: selection.drop })
    const backlog = useReleaseBacklog({
        project: filters.project,
        pageSize,
        onGone: (tasks) => selection.drop(null, tasks),
    })

    const initialized = ref(false)
    const busy = ref(false)
    const listError = ref('')
    let refreshes = 0

    /** What failed besides the tickets of one release, which says so itself. */
    const loadError = computed(() => listError.value || tickets.projectCountsError.value || backlog.error.value)

    async function loadList(): Promise<void> {
        try {
            await refreshReleases(true)
            listError.value = ''
        } catch (error: unknown) {
            listError.value = errorMessage(error) || 'Failed to load releases'
        }
    }

    /** Loads everything the page shows again, in place. */
    async function refresh(): Promise<void> {
        const current = ++refreshes
        busy.value = true
        tickets.startRound()
        const backlogLoad = backlog.load()
        await Promise.all([loadList(), tickets.loadCounts()])
        if (current !== refreshes) return
        initialized.value = true
        selection.dropDeleted()
        await Promise.all([backlogLoad, tickets.reloadPages()])
        if (current === refreshes) busy.value = false
    }

    const countsKey = (counts: { open: number; done: number } | null) => (counts ? `${counts.open}/${counts.done}` : '')

    async function recount(named: Set<number>): Promise<void> {
        const current = refreshes
        const before = new Map(
            tickets.visibleReleases.value.map((release) => [release.id, countsKey(tickets.shownCounts(release))]),
        )
        tickets.startRound()
        await Promise.all([loadList(), tickets.loadCounts()])
        if (current !== refreshes) return
        const changed = tickets.visibleReleases.value
            .filter((release) => before.get(release.id) !== countsKey(tickets.shownCounts(release)))
            .map((release) => release.id)
        await tickets.reloadPages(new Set([...named, ...changed]))
    }

    watch(filters.project, () => {
        backlog.clear()
        tickets.clear()
        selection.clear()
        void refresh()
    })

    const assignment = useReleaseAssignment({ releases: filters.releases, selection, refresh })
    const lifecycle = useReleaseLifecycle(refresh)
    const dialogs = useReleaseDialogs({ project: filters.project, refresh })
    useReleaseLiveUpdates({ filters, tickets, backlog, busy: () => busy.value, refresh, recount })

    function openTask(task: TaskDTO) {
        openTaskPanel({
            taskId: task.id,
            initialProject: projectOf(task.id) || null,
            onUpdated: () => void refresh(),
        })
    }

    onMounted(() => void refresh())
    onUnmounted(tickets.stop)

    return {
        filters,
        tickets,
        backlog,
        selection,
        assignment,
        lifecycle,
        dialogs,
        initialized,
        busy,
        loadError,
        refresh,
        openTask,
    }
}

export type ReleaseBoard = ReturnType<typeof useReleaseBoard>
