import { ref, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ReleaseListItem } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { canHoldTask, recordId } from '../../utils/recordFolders'
import type { ReleaseSelection } from './useReleaseSelection'
import type { Section } from './useReleaseTickets'

type AssignAction = 'add' | 'move' | 'remove'

/** Adds tickets to releases, moves and removes them, in bulk or by drag and drop. */
export function useReleaseAssignment(options: {
    releases: Ref<ReleaseListItem[]>
    selection: ReleaseSelection
    refresh: () => Promise<void>
}) {
    const { releases, selection, refresh } = options
    const assigning = ref(false)

    async function assign(action: 'add' | 'remove', release: number, tasks: string[]): Promise<boolean> {
        if (!tasks.length) return false
        const payload = { release, tasks }
        const response = action === 'add' ? await api.releaseAdd(payload) : await api.releaseRemove(payload)
        return announce(action, release, response.modified.length)
    }

    /** Moves each group of tickets out of the release it was picked in; tickets from the backlog only join. */
    async function moveFrom(bySource: Map<number | null, string[]>, release: number): Promise<boolean> {
        const modified = new Set<string>()
        for (const [from, tasks] of bySource) {
            const response =
                from === null
                    ? await api.releaseAdd({ release, tasks })
                    : await api.releaseMove({ release, from, tasks })
            for (const task of response.modified) modified.add(task)
        }
        return announce('move', release, modified.size)
    }

    function announce(action: AssignAction, id: number, count: number): boolean {
        const noun = `${count} ticket${count === 1 ? '' : 's'}`
        const name = releases.value.find((release) => release.id === id)?.display_name ?? `#${recordId(id)}`
        if (!count) showToast(action === 'remove' ? 'Nothing to remove' : `Already in ${name}`)
        else if (action === 'add') showToast(`Added ${noun} to ${name}`)
        else if (action === 'move') showToast(`Moved ${noun} to ${name}`)
        else showToast(`Removed ${noun} from ${name}`)
        return count > 0
    }

    async function run(change: () => Promise<boolean[]>) {
        if (assigning.value) return
        assigning.value = true
        try {
            const changed = await change()
            if (changed.some(Boolean)) {
                selection.clear()
                await refresh()
            }
        } catch (error: unknown) {
            showToast(errorMessage(error) || 'Failed to update releases')
            await refresh()
        } finally {
            assigning.value = false
        }
    }

    function bulkAdd() {
        const target = Number(selection.bulkTarget.value)
        void run(async () => [await assign('add', target, selection.taskIds.value)])
    }

    function bulkMove() {
        const target = Number(selection.bulkTarget.value)
        const bySource = selection.bySource()
        void run(async () => [await moveFrom(bySource, target)])
    }

    function bulkRemove() {
        const bySource = selection.bySource()
        void run(async () => {
            const changed: boolean[] = []
            for (const [release, tasks] of bySource) {
                if (release !== null) changed.push(await assign('remove', release, tasks))
            }
            return changed
        })
    }

    // --- Drag and drop: backlog → release adds, release → release moves, release → backlog removes ---

    const dragging = ref<{ task: string; source: number | null } | null>(null)
    const dropTarget = ref<Section | null>(null)

    function startDrag(event: DragEvent, task: string, source: number | null) {
        dragging.value = { task, source }
        if (event.dataTransfer) {
            event.dataTransfer.effectAllowed = 'move'
            event.dataTransfer.setData('text/plain', task)
        }
    }

    function endDrag() {
        dragging.value = null
        dropTarget.value = null
    }

    function canDrop(section: Section): boolean {
        const drag = dragging.value
        if (!drag) return false
        if (section === 'backlog') return drag.source !== null
        return drag.source !== section && canHoldTask(section, drag.task)
    }

    function drop(section: Section) {
        const drag = dragging.value
        const allowed = canDrop(section)
        endDrag()
        if (!drag || !allowed) return
        const { task, source } = drag
        void run(async () => {
            if (section !== 'backlog') {
                return [
                    source === null
                        ? await assign('add', section, [task])
                        : await moveFrom(new Map([[source, [task]]]), section),
                ]
            }
            return source === null ? [] : [await assign('remove', source, [task])]
        })
    }

    /** The attributes and listeners that make an element take tickets for a section. */
    function dropZone(section: Section) {
        return {
            'data-release-id': section,
            class: { 'release-drop': dropTarget.value === section },
            onDragenter: (event: DragEvent) => {
                event.preventDefault()
                if (canDrop(section)) dropTarget.value = section
            },
            onDragover: (event: DragEvent) => {
                event.preventDefault()
                const allowed = canDrop(section)
                if (event.dataTransfer) event.dataTransfer.dropEffect = allowed ? 'move' : 'none'
                if (allowed) dropTarget.value = section
            },
            onDragleave: (event: DragEvent) => {
                const current = event.currentTarget as HTMLElement | null
                const related = event.relatedTarget as Node | null
                if (current && related && current.contains(related)) return
                if (dropTarget.value === section) dropTarget.value = null
            },
            onDrop: (event: DragEvent) => {
                event.preventDefault()
                drop(section)
            },
        }
    }

    return { assigning, bulkAdd, bulkMove, bulkRemove, dragging, startDrag, endDrag, dropZone }
}
