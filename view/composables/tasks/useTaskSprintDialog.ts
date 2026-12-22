import { computed, ref, watch, type Ref } from 'vue'
import { api } from '../../api/client'
import type { SprintListItem } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { folderOfTasks, recordsInFolder } from '../../utils/recordFolders'
import {
    notifySprintAssignment,
    sprintAssignmentChanged,
    sprintAssignmentRequest,
    sprintTargetOptions,
    type SprintAssignMode,
} from '../sprints/sprintAssignment'

/** The dialog that adds tasks to a sprint or removes them from it. */
export function useTaskSprintDialog(options: {
    sprints: Ref<SprintListItem[]>
    activeSprints: Ref<SprintListItem[]>
    /** Runs after a request that changed something. */
    refresh: () => Promise<unknown>
}) {
    const { sprints, activeSprints, refresh } = options

    // The last used choices, offered again when the dialog opens.
    const sprintSelection = ref('active')
    const allowClosedSprint = ref(false)
    const sprintDialogIds = ref<string[]>([])
    const sprintOptions = computed(() => {
        const folder = folderOfTasks(sprintDialogIds.value)
        return sprintTargetOptions(recordsInFolder(sprints.value, folder), recordsInFolder(activeSprints.value, folder))
    })

    watch(
        sprintOptions,
        (targets) => {
            if (!targets.some((target) => target.value === sprintSelection.value)) {
                sprintSelection.value = targets[0]?.value ?? 'active'
            }
        },
        { immediate: true },
    )

    const sprintDialogOpen = ref(false)
    const sprintDialogSubmitting = ref(false)
    const sprintDialogMode = ref<SprintAssignMode>('add')
    const sprintDialogSelection = ref('active')
    const sprintDialogAllowClosed = ref(false)
    const sprintDialogKeepExisting = ref(false)

    watch(
        sprintSelection,
        (value) => {
            sprintDialogSelection.value = value
        },
        { immediate: true },
    )

    const sprintDialogTitle = computed(() => {
        const count = sprintDialogIds.value.length
        const tasks = `${count} task${count === 1 ? '' : 's'}`
        return sprintDialogMode.value === 'add' ? `Add ${tasks} to sprint` : `Remove ${tasks} from sprint`
    })

    function openSprintDialog(ids: string[], mode: SprintAssignMode) {
        if (sprintDialogSubmitting.value) return
        const unique = Array.from(new Set(ids))
        if (!unique.length) {
            showToast('Select at least one task first')
            return
        }
        if (folderOfTasks(unique) === null) {
            showToast('A sprint holds the tasks of one project folder: select tasks of one project')
            return
        }
        sprintDialogIds.value = unique
        sprintDialogMode.value = mode
        sprintDialogSelection.value = sprintSelection.value
        sprintDialogAllowClosed.value = allowClosedSprint.value
        sprintDialogKeepExisting.value = false
        sprintDialogOpen.value = true
    }

    function closeSprintDialog(force = false) {
        if (sprintDialogSubmitting.value && !force) return
        sprintDialogOpen.value = false
        sprintDialogIds.value = []
        sprintDialogKeepExisting.value = false
    }

    async function performSprintAction(taskIds: string[], mode: SprintAssignMode) {
        const payload = sprintAssignmentRequest(taskIds, mode, sprintDialogSelection.value, {
            allowClosed: sprintDialogAllowClosed.value,
            replaceExisting: !sprintDialogKeepExisting.value,
        })
        try {
            const response = mode === 'add' ? await api.sprintAdd(payload) : await api.sprintRemove(payload)
            const changed = response.modified.length
            const sprintName = response.sprint_label || `Sprint #${response.sprint_id}`
            if (changed > 0) {
                const verb = mode === 'add' ? 'Added' : 'Removed'
                showToast(`${verb} ${changed} task(s) ${mode === 'add' ? 'to' : 'from'} ${sprintName}`)
            } else {
                showToast(mode === 'add' ? 'No tasks assigned' : 'No tasks removed')
            }
            notifySprintAssignment(response, mode)
            if (sprintAssignmentChanged(response)) await refresh()
        } catch (e: unknown) {
            showToast(
                errorMessage(e) || (mode === 'add' ? 'Failed to assign to sprint' : 'Failed to remove from sprint'),
            )
        }
    }

    async function submitSprintDialog() {
        if (sprintDialogSubmitting.value || !sprintDialogOpen.value || !sprintDialogIds.value.length) return
        sprintDialogSubmitting.value = true
        try {
            await performSprintAction(sprintDialogIds.value, sprintDialogMode.value)
            sprintSelection.value = sprintDialogSelection.value
            allowClosedSprint.value = sprintDialogAllowClosed.value
            closeSprintDialog(true)
        } finally {
            sprintDialogSubmitting.value = false
        }
    }

    return {
        sprintOptions,
        sprintDialogOpen,
        sprintDialogSubmitting,
        sprintDialogIds,
        sprintDialogMode,
        sprintDialogSelection,
        sprintDialogAllowClosed,
        sprintDialogKeepExisting,
        sprintDialogTitle,
        openSprintDialog,
        closeSprintDialog,
        submitSprintDialog,
    }
}
