import { reactive, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ReleaseListItem, ReleaseUpdateRequest } from '../../api/types'
import { showToast } from '../../components/toast'
import { toDateInputValue } from '../../utils/date'
import { errorMessage } from '../../utils/errors'
import { folderOfProject } from '../../utils/recordFolders'
import { useRecordProjects } from '../useRecordProjects'

/** The create, edit and delete dialogs of the Releases page. */
export function useReleaseDialogs(options: { project: Ref<string>; refresh: () => Promise<void> }) {
    const { project, refresh } = options
    const { projectOptions, defaultProject } = useRecordProjects()

    const dialog = reactive<{
        open: boolean
        mode: 'create' | 'edit'
        release: ReleaseListItem | null
        submitting: boolean
        error: string
    }>({
        open: false,
        mode: 'create',
        release: null,
        submitting: false,
        error: '',
    })
    const form = reactive({ version: '', label: '', planned_date: '', released_at: '', notes: '', project: '' })

    function openDialog(release: ReleaseListItem | null) {
        dialog.mode = release ? 'edit' : 'create'
        dialog.release = release
        dialog.error = ''
        form.version = release?.version ?? ''
        form.label = release?.label ?? ''
        form.planned_date = release?.planned_date ?? ''
        form.released_at = toDateInputValue(release?.released_at)
        form.notes = release?.notes ?? ''
        if (!release) form.project = defaultProject(project.value)
        dialog.open = true
    }

    const openCreate = () => openDialog(null)
    const openEdit = (release: ReleaseListItem) => openDialog(release)

    function closeDialog() {
        if (!dialog.submitting) dialog.open = false
    }

    /** Fields the user changed; an emptied field is sent as '' to clear it. */
    function updatePayload(release: ReleaseListItem): ReleaseUpdateRequest {
        const payload: ReleaseUpdateRequest = { release: release.id }
        const version = form.version.trim()
        if (version !== release.version) payload.version = version
        if (form.label.trim() !== (release.label ?? '')) payload.label = form.label.trim()
        if (form.planned_date !== (release.planned_date ?? '')) payload.planned_date = form.planned_date
        if (form.released_at !== toDateInputValue(release.released_at)) payload.released_at = form.released_at
        if (form.notes.trim() !== (release.notes ?? '').trim()) payload.notes = form.notes.trim()
        return payload
    }

    async function save(version: string): Promise<void> {
        if (dialog.mode === 'create') {
            const response = await api.releaseCreate(
                {
                    version,
                    ...(form.label.trim() ? { label: form.label.trim() } : {}),
                    ...(form.notes.trim() ? { notes: form.notes.trim() } : {}),
                    ...(form.planned_date ? { planned_date: form.planned_date } : {}),
                    ...(form.released_at ? { released_at: form.released_at } : {}),
                },
                folderOfProject(form.project),
            )
            showToast(`Created ${response.release.display_name}`)
            return
        }
        if (!dialog.release) return
        const payload = updatePayload(dialog.release)
        if (Object.keys(payload).length === 1) return
        const response = await api.releaseUpdate(payload)
        showToast(`Saved ${response.release.display_name}`)
    }

    async function submitDialog() {
        if (dialog.submitting) return
        const version = form.version.trim()
        if (!version) {
            dialog.error = 'Enter a version, for example 0.15.0.'
            return
        }
        dialog.submitting = true
        dialog.error = ''
        try {
            await save(version)
        } catch (error: unknown) {
            dialog.submitting = false
            dialog.error = errorMessage(error) || 'Failed to save the release'
            return
        }
        // The save is over: the refresh must not touch a form opened while it runs.
        dialog.submitting = false
        dialog.open = false
        await refresh()
    }

    const deleteDialog = reactive({ open: false, id: 0, name: '', count: 0, submitting: false })

    function openDelete(release: ReleaseListItem) {
        deleteDialog.id = release.id
        deleteDialog.name = release.display_name
        deleteDialog.count = release.task_count
        deleteDialog.open = true
    }

    function closeDelete() {
        if (!deleteDialog.submitting) deleteDialog.open = false
    }

    async function confirmDelete() {
        if (deleteDialog.submitting) return
        deleteDialog.submitting = true
        try {
            await api.releaseDelete({ release: deleteDialog.id })
            showToast(`Deleted ${deleteDialog.name}`)
        } catch (error: unknown) {
            deleteDialog.submitting = false
            showToast(errorMessage(error) || 'Failed to delete the release')
            return
        }
        // As in submitDialog: the refresh must not touch a dialog opened while it runs.
        deleteDialog.submitting = false
        deleteDialog.open = false
        await refresh()
    }

    return {
        projectOptions,
        dialog,
        form,
        openCreate,
        openEdit,
        closeDialog,
        submitDialog,
        deleteDialog,
        openDelete,
        closeDelete,
        confirmDelete,
    }
}
