import { computed, reactive, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ReleaseListItem } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { folderOfTasks, recordsInFolder } from '../../utils/recordFolders'

/** The dialog that adds tasks to a release or removes them from it. */
export function useTaskReleaseDialog(options: {
    releaseList: Ref<ReleaseListItem[]>
    releaseLookup: Ref<Record<number, { label: string; state: string }>>
    /** Runs after a request that changed something. */
    refresh: () => Promise<unknown>
}) {
    const { releaseLookup, refresh } = options

    // Add to / remove from a release (DEV-393): membership is not exclusive.
    const releaseDialog = reactive<{
        open: boolean
        submitting: boolean
        mode: 'add' | 'remove'
        ids: string[]
        selection: string
    }>({ open: false, submitting: false, mode: 'add', ids: [], selection: '' })
    /** The releases the dialog's tasks can join. */
    const releaseList = computed(() => recordsInFolder(options.releaseList.value, folderOfTasks(releaseDialog.ids)))
    const releaseDialogTitle = computed(() => {
        const count = releaseDialog.ids.length
        const noun = `${count} task${count === 1 ? '' : 's'}`
        return releaseDialog.mode === 'add' ? `Add ${noun} to release` : `Remove ${noun} from release`
    })

    function openReleaseDialog(ids: string[], mode: 'add' | 'remove') {
        if (releaseDialog.submitting) return
        const unique = Array.from(new Set(ids))
        if (!unique.length) {
            showToast('Select at least one task first')
            return
        }
        if (folderOfTasks(unique) === null) {
            showToast('A release holds the tasks of one project folder: select tasks of one project')
            return
        }
        releaseDialog.ids = unique
        const targets = releaseList.value
        const planned = targets.find((release) => release.state === 'planned') ?? targets[0]
        releaseDialog.mode = mode
        if (!targets.some((release) => String(release.id) === releaseDialog.selection)) {
            releaseDialog.selection = planned ? String(planned.id) : ''
        }
        releaseDialog.open = true
    }

    function closeReleaseDialog(force?: boolean | Event) {
        if (releaseDialog.submitting && force !== true) return
        releaseDialog.open = false
        releaseDialog.ids = []
    }

    async function submitReleaseDialog() {
        const release = Number(releaseDialog.selection)
        if (releaseDialog.submitting || !releaseDialog.ids.length || !Number.isInteger(release)) return
        releaseDialog.submitting = true
        try {
            const payload = { release, tasks: releaseDialog.ids }
            const response =
                releaseDialog.mode === 'add' ? await api.releaseAdd(payload) : await api.releaseRemove(payload)
            const changed = response.modified.length
            const name = releaseLookup.value[release]?.label ?? response.release_version
            if (changed) {
                const verb = releaseDialog.mode === 'add' ? 'Added' : 'Removed'
                showToast(`${verb} ${changed} task(s) ${releaseDialog.mode === 'add' ? 'to' : 'from'} ${name}`)
                await refresh()
            } else {
                showToast(releaseDialog.mode === 'add' ? 'No tasks added' : 'No tasks removed')
            }
            closeReleaseDialog(true)
        } catch (e: unknown) {
            showToast(errorMessage(e) || 'Failed to update the release')
        } finally {
            releaseDialog.submitting = false
        }
    }

    return {
        releaseList,
        releaseLookup,
        releaseDialog,
        releaseDialogTitle,
        openReleaseDialog,
        closeReleaseDialog,
        submitReleaseDialog,
    }
}
