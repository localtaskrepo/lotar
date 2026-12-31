import { computed, onUnmounted, reactive, ref, watch, type Ref } from 'vue'
import { api } from '../../api/client'
import type { SprintListItem, TaskDTO } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { isComposingKey } from '../../utils/inputComposition'
import { folderOfProject, recordId } from '../../utils/recordFolders'
import { normalizeSprintMembership, toTrimmedString } from '../../utils/sprintPlanning'
import { useRecordProjects } from '../useRecordProjects'
import { useSprintForm } from '../useSprintForm'
import { notifyIntegrity } from './notifyIntegrity'

function countExclusiveSprintTasks(list: TaskDTO[] | undefined | null, sprintId: number) {
    if (!Array.isArray(list) || !list.length) return 0
    let total = 0
    for (const task of list) {
        const memberships = normalizeSprintMembership(task.sprints)
        if (memberships.length === 1 && memberships[0] === sprintId) {
            total += 1
        }
    }
    return total
}

/** The create/edit and delete dialogs: their state and requests. */
export function useSprintDialogs(options: {
    getTasksForSprint: (id: number) => TaskDTO[]
    /** The page's project. */
    project: Ref<string>
    refreshAll: (force: boolean) => Promise<void>
}) {
    const { getTasksForSprint, project, refreshAll } = options
    const { projectOptions, defaultProject } = useRecordProjects()

    const modal = reactive<{ open: boolean; mode: 'create' | 'edit'; sprintId: number | null; project: string }>({
        open: false,
        mode: 'create',
        // On a hub, a new sprint goes to this project's folder.
        project: '',
        sprintId: null,
    })

    const deleteDialog = reactive<{
        open: boolean
        sprintId: number | null
        label: string
        backlogCount: number
    }>({
        open: false,
        sprintId: null,
        label: '',
        backlogCount: 0,
    })
    const deleteDialogSubmitting = ref(false)
    const deleteDialogTitle = computed(() => {
        if (!deleteDialog.open || deleteDialog.sprintId === null) {
            return 'Delete sprint'
        }
        const trimmed = deleteDialog.label.trim()
        if (trimmed.length) {
            return `Delete ${trimmed}`
        }
        return `Delete sprint #${recordId(deleteDialog.sprintId)}`
    })

    const submitting = ref(false)
    const { form, resetForm, fillFormFromSprint, createPayload, updatePayload } = useSprintForm()

    watch(
        () => modal.open || deleteDialog.open,
        (open) => {
            if (open) {
                addModalListeners()
            } else {
                removeModalListeners()
            }
        },
    )

    function addModalListeners() {
        if (typeof window === 'undefined') return
        window.addEventListener('keydown', handleKeydown)
    }

    function removeModalListeners() {
        if (typeof window === 'undefined') return
        window.removeEventListener('keydown', handleKeydown)
    }

    function resetDeleteDialog() {
        deleteDialog.sprintId = null
        deleteDialog.label = ''
        deleteDialog.backlogCount = 0
    }

    function openDelete(sprint: SprintListItem) {
        if (deleteDialogSubmitting.value) return
        deleteDialog.sprintId = sprint.id
        deleteDialog.label = (sprint.display_name || sprint.label || `Sprint #${recordId(sprint.id)}`).trim()
        const sprintTasks = getTasksForSprint(sprint.id)
        deleteDialog.backlogCount = countExclusiveSprintTasks(sprintTasks, sprint.id)
        deleteDialog.open = true
    }

    function closeDeleteDialog(forceOrEvent?: boolean | Event) {
        const force = typeof forceOrEvent === 'boolean' ? forceOrEvent : false
        if (!force && deleteDialogSubmitting.value) return
        deleteDialog.open = false
        resetDeleteDialog()
    }

    async function confirmDeleteSprint() {
        if (!deleteDialog.open || deleteDialog.sprintId === null) return
        if (deleteDialogSubmitting.value) return
        deleteDialogSubmitting.value = true
        try {
            const response = await api.sprintDelete({
                sprint: deleteDialog.sprintId,
                cleanup_missing: true,
            })
            const name = deleteDialog.label.trim().length
                ? deleteDialog.label
                : `Sprint #${recordId(deleteDialog.sprintId)}`
            showToast(`Deleted ${name}`)
            if (response.removed_references > 0) {
                const referencePlural = response.removed_references === 1 ? '' : 's'
                const taskPlural = response.updated_tasks === 1 ? 'task' : 'tasks'
                showToast(
                    `Removed ${response.removed_references} sprint reference${referencePlural} across ${response.updated_tasks} ${taskPlural}.`,
                )
            }
            notifyIntegrity(response.integrity ?? null)
            closeDeleteDialog(true)
            await refreshAll(true)
        } catch (error: unknown) {
            showToast(errorMessage(error) || 'Failed to delete sprint')
        } finally {
            deleteDialogSubmitting.value = false
        }
    }

    function handleKeydown(event: KeyboardEvent) {
        if (isComposingKey(event)) return
        if (event.key === 'Escape') {
            event.preventDefault()
            if (deleteDialog.open) {
                closeDeleteDialog()
                return
            }
            if (modal.open) {
                closeModal()
            }
        }
    }

    function openCreate() {
        modal.mode = 'create'
        modal.sprintId = null
        modal.project = defaultProject(project.value)
        resetForm()
        modal.open = true
    }

    function openEdit(sprint: SprintListItem) {
        fillFormFromSprint(sprint)
        modal.mode = 'edit'
        modal.sprintId = sprint.id
        modal.open = true
    }

    function closeModal() {
        if (submitting.value) return
        modal.open = false
        modal.sprintId = null
        resetForm()
    }

    async function submitModal() {
        if (submitting.value) return
        const trimmedLabel = toTrimmedString(form.label)
        if (!trimmedLabel) {
            showToast('Label is required')
            return
        }
        submitting.value = true
        try {
            if (modal.mode === 'create') {
                const payload = createPayload(trimmedLabel)
                const response = await api.sprintCreate(payload, folderOfProject(modal.project))
                showToast(`Created ${response.sprint.display_name}`)
                if (response.applied_defaults?.length) {
                    showToast(`Applied defaults: ${response.applied_defaults.join(', ')}`)
                }
                if (response.warnings?.length) {
                    response.warnings.forEach((warning) => showToast(`Warning: ${warning}`))
                }
            } else if (modal.sprintId !== null) {
                const payload = updatePayload(modal.sprintId)
                if (Object.keys(payload).length === 1) {
                    submitting.value = false
                    closeModal()
                    return
                }
                const response = await api.sprintUpdate(payload)
                showToast(`Updated ${response.sprint.display_name}`)
                if (response.warnings?.length) {
                    response.warnings.forEach((warning) => showToast(`Warning: ${warning}`))
                }
            }
        } catch (error: unknown) {
            submitting.value = false
            showToast(
                errorMessage(error) ||
                    (modal.mode === 'create' ? 'Failed to create sprint' : 'Failed to update sprint'),
            )
            return
        }
        // The save is over: a form opened during the refresh can be closed and saved.
        submitting.value = false
        closeModal()
        await refreshAll(true)
    }

    onUnmounted(removeModalListeners)

    return {
        modal,
        projectOptions,
        form,
        submitting,
        openCreate,
        openEdit,
        closeModal,
        submitModal,
        deleteDialog,
        deleteDialogTitle,
        deleteDialogSubmitting,
        openDelete,
        closeDeleteDialog,
        confirmDeleteSprint,
    }
}
