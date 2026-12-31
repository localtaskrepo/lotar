import { computed, ref, watch } from 'vue'
import { api } from '../../api/client'
import { showToast } from '../../components/toast'
import { taskRecordKey } from '../../utils/recordFolders'
import {
    notifySprintAssignment,
    parseSprintToken,
    sprintAssignmentChanged,
    sprintAssignmentRequest,
    type SprintAssignMode,
} from '../sprints/sprintAssignment'
import type { useTaskPanelState } from '../useTaskPanelState'

type Panel = ReturnType<typeof useTaskPanelState>

/** Putting the shown task into sprints and taking it out, through the dialog or the chips. */
export function useTaskPanelSprintAssignment(options: {
    panel: Pick<
        Panel,
        | 'mode'
        | 'ready'
        | 'loading'
        | 'missing'
        | 'form'
        | 'assignedSprints'
        | 'hasAssignedSprints'
        | 'sprintOptions'
        | 'sprintLookup'
        | 'hasSprints'
        | 'refreshSprints'
        | 'reloadTask'
    >
    isOpen: () => boolean
    taskIdProp: () => string | null | undefined
    rejectDeletedMutation: (label: string) => boolean
}) {
    const { isOpen, taskIdProp, rejectDeletedMutation } = options
    const {
        mode,
        ready,
        loading,
        missing,
        form,
        assignedSprints,
        hasAssignedSprints,
        sprintOptions,
        sprintLookup,
        hasSprints,
        refreshSprints,
        reloadTask,
    } = options.panel

    const sprintDialogOpen = ref(false)
    const sprintDialogSubmitting = ref(false)
    const sprintDialogMode = ref<SprintAssignMode>('add')
    const sprintDialogSelection = ref('active')
    const sprintDialogAllowClosed = ref(false)
    const removingSprintId = ref<number | null>(null)
    const sprintChipLabels = computed(() => assignedSprints.value.map((entry) => entry.label))

    // DEV-104: create-mode drafts can only carry concrete sprint ids — the
    // active/next/previous server selectors resolve against a persisted task,
    // which does not exist before the atomic create request.
    const dialogSprintOptions = computed(() => {
        if (mode.value !== 'create') return sprintOptions.value
        return sprintOptions.value.filter((option) => {
            const id = Number(option.value)
            return Number.isInteger(id) && id > 0
        })
    })

    watch(
        dialogSprintOptions,
        (options) => {
            if (!options.length) {
                sprintDialogSelection.value = 'active'
                return
            }
            if (!options.some((opt) => opt.value === sprintDialogSelection.value)) {
                sprintDialogSelection.value = options[0]?.value ?? ''
            }
        },
        { immediate: true },
    )

    const sprintDialogTitle = computed(() =>
        sprintDialogMode.value === 'add' ? 'Assign to sprint' : 'Remove from sprint',
    )

    function openSprintDialog(mode: SprintAssignMode) {
        if (rejectDeletedMutation('managing sprints')) return
        if (!hasSprints.value && mode === 'add') {
            showToast('No sprints available yet')
            return
        }
        if (!hasAssignedSprints.value && mode === 'remove') {
            showToast('This task is not assigned to any sprint')
            return
        }
        sprintDialogMode.value = mode
        sprintDialogSelection.value = dialogSprintOptions.value[0]?.value ?? 'active'
        sprintDialogAllowClosed.value = false
        sprintDialogOpen.value = true
    }

    function closeSprintDialog(force?: boolean | Event) {
        const forced = force === true
        if (sprintDialogSubmitting.value && !forced) return
        sprintDialogOpen.value = false
    }

    async function refreshSprintDataAfterMutation() {
        try {
            await refreshSprints(true)
        } catch (refreshError) {
            console.warn('Failed to refresh sprints', refreshError)
            showToast('Updated sprint list may be stale; refresh later.')
        }
        const taskId = form.id
        await reloadTask()
        // The reload shows its error itself and never throws; only a failed one leaves the panel neither ready nor
        // loading. A missing ticket has its own view, and a closed or switched panel no longer holds this ID.
        if (form.id === taskId && !ready.value && !loading.value && !missing.value) {
            showToast('Task view may be out of date; refresh to confirm changes.')
        }
    }

    async function submitSprintDialog() {
        if (sprintDialogSubmitting.value) return
        // DEV-104: in create mode the membership lives on the draft only — no
        // sprint API calls before the task exists. The atomic create payload
        // carries the final ids and the server rejects missing ones.
        if (mode.value === 'create') {
            submitSprintDialogDraft()
            return
        }
        const taskId = form.id || taskIdProp()
        if (!taskId || taskId === 'new') {
            showToast('Save the task before managing sprints')
            return
        }
        sprintDialogSubmitting.value = true
        try {
            const payload = sprintAssignmentRequest([taskId], sprintDialogMode.value, sprintDialogSelection.value, {
                allowClosed: sprintDialogAllowClosed.value,
            })
            if (typeof payload.sprint === 'number') payload.sprint = taskRecordKey(taskId, payload.sprint)
            const response =
                sprintDialogMode.value === 'add' ? await api.sprintAdd(payload) : await api.sprintRemove(payload)
            const changed = response.modified.length
            if (changed) {
                const verb = sprintDialogMode.value === 'add' ? 'Assigned' : 'Removed'
                const preposition = sprintDialogMode.value === 'add' ? 'to' : 'from'
                const label = response.sprint_label || `Sprint #${response.sprint_id}`
                showToast(`${verb} ${changed} task${changed === 1 ? '' : 's'} ${preposition} ${label}`)
            } else {
                showToast(sprintDialogMode.value === 'add' ? 'No changes applied' : 'No sprints removed')
            }
            notifySprintAssignment(response, sprintDialogMode.value)
            // DEV-102: reconcile the sprint list and task only after a real change
            // (modified tasks, reassignments, or integrity cleanup). A pure no-op
            // response leaves both untouched — no refresh requests.
            if (sprintAssignmentChanged(response)) {
                await refreshSprintDataAfterMutation()
            }
            closeSprintDialog(true)
        } catch (error) {
            showToast(
                (error as Error | undefined)?.message ||
                    (sprintDialogMode.value === 'add' ? 'Failed to assign sprint' : 'Failed to remove sprint'),
            )
        } finally {
            sprintDialogSubmitting.value = false
        }
    }

    /** DEV-104: local draft mutation for create mode; never sends a request. */
    function submitSprintDialogDraft() {
        const sprintRef = parseSprintToken(sprintDialogSelection.value)
        if (sprintDialogMode.value === 'add') {
            if (typeof sprintRef !== 'number' || !Number.isInteger(sprintRef) || sprintRef <= 0) {
                showToast('Select a sprint')
                return
            }
            const state = (sprintLookup.value[sprintRef]?.state || '').toLowerCase()
            if (state === 'complete' && !sprintDialogAllowClosed.value) {
                showToast('Enable "Allow assigning to closed sprints" to add this sprint.')
                return
            }
            if (form.sprints.includes(sprintRef)) {
                showToast('Sprint already selected')
                closeSprintDialog(true)
                return
            }
            form.sprints = [...form.sprints, sprintRef]
        } else if (typeof sprintRef === 'number') {
            form.sprints = form.sprints.filter((id) => id !== sprintRef)
        }
        closeSprintDialog(true)
    }

    async function removeSprintChip(sprintId: number) {
        if (removingSprintId.value !== null) return
        if (rejectDeletedMutation('managing sprints')) return
        // DEV-104: draft memberships are local in create mode — no request.
        if (mode.value === 'create') {
            form.sprints = form.sprints.filter((id) => id !== sprintId)
            return
        }
        const taskId = form.id || taskIdProp()
        if (!taskId || taskId === 'new') {
            showToast('Save the task before managing sprints')
            return
        }
        removingSprintId.value = sprintId
        try {
            const response = await api.sprintRemove({
                tasks: [taskId],
                sprint: taskRecordKey(taskId, sprintId),
                cleanup_missing: true,
            })
            const changed = response.modified.length
            const label = response.sprint_label || `Sprint #${response.sprint_id || sprintId}`
            if (changed) {
                showToast(`Removed ${changed} task${changed === 1 ? '' : 's'} from ${label}`)
            } else {
                showToast('No sprints removed')
            }
            notifySprintAssignment(response, 'remove')
            // DEV-102: refresh only after a real change; a no-op removal leaves the
            // sprint list and task state untouched.
            if (sprintAssignmentChanged(response)) {
                await refreshSprintDataAfterMutation()
            }
        } catch (error) {
            showToast((error as Error | undefined)?.message || 'Failed to remove sprint')
        } finally {
            removingSprintId.value = null
        }
    }

    watch(isOpen, (open) => {
        if (open) return
        if (sprintDialogOpen.value) closeSprintDialog(true)
        removingSprintId.value = null
    })

    return {
        sprintDialogOpen,
        sprintDialogSubmitting,
        sprintDialogMode,
        sprintDialogSelection,
        sprintDialogAllowClosed,
        sprintDialogTitle,
        dialogSprintOptions,
        sprintChipLabels,
        removingSprintId,
        openSprintDialog,
        closeSprintDialog,
        submitSprintDialog,
        removeSprintChip,
    }
}
