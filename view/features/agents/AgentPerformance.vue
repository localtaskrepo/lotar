<template>
  <AgentCard title="Performance" note="last 24 hours" data-testid="agent-performance">
    <template #action>
      <button type="button" class="agent-link" data-testid="agent-usage-details" @click="emit('usageDetails')">
        Usage details
      </button>
    </template>
    <AgentReadError
      v-if="statusError"
      what="the last 24 hours and this machine"
      :error="statusError"
      :loading="statusLoading"
      @retry="emit('retryStatus')"
    />
    <template v-if="feed && day">
      <div class="performance__counts">
        <span v-for="count in counts" :key="count.key" :data-testid="`agent-performance-${count.key}`">
          <strong class="performance__number"
            ><UiHoverButton v-if="count.rows" :label="`${count.value} ${count.label}, per agent`"
              >{{ count.value }}<template #card><UiBreakdown :rows="count.rows" /></template></UiHoverButton
            ><template v-else>{{ count.value }}</template></strong
          >
          {{ ' ' }}<span class="performance__label">{{ count.label }}</span>
        </span>
      </div>
      <div
        class="performance__bars"
        role="img"
        data-testid="agent-performance-bars"
        :aria-label="`Runs per hour, last 24 hours, newest right: ${day.hours.join(', ')}`"
      >
        <span
          v-for="(count, index) in day.hours"
          :key="index"
          class="performance__bar"
          :class="{ 'performance__bar--zero': !count }"
          :style="{ height: barHeight(count) }"
          :title="barTitle(count, index)"
        />
      </div>
      <ul class="meters" aria-label="This machine">
        <li
          v-for="gate in gates"
          :key="gate.key"
          class="meter"
          data-testid="agent-performance-gate"
          :data-gate="gate.key"
        >
          <span>{{ gate.label }}</span>
          <span class="meter__track" :class="{ 'meter__track--unread': gate.fill === null }" aria-hidden="true">
            <span
              v-if="gate.fill !== null"
              class="meter__fill"
              :class="{ 'meter__fill--low': gate.holds }"
              :style="{ width: `${gate.fill}%` }"
            />
            <span v-if="gate.mark !== null" class="meter__mark" :style="{ left: `${gate.mark}%` }" />
          </span>
          <span class="meter__value" :class="{ 'meter__value--unread': gate.fill === null }"
            >{{ gate.value }}<strong v-if="gate.holds" class="meter__out"> · holds</strong></span
          >
        </li>
      </ul>
    </template>
    <p v-else-if="!statusError" class="performance__empty">Loading…</p>

    <div class="performance__usage">
      <AgentReadError
        v-if="usageError"
        what="the usage"
        :error="usageError"
        :loading="usageLoading"
        @retry="emit('retryUsage')"
      />
      <p v-else-if="!usageLoaded" class="performance__empty">Loading usage…</p>
      <p v-else-if="!providers.length" class="performance__empty">No usage read yet</p>
      <ul v-if="providers.length" class="meters" aria-label="Usage left per provider">
        <li
          v-for="line in providers"
          :key="line.group"
          class="meter"
          data-testid="agent-performance-provider"
          :data-state="line.state"
        >
          <span class="meter__name" :title="line.provider">{{ line.provider }}</span>
          <span class="meter__track" :class="{ 'meter__track--unread': line.left === null }" aria-hidden="true">
            <span
              v-if="line.left !== null"
              class="meter__fill"
              :class="{ 'meter__fill--low': line.state === 'low' || line.state === 'out' }"
              :style="{ width: `${line.left}%` }"
            />
          </span>
          <span v-if="line.left === null" class="meter__value meter__value--unread">not read</span>
          <span v-else class="meter__value"
            ><strong :class="{ meter__out: line.state === 'out' }">{{ line.left }}% left</strong>{{ ' '
            }}<span class="meter__window">{{ windowText(line) }}</span></span
          >
        </li>
      </ul>
    </div>
  </AgentCard>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { StatusFeed, StatusGate } from '../../api/agentTypes'
import UiBreakdown from '../../components/UiBreakdown.vue'
import UiHoverButton from '../../components/UiHoverButton.vue'
import { countRows } from '../../utils/breakdown'
import AgentCard from './AgentCard.vue'
import AgentReadError from './AgentReadError.vue'
import { dayRuns, type ProfileRuns } from './agentStatus'
import { providerLines, type ProviderLine, type UsagePanel } from './providerUsage'

// The last 24 hours, this machine's load and memory, and what each provider has left (DEV-1613).
const props = defineProps<{
  feed: StatusFeed | null
  statusError: string
  statusLoading: boolean
  usage: UsagePanel
  usageLoaded: boolean
  usageError: string
  usageLoading: boolean
}>()
const emit = defineEmits<{ retryStatus: []; retryUsage: []; usageDetails: [] }>()

const day = computed(() => props.feed && dayRuns(props.feed))
const providers = computed(() => providerLines(props.usage))

const counts = computed(() => {
  const { total = 0, lastHour = 0, failed = 0, profiles = [] } = day.value ?? {}
  const rows = (field: 'total' | 'lastHour' | 'failed', sum: number) =>
    countRows(
      profiles.map((each: ProfileRuns) => ({
        key: each.profile,
        label: each.profile ? `@${each.profile}` : 'No profile',
        count: each[field],
      })),
      sum,
    )
  return [
    { key: 'runs', value: total, label: `${total === 1 ? 'run' : 'runs'} in 24 h`, rows: rows('total', total) },
    { key: 'last-hour', value: lastHour, label: 'last hour', rows: rows('lastHour', lastHour) },
    { key: 'failed', value: failed, label: 'failed', rows: rows('failed', failed) },
  ]
})

const peak = computed(() => Math.max(1, ...(day.value?.hours ?? [])))
const barHeight = (count: number) => (count ? `${Math.max(6, Math.round((count / peak.value) * 100))}%` : '')
function barTitle(count: number, index: number) {
  const ago = 23 - index
  return `${count} ${count === 1 ? 'run' : 'runs'}, ${ago ? `${ago}–${ago + 1} h ago` : 'the last hour'}`
}

const LIMIT_AT = 80
const number = (value: number) => (Number.isInteger(value) ? String(value) : value.toFixed(1))

function unread(gate: StatusGate | undefined) {
  if (gate?.error) return "can't be read"
  return gate && !gate.enabled ? 'off' : 'not read'
}

/** Load against the limit, and memory in use against the most that may be: both hold new jobs past the mark. */
const gates = computed(() => {
  const { load, memory } = props.feed?.machine ?? {}
  const loadLimit = load?.limit
  const readable = (gate: StatusGate | undefined) => Boolean(gate?.enabled && !gate.error && gate.value !== undefined)
  const used = 100 - (memory?.value ?? 0)
  return [
    {
      key: 'load',
      label: 'Load',
      holds: Boolean(load?.holds),
      value: readable(load)
        ? `${number(load?.value ?? 0)}${loadLimit === undefined ? '' : ` of ${number(loadLimit)}`}`
        : unread(load),
      fill: readable(load) && loadLimit ? Math.min(100, ((load?.value ?? 0) / loadLimit) * LIMIT_AT) : null,
      mark: readable(load) && loadLimit ? LIMIT_AT : null,
    },
    {
      key: 'memory',
      label: 'Memory',
      holds: Boolean(memory?.holds),
      value: readable(memory) ? `${number(used)}% used` : unread(memory),
      fill: readable(memory) ? used : null,
      mark: readable(memory) && memory?.limit !== undefined ? 100 - memory.limit : null,
    },
  ]
})

const windowText = (line: ProviderLine) =>
  [line.window, line.state === 'ok' ? '' : line.state].filter(Boolean).join(' · ')
</script>

<style scoped src="./agentLink.css"></style>
<style scoped>
.performance__label {
  font-size: 12px;
  color: var(--color-muted);
}

.performance__empty {
  margin: 0;
  color: var(--color-muted);
}

.performance__counts {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 24px;
}

.performance__number {
  font-size: 18px;
  font-weight: 700;
  line-height: 1.3;
  font-variant-numeric: tabular-nums;
}

.performance__bars {
  display: flex;
  align-items: flex-end;
  gap: 2px;
  height: 34px;
  margin: 6px 0;
}

.performance__bar {
  flex: 1;
  height: 2px;
  border-radius: 2px 2px 0 0;
  background: var(--color-accent);
}

.performance__bar--zero {
  background: var(--color-border);
}

.meters {
  margin: 0;
  padding: 0;
  list-style: none;
}

.performance__usage {
  margin-top: 6px;
  padding-top: 6px;
  border-top: 1px solid var(--color-border);
}

.meter {
  display: grid;
  grid-template-columns: 92px minmax(40px, 1fr) 136px;
  align-items: center;
  gap: 10px;
  padding: 2px 0;
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}

.meter__name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.meter__track {
  position: relative;
  height: 5px;
  border-radius: 3px;
  background: var(--color-border);
}

.meter__track--unread {
  background: repeating-linear-gradient(-45deg, var(--color-border) 0 4px, transparent 4px 8px);
}

.meter__fill {
  position: absolute;
  inset: 0 auto 0 0;
  border-radius: 3px;
  background: var(--color-success);
}

.meter__fill--low {
  background: var(--color-warning);
}

.meter__mark {
  position: absolute;
  top: -2px;
  width: 2px;
  height: 9px;
  background: var(--color-muted);
}

.meter__value {
  font-weight: 600;
}

.meter__window,
.meter__value--unread {
  font-weight: 500;
  color: var(--color-muted);
}

.meter__out {
  color: var(--color-danger-strong);
}
</style>
