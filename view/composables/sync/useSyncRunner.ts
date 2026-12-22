import { computed, onUnmounted, ref, watch, type Ref } from 'vue'
import { stringify as stringifyYaml } from 'yaml'
import { api } from '../../api/client'
import type { SyncRemoteConfig, SyncReportEntry, SyncRequest } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { remoteDefFromForm } from '../../utils/syncRemotes'
import { useProjectNames } from '../useProjectNames'
import type { SyncAction, SyncRun, SyncRunOriginContext, SyncScope, useSyncRuns } from '../useSyncRuns'
import type { SyncReportsState } from './useSyncReports'
import type { SyncScopeConfig } from './useSyncScopeConfig'

type SyncLiveEvent = SyncReportEntry & {
    runId: string
    remote: string
    action: SyncAction
}

/** Starts pull, push and check runs from the Sync page and tracks the latest run of each remote. */
export function useSyncRunner(
    scope: Ref<SyncScope>,
    config: SyncScopeConfig,
    runs: ReturnType<typeof useSyncRuns>,
    reports: SyncReportsState,
) {
    const { projectName } = useProjectNames()
    const { scopedInspect, inspectStamp, loadGeneration } = config
    const { startRun, settleRunFromResponse, failRun, isRemoteBusy, lastUnknownRunFor } = runs
    const {
        runsInScope,
        selectedReport,
        selectedReportItem,
        selectedReportPath,
        loadReports,
        openReportByItem,
        openTaskFromId,
        shouldAutoSelectRunReport,
    } = reports

    let alive = true
    onUnmounted(() => {
        alive = false
    })

    const liveEvents = ref<SyncLiveEvent[]>([])
    const writeReport = ref(true)

    function isRemoteNameBusy(name: string): boolean {
        return isRemoteBusy(scope.value, name) || isPreflightBusy(scope.value, name)
    }

    function findTaskIdForRun(run: SyncRun): string | null {
        const fromEntries = run.reportEntries?.find((entry) => entry.task_id)?.task_id
        if (fromEntries) return fromEntries
        const fromLive = liveEvents.value.find((event) => event.runId === run.id && event.task_id)?.task_id
        return fromLive || null
    }

    function openRunTask(run: SyncRun) {
        openTaskFromId(findTaskIdForRun(run))
    }

    function openLatestTaskByRemote(remote: string) {
        const run = lastRunByRemote.value[remote]
        if (!run) return
        openRunTask(run)
    }

    const lastRunByRemote = computed<Record<string, SyncRun>>(() => {
        const map: Record<string, SyncRun> = {}
        for (const run of runsInScope.value) {
            if (!map[run.remote]) {
                map[run.remote] = run
            }
        }
        return map
    })

    function ensureWriteReportDefault() {
        const configured = scopedInspect.value?.effective.sync_write_reports
        if (typeof configured === 'boolean') {
            writeReport.value = configured
        }
    }

    function recordLiveEvent(run: SyncRun) {
        const entry = run.reportEntries?.[0]
        if (!entry) return
        liveEvents.value = [
            {
                ...entry,
                runId: run.id,
                remote: run.remote,
                action: run.action,
            },
            ...liveEvents.value,
        ].slice(0, 50)
    }

    /**
     * Mirror the backend's project resolution (sync_service resolve_project_prefix
     * and resolve_pull_project_prefix) so the origin scope, expected execution
     * project, and report root are captured together at request time.
     */
    function computeRunContext(
        action: SyncAction,
        originScope: SyncScope,
        remote: SyncRemoteConfig,
    ): SyncRunOriginContext {
        if (originScope) {
            return { originScope, reportQueryScope: originScope, expectedExecProject: originScope }
        }
        const defaultProject = (scopedInspect.value?.global_effective.default_project ?? '').trim()
        if (defaultProject) {
            return { originScope, reportQueryScope: defaultProject, expectedExecProject: defaultProject }
        }
        if (action !== 'push' && remote.provider === 'jira') {
            const jiraProject = (remote.project ?? '').trim()
            if (jiraProject) {
                return { originScope, reportQueryScope: '', expectedExecProject: jiraProject }
            }
        }
        return { originScope, reportQueryScope: '', expectedExecProject: null }
    }

    const preflightBusyKeys = ref<Set<string>>(new Set())

    function preflightKey(scopeKey: SyncScope, remote: string): string {
        return `${scopeKey}::${remote}`
    }

    function isPreflightBusy(scopeKey: SyncScope, remote: string): boolean {
        return preflightBusyKeys.value.has(preflightKey(scopeKey, remote))
    }

    function setPreflightBusy(scopeKey: SyncScope, remote: string) {
        preflightBusyKeys.value = new Set(preflightBusyKeys.value).add(preflightKey(scopeKey, remote))
    }

    function clearPreflightBusy(key: string) {
        const next = new Set(preflightBusyKeys.value)
        next.delete(key)
        preflightBusyKeys.value = next
    }

    /**
     * A run started from the Global scope without an explicit project resolves
     * remotes through the default project's EFFECTIVE config on the server, so a
     * project override with the same name would silently replace the definition
     * the user sees. Preflight inspects the default project and blocks the run on
     * divergence with an actionable message instead of executing the wrong
     * remote. Failures fail closed; navigation away aborts.
     */
    async function verifyDefaultProjectRemote(
        action: SyncAction,
        remoteName: string,
        displayedRemote: SyncRemoteConfig,
        originScope: SyncScope,
    ): Promise<boolean> {
        const defaultProject = (scopedInspect.value?.global_effective.default_project ?? '').trim()
        if (!defaultProject) return true

        const actionLabelNow = action === 'check' ? 'CHECK' : action.toUpperCase()
        const busyKey = preflightKey(originScope, remoteName)
        setPreflightBusy(originScope, remoteName)
        const gen = loadGeneration()
        try {
            const fresh = await api.inspectConfig(defaultProject)
            if (!alive) return false
            if (gen !== loadGeneration() || scope.value !== originScope || inspectStamp.value !== originScope) {
                // Scope navigated or its data lost validity while verifying: abort.
                return false
            }
            const overrideRemote = fresh.effective.remotes?.[remoteName]
            if (overrideRemote) {
                const displayedYaml = stringifyYaml(remoteDefFromForm(displayedRemote)).trim()
                const overrideYaml = stringifyYaml(remoteDefFromForm(overrideRemote)).trim()
                if (overrideYaml !== displayedYaml) {
                    showToast(
                        `Remote '${remoteName}' is overridden in default project ${projectName(defaultProject)}, so a Global run would execute that override. Switch to ${projectName(defaultProject)} to run it, or align the definitions.`,
                    )
                    return false
                }
            }
            showToast(
                `${actionLabelNow} runs through default project ${projectName(defaultProject)}; its effective config applies.`,
            )
            return true
        } catch (err: unknown) {
            if (alive && scope.value === originScope) {
                showToast(
                    `Cannot verify remote '${remoteName}' against default project ${projectName(defaultProject)}: ${errorMessage(err) || 'inspection failed'}. ${actionLabelNow} was blocked.`,
                )
            }
            return false
        } finally {
            clearPreflightBusy(busyKey)
        }
    }

    async function runSync(action: SyncAction, entry: { name: string; remote: SyncRemoteConfig }) {
        if (!entry.name) return
        const remoteName = entry.name
        const originScope = scope.value
        if (inspectStamp.value !== originScope) return
        if (isRemoteBusy(originScope, remoteName) || isPreflightBusy(originScope, remoteName)) return

        const unknownRun = lastUnknownRunFor(originScope, remoteName)
        if (unknownRun && action !== 'check') {
            showToast(
                `Previous ${unknownRun.actionLabel} for ${remoteName} has unknown status; re-running may duplicate in-flight work`,
            )
        }

        if (!originScope) {
            const defaultProject = (scopedInspect.value?.global_effective.default_project ?? '').trim()
            if (defaultProject) {
                const allowed = await verifyDefaultProjectRemote(action, remoteName, entry.remote, originScope)
                if (!allowed) return
            } else if (action !== 'push') {
                if (entry.remote.provider === 'jira') {
                    const jiraProject = (entry.remote.project ?? '').trim()
                    if (!jiraProject) {
                        showToast('Pull requires a project scope or default_project.')
                        return
                    }
                    showToast(`Pull without project will use Jira project ${jiraProject} as the local prefix.`)
                } else {
                    showToast('Pull for GitHub requires a project scope or default_project.')
                    return
                }
            }
        }

        const context = computeRunContext(action, originScope, entry.remote)
        const run = startRun({ action, remote: remoteName, context })

        const payload: SyncRequest = {
            remote: remoteName,
            project: originScope || undefined,
        }
        if (action === 'check') {
            payload.dry_run = true
        }
        payload.include_report = true
        payload.write_report = writeReport.value
        payload.client_run_id = run.id

        try {
            const result = action === 'push' ? await api.syncPush(payload) : await api.syncPull(payload)
            if (!alive) return
            const outcome = settleRunFromResponse(run.id, result)
            if (outcome.finalized === 'now' && shouldAutoSelectRunReport(run)) {
                if (result.report && result.report_entries?.length) {
                    selectedReportItem.value = {
                        ...result.report,
                        source: 'run',
                        queryScope: context.reportQueryScope,
                        runId: run.id,
                    }
                    selectedReport.value = {
                        ...result.report,
                        entries: result.report_entries,
                    }
                    selectedReportPath.value = result.report.stored_path || null
                } else if (result.report?.stored_path) {
                    await openReportByItem({
                        ...result.report,
                        source: 'run',
                        queryScope: context.reportQueryScope,
                        runId: run.id,
                    })
                }
            }
            await loadReports()

            showToast(
                `${run.actionLabel} ${result.remote}: ${result.summary.created} created, ${result.summary.updated} updated, ${result.summary.skipped} skipped, ${result.summary.failed} failed`,
            )
            if (result.warnings?.length) {
                result.warnings.forEach((warning) => showToast(warning))
            }
            if (result.info?.length) {
                result.info.forEach((note) => showToast(note))
            }
        } catch (err: unknown) {
            if (!alive) return
            const message = errorMessage(err) || `Failed to ${action} ${remoteName}`
            failRun(run.id, `Request failed: ${message}`, true)
            showToast(`Request failed: ${message}`)
        }
    }

    watch(
        () => scopedInspect.value?.effective.sync_write_reports,
        () => ensureWriteReportDefault(),
        { immediate: true },
    )

    return { writeReport, lastRunByRemote, isRemoteNameBusy, openLatestTaskByRemote, recordLiveEvent, runSync }
}

export type SyncRunnerState = ReturnType<typeof useSyncRunner>
