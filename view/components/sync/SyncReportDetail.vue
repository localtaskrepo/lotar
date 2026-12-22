<template>
  <div class="reports-detail">
    <p v-if="!selectedReport" class="muted">Select a report to review itemized changes.</p>
    <div v-else>
      <div class="report-header">
        <div class="report-header__main">
          <strong>Report details</strong>
          <div v-if="selectedReportPath" class="report-path" :title="`${reportsDirLabel}/${selectedReportPath}`">
            <IconGlyph name="file" />
            <span class="report-path__label">Path</span>
            <span class="report-path__value">{{ reportsDirLabel }}/{{ selectedReportPath }}</span>
          </div>
        </div>
        <div v-if="selectedReport.dry_run" class="report-header__status">
          <span class="pill pill--muted">Dry run</span>
        </div>
      </div>
      <div v-if="selectedReportFields.length" class="report-fields">
        <div class="muted report-fields__label">Fields synced</div>
        <div class="report-fields__list">
          <span v-for="field in selectedReportFields" :key="field" class="field-chip">
            {{ field }}
          </span>
        </div>
      </div>
      <div class="reports-entries">
        <p v-if="!filteredReportEntries.length" class="muted">No entries match the current filter.</p>
        <div v-else class="list-stack">
          <div
            v-for="entry in filteredReportEntries"
            :key="`${entry.at}-${entry.task_id || entry.reference || entry.title}`"
            class="list-item report-entry"
            :class="{ interactive: !!entry.task_id }"
            role="button"
            :tabindex="entry.task_id ? 0 : -1"
            @click="openTaskFromEntry(entry)"
            @keydown.enter.prevent="openTaskFromEntry(entry)"
            @keydown.space.prevent="openTaskFromEntry(entry)"
          >
            <div class="report-entry__row">
              <strong>{{ entry.task_id || entry.reference || entry.title || 'Item' }}</strong>
              <span class="muted report-entry__date">{{ formatDateTime(entry.at) }}</span>
            </div>
            <div class="list-item__details">
              <div class="detail"><span class="muted">Status</span>{{ entry.status }}</div>
              <div v-if="entry.fields?.length" class="detail">
                <span class="muted">Fields</span>{{ entry.fields.join(', ') }}
              </div>
              <div v-if="entry.message" class="detail"><span class="muted">Note</span>{{ entry.message }}</div>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import type { SyncReportsState } from '../../composables/sync/useSyncReports'
import { formatDateTime } from '../../utils/date'
import IconGlyph from '../IconGlyph.vue'

/** The selected sync report: where it is stored, the fields it covers and its entries. */
const props = defineProps<{
  reports: SyncReportsState
  reportsDirLabel: string
}>()

const { selectedReport, selectedReportPath, selectedReportFields, filteredReportEntries, openTaskFromEntry } =
  props.reports
</script>

<style scoped src="./sync-pills.css"></style>

<style scoped>
.list-stack {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.list-item {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
  padding: 12px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-popover);
  background: var(--color-surface);
  flex-wrap: wrap;
}

.list-item.interactive {
  cursor: pointer;
  transition:
    border-color 150ms ease,
    background 150ms ease;
}

.list-item.interactive:hover {
  border-color: color-mix(in oklab, var(--color-accent) 45%, var(--color-border));
  background: color-mix(in oklab, var(--color-surface) 92%, var(--color-accent) 8%);
}

.list-item__details {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
  gap: 8px;
  flex: 1 1 320px;
}

.detail {
  display: flex;
  flex-direction: column;
  gap: 2px;
  font-size: 0.85rem;
}

.detail .muted {
  font-size: 0.75rem;
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.reports-detail {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-height: 320px;
}

.report-header {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
}

.report-header__main {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.report-header__status {
  display: flex;
  align-items: center;
  justify-content: flex-end;
}

.report-fields {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 10px 12px;
  margin: 12px 0;
  border-radius: var(--radius-popover);
  border: 1px solid var(--color-border);
  background: color-mix(in oklab, var(--color-surface) 90%, transparent);
}

.report-fields__label {
  font-size: 0.7rem;
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.report-fields__list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.field-chip {
  display: inline-flex;
  align-items: center;
  padding: 2px 6px;
  border-radius: var(--radius-base);
  font-size: 0.7rem;
  border: 1px solid var(--color-border);
  background: color-mix(in oklab, var(--color-surface-contrast) 70%, transparent);
  color: var(--color-muted);
}

.report-path {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  max-width: 100%;
  padding: 4px 8px;
  border-radius: var(--radius-base);
  border: 1px solid var(--color-border);
  background: color-mix(in oklab, var(--color-surface-contrast) 70%, transparent);
  font-family: var(--font-mono);
  font-size: 0.75rem;
  margin-bottom: 8px;
}

.report-path__label {
  font-size: 0.65rem;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--color-muted);
}

.report-path__value {
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.reports-entries {
  display: flex;
  flex-direction: column;
  gap: 12px;
  margin-top: 8px;
  max-height: clamp(240px, 45vh, 520px);
  overflow: auto;
  padding-right: 4px;
}

.report-entry .list-item__details {
  grid-template-columns: minmax(90px, 120px) minmax(160px, 1fr) minmax(220px, 1.2fr);
  flex: 0 0 auto;
  width: 100%;
}

.report-entry {
  flex-direction: column;
  align-items: stretch;
}

.report-entry__row {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
}

.report-entry__date {
  margin-left: auto;
  font-size: 0.75rem;
}
</style>
