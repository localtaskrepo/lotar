import { computed, ref, watch, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ConfigInspectResult, SyncRemoteConfig, SyncRequest } from '../../api/types'
import { showToast } from '../../components/toast'
import { projectPrefixOfTaskId } from '../../utils/text'

/** Syncing the shown task with a remote of its project, and the dialog for it. */
export function useTaskPanelSync(options: {
    isOpen: () => boolean
    panelTaskId: Ref<string>
    reloadTask: () => Promise<unknown>
    rejectDeletedMutation: (label: string) => boolean
}) {
    const { isOpen, panelTaskId, reloadTask, rejectDeletedMutation } = options

    const syncConfigInspect = ref<ConfigInspectResult | null>(null)
    const syncConfigProject = ref<string | null>(null)
    const syncRemotes = computed<Record<string, SyncRemoteConfig>>(
        () => syncConfigInspect.value?.effective.remotes ?? {},
    )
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

    async function loadSyncConfig(prefix: string | null) {
        if (!prefix) {
            syncConfigInspect.value = null
            syncConfigProject.value = null
            return
        }
        if (syncConfigProject.value === prefix) return
        syncConfigProject.value = prefix
        try {
            syncConfigInspect.value = await api.inspectConfig(prefix)
        } catch {
            syncConfigInspect.value = null
        }
    }

    watch(
        panelTaskId,
        (value) => {
            const prefix = projectPrefixOfTaskId(value)
            void loadSyncConfig(prefix)
        },
        { immediate: true },
    )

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
        syncDialogWriteReport.value = syncConfigInspect.value?.effective.sync_write_reports ?? true
        syncDialogOpen.value = true
    }

    function closeSyncDialog(force?: boolean | Event) {
        const forced = force === true
        if (syncDialogSubmitting.value && !forced) return
        syncDialogOpen.value = false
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
        syncDialogSubmitting.value = true
        try {
            const request: SyncRequest = {
                remote,
                project: projectPrefixOfTaskId(id) ?? undefined,
                task_id: id,
                include_report: true,
                write_report: syncDialogWriteReport.value,
            }
            const response =
                syncDialogAction.value === 'pull' ? await api.syncPull(request) : await api.syncPush(request)
            const summary = response.summary
            showToast(
                `Sync ${syncDialogAction.value} complete: ${summary.created} created, ${summary.updated} updated, ${summary.skipped} skipped, ${summary.failed} failed`,
            )
            await reloadTask()
            closeSyncDialog(true)
        } catch (error) {
            showToast((error as Error | undefined)?.message || `Failed to ${syncDialogAction.value} sync`)
        } finally {
            syncDialogSubmitting.value = false
        }
    }

    watch(isOpen, (open) => {
        if (!open && syncDialogOpen.value) closeSyncDialog(true)
    })

    return {
        syncRemoteEntries,
        hasSyncRemotes,
        syncDialogOpen,
        syncDialogSubmitting,
        syncDialogAction,
        syncDialogRemote,
        syncDialogWriteReport,
        formatRemote,
        openSyncDialog,
        closeSyncDialog,
        submitSyncDialog,
    }
}
