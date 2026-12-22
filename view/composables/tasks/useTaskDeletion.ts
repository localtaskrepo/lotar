import { computed, ref } from 'vue'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { projectOf } from '../../utils/text'
import type { useTaskStore } from '../useTaskStore'

/** Deleting tasks into the trash or for good (with its dialog), and restoring them. */
export function useTaskDeletion(options: {
    store: ReturnType<typeof useTaskStore>
    filterProject: () => string | undefined
    captureScope: () => () => boolean
    deselect: (id: string) => void
}) {
    const { store, filterProject, captureScope, deselect } = options

    const deleteDialogOpen = ref(false)
    const deleteDialogSubmitting = ref(false)
    const deleteDialogIds = ref<string[]>([])
    const deleteDialogMode = ref<'single' | 'bulk'>('single')
    // DEV-92: permanent deletion is offered only from a deleted context (row
    // menu of a deleted task / bulk delete while the Deleted filter is active).
    const deleteDialogHard = ref(false)
    const deleteDialogConfirmed = ref(false)

    const deleteDialogTitle = computed(() => {
        const noun = deleteDialogHard.value ? 'Permanently delete' : 'Delete'
        const suffix =
            deleteDialogMode.value === 'single'
                ? 'task'
                : `${deleteDialogIds.value.length} selected task${deleteDialogIds.value.length === 1 ? '' : 's'}`
        return `${noun} ${suffix}`
    })

    function openDeleteDialog(ids: string[], mode: 'single' | 'bulk', hard = false) {
        if (deleteDialogSubmitting.value) return
        const unique = Array.from(new Set(ids))
        if (!unique.length) {
            showToast('Select at least one task first')
            return
        }
        deleteDialogIds.value = unique
        deleteDialogMode.value = mode
        deleteDialogHard.value = hard
        deleteDialogConfirmed.value = false
        deleteDialogOpen.value = true
    }

    function closeDeleteDialog(force?: boolean | Event) {
        const forced = force === true
        if (deleteDialogSubmitting.value && !forced) return
        deleteDialogOpen.value = false
        deleteDialogIds.value = []
        deleteDialogConfirmed.value = false
    }

    function deletionProject(id: string): string | undefined {
        // The task's own prefix is stable even if the view's project filter
        // changes mid-dialog; the filter only fills in for unprefixed ids.
        return projectOf(id) || filterProject() || undefined
    }

    async function deleteTasks(ids: string[], hard = false) {
        const isCurrent = captureScope()
        const unique = Array.from(new Set(ids))
        const failures: Array<{ id: string; error: unknown }> = []
        const warnings: string[] = []
        let success = 0
        for (const id of unique) {
            try {
                const response = await store.remove(id, { project: deletionProject(id), hard })
                success += 1
                if (Array.isArray(response.warnings)) warnings.push(...response.warnings)
                if (isCurrent()) deselect(id)
            } catch (error) {
                failures.push({ id, error })
            }
        }
        return { success, failures, warnings }
    }

    async function submitDeleteDialog() {
        if (deleteDialogSubmitting.value || !deleteDialogOpen.value || !deleteDialogIds.value.length) return
        if (deleteDialogHard.value && !deleteDialogConfirmed.value) return
        deleteDialogSubmitting.value = true
        try {
            const hard = deleteDialogHard.value
            const { success, failures, warnings } = await deleteTasks(deleteDialogIds.value, hard)
            if (success) {
                showToast(
                    hard
                        ? `Permanently deleted ${success} task${success === 1 ? '' : 's'}`
                        : `Deleted ${success} task${success === 1 ? '' : 's'} — recoverable from the Deleted filter`,
                )
                // Server-reported retention warnings (managed blobs still referenced
                // elsewhere, detected incoming relationships) — surfaced, never acted on.
                warnings.forEach((warning) => showToast(warning))
            }
            if (failures.length) {
                showToast(`Failed to delete ${failures.length} task${failures.length === 1 ? '' : 's'}`)
                console.error('Delete errors', failures)
            }
            closeDeleteDialog(true)
        } finally {
            deleteDialogSubmitting.value = false
        }
    }

    async function restoreTask(id: string) {
        try {
            const restored = await store.restore(id, deletionProject(id))
            showToast(`Restored ${restored.id}`)
        } catch (e: unknown) {
            showToast(errorMessage(e) || 'Failed to restore task')
        }
    }

    return {
        deleteDialogOpen,
        deleteDialogSubmitting,
        deleteDialogIds,
        deleteDialogHard,
        deleteDialogConfirmed,
        deleteDialogTitle,
        openDeleteDialog,
        closeDeleteDialog,
        submitDeleteDialog,
        restoreTask,
    }
}
