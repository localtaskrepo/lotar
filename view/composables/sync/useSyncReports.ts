import { computed, onUnmounted, ref, type Ref } from 'vue'
import { api } from '../../api/client'
import type { SyncReport, SyncReportEntry, SyncReportStatus } from '../../api/types'
import { errorMessage } from '../../utils/errors'
import {
    buildReportFromItem,
    buildReportItemFromExternal,
    buildReportItemFromRun,
    dedupeScopes,
    parseReportRangeValue,
    reportStatusFromRun,
    type ReportListItem,
} from '../../utils/syncReports'
import type { SyncRun, SyncScope, useSyncRuns } from '../useSyncRuns'
import { useTaskPanelController } from '../useTaskPanelController'
import type { SyncScopeConfig } from './useSyncScopeConfig'

/** The Sync page's report list (stored reports merged with runs), its filters and the selected report. */
export function useSyncReports(scope: Ref<SyncScope>, config: SyncScopeConfig, runs: ReturnType<typeof useSyncRuns>) {
    const { effectiveRemotes } = config
    const { knownRuns, runsForScope, externalRunsForScope, reconcileFromList } = runs
    const { openTaskPanel } = useTaskPanelController()

    let alive = true
    const isAlive = () => alive
    onUnmounted(() => {
        alive = false
    })

    const reportsLoading = ref(false)
    const reportsError = ref<string | null>(null)
    const reports = ref<ReportListItem[]>([])
    const selectedReport = ref<SyncReport | null>(null)
    const selectedReportItem = ref<ReportListItem | null>(null)
    const selectedReportPath = ref<string | null>(null)
    const reportRangeStart = ref('')
    const reportRangeEnd = ref('')
    const reportEntryFilter = ref<'all' | SyncReportStatus>('all')
    const reportEntrySearch = ref('')

    let reportsGen = 0
    let detailGen = 0
    const isCurrentDetail = (gen: number) => alive && gen === detailGen

    const runsInScope = computed(() => runsForScope(scope.value))

    function openTaskFromId(taskId?: string | null) {
        const trimmed = (taskId ?? '').trim()
        if (!trimmed) return
        openTaskPanel({ taskId: trimmed })
    }

    function openTaskFromEntry(entry: SyncReportEntry) {
        openTaskFromId(entry.task_id)
    }

    const reportListItems = computed<ReportListItem[]>(() => {
        const map = new Map<string, ReportListItem>()
        reports.value.forEach((report) => {
            map.set(report.id, report)
        })
        runsInScope.value.forEach((run) => {
            const item = buildReportItemFromRun(run, effectiveRemotes.value)
            const existing = map.get(item.id)
            if (!existing) {
                map.set(item.id, item)
                return
            }
            const merged: ReportListItem = {
                ...existing,
                ...item,
                stored_path: existing.stored_path || item.stored_path || null,
                entries_total: Math.max(existing.entries_total, item.entries_total),
                entries: item.entries || existing.entries,
            }
            if (run.status === 'running') {
                merged.status = 'running'
            }
            map.set(item.id, merged)
        })
        externalRunsForScope(scope.value).forEach((ext) => {
            const item = buildReportItemFromExternal(ext)
            if (map.has(item.id)) return
            map.set(item.id, item)
        })

        return Array.from(map.values()).sort((a, b) => {
            const aTime = new Date(a.created_at).getTime()
            const bTime = new Date(b.created_at).getTime()
            if (Number.isNaN(aTime) || Number.isNaN(bTime)) return 0
            return bTime - aTime
        })
    })

    const filteredReportItems = computed(() => {
        const start = parseReportRangeValue(reportRangeStart.value)
        const end = parseReportRangeValue(reportRangeEnd.value)
        return reportListItems.value.filter((report) => {
            const created = new Date(report.created_at)
            if (Number.isNaN(created.getTime())) return true
            if (start && created < start) return false
            if (end && created > end) return false
            return true
        })
    })

    const filteredReportEntries = computed(() => {
        const report = selectedReport.value
        if (!report) return []
        const statusFilter = reportEntryFilter.value
        const query = reportEntrySearch.value.trim().toLowerCase()
        return (report.entries ?? []).filter((entry) => {
            if (statusFilter !== 'all' && entry.status !== statusFilter) return false
            if (!query) return true
            const haystack = [entry.task_id, entry.reference, entry.title, entry.message]
                .filter(Boolean)
                .join(' ')
                .toLowerCase()
            return haystack.includes(query)
        })
    })

    /**
     * The remote definition behind "Fields synced" must come from a map that is
     * known to describe the report's scope. A global-aggregator item for another
     * project, or an external run of unclear origin, must not infer fields from
     * the current scope's homonym definition.
     */
    function fieldsAttributionKnown(item: ReportListItem | null): boolean {
        if (!item) return false
        if (item.source === 'run') {
            // Run items are built from runs of the current scope only.
            return true
        }
        if (item.source === 'listed') {
            // A global-listed report carrying a project may be defined by that
            // project's override, which the global map cannot see.
            return !(scope.value === '' && !!item.project)
        }
        // External: attribute only when the task project is the current scope, or
        // when it is project-less in the global view.
        if (scope.value === '') return !item.project
        return item.project === scope.value
    }

    const selectedReportFields = computed(() => {
        const report = selectedReport.value
        if (!report) return []
        if (!fieldsAttributionKnown(selectedReportItem.value)) return []
        const remote = effectiveRemotes.value[report.remote]
        const mapping = remote?.mapping ?? {}
        const fields = Object.entries(mapping).map(([local, detail]) => {
            if (typeof detail === 'string') {
                return local === detail ? local : `${local} → ${detail}`
            }
            const remoteField = detail.field || local
            return remoteField === local ? local : `${local} → ${remoteField}`
        })
        return fields.sort((a, b) => a.localeCompare(b))
    })

    async function loadReports() {
        const gen = ++reportsGen
        const scopeNow = scope.value
        reportsLoading.value = true
        try {
            const payload = await api.syncReportsList({ project: scopeNow || undefined })
            if (!alive || gen !== reportsGen) return
            reports.value = payload.reports.map((report) => ({
                ...report,
                source: 'listed' as const,
                queryScope: scopeNow,
            }))
            reportsError.value = null
            reconcileFromList(scopeNow, payload.reports)
        } catch (err: unknown) {
            if (!alive || gen !== reportsGen) return
            // A failed same-scope refresh keeps the previous valid list (no false
            // empty state); stale cross-scope responses are dropped by the guard above.
            reportsError.value = errorMessage(err) || 'Failed to load reports'
        } finally {
            if (gen === reportsGen) {
                reportsLoading.value = false
            }
        }
    }

    function openReportItem(item: ReportListItem) {
        if (item.stored_path) {
            void openReportByItem(item)
            return
        }

        const run = item.runId ? knownRuns.value.find((entry) => entry.id === item.runId) : null
        const entries = run?.reportEntries || item.entries || []
        selectedReportItem.value = item
        selectedReport.value = buildReportFromItem(item, entries)
        selectedReportPath.value = null
        reportsError.value = null
    }

    /**
     * Resolve a stored report through the scope roots that may hold it: the query
     * scope the item was produced under first, then the report's task project and
     * the global root. A project param resolves a project reports dir override;
     * the global aggregator always keeps its own query root.
     */
    async function openReportByItem(item: ReportListItem) {
        const storedPath = item.stored_path
        if (!storedPath) {
            reportsError.value = 'Report file not available for this run.'
            return
        }
        const gen = ++detailGen
        reportsError.value = null
        const candidates = dedupeScopes([item.queryScope, item.project, ''])
        let lastError: unknown = null
        for (const candidate of candidates) {
            if (!isCurrentDetail(gen)) return
            try {
                const report = await api.syncReportGet(storedPath, candidate || undefined, item.folder)
                if (!isCurrentDetail(gen)) return
                selectedReportItem.value = item
                selectedReport.value = report
                selectedReportPath.value = storedPath
                return
            } catch (err) {
                lastError = err
            }
        }
        if (!isCurrentDetail(gen)) return
        // Keep the previous valid selection; surface the load failure instead.
        reportsError.value = errorMessage(lastError) || 'Failed to load report'
    }

    function updateLiveSelectedFromRun(run: SyncRun) {
        const current = selectedReport.value
        if (!current || current.id !== run.id || selectedReportPath.value) return
        if (scope.value !== run.context.originScope) return
        selectedReport.value = {
            ...current,
            status: run.status === 'running' ? 'running' : current.status,
            dry_run: run.dryRun ?? current.dry_run,
            summary: run.summary || current.summary,
            entries: run.reportEntries || current.entries,
        }
    }

    function shouldAutoSelectRunReport(run: SyncRun): boolean {
        if (scope.value !== run.context.originScope) return false
        const current = selectedReport.value
        return !current || current.id === run.id
    }

    async function handleRunFinalized(run: SyncRun) {
        if (!isAlive()) return
        await loadReports()
        if (!isAlive()) return
        if (!shouldAutoSelectRunReport(run)) return
        const meta = run.report
        if (meta?.stored_path) {
            await openReportByItem(buildReportItemFromRun(run, effectiveRemotes.value))
            return
        }
        const current = selectedReport.value
        if (current?.id === run.id) {
            selectedReportItem.value = buildReportItemFromRun(run, effectiveRemotes.value)
            selectedReport.value = {
                ...current,
                status: run.status === 'error' ? 'failed' : reportStatusFromRun(run),
                summary: run.summary || current.summary,
                warnings:
                    run.status === 'error'
                        ? [...(current.warnings || []), run.error || 'Sync failed']
                        : run.report?.warnings || current.warnings,
                info: run.report?.info || current.info,
                dry_run: run.dryRun ?? current.dry_run,
                entries: run.reportEntries || current.entries,
            }
        } else if (!current && (run.reportEntries?.length || run.report)) {
            const item = buildReportItemFromRun(run, effectiveRemotes.value)
            selectedReportItem.value = item
            selectedReport.value = buildReportFromItem(item, run.reportEntries || [])
        }
    }

    /** Invalidates in-flight report work and drops the list and selection of the previous scope. */
    function resetReports() {
        reportsGen += 1
        detailGen += 1
        reports.value = []
        selectedReport.value = null
        selectedReportItem.value = null
        selectedReportPath.value = null
        reportsError.value = null
    }

    return {
        reportsLoading,
        reportsError,
        selectedReport,
        selectedReportItem,
        selectedReportPath,
        reportRangeStart,
        reportRangeEnd,
        reportEntryFilter,
        reportEntrySearch,
        runsInScope,
        reportListItems,
        filteredReportItems,
        filteredReportEntries,
        selectedReportFields,
        loadReports,
        resetReports,
        openReportItem,
        openReportByItem,
        openTaskFromId,
        openTaskFromEntry,
        updateLiveSelectedFromRun,
        shouldAutoSelectRunReport,
        handleRunFinalized,
    }
}

export type SyncReportsState = ReturnType<typeof useSyncReports>
