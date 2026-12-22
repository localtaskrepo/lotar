import type { SyncRemoteConfig, SyncReport, SyncReportEntry, SyncReportMeta, SyncSummary } from '../api/types'
import type { ExternalSyncRun, SyncRun, SyncScope } from '../composables/useSyncRuns'

type ReportItemSource = 'listed' | 'run' | 'external'

/** A row of the Sync page's report list: a stored report, or a run that has none yet. */
export type ReportListItem = SyncReportMeta & {
    runId?: string
    entries?: SyncReportEntry[]
    source: ReportItemSource
    /** Scope whose reports root resolves stored_path (query-scope, not report.project). */
    queryScope: SyncScope
}

const emptySummary: SyncSummary = { created: 0, updated: 0, skipped: 0, failed: 0 }

export function reportStatusFromRun(run: SyncRun): string {
    if (run.status === 'running') return 'running'
    if (run.status === 'error') return 'failed'
    if (run.status === 'unknown') return 'unknown'
    return run.report?.status || 'success'
}

export function buildReportItemFromRun(run: SyncRun, remotes: Record<string, SyncRemoteConfig>): ReportListItem {
    const report = run.report
    const provider = report?.provider || remotes[run.remote]?.provider || 'jira'
    const direction = report?.direction || (run.action === 'check' ? 'pull' : run.action)
    const summary = run.summary || report?.summary || emptySummary
    return {
        id: report?.id || run.id,
        created_at: report?.created_at || run.startedAt,
        status: reportStatusFromRun(run),
        direction,
        provider,
        remote: report?.remote || run.remote,
        project: report?.project ?? run.context.expectedExecProject ?? null,
        dry_run: report?.dry_run ?? run.dryRun ?? run.action === 'check',
        summary,
        warnings: report?.warnings || run.warnings || [],
        info: report?.info || run.info || [],
        entries_total: report?.entries_total ?? run.reportEntries?.length ?? 0,
        stored_path: report?.stored_path || null,
        folder: report?.folder,
        runId: run.id,
        entries: run.reportEntries,
        source: 'run',
        queryScope: run.context.reportQueryScope,
    }
}

export function buildReportItemFromExternal(ext: ExternalSyncRun): ReportListItem {
    const report = ext.report
    const status =
        ext.status === 'running'
            ? 'running'
            : ext.status === 'error'
              ? 'failed'
              : ext.status === 'unknown'
                ? 'unknown'
                : report?.status || 'success'
    return {
        id: report?.id || ext.id,
        created_at: report?.created_at || ext.startedAt,
        status,
        direction: report?.direction || (ext.action === 'check' ? 'pull' : ext.action),
        provider: report?.provider || 'jira',
        remote: report?.remote || ext.remote,
        project: report?.project ?? ext.execProject ?? null,
        dry_run: report?.dry_run ?? false,
        summary: report?.summary || emptySummary,
        warnings: report?.warnings || [],
        info: report?.info || [],
        entries_total: report?.entries_total ?? ext.reportEntries?.length ?? 0,
        stored_path: report?.stored_path || null,
        folder: report?.folder,
        runId: ext.id,
        entries: ext.reportEntries,
        source: 'external',
        queryScope: ext.execProject || '',
    }
}

export function buildReportFromItem(item: ReportListItem, entries: SyncReportEntry[]): SyncReport {
    return {
        id: item.id,
        created_at: item.created_at,
        status: item.status,
        direction: item.direction,
        provider: item.provider,
        remote: item.remote,
        project: item.project,
        dry_run: item.dry_run,
        summary: item.summary,
        warnings: item.warnings ?? [],
        info: item.info ?? [],
        entries,
    }
}

export function parseReportRangeValue(value: string): Date | null {
    const trimmed = value.trim()
    if (!trimmed) return null
    const parsed = new Date(trimmed)
    if (Number.isNaN(parsed.getTime())) return null
    return parsed
}

export function dedupeScopes(candidates: Array<string | null | undefined>): string[] {
    const seen = new Set<string>()
    const out: string[] = []
    for (const candidate of candidates) {
        if (candidate === null || candidate === undefined) continue
        if (seen.has(candidate)) continue
        seen.add(candidate)
        out.push(candidate)
    }
    return out
}
