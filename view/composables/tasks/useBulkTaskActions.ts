import { computed, ref, watch, type Ref } from 'vue'
import type { ReleaseListItem, SprintListItem, TaskDTO } from '../../api/types'
import { showToast } from '../../components/toast'
import type { useTaskStore } from '../useTaskStore'
import { useTaskAssignment } from './useTaskAssignment'
import { useTaskDeletion } from './useTaskDeletion'
import { useTaskFieldDialog } from './useTaskFieldDialog'
import { useTaskReleaseDialog } from './useTaskReleaseDialog'
import { useTaskSprintDialog } from './useTaskSprintDialog'

export type BulkMenuAction =
    'assign' | 'unassign' | 'set-field' | 'sprint-add' | 'sprint-remove' | 'release-add' | 'release-remove' | 'delete'

/** The rows picked on the Tasks page, the bulk menu, and the dialogs both it and the row menus open. */
export function useBulkTaskActions(options: {
    store: ReturnType<typeof useTaskStore>
    filter: Ref<Record<string, string>>
    /** The rows of the current query, and as shown (ranked). */
    queryTasks: Ref<TaskDTO[]>
    shownTasks: Ref<TaskDTO[]>
    /** False while the list loads a new filter: its rows can't be picked yet. */
    selectionReady: Ref<boolean>
    members: Ref<string[]>
    configScope: Ref<string>
    declaredCustomFields: Ref<string[]>
    availableCustomFields: Ref<string[]>
    versionFields: Ref<string[]>
    sprints: Ref<SprintListItem[]>
    activeSprints: Ref<SprintListItem[]>
    sprintsLoading: Ref<boolean>
    releaseList: Ref<ReleaseListItem[]>
    releaseLookup: Ref<Record<number, { label: string; state: string }>>
    captureScope: () => () => boolean
    refreshSprints: () => Promise<unknown>
    refreshReleases: () => Promise<unknown>
    refreshTasks: () => Promise<unknown>
}) {
    const { store, filter, queryTasks, shownTasks, selectionReady, sprints, sprintsLoading, releaseList } = options

    const bulk = ref(false)
    const selectedIds = ref<string[]>([])
    const showBulkMenu = ref(false)

    const scopedSelection = computed(() => {
        if (!selectionReady.value) return []
        // DEV-65: scope selection to the keyed query membership (the server's
        // filtered set) instead of re-deriving a project-only predicate client-side.
        const ids = new Set(queryTasks.value.map((task) => task.id))
        return selectedIds.value.filter((id) => ids.has(id))
    })
    const disableBulkActions = computed(() => !scopedSelection.value.length)
    const disableSprintActions = computed(
        () => disableBulkActions.value || sprintsLoading.value || !sprints.value.length,
    )
    const disableReleaseActions = computed(() => disableBulkActions.value || !releaseList.value.length)

    const assignment = useTaskAssignment(options)
    const fieldDialog = useTaskFieldDialog(options)
    const sprintDialog = useTaskSprintDialog({
        sprints,
        activeSprints: options.activeSprints,
        refresh: async () => {
            await options.refreshSprints()
            await options.refreshTasks()
        },
    })
    const releaseActions = useTaskReleaseDialog({
        releaseList,
        releaseLookup: options.releaseLookup,
        refresh: () => Promise.all([options.refreshReleases(), options.refreshTasks()]),
    })
    const deletion = useTaskDeletion({
        store,
        filterProject: () => filter.value.project,
        captureScope: options.captureScope,
        deselect: (id) => {
            selectedIds.value = selectedIds.value.filter((existing) => existing !== id)
        },
    })

    function toggleBulkMode() {
        bulk.value = !bulk.value
    }

    function toggleBulkMenu() {
        if (disableBulkActions.value) return
        showBulkMenu.value = !showBulkMenu.value
    }

    function closeBulkMenu() {
        showBulkMenu.value = false
    }

    function handleBulkAction(action: BulkMenuAction) {
        closeBulkMenu()
        const ids = scopedSelection.value
        switch (action) {
            case 'assign':
                assignment.openAssignDialog(ids, 'bulk')
                break
            case 'unassign':
                if (ids.length) void assignment.unassignTasks(ids)
                else showToast('Select at least one task first')
                break
            case 'set-field':
                fieldDialog.openFieldDialog(ids)
                break
            case 'sprint-add':
                sprintDialog.openSprintDialog(ids, 'add')
                break
            case 'sprint-remove':
                sprintDialog.openSprintDialog(ids, 'remove')
                break
            case 'release-add':
                releaseActions.openReleaseDialog(ids, 'add')
                break
            case 'release-remove':
                releaseActions.openReleaseDialog(ids, 'remove')
                break
            case 'delete':
                deletion.openDeleteDialog(ids, 'bulk', filter.value.deletion === 'deleted')
                break
        }
    }

    function setSelectedIds(value: string[]) {
        if (!selectionReady.value) {
            // Rows of a list that is still loading cannot be selected. Hand the table
            // a fresh copy so a box ticked meanwhile visibly clears instead of
            // looking selected (DEV-243).
            selectedIds.value = [...selectedIds.value]
            return
        }
        const allowed = new Set([...selectedIds.value, ...shownTasks.value.map((task) => task.id)])
        selectedIds.value = Array.isArray(value) ? [...new Set(value)].filter((id) => allowed.has(id)) : []
    }

    /** A new filter shows other rows: drop the selection and what was about to act on it. */
    function resetSelection() {
        selectedIds.value = []
        closeBulkMenu()
        assignment.closeAssignDialog(true)
        fieldDialog.closeFieldDialog(true)
        sprintDialog.closeSprintDialog(true)
        releaseActions.closeReleaseDialog(true)
        deletion.closeDeleteDialog(true)
    }

    watch(selectedIds, (value) => {
        if (!value.length) closeBulkMenu()
    })

    watch(bulk, (value) => {
        if (!value) {
            selectedIds.value = []
            closeBulkMenu()
        }
    })

    return {
        bulk,
        selectedIds,
        showBulkMenu,
        scopedSelection,
        disableBulkActions,
        disableSprintActions,
        disableReleaseActions,
        bulkFieldNames: fieldDialog.bulkFieldNames,
        toggleBulkMode,
        toggleBulkMenu,
        closeBulkMenu,
        handleBulkAction,
        setSelectedIds,
        resetSelection,
        assignment,
        fieldDialog,
        sprintDialog,
        releaseActions,
        deletion,
    }
}
