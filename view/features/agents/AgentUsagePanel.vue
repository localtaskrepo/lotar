<template>
  <UiCard
    v-if="panel.rows.length || panel.out.length || error"
    class="usage"
    data-testid="agent-usage"
    role="region"
    aria-label="Usage"
  >
    <div class="usage__header">
      <h2 class="usage__title">Usage</h2>
      <span class="usage__note"
        ><span class="usage__what">what's left per window · </span
        ><template v-if="panel.readAt">read {{ formatReset(panel.readAt, now) }}</template></span
      >
    </div>
    <p v-if="error" class="usage__error" role="alert">Couldn't read usage: {{ error }}</p>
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
  </UiCard>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { api } from '../../api/client'
import type { ProviderUsageReading } from '../../api/agentTypes'
import { useSse } from '../../composables/useSse'
import { errorMessage } from '../../utils/errors'
import { ageText, formatReset, resetText, usagePanel, type UsageRow } from './providerUsage'
import UiCard from '../../components/UiCard.vue'

const readings = ref<ProviderUsageReading[]>([])
const error = ref('')
const now = ref(Date.now())
const panel = computed(() => usagePanel(readings.value, now.value))

// An old reading says what was, so its row leaves out the ok, warning or out of its time (DEV-1576).
const isStale = (row: UsageRow) => row.staleSince !== null
const shownStatus = (row: UsageRow) => (isStale(row) ? 'stale' : row.status)

const OUT_WINDOWS: Record<string, string> = { five_hour: '5-hour window', seven_day: 'weekly window' }
function outWindow(window: string): string {
  return OUT_WINDOWS[window] ?? `${window.replace(/_/g, ' ')} window`
}

let loading = 0
async function load() {
  const run = ++loading
  try {
    const response = await api.providerUsage()
    if (run !== loading) return
    readings.value = response.readings
    error.value = ''
  } catch (err) {
    if (run === loading) error.value = errorMessage(err)
  } finally {
    if (run === loading) now.value = Date.now()
  }
}

// Bursts of readings (one per window) refetch once.
let reloadTimer: ReturnType<typeof setTimeout> | null = null
function scheduleLoad() {
  if (reloadTimer) clearTimeout(reloadTimer)
  reloadTimer = setTimeout(() => {
    reloadTimer = null
    void load()
  }, 250)
}

// A reset passing changes the panel without a new reading.
let clock: ReturnType<typeof setInterval> | null = null
let sse: ReturnType<typeof useSse> | null = null

onMounted(() => {
  void load()
  sse = useSse('/api/events', { kinds: 'usage_changed' }, { onReconnect: scheduleLoad })
  sse.on('usage_changed', scheduleLoad)
  clock = setInterval(() => (now.value = Date.now()), 30_000)
})

onBeforeUnmount(() => {
  sse?.off('usage_changed', scheduleLoad)
  sse?.close()
  if (reloadTimer) clearTimeout(reloadTimer)
  if (clock) clearInterval(clock)
})
</script>

<style scoped>
.usage {
  container-type: inline-size;
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.usage__header {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 10px;
}

.usage__title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
}

.usage__note {
  font-size: 13px;
  color: var(--color-muted);
  font-variant-numeric: tabular-nums;
}

.usage__error {
  margin: 0;
  font-size: 13px;
  color: var(--color-danger);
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
  color: var(--color-danger);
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
  color: var(--color-danger);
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
