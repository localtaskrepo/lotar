import { computed, ref, watch } from 'vue'
import { api } from '../../api/client'
import type { TaskDTO } from '../../api/types'
import { showToast } from '../../components/toast'
import { applyTaskSnapshot, isDeletedTask, projectPrefixOfTaskId } from '../../utils/text'
import type { useTaskPanelState } from '../useTaskPanelState'
import { useTaskStore } from '../useTaskStore'

type Panel = ReturnType<typeof useTaskPanelState>

/** Archiving, restoring and permanently deleting the shown task, and what is read-only because of it. */
export function useTaskPanelLifecycle(options: {
    panel: Pick<Panel, 'task' | 'mergeServerTask' | 'reloadTask' | 'formatDate' | 'closePanel'>
    /** Whether the panel is still open on this task. */
    isShown: (id: string) => boolean
    onUpdated: (task: TaskDTO) => void
    onRestored: (task: TaskDTO) => void
}) {
    const { isShown, onUpdated, onRestored } = options
    const { task, mergeServerTask, reloadTask, formatDate, closePanel } = options.panel
    const taskStore = useTaskStore()

    const isDeleted = computed(() => isDeletedTask(task))
    // DEV-4: archived tasks are read-only too, until unarchived.
    const isArchived = computed(() => Boolean(task.archived))
    const isReadOnly = computed(() => isDeleted.value || isArchived.value)

    const archiveSubmitting = ref(false)

    async function setTaskArchived(archive: boolean) {
        if (!task.id || archiveSubmitting.value) return
        const id = task.id
        archiveSubmitting.value = true
        try {
            const updated = await taskStore.setArchived(id, archive, projectPrefixOfTaskId(id) || undefined)
            if (!isShown(id)) return
            // DEV-301: merge, so outside changes in the response reach the form.
            mergeServerTask(updated)
            onUpdated(updated)
            showToast(archive ? 'Task archived' : 'Task unarchived')
        } catch (error) {
            showToast(
                (error as Error | undefined)?.message ||
                    (archive ? 'Failed to archive task' : 'Failed to unarchive task'),
            )
        } finally {
            archiveSubmitting.value = false
        }
    }

    const deletedAtLabel = computed(() => {
        const stamp = task.deleted_at
        if (!stamp) return ''
        try {
            return ` ${formatDate(stamp)}`
        } catch {
            return ''
        }
    })

    const restoreSubmitting = ref(false)

    async function restoreDeletedTask() {
        if (!task.id || restoreSubmitting.value) return
        const id = task.id
        restoreSubmitting.value = true
        try {
            await taskStore.restore(id, projectPrefixOfTaskId(id) || undefined)
            if (!isShown(id)) return
            const restored = taskStore._map.value.get(id)
            if (!restored || isDeletedTask(restored)) {
                await reloadTask()
                return
            }
            applyTaskSnapshot(task, restored)
            // 'restored' is the authoritative lifecycle-clearing channel: ordinary
            // 'updated' snapshots can no longer clear a live tombstone (DEV-92).
            onRestored(restored)
            onUpdated(restored)
            showToast(`Restored ${id}`)
            await reloadTask()
        } catch (error) {
            showToast((error as Error | undefined)?.message || 'Failed to restore task')
        } finally {
            restoreSubmitting.value = false
        }
    }

    const hardDeleteDialogOpen = ref(false)
    const hardDeleteSubmitting = ref(false)
    const hardDeleteConfirmed = ref(false)

    watch(hardDeleteDialogOpen, (open) => {
        if (!open) hardDeleteConfirmed.value = false
    })

    async function submitHardDelete() {
        if (!task.id || hardDeleteSubmitting.value || !hardDeleteConfirmed.value) return
        hardDeleteSubmitting.value = true
        try {
            const response = await api.deleteTask(task.id, {
                project: projectPrefixOfTaskId(task.id) || undefined,
                hard: true,
            })
            response.warnings.forEach((warning) => showToast(warning))
            showToast(`Permanently deleted ${task.id}`)
            hardDeleteDialogOpen.value = false
            closePanel()
        } catch (error) {
            showToast((error as Error | undefined)?.message || 'Failed to delete task')
        } finally {
            hardDeleteSubmitting.value = false
        }
    }

    /** DEV-92: trash rows reject attachment/link mutations before they start. */
    function rejectDeletedMutation(label: string): boolean {
        if (!isDeleted.value) return false
        showToast(`Restore the task before ${label}`)
        return true
    }

    return {
        task,
        isDeleted,
        isArchived,
        isReadOnly,
        archiveSubmitting,
        setTaskArchived,
        deletedAtLabel,
        restoreSubmitting,
        restoreDeletedTask,
        hardDeleteDialogOpen,
        hardDeleteSubmitting,
        hardDeleteConfirmed,
        submitHardDelete,
        rejectDeletedMutation,
    }
}
