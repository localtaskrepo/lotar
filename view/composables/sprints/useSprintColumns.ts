import { computed, ref } from 'vue'
import { colKeyToSortBy } from '../../utils/taskSort'
import { useColumnDragReorder } from '../useColumnDragReorder'
import { useColumns, type BuiltinColKey, type ColKey as ColumnKey } from '../useColumns'

export const SPRINT_COLUMNS: ColumnKey[] = [
    'id',
    'title',
    'status',
    'priority',
    'task_type',
    'reporter',
    'assignee',
    'effort',
    'tags',
    'sprints',
    'due_date',
    'created',
    'modified',
    'attachments',
]

const defaultColumns: ColumnKey[] = ['id', 'title', 'status', 'priority', 'assignee', 'due_date', 'modified']

/** The tables' shared columns: which show, their order (dragged by the header) and a header's click to sort. */
export function useSprintColumns(sortContainer: (key: ColumnKey, sprint: number | null) => void) {
    const columnStore = useColumns({
        storagePrefix: 'lotar.sprints',
        builtinColumns: SPRINT_COLUMNS as BuiltinColKey[],
        defaultVisible: defaultColumns,
        includeCustomFields: false,
    })
    const { columns, columnOrder, visibleColumns, toggleColumn, resetColumns } = columnStore
    const columnsSet = computed(() => new Set(columns.value))

    /** The list whose header was clicked, for the sort callback. */
    let sortingSprint: number | null = null
    const {
        draggingCol,
        dragOverCol,
        dragOverPos,
        onHeaderActivate,
        onColDragStart,
        onColDragOver,
        onColDrop,
        onColDragEnd,
    } = useColumnDragReorder({
        mime: 'application/x-lotar-sprints-col',
        columnOrder,
        onSort: (key) => sortContainer(key, sortingSprint),
    })

    const headerLabel = (col: ColumnKey) => columnStore.headerLabel(col)

    const columnMenuOpen = ref(false)

    const columnOptions = computed(() => columnOrder.value.map((col) => ({ key: col, label: headerLabel(col) })))

    const isColumnVisible = (key: string) => columnsSet.value.has(key as ColumnKey)

    function activateContainerHeader(key: ColumnKey, sprint: number | null) {
        // Attachments are shown, not sorted.
        if (!colKeyToSortBy(key)) return
        sortingSprint = sprint
        onHeaderActivate(key)
    }

    return {
        visibleColumns,
        headerLabel,
        toggleColumn,
        resetColumns,
        columnMenuOpen,
        columnOptions,
        isColumnVisible,
        draggingCol,
        dragOverCol,
        dragOverPos,
        onColDragStart,
        onColDragOver,
        onColDrop,
        onColDragEnd,
        activateContainerHeader,
    }
}
