import { computed, ref, watch, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ConfigInspectResult, SyncRemoteConfig, SyncRequest, SyncResponse } from '../../api/types'
import { showToast } from '../../components/toast'
import { projectPrefixOfTaskId } from '../../utils/text'

type SyncFailure = { title: string; messages: string[] }

/** What a run with failed items says went wrong: its warnings, else the messages of the failed report entries. */
function syncFailureMessages(response: SyncResponse): string[] {
    const warnings = (response.warnings ?? []).filter((warning) => warning.trim())
    if (warnings.length) return warnings
    return (response.report_entries ?? []).flatMap((entry) =>
        entry.status === 'failed' && entry.message?.trim() ? [entry.message] : [],
    )
}

/** Syncing the shown task with a remote of its project, and the dialog for it. */
export function useTaskPanelSync(options: {
    isOpen: () => boolean
    panelTaskId: Ref<string>
    projectConfig: Readonly<Ref<ConfigInspectResult | null>>
    reloadTask: () => Promise<unknown>
    rejectDeletedMutation: (label: string) => boolean
}) {
    const { isOpen, panelTaskId, projectConfig, reloadTask, rejectDeletedMutation } = options

    const syncRemotes = computed<Record<string, SyncRemoteConfig>>(() => projectConfig.value?.effective.remotes ?? {})
    const syncRemoteEntries = computed(() =>
        Object.entries(syncRemotes.value)
            .map(([name, remote]) => ({ name, remote }))
            .sort((a, b) => a.name.localeCompare(b.name)),
    )
    const hasSyncRemotes = computed(() => syncRemoteEntries.value.length > 0)

    const syncDialogOpen = ref(false)
    const syncDialogSubmitting = ref(false)
    const syncDialogAction = ref<'pull' | 'push'>('pull')
    const syncDialogRemote = ref('')
    const syncDialogWriteReport = ref(true)
    /** Why the dialog's last run failed; gone once a new run starts or the dialog closes. */
    const syncDialogFailure = ref<SyncFailure | null>(null)

    function formatRemote(remote: SyncRemoteConfig): string {
        if (remote.provider === 'jira') {
            return remote.project ? `Jira · ${remote.project}` : 'Jira'
        }
        return remote.repo ? `GitHub · ${remote.repo}` : 'GitHub'
    }

    function openSyncDialog() {
        if (rejectDeletedMutation('syncing')) return
        if (!hasSyncRemotes.value) {
            showToast('No sync remotes configured for this project')
            return
        }
        syncDialogAction.value = 'pull'
        syncDialogRemote.value = syncRemoteEntries.value[0]?.name ?? ''
        syncDialogWriteReport.value = projectConfig.value?.effective.sync_write_reports ?? true
        syncDialogOpen.value = true
    }

    function closeSyncDialog(force?: boolean | Event) {
        const forced = force === true
        if (syncDialogSubmitting.value && !forced) return
        syncDialogOpen.value = false
        syncDialogFailure.value = null
    }

    async function submitSyncDialog() {
        if (syncDialogSubmitting.value) return
        const id = panelTaskId.value
        if (!id) {
            showToast('Save the task before syncing')
            return
        }
        const remote = syncDialogRemote.value.trim()
        if (!remote) {
            showToast('Select a remote before syncing')
            return
        }
        const action = syncDialogAction.value
        syncDialogSubmitting.value = true
        syncDialogFailure.value = null
        try {
            const request: SyncRequest = {
                remote,
                project: projectPrefixOfTaskId(id) ?? undefined,
                task_id: id,
                include_report: true,
                write_report: syncDialogWriteReport.value,
            }
            const response = action === 'pull' ? await api.syncPull(request) : await api.syncPush(request)
            const { created, updated, skipped, failed } = response.summary
            const counts = `${created} created, ${updated} updated, ${skipped} skipped, ${failed} failed`
            // The panel can close or show another ticket while the request runs.
            const sameTicket = panelTaskId.value === id
            if (failed > 0) {
                const title = `${action === 'pull' ? 'Pull from' : 'Push to'} ${remote} failed: ${counts}`
                const messages = syncFailureMessages(response)
                if (sameTicket && syncDialogOpen.value) syncDialogFailure.value = { title, messages }
                else showToast([title, ...messages].join('. '), id, 10_000)
            } else {
                showToast(`Sync ${action} complete: ${counts}`)
                for (const note of [...(response.warnings ?? []), ...(response.info ?? [])]) showToast(note)
            }
            if (sameTicket) await reloadTask()
            if (failed === 0) closeSyncDialog(true)
        } catch (error) {
            showToast((error as Error | undefined)?.message || `Failed to ${action} sync`)
        } finally {
            syncDialogSubmitting.value = false
        }
    }

    watch(isOpen, (open) => {
        if (!open && syncDialogOpen.value) closeSyncDialog(true)
    })
    // The dialog's remote was chosen for the ticket it was opened on.
    watch(panelTaskId, () => closeSyncDialog(true))

    return {
        syncRemoteEntries,
        hasSyncRemotes,
        syncDialogOpen,
        syncDialogSubmitting,
        syncDialogAction,
        syncDialogRemote,
        syncDialogWriteReport,
        syncDialogFailure,
        formatRemote,
        openSyncDialog,
        closeSyncDialog,
        submitSyncDialog,
    }
}
