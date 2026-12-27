<template>
  <UiCard class="sync-card sync-card--reports">
    <div class="card-header">
      <div>
        <h3>Sync reports</h3>
      </div>
      <ReloadButton :loading="reportsLoading" label="Reload reports" title="Reload reports" @click="loadReports" />
    </div>
    <div class="card-body">
      <p v-if="reportsError" class="sync-error">{{ reportsError }}</p>
      <div class="reports-toolbar">
        <label class="reports-filter reports-filter--range">
          <span class="muted">Report range</span>
          <div class="reports-range">
            <UiInput v-model="reportRangeStart" type="datetime-local" aria-label="Report range start" />
            <span class="muted">to</span>
            <UiInput v-model="reportRangeEnd" type="datetime-local" aria-label="Report range end" />
          </div>
        </label>
        <label class="reports-filter reports-filter--status">
          <span class="muted">Entry status</span>
          <UiSelect v-model="reportEntryFilter">
            <option value="all">All</option>
            <option value="created">Created</option>
            <option value="updated">Updated</option>
            <option value="skipped">Skipped</option>
            <option value="failed">Failed</option>
          </UiSelect>
        </label>
        <label class="reports-filter reports-filter--search">
          <span class="muted">Search</span>
          <UiInput v-model="reportEntrySearch" placeholder="Task ID, reference, or message" />
        </label>
      </div>
      <p v-if="reportsLoading && !reportListItems.length" class="muted">Loading reports…</p>
      <p v-else-if="!reportListItems.length" class="muted">No reports yet.</p>
      <p v-else-if="!filteredReportItems.length" class="muted">No reports match the selected range.</p>
      <div v-else class="reports-grid">
        <div class="reports-list">
          <button
            v-for="report in filteredReportItems"
            :key="report.id"
            type="button"
            class="report-item"
            :class="{ active: selectedReport?.id === report.id }"
            @click="openReportItem(report)"
          >
            <div class="report-item__row report-item__row--top">
              <div class="report-item__chips">
                <span class="pill pill--muted report-item__action-chip">
                  {{ reportActionLabel(report) }}
                </span>
                <span
                  v-if="report.status"
                  :class="['pill', 'report-item__status-chip', reportStatusClass(report.status)]"
                >
                  {{ reportStatusLabel(report.status) }}
                </span>
                <span v-if="report.source === 'external'" class="pill pill--muted report-item__status-chip"
                  >External</span
                >
                <span
                  v-else-if="!project && reportPlace(report)"
                  class="pill pill--muted report-item__status-chip report-item__place-chip"
                  :title="report.folder || report.project || undefined"
                  >{{ reportPlace(report) }}</span
                >
              </div>
              <span class="muted report-item__date">{{ formatDateTime(report.created_at) }}</span>
            </div>
            <div class="report-item__row report-item__row--name">
              <strong>{{ report.remote }}</strong>
              <span class="report-summary">{{ reportSummaryLabel(report) }}</span>
            </div>
          </button>
        </div>
        <SyncReportDetail :reports="reports" :reports-dir-label="reportsDirLabel" />
      </div>
    </div>
  </UiCard>
</template>

<script setup lang="ts">
import type { SyncSummary } from '../../api/types'
import type { SyncReportsState } from '../../composables/sync/useSyncReports'
import { formatDateTime } from '../../utils/date'
import type { ReportListItem } from '../../utils/syncReports'
import ReloadButton from '../ReloadButton.vue'
import UiCard from '../UiCard.vue'
import UiInput from '../UiInput.vue'
import UiSelect from '../UiSelect.vue'
import SyncReportDetail from './SyncReportDetail.vue'

/** The filterable list of sync reports, with the selected one beside it. */
const props = defineProps<{
  project: string
  reports: SyncReportsState
  reportsDirLabel: string
}>()

const {
  reportsLoading,
  reportsError,
  selectedReport,
  reportRangeStart,
  reportRangeEnd,
  reportEntryFilter,
  reportEntrySearch,
  reportListItems,
  filteredReportItems,
  loadReports,
  openReportItem,
} = props.reports

function reportStatusLabel(status?: string | null): string {
  if (!status) return ''
  const normalized = status.toLowerCase()
  if (normalized === 'success' || normalized === 'ok') return 'Success'
  if (normalized === 'failed') return 'Failed'
  if (normalized === 'partial') return 'Some failed'
  if (normalized === 'running') return 'Running'
  return normalized.replace(/_/g, ' ').replace(/\b\w/g, (ch) => ch.toUpperCase())
}

/** Whose report it is: its project, or on a hub the name of its folder. */
function reportPlace(report: ReportListItem): string {
  return report.project || report.folder?.split(/[\\/]/).pop() || ''
}

function reportActionLabel(report: ReportListItem): string {
  return report.direction.toUpperCase()
}

function reportSummaryText(summary: SyncSummary): string {
  const parts: string[] = []
  if (summary.created) parts.push(`${summary.created} created`)
  if (summary.updated) parts.push(`${summary.updated} updated`)
  if (summary.skipped) parts.push(`${summary.skipped} skipped`)
  if (summary.failed) parts.push(`${summary.failed} failed`)
  return parts.length ? parts.join(' · ') : 'No changes'
}

function reportSummaryLabel(report: ReportListItem): string {
  const summary = reportSummaryText(report.summary)
  if (report.status?.toLowerCase() === 'running') {
    return summary === 'No changes' ? 'In progress…' : summary
  }
  return summary
}

function reportStatusClass(status?: string | null): string {
  if (!status) return 'pill--muted'
  const normalized = status.toLowerCase()
  if (normalized === 'success' || normalized === 'ok') return 'pill--success'
  if (normalized === 'failed') return 'pill--danger'
  if (normalized === 'running') return 'pill--info'
  if (normalized === 'unknown' || normalized === 'partial') return 'pill--warn'
  return 'pill--muted'
}
</script>

<style scoped src="./sync-card.css"></style>
<style scoped src="./sync-pills.css"></style>

<style scoped>
.sync-error {
  padding: 0 20px;
  color: var(--color-danger-strong);
}

.reports-toolbar {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  align-items: flex-end;
}

.reports-filter {
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
  width: auto;
}

.reports-filter--range {
  flex: 1 1 360px;
  min-width: 210px;
}

.reports-filter--status {
  flex: 0 0 160px;
}

.reports-filter--search {
  flex: 1 1 240px;
  max-width: 320px;
}

.reports-range {
  display: grid;
  grid-template-columns: auto auto auto;
  align-items: center;
  gap: 8px;
}

@media (max-width: 900px) {
  .reports-toolbar {
    flex-direction: column;
    align-items: stretch;
  }

  .reports-filter--status,
  .reports-filter--search,
  .reports-filter--range {
    max-width: 100%;
    flex: 1 1 auto;
  }

  .reports-range {
    grid-template-columns: 1fr;
  }

  .reports-range span {
    justify-self: center;
  }
}

.reports-grid {
  display: grid;
  grid-template-columns: minmax(220px, 1fr) minmax(340px, 2fr);
  gap: 16px;
  min-height: 320px;
}

.reports-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
  max-height: clamp(240px, 45vh, 520px);
  overflow: auto;
  padding-right: 4px;
}

.report-summary {
  font-size: 0.75rem;
  color: var(--color-muted);
  white-space: normal;
  margin-left: auto;
  text-align: right;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
  max-width: 260px;
}

.report-item {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 8px 10px;
  border-radius: var(--radius-popover);
  border: 1px solid var(--color-border);
  background: var(--color-surface);
  text-align: left;
}

.report-item__row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 4px 8px;
}

.report-item__chips {
  display: inline-flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  max-width: 100%;
}

.report-item__date {
  font-size: 0.75rem;
  margin-left: auto;
  text-align: right;
}

.report-item__row--name {
  justify-content: space-between;
  align-items: baseline;
  gap: 4px 12px;
}

.report-item__status-chip {
  font-size: 0.7rem;
}

/* A folder name can be longer than the report is wide. */
.report-item__place-chip {
  display: block;
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
}

.report-item__action-chip {
  font-size: 0.7rem;
}

.report-item.active {
  border-color: var(--color-accent);
  box-shadow: 0 0 0 1px color-mix(in oklab, var(--color-accent) 30%, transparent);
}

@media (max-width: 820px) {
  .reports-grid {
    grid-template-columns: 1fr;
  }
}
</style>
