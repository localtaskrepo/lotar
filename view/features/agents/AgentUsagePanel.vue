<template>
  <div class="usage" data-testid="agent-usage">
    <AgentReadError v-if="error" what="the usage" :error="error" :loading="loading" @retry="emit('retry')" />
    <p v-else-if="!loaded" class="usage__note">Loading…</p>
    <p v-else-if="!panel.rows.length && !panel.out.length" class="usage__note">
      No usage read yet. An agent reports it while it runs.
    </p>
    <p v-if="panel.readAt" class="usage__note">What's left per window · read {{ formatReset(panel.readAt, now) }}</p>
    <p v-for="line in panel.out" :key="line.group" class="usage__out" data-testid="agent-usage-out">
      <strong>{{ line.provider }} out until {{ formatReset(line.until, now) }}</strong
      ><span v-if="line.window" class="usage__out-window"> · {{ outWindow(line.window) }}</span
      ><template v-if="line.staleSince !== null"> · {{ ageText(line.staleSince, now) }}</template>
    </p>
    <ul class="usage__rows">
      <li
        v-for="(row, index) in panel.rows"
        :key="row.key"
        class="usage-row"
        :class="{ 'usage-row--first': index === 0 || panel.rows[index - 1]?.group !== row.group }"
        :data-stale="isStale(row) || undefined"
        data-testid="agent-usage-row"
      >
        <span class="usage-row__provider">{{ row.provider }}</span>
        <span class="usage-row__window">{{ row.window }}</span>
        <span
          v-if="row.notRead"
          class="usage-meter usage-meter--unread"
          role="img"
          :aria-label="`${row.provider} ${row.window}: not read${isStale(row) ? ' (stale)' : ''}`"
        ></span>
        <span
          v-else
          class="usage-meter"
          role="meter"
          aria-valuemin="0"
          aria-valuemax="100"
          :aria-valuenow="row.left ?? 0"
          :aria-label="`${row.provider} ${row.window} left${isStale(row) ? ' (stale)' : ''}`"
          ><span
            class="usage-meter__fill"
            :class="`usage-meter__fill--${shownStatus(row)}`"
            :style="{ width: `${row.left}%` }"
          ></span
        ></span>
        <span class="usage-row__left" :class="{ 'usage-row__left--unread': row.notRead || isStale(row) }">{{
          row.notRead ? 'not read' : `${row.left}% left`
        }}</span>
        <span class="usage-row__reset">
          <span v-if="!row.notRead || isStale(row)" class="usage-chip" :class="`usage-chip--${shownStatus(row)}`">{{
            shownStatus(row)
          }}</span>
          <span class="usage-row__reset-text">{{ resetText(row, now) }}</span>
        </span>
      </li>
    </ul>
  </div>
</template>

<script setup lang="ts">
import AgentReadError from './AgentReadError.vue'
import { ageText, formatReset, resetText, type UsagePanel, type UsageRow } from './providerUsage'

/** Every provider window's newest reading, in the Agents page's Usage section. */
defineProps<{ panel: UsagePanel; now: number; loaded: boolean; loading: boolean; error: string }>()
const emit = defineEmits<{ retry: [] }>()

// An old reading says what was, so its row leaves out the ok, warning or out of its time (DEV-1576).
const isStale = (row: UsageRow) => row.staleSince !== null
const shownStatus = (row: UsageRow) => (isStale(row) ? 'stale' : row.status)

const OUT_WINDOWS: Record<string, string> = { five_hour: '5-hour window', seven_day: 'weekly window' }
function outWindow(window: string): string {
  return OUT_WINDOWS[window] ?? `${window.replace(/_/g, ' ')} window`
}
</script>

<style scoped>
.usage {
  container-type: inline-size;
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.usage__note {
  margin: 0;
  font-size: 13px;
  color: var(--color-muted);
  font-variant-numeric: tabular-nums;
}

.usage__out {
  margin: 0;
  padding: 8px 10px;
  border: 1px solid color-mix(in oklab, var(--color-danger) 45%, transparent);
  border-radius: 6px;
  background: color-mix(in oklab, var(--color-danger) 12%, transparent);
  font-size: 14px;
}

.usage__out strong {
  color: var(--color-danger-strong);
  font-weight: 600;
}

.usage__rows {
  /* One grid for all rows, so a long account name widens its column instead of being cut. */
  display: grid;
  grid-template-columns: fit-content(14rem) max-content minmax(4rem, 1fr) max-content max-content;
  column-gap: 12px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.usage-row {
  display: grid;
  grid-column: 1 / -1;
  grid-template-columns: subgrid;
  grid-template-areas: 'provider window meter left reset';
  align-items: center;
  row-gap: 4px;
  padding: 7px 0;
  border-top: 1px solid var(--color-border);
  font-size: 13px;
  font-variant-numeric: tabular-nums;
}

.usage-row__provider {
  grid-area: provider;
  font-weight: 600;
}

.usage-row:not(.usage-row--first) .usage-row__provider {
  visibility: hidden;
}

.usage-row:not(.usage-row--first) {
  border-top-style: dashed;
}

.usage-row__window {
  grid-area: window;
  color: var(--color-muted);
  white-space: nowrap;
}

.usage-meter {
  grid-area: meter;
  display: block;
  height: 6px;
  border-radius: 3px;
  background: color-mix(in oklab, var(--color-muted) 25%, transparent);
  overflow: hidden;
}

.usage-meter--unread {
  background: repeating-linear-gradient(
    -45deg,
    color-mix(in oklab, var(--color-muted) 35%, transparent) 0 3px,
    transparent 3px 7px
  );
}

.usage-meter__fill {
  display: block;
  height: 100%;
  border-radius: 3px;
  background: var(--color-accent);
}

.usage-meter__fill--ok {
  background: var(--color-success);
}

.usage-meter__fill--warning {
  background: var(--color-warning);
}

.usage-meter__fill--out {
  background: var(--color-danger);
}

.usage-meter__fill--stale {
  background: var(--color-muted);
}

.usage-row__left {
  grid-area: left;
  text-align: right;
  white-space: nowrap;
}

.usage-row__left--unread {
  color: var(--color-muted);
  font-style: italic;
}

.usage-row__reset {
  grid-area: reset;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px 8px;
  min-width: 0;
  color: var(--color-muted);
}

.usage-row__reset-text {
  white-space: nowrap;
}

.usage-chip {
  padding: 0 7px;
  border: 1px solid currentColor;
  border-radius: 999px;
  font-size: 12px;
  line-height: 18px;
  white-space: nowrap;
  color: var(--color-muted);
}

.usage-chip--ok {
  color: var(--color-success);
}

.usage-chip--warning {
  color: var(--color-warning);
}

.usage-chip--out {
  color: var(--color-danger-strong);
}

/* Narrow cards stack each window: the five columns need about 46rem. */
@container (max-width: 46rem) {
  .usage__what,
  .usage__out-window {
    display: none;
  }

  .usage__rows {
    display: flex;
    flex-direction: column;
  }

  .usage-row {
    grid-template-columns: auto minmax(0, 1fr) auto;
    grid-template-areas:
      'provider window left'
      'meter meter meter'
      'reset reset reset';
    gap: 6px 6px;
    padding: 9px 0;
  }

  .usage-row__reset {
    flex-wrap: nowrap;
  }

  .usage-row__reset-text {
    white-space: normal;
  }

  .usage-row:not(.usage-row--first) .usage-row__provider {
    visibility: visible;
  }

  .usage-row:not(.usage-row--first) {
    border-top-style: solid;
  }
}
</style>
