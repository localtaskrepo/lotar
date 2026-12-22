import { ref } from 'vue'
import { api } from '../../api/client'
import type { TaskDTO } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { completionStatusKey } from '../useCompletionPolicy'
import { useTaskStore } from '../useTaskStore'
import type { BoardColumnDescriptor, BoardColumns, BoardLane } from './useBoardColumns'
import type { BoardTasks } from './useBoardTasks'

export type BoardMoves = ReturnType<typeof useBoardMoves>

/** Moving a card to another status, by drag and drop or from its action sheet. */
export function useBoardMoves(
    { items, refreshBoardTasks }: BoardTasks,
    { statusAllowed, refusedMessage }: BoardColumns,
) {
    const store = useTaskStore()
    const draggingId = ref<string>('')

    /** Marks columns the card being dragged can't go to. */
    function dropRefused(col: BoardColumnDescriptor): boolean {
        return Boolean(draggingId.value) && !col.synthetic && !statusAllowed(draggingId.value, col)
    }

    /** Drops on a stacked lane land in the status section under the pointer. */
    function onLaneDrop(lane: BoardLane, event: DragEvent) {
        if (!lane.stacked) {
            void onDrop(lane.lead)
            return
        }
        const target = event.target instanceof Element ? event.target.closest('[data-section-key]') : null
        const key = target?.getAttribute('data-section-key')
        const col = lane.columns.find((entry) => entry.key === key)
        if (col) void onDrop(col)
        else draggingId.value = ''
    }

    function onDragStart(t: TaskDTO) {
        draggingId.value = t.id
    }
    function onDragOver(ev: DragEvent) {
        ev.preventDefault()
    }
    async function onDrop(target: BoardColumnDescriptor) {
        const id = draggingId.value
        if (!id) return
        draggingId.value = ''
        await moveTask(id, target)
    }

    async function moveTask(id: string, target: BoardColumnDescriptor) {
        // The synthetic fallback column is presentation-only: a drop there must
        // never write a status. Configured columns carry real workflow statuses —
        // including a legitimate configured literal "__other__", which must keep
        // writing its real status value.
        if (target.synthetic) return
        if (!statusAllowed(id, target)) {
            showToast(`Not moved: ${refusedMessage(id, target)}`)
            return
        }
        const targetStatus = target.label
        const existing = items.value.find((t) => t.id === id)
        // DEV-102: dropping a card on the column its effective status already
        // occupies is a pure no-op — no optimistic upsert, no status POST, no
        // toast, no refresh. The comparison mirrors the server's ASCII
        // case-folded configured-label matching (a task's "todo" already satisfies
        // the configured "Todo" column) but deliberately does NOT strip
        // separators, so distinct raw statuses that merely share a bucket — e.g.
        // a task's "Other" inside a configured "__other__" column — still produce
        // a real status write judged by the server. The board has no
        // within-column order payload today; if column-local reordering ever
        // gains persistence, this guard must be revisited first.
        if (existing && completionStatusKey(existing.status) === completionStatusKey(targetStatus)) {
            return
        }
        try {
            // Optimistic move via store (resolved against this board's query)
            if (existing) {
                store.upsert({ ...existing, status: targetStatus })
            }
            await api.setStatus(id, targetStatus)
            showToast(`Moved ${id} → ${targetStatus}`)
            await refreshBoardTasks()
        } catch (e: unknown) {
            showToast(errorMessage(e) || 'Failed to move task')
            // revert by refetching
            await refreshBoardTasks()
        }
    }

    return { draggingId, dropRefused, onDragStart, onDragOver, onDrop, onLaneDrop, moveTask }
}
