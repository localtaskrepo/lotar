<template>
  <UiCard class="hosts" data-testid="agent-hosts" aria-label="Hosts">
    <div class="hosts__header">
      <h2 class="hosts__title">Hosts</h2>
      <span v-if="feed" class="hosts__note" data-testid="agent-hosts-count"
        >{{ remote.length + 1
        }}<template v-if="attention"> · {{ attention }} need{{ attention === 1 ? 's' : '' }} a look</template></span
      >
      <RouterLink :to="QUEUE_LIMITS_LINK" class="hosts__limits" data-testid="agent-hosts-limits"
        >Queue limits</RouterLink
      >
    </div>

    <div v-if="error" class="hosts__error" role="alert" data-testid="agent-hosts-error">
      <span>Couldn't load the hosts: {{ error }}</span>
      <UiButton type="button" data-testid="agent-hosts-retry" :disabled="loading" @click="emit('retry')"
        >Retry</UiButton
      >
    </div>

    <div v-if="feed" class="hosts__grid">
      <article
        class="host"
        :class="{ 'host--warn': machineHolds }"
        data-testid="agent-host"
        data-host="this-machine"
        aria-label="This machine"
      >
        <div class="host__top">
          <h3 class="host__name">This machine</h3>
          <span v-if="machineHolds" class="pill pill--warn"
            ><IconGlyph name="alert" class="pill__icon" />Holds new jobs</span
          >
          <span v-else class="pill pill--ok">✓ Runs jobs</span>
        </div>
        <ul v-if="localJobs.length" class="host__jobs">
          <li v-for="job in localJobs" :key="job.job_id">
            <a
              :href="jobPath(job)"
              class="host__job"
              data-testid="agent-host-job"
              :title="job.title || undefined"
              :aria-label="jobLabel(job)"
              @click="openJob($event, job)"
              >{{ job.ticket_id }}</a
            >
            <span class="host__job-meta">{{ jobMeta(job) }}</span>
          </li>
        </ul>
        <p v-else class="host__meta">No jobs running.</p>
        <ul class="gates" aria-label="Gates on this machine">
          <li
            v-for="gate in gates"
            :key="gate.key"
            class="gate"
            :class="{ 'gate--holds': gate.holds }"
            data-testid="agent-host-gate"
            :data-gate="gate.key"
          >
            <span class="gate__name">{{ gate.label }}</span>
            <span class="gate__track" aria-hidden="true">
              <span
                v-if="gate.fill !== null"
                class="gate__fill"
                :class="{ 'gate__fill--hot': gate.fill > LIMIT_AT }"
                :style="{ width: `${Math.min(gate.fill, 1) * 100}%` }"
              />
              <span v-if="gate.fill !== null" class="gate__mark" :style="{ left: `${LIMIT_AT * 100}%` }" />
            </span>
            <span class="gate__value" data-testid="agent-host-gate-value"
              ><strong v-if="gate.value">{{ gate.value }}</strong> {{ gate.against
              }}<template v-if="gate.holds"> · <span class="gate__holds">holds</span></template></span
            >
            <span v-if="gate.detail" class="gate__detail">{{ gate.detail }}</span>
          </li>
        </ul>
        <p v-if="feed.machine?.allowance" class="host__meta" data-testid="agent-host-allowance">
          The load supervisor allows {{ feed.machine.allowance.jobs }}
          {{ feed.machine.allowance.jobs === 1 ? 'job' : 'jobs' }} now: {{ feed.machine.allowance.why }}
        </p>
      </article>

      <article
        v-for="host in remote"
        :key="host.name"
        class="host"
        :class="{ 'host--warn': host.reachable === false }"
        data-testid="agent-host"
        :data-host="host.name"
        :aria-label="host.name"
      >
        <div class="host__top">
          <h3 class="host__name">{{ host.name }}</h3>
          <span v-if="host.reachable === true" class="pill pill--ok">✓ Reachable</span>
          <span v-else-if="host.reachable === false" class="pill pill--warn"
            ><IconGlyph name="alert" class="pill__icon" />Unreachable</span
          >
          <span v-else class="pill">Not checked yet</span>
          <span class="pill">{{ host.within_hours ? 'Within hours' : 'Outside hours' }}</span>
        </div>
        <p class="host__meta" data-testid="agent-host-meta">
          <template v-if="host.reachable === false"
            >{{
              host.last_seen_at
                ? `Last seen ${formatRelativeTime(host.last_seen_at)}`
                : 'Not seen since the server started'
            }}
            ·
          </template>
          {{ hoursText(host) }}
        </p>
        <ul v-if="jobsOn(host).length" class="host__jobs">
          <li v-for="job in jobsOn(host)" :key="job.job_id">
            <a
              :href="jobPath(job)"
              class="host__job"
              data-testid="agent-host-job"
              :title="job.title || undefined"
              :aria-label="jobLabel(job)"
              @click="openJob($event, job)"
              >{{ job.ticket_id }}</a
            >
            <span class="host__job-meta">{{ jobMeta(job) }}</span>
          </li>
        </ul>
        <p v-else class="host__meta">No jobs running.</p>
        <p class="host__meta">Gates are read on this machine only.</p>
      </article>
    </div>
    <p v-else-if="!error" class="hosts__note">Loading…</p>
  </UiCard>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { StatusAgentHost, StatusFeed, StatusGate, StatusRunningJob } from '../../api/agentTypes'
import { formatDuration } from './agentJobs'
import { formatRelativeTime } from '../../utils/date'
import { QUEUE_LIMITS_LINK } from './queueLimits'
import IconGlyph from '../../components/IconGlyph.vue'
import UiButton from '../../components/UiButton.vue'
import UiCard from '../../components/UiCard.vue'

// The Agents page's "Hosts" (DEV-1477): `/api/status` `hosts` and `machine`, this machine's gates against their limits
// and each agent host's reachability, hours and jobs (owner 2026-12-19: "Build it as shown").
const props = defineProps<{ feed: StatusFeed | null; error: string; loading: boolean }>()
const emit = defineEmits<{ retry: []; openJob: [id: string] }>()

// Where the limit sits on a gate's bar.
const LIMIT_AT = 0.8

const remote = computed(() => [...(props.feed?.hosts ?? [])].sort((a, b) => a.name.localeCompare(b.name)))
const now = computed(() => Date.parse(props.feed?.generated_at ?? '') || Date.now())
const remoteJobIds = computed(() => new Set(remote.value.flatMap((host) => host.running_job_ids)))
const localJobs = computed(() => (props.feed?.running ?? []).filter((job) => !remoteJobIds.value.has(job.job_id)))
const machineHolds = computed(() => {
  const machine = props.feed?.machine
  return Boolean(machine && (machine.load.holds || machine.memory.holds || machine.disk.holds))
})
const attention = computed(
  () => remote.value.filter((host) => host.reachable === false).length + Number(machineHolds.value),
)

function jobsOn(host: StatusAgentHost) {
  const ids = new Set(host.running_job_ids)
  return (props.feed?.running ?? []).filter((job) => ids.has(job.job_id))
}

function hoursText(host: StatusAgentHost) {
  if (!host.hours) return 'Always within hours'
  return `Hours ${host.hours}${host.timezone ? ` ${host.timezone}` : ''}`
}

interface GateRow {
  key: string
  label: string
  value: string
  against: string
  holds: boolean
  detail: string
  /** How close the reading is to its limit, the limit at LIMIT_AT; null without a reading. */
  fill: number | null
}

const number = (value: number) => (Number.isInteger(value) ? String(value) : value.toFixed(1))

/** A reading that must stay under `limit` (load), or over it (free memory, free disk). */
function gateRow(key: string, label: string, gate: StatusGate | undefined, unit: string, under: boolean): GateRow {
  const row: GateRow = {
    key,
    label,
    value: '',
    against: '',
    holds: Boolean(gate?.holds),
    detail: gate?.detail ?? '',
    fill: null,
  }
  if (!gate?.enabled) return { ...row, against: 'off' }
  if (gate.error) return { ...row, against: "can't be read", detail: gate.error }
  if (gate.value === undefined || gate.value === null) return { ...row, against: 'unknown' }
  const { value, limit } = gate
  row.value = `${number(value)}${unit}`
  if (limit === undefined || limit === null) return row
  if (under) {
    row.against = `of ${number(limit)}`
    row.fill = limit > 0 ? (value / limit) * LIMIT_AT : 1
  } else {
    row.against = `free · min ${number(limit)}${unit}`
    row.fill = value > 0 ? (limit / value) * LIMIT_AT : 1
  }
  return row
}

const gates = computed<GateRow[]>(() => {
  const machine = props.feed?.machine
  return [
    gateRow('load', 'Load', machine?.load, '', true),
    gateRow('memory', 'Memory', machine?.memory, '%', false),
    gateRow('disk', 'Disk', machine?.disk, ' GB', false),
  ]
})

/** The job's page on this instance: the feed's links are absolute. */
function jobPath(job: StatusRunningJob) {
  try {
    const url = new URL(job.job_url, window.location.origin)
    return `${url.pathname}${url.search}`
  } catch {
    return job.job_url
  }
}

// A plain click opens the job's drawer on this page; a modified click keeps the link's own behaviour.
function openJob(event: MouseEvent, job: StatusRunningJob) {
  if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
  event.preventDefault()
  emit('openJob', job.job_id)
}

function jobLabel(job: StatusRunningJob) {
  return `Open the job on ${job.ticket_id}${job.profile ? ` (@${job.profile})` : ''}`
}

function jobMeta(job: StatusRunningJob) {
  const start = Date.parse(job.started_at)
  const since = Number.isNaN(start) ? '' : formatDuration(Math.max(0, now.value - start))
  return [job.profile ? `@${job.profile}` : job.runner, since].filter(Boolean).join(' · ')
}
</script>

<style scoped>
.hosts {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.hosts__header {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 10px;
}

.hosts__title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
}

.hosts__note {
  margin: 0;
  font-size: 13px;
  color: var(--color-muted);
}

.hosts__limits {
  margin-left: auto;
  font-size: 13px;
}

.hosts__error {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px 12px;
  font-size: 13px;
  color: var(--color-danger-strong);
}

.hosts__grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(300px, 100%), 1fr));
  gap: 10px;
}

.host {
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
  padding: 10px 12px;
  border: 1px solid var(--color-border);
  border-radius: 8px;
}

.host--warn {
  border-color: var(--color-warning);
  background: color-mix(in oklab, var(--color-warning) 8%, transparent);
}

.host__top {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px 8px;
}

.host__name {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
}

.pill {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 1px 8px;
  border: 1px solid var(--color-border);
  border-radius: 999px;
  font-size: 12px;
  color: var(--color-muted);
}

.pill--ok {
  border-color: color-mix(in oklab, var(--color-success) 45%, transparent);
  color: color-mix(in oklab, var(--color-success) 70%, var(--color-fg) 30%);
}

.pill--warn {
  border-color: var(--color-warning);
  color: var(--color-warning-text);
}

.pill__icon {
  width: 13px;
  height: 13px;
}

.host__meta {
  margin: 0;
  font-size: 12.5px;
  color: var(--color-muted);
  overflow-wrap: anywhere;
}

.host__jobs {
  display: grid;
  gap: 2px;
  margin: 0;
  padding: 0;
  list-style: none;
  font-size: 13px;
}

.host__jobs li {
  display: flex;
  flex-wrap: wrap;
  gap: 2px 8px;
}

.host__job {
  font-family: var(--font-mono, ui-monospace, monospace);
  color: var(--color-accent-strong);
}

.host__job-meta {
  color: var(--color-muted);
}

.gates {
  display: grid;
  grid-template-columns: max-content minmax(48px, 1fr) max-content;
  align-items: center;
  gap: 4px 10px;
  margin: 4px 0 0;
  padding: 0;
  list-style: none;
  font-size: 12.5px;
}

.gate {
  display: contents;
}

.gate__track {
  position: relative;
  height: 6px;
  border-radius: 3px;
  background: var(--color-border);
}

.gate__fill {
  display: block;
  height: 100%;
  border-radius: 3px;
  background: var(--color-accent);
}

.gate__fill--hot {
  background: var(--color-warning);
}

.gate__mark {
  position: absolute;
  top: -3px;
  width: 2px;
  height: 12px;
  background: var(--color-fg);
}

.gate__value {
  color: var(--color-muted);
  white-space: nowrap;
  font-variant-numeric: tabular-nums;
}

.gate__value strong {
  color: var(--color-fg);
}

.gate__holds {
  font-weight: 600;
  color: var(--color-warning-text);
}

.gate__detail {
  grid-column: 2 / -1;
  margin-top: -2px;
  color: var(--color-muted);
  font-size: 12px;
  overflow-wrap: anywhere;
}
</style>
