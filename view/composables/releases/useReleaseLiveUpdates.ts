import { onMounted, onUnmounted } from 'vue'
import type { ReleaseBacklogResponse, TaskDTO } from '../../api/types'
import { taskRecordKey } from '../../utils/recordFolders'
import { createGapRetry, createTaskEventBatch, eventTaskId } from '../../utils/taskEventBatch'
import { projectOf } from '../../utils/text'
import { useSse } from '../useSse'
import type { ReleaseBacklog } from './useReleaseBacklog'
import type { ReleaseFilters } from './useReleaseFilters'
import type { ReleaseTickets } from './useReleaseTickets'

const isDone = (task: TaskDTO) => Boolean(task.task_state?.is_done)
const membership = (task: TaskDTO) =>
    task.releases
        .map((release) => taskRecordKey(task.id, release))
        .sort((a, b) => a - b)
        .join(',')

/**
 * Keeps the Releases page current (DEV-1365). A task event asks where just the changed tickets stand and patches their
 * rows. A change of what a release holds reloads the page. A ticket whose row is not loaded can have changed a
 * release's counts: those are asked for again, at most every few seconds.
 */
export function useReleaseLiveUpdates(options: {
    filters: ReleaseFilters
    tickets: ReleaseTickets
    backlog: ReleaseBacklog
    busy: () => boolean
    refresh: () => Promise<void>
    /** Loads the counts again, and the shown tickets of the releases whose counts changed or that are named. */
    recount: (releases: Set<number>) => Promise<void>
}) {
    const { filters, tickets, backlog, busy, refresh, recount } = options
    const { project, searchText } = filters
    let sse: ReturnType<typeof useSse> | null = null
    let disposed = false

    const taskEvents = createTaskEventBatch(async ({ ids, full }) => {
        if (disposed) return
        if (full || !(await patchTickets(ids))) {
            gapRetry.reset()
            await refresh()
        }
    })
    /** Whether an `ids=` answer that could not rebuild the backlog page is asked again. */
    const gapRetry = createGapRetry()

    let touched = new Set<number>()
    const recounts = createTaskEventBatch(
        async () => {
            const releases = touched
            touched = new Set()
            await recount(releases)
        },
        { debounceMs: 1_000, minIntervalMs: 5_000 },
    )

    const reading = () => busy() || backlog.loading.value || tickets.anyLoading()

    /** False when a release's tickets changed, or the request failed: the page then reloads. */
    async function patchTickets(ids: string[]): Promise<boolean> {
        // A running load may have read these tickets before they changed: ask after it.
        const askLater = () => {
            for (const id of ids) taskEvents.add(id)
            return true
        }
        if (reading()) return askLater()
        if (!backlog.loaded.value) return false
        const rows = backlog.rows.value
        const shownProject = project.value
        let where: ReleaseBacklogResponse
        try {
            where = await backlog.locate(ids)
        } catch {
            return false
        }
        if (disposed) return true
        if (reading() || backlog.rows.value !== rows || project.value !== shownProject) return askLater()

        const fresh = new Map((where.named ?? []).map((task) => [task.id.toUpperCase(), task]))
        const loaded = new Map([...tickets.loadedTickets(), ...rows].map((row) => [row.id, row]))
        const uncounted = new Map<string, TaskDTO | undefined>()
        for (const id of ids) {
            const task = fresh.get(id.toUpperCase())
            const before = loaded.get(id)
            if (before) {
                if (!task) return false
                const inReleases = membership(before) || membership(task)
                if (membership(before) !== membership(task)) return false
                if (inReleases && isDone(before) !== isDone(task)) return false
                if (inReleases && searchText.value && before.title !== task.title) uncounted.set(id, task)
            } else if (!shownProject || projectOf(id) === shownProject) {
                // Its last release is unknown: an open ticket that left one joins the backlog, a done one is nowhere.
                const mayCount = !task || membership(task) || isDone(task) || where.total > backlog.total.value
                if (mayCount) uncounted.set(id, task)
            }
        }
        for (const [id, task] of uncounted) {
            for (const release of task?.releases ?? []) touched.add(taskRecordKey(id, release))
            recounts.add(id)
        }
        tickets.patchRows(fresh)
        if (!backlog.patch(ids, where, fresh)) {
            // A ticket the server changed before its event arrived breaks the
            // rebuild: ask again with the events that came meanwhile.
            if (gapRetry.again(ids.length)) return askLater()
            await backlog.load()
        }
        gapRetry.reset()
        return true
    }

    onMounted(() => {
        sse = useSse(
            '/api/events',
            { kinds: 'release_changed,task_created,task_updated,task_deleted' },
            { onReconnect: () => taskEvents.reloadAll() },
        )
        for (const kind of ['release_changed', 'task_deleted']) sse.on(kind, () => taskEvents.reloadAll())
        for (const kind of ['task_created', 'task_updated']) sse.on(kind, (event) => taskEvents.add(eventTaskId(event)))
    })

    onUnmounted(() => {
        disposed = true
        taskEvents.stop()
        recounts.stop()
        sse?.close()
    })
}
