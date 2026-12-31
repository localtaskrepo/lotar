import { computed, shallowRef, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ReleaseBacklogResponse, TaskDTO } from '../../api/types'
import { errorMessage } from '../../utils/errors'

/** The open tickets in no release, one page at a time. */
export function useReleaseBacklog(options: {
    project: Ref<string>
    pageSize: number
    /** Tickets that were on the shown page and are not after it loaded again. */
    onGone: (tasks: string[]) => void
}) {
    const { project, pageSize } = options
    const rows = shallowRef<TaskDTO[]>([])
    const total = shallowRef(0)
    const offset = shallowRef(0)
    /** Whether `rows` and `total` are of the project shown. */
    const loaded = shallowRef(false)
    const loading = shallowRef(false)
    const error = shallowRef('')
    let request = 0

    const countText = computed(() => {
        if (!loaded.value) return loading.value ? 'Loading…' : 'Count unknown'
        return `${total.value} ticket${total.value === 1 ? '' : 's'}`
    })

    async function load(at = offset.value): Promise<void> {
        const current = ++request
        loading.value = true
        try {
            const page = await api.releaseBacklog({
                limit: pageSize,
                offset: at,
                ...(project.value ? { project: project.value } : {}),
            })
            if (current !== request) return
            // The last page emptied: show the one before.
            if (at > 0 && at >= page.total) {
                await load(Math.max(0, Math.floor((page.total - 1) / pageSize) * pageSize))
                return
            }
            const next = Array.isArray(page.tasks) ? page.tasks : []
            if (loaded.value && at === offset.value) {
                const present = new Set(next.map((task) => task.id))
                options.onGone(rows.value.filter((task) => !present.has(task.id)).map((task) => task.id))
            }
            rows.value = next
            total.value = page.total
            offset.value = at
            loaded.value = true
            error.value = ''
        } catch (err: unknown) {
            if (current === request) error.value = errorMessage(err) || 'Failed to load tickets'
        } finally {
            if (current === request) loading.value = false
        }
    }

    /** Forgets the previous project's page, so a failed load can't leave it on the page (DEV-2385). */
    function clear() {
        request += 1
        rows.value = []
        total.value = 0
        offset.value = 0
        loaded.value = false
        loading.value = false
        error.value = ''
    }

    /** Where the named tickets and the first and last unchanged row of the shown page stand now (DEV-1365). */
    async function locate(ids: string[]): Promise<ReleaseBacklogResponse> {
        const changed = new Set(ids.map((id) => id.toUpperCase()))
        const kept = rows.value.filter((row) => !changed.has(row.id.toUpperCase())).map((row) => row.id)
        const named = new Set([...ids, ...kept.slice(0, 1), ...kept.slice(-1)])
        return api.releaseBacklog({
            ids: [...named].join(','),
            ...(project.value ? { project: project.value } : {}),
        })
    }

    /**
     * Rebuilds the shown page from where the named tickets now stand; false when part of it is unknown. The backlog
     * sorts recently changed tickets first, so a change moves its ticket; the rows that did not change keep their
     * order, so between the first and the last of them on the page every position is known: theirs in order, with the
     * changed tickets at their positions.
     */
    function patch(ids: string[], where: ReleaseBacklogResponse, fresh: Map<string, TaskDTO>): boolean {
        const changed = new Set(ids.map((id) => id.toUpperCase()))
        const positions = new Map(Object.entries(where.positions ?? {}).map(([id, at]) => [id.toUpperCase(), at]))
        const page = rebuildPage(rows.value, changed, positions, fresh, offset.value, where.total)
        if (!page) return false
        const present = new Set(page.map((row) => row.id))
        options.onGone(
            rows.value.filter((row) => changed.has(row.id.toUpperCase()) && !present.has(row.id)).map((row) => row.id),
        )
        rows.value = page
        total.value = where.total
        return true
    }

    function rebuildPage(
        shown: TaskDTO[],
        changed: Set<string>,
        positions: Map<string, number>,
        fresh: Map<string, TaskDTO>,
        start: number,
        count: number,
    ): TaskDTO[] | null {
        const size = Math.min(pageSize, count - start)
        if (size < 0 || (size === 0 && start > 0)) return null
        const at = new Map<number, TaskDTO>()
        for (const [id, position] of positions) {
            const row = fresh.get(id)
            if (changed.has(id) && row) at.set(position, row)
        }
        const kept = shown.filter((row) => !changed.has(row.id.toUpperCase()))
        if (kept.length) {
            const first = positions.get(kept[0]?.id.toUpperCase() ?? '')
            const last = positions.get(kept[kept.length - 1]?.id.toUpperCase() ?? '')
            if (first === undefined || last === undefined) return null
            let next = 0
            for (let position = first; position <= last; position += 1) {
                if (at.has(position)) continue
                const row = kept[next++]
                if (!row) return null
                at.set(position, fresh.get(row.id.toUpperCase()) ?? row)
            }
            if (next !== kept.length) return null
        }
        const page: TaskDTO[] = []
        for (let position = start; position < start + size; position += 1) {
            const row = at.get(position)
            if (!row) return null
            page.push(row)
        }
        return page
    }

    return { rows, total, offset, loaded, loading, error, countText, pageSize, load, clear, locate, patch }
}

export type ReleaseBacklog = ReturnType<typeof useReleaseBacklog>
