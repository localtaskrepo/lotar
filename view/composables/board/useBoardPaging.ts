import { ref, watch, type Ref } from 'vue'
import type { TaskDTO } from '../../api/types'
import { sessionGetJson, sessionSetJson } from '../../utils/storage'
import type { BoardColumnDescriptor, BoardColumns } from './useBoardColumns'
import type { BoardSwimlanes } from './useBoardSwimlanes'

export type BoardPaging = ReturnType<typeof useBoardPaging>

/** How many cards each column and swimlane cell shows, and its "Show more". */
export function useBoardPaging(options: {
    project: Ref<string>
    filter: Ref<Record<string, string>>
    columns: BoardColumns
    swimlanes: BoardSwimlanes
}) {
    const { project, filter } = options
    const { boardColumns, columnTasks, unloadedCount, loadNextDonePage } = options.columns
    const { groupedColumnTasks } = options.swimlanes

    // -- Progressive disclosure (virtual scrolling) ---------------------------
    // "Show more" is kept for this tab while the filter is unchanged, so leaving
    // and returning to the board keeps the expanded columns.
    const COLUMN_PAGE_SIZE = 30
    function expansionKey() {
        return `lotar.boardExpansion::${project.value}`
    }
    function filterSignature() {
        return JSON.stringify(Object.entries(filter.value).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)))
    }
    function loadExpansion(): Record<string, number> {
        // Written by this page; a stale or hand-edited entry for another filter is ignored.
        const saved = sessionGetJson(expansionKey()) as { filter?: unknown; columns?: Record<string, number> } | null
        return saved?.filter === filterSignature() && saved.columns ? saved.columns : {}
    }
    const columnExpansion = ref<Record<string, number>>(loadExpansion())
    function visibleLimit(st: string): number {
        return columnExpansion.value[st] || COLUMN_PAGE_SIZE
    }
    function showMore(st: string) {
        columnExpansion.value = { ...columnExpansion.value, [st]: visibleLimit(st) + COLUMN_PAGE_SIZE }
        sessionSetJson(expansionKey(), { filter: filterSignature(), columns: columnExpansion.value })
        // Past the loaded tickets: load the column's next page.
        const col = boardColumns.value.find((column) => column.key === st)
        if (col && visibleLimit(st) > columnTasks(col).length) loadNextDonePage(col)
    }
    // DEV-1400: a swimlane cell starts smaller than a column, as lanes multiply the cards.
    const SWIMLANE_PAGE_SIZE = 10
    function cellExpansionKey(col: BoardColumnDescriptor, group: string): string {
        return `${col.key}::${group}`
    }
    function visibleCellLimit(col: BoardColumnDescriptor, group: string): number {
        return columnExpansion.value[cellExpansionKey(col, group)] || SWIMLANE_PAGE_SIZE
    }
    function showMoreInGroup(col: BoardColumnDescriptor, group: string) {
        const key = cellExpansionKey(col, group)
        columnExpansion.value = { ...columnExpansion.value, [key]: visibleCellLimit(col, group) + COLUMN_PAGE_SIZE }
        sessionSetJson(expansionKey(), { filter: filterSignature(), columns: columnExpansion.value })
    }
    /** Re-read for the current project and filter (empty unless saved for it). */
    function resetExpansion() {
        columnExpansion.value = loadExpansion()
    }

    watch(filter, resetExpansion, { deep: true })

    function visibleGroupedTasks(col: BoardColumnDescriptor, group: string): TaskDTO[] {
        const all = groupedColumnTasks(col, group)
        const limit = visibleCellLimit(col, group)
        return all.length <= limit ? all : all.slice(0, limit)
    }

    function hiddenGroupedCount(col: BoardColumnDescriptor, group: string): number {
        return Math.max(0, groupedColumnTasks(col, group).length - visibleCellLimit(col, group))
    }

    // -- Flat (ungrouped) column helpers --------------------------------------
    function visibleFlatTasks(col: BoardColumnDescriptor): TaskDTO[] {
        const all = columnTasks(col)
        const limit = visibleLimit(col.key)
        return all.length <= limit ? all : all.slice(0, limit)
    }

    function hiddenFlatCount(col: BoardColumnDescriptor): number {
        const all = columnTasks(col)
        const limit = visibleLimit(col.key)
        return Math.max(0, all.length - limit) + unloadedCount(col)
    }

    return {
        showMore,
        showMoreInGroup,
        resetExpansion,
        visibleGroupedTasks,
        hiddenGroupedCount,
        visibleFlatTasks,
        hiddenFlatCount,
    }
}
