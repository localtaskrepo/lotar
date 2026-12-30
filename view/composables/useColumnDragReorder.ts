import { ref, type Ref } from 'vue'
import type { ColKey } from './useColumns'

export interface UseColumnDragReorderOptions {
    /** The caller's useColumns() columnOrder ref; a reorder assigns the next full order array to it. */
    columnOrder: Ref<ColKey[]>
    /** Sort callback fired by header activation once the post-drag click guard allows it. */
    onSort: (col: ColKey) => void
}

/** Clicks right after a finished drag are swallowed so ending a drag never toggles sorting. */
const DRAG_SORT_GUARD_MS = 250

/**
 * Shared column drag-reorder behavior for task tables (DEV-112).
 * Owns drag indicator state, the 250ms post-drag click guard,
 * before/after drop positioning, and reorder semantics over the caller's
 * useColumns() columnOrder (hidden columns keep their slots). Headers also
 * receive other drags (a ticket row, a link, a file): only a drag that started
 * on one of these headers, `draggingCol`, marks or moves a column (DEV-2360).
 */
export function useColumnDragReorder(options: UseColumnDragReorderOptions) {
    const { columnOrder, onSort } = options

    const draggingCol = ref<ColKey | null>(null)
    const dragOverCol = ref<ColKey | null>(null)
    const dragOverPos = ref<'before' | 'after'>('before')
    const lastDragAt = ref(0)

    function onHeaderActivate(col: ColKey) {
        if (Date.now() - lastDragAt.value < DRAG_SORT_GUARD_MS) return
        onSort(col)
    }

    function moveColumn(from: ColKey, to: ColKey, pos: 'before' | 'after') {
        if (from === to) return
        const next = columnOrder.value.filter((c) => c !== from)
        const idx = next.indexOf(to)
        if (idx < 0) return
        const insertAt = pos === 'after' ? idx + 1 : idx
        next.splice(insertAt, 0, from)
        columnOrder.value = next
    }

    function onColDragStart(col: ColKey, event: DragEvent) {
        draggingCol.value = col
        dragOverCol.value = null
        dragOverPos.value = 'before'
        lastDragAt.value = Date.now()
        if (event.dataTransfer) {
            event.dataTransfer.effectAllowed = 'move'
            try {
                // Never read back; Firefox starts no drag without data.
                event.dataTransfer.setData('text/plain', col)
            } catch {
                // ignore
            }
        }
    }

    function onColDragOver(col: ColKey, event: DragEvent) {
        if (!draggingCol.value) return
        dragOverCol.value = col
        const target = event.currentTarget as HTMLElement | null
        if (!target) {
            dragOverPos.value = 'before'
            return
        }
        const rect = target.getBoundingClientRect()
        if (!rect.width) {
            dragOverPos.value = 'before'
            return
        }
        const mid = rect.left + rect.width / 2
        dragOverPos.value = event.clientX <= mid ? 'before' : 'after'
    }

    function onColDrop(target: ColKey) {
        if (!draggingCol.value) return
        moveColumn(draggingCol.value, target, dragOverPos.value)
        onColDragEnd()
    }

    function onColDragEnd() {
        draggingCol.value = null
        dragOverCol.value = null
        dragOverPos.value = 'before'
        lastDragAt.value = Date.now()
    }

    return {
        draggingCol,
        dragOverCol,
        dragOverPos,
        lastDragAt,
        onHeaderActivate,
        moveColumn,
        onColDragStart,
        onColDragOver,
        onColDrop,
        onColDragEnd,
    }
}
