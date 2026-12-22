<template>
  <UiCard class="activity" data-testid="agent-activity" aria-label="Last 24 hours">
    <div class="activity__header">
      <h2 class="activity__title">Last 24 hours</h2>
      <span class="activity__note">runs per hour by queued time, newest right</span>
    </div>

    <div v-if="error" class="activity__error" role="alert" data-testid="agent-activity-error">
      <span>Couldn't load the last 24 hours: {{ error }}</span>
      <UiButton type="button" data-testid="agent-activity-retry" :disabled="loading" @click="emit('retry')">
        Retry
      </UiButton>
    </div>

    <template v-if="feed">
      <p v-if="slow" class="activity__warning" role="status" data-testid="agent-activity-warning">
        <IconGlyph name="alert" class="activity__warning-icon" />
        <span
          >Merges slow: {{ mergeLastHour }} in the last hour while {{ mergesWaiting }}
          {{ mergesWaiting === 1 ? 'merge waits' : 'merges wait' }}.</span
        >
      </p>

      <p v-if="!rows.length" class="activity__empty" data-testid="agent-activity-empty">No runs in the last 24 hours</p>
      <ul v-else class="activity__rows">
        <li
          v-for="row in rows"
          :key="row.profile"
          class="activity__row"
          data-testid="agent-activity-row"
          :data-profile="row.profile"
        >
          <span class="activity__profile">{{ row.label }}</span>
          <span class="activity__bars" role="img" :aria-label="barsLabel(row)">
            <span
              v-for="(count, index) in row.bars"
              :key="index"
              class="activity__bar"
              :class="{ 'activity__bar--zero': !count }"
              :style="{ height: barHeight(count) }"
              :title="barTitle(count, index)"
            />
          </span>
          <span class="activity__counts" data-testid="agent-activity-counts"
            ><strong>{{ row.lastHour }}</strong> in the last hour, <strong>{{ row.total }}</strong> in 24 h</span
          >
        </li>
        <li class="activity__row activity__row--axis" aria-hidden="true">
          <span />
          <span class="activity__axis"><span>24 h ago</span><span>12 h</span><span>now</span></span>
          <span />
        </li>
      </ul>

      <div class="activity__footer">
        <span data-testid="agent-activity-failed"
          ><strong>{{ failed.length }}</strong> failed in 24 h<template v-if="failed.length"
            >:
            <template v-for="(job, index) in failed" :key="job.job_url"
              >{{ index ? ', ' : ''
              }}<a
                :href="jobPath(job)"
                class="activity__job"
                data-testid="agent-activity-failed-job"
                :title="`Finished ${formatDateTime(job.finished_at)}`"
                @click="openJob($event, job)"
                >{{ job.ticket_id }}<template v-if="job.profile"> @{{ job.profile }}</template></a
              ></template
            ></template
          ></span
        >
        <span data-testid="agent-activity-merges"
          ><strong>{{ mergesWaiting }}</strong> {{ mergesWaiting === 1 ? 'merge waits' : 'merges wait' }}</span
        >
      </div>
    </template>
    <p v-else-if="!error" class="activity__empty">Loading…</p>
  </UiCard>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { StatusFailedJob, StatusFeed } from '../../api/agentTypes'
import { formatDateTime } from '../../utils/date'
import IconGlyph from '../../components/IconGlyph.vue'
import UiButton from '../../components/UiButton.vue'
import UiCard from '../../components/UiCard.vue'

// The Agents page's "Last 24 hours" (DEV-1476): `/api/status` `jobs_24h`, the runs per profile by the hour
// they were queued (owner 2026-12-20: "runs by queued hour (today's /api/status data)").
const props = defineProps<{ feed: StatusFeed | null; error: string; loading: boolean }>()
const emit = defineEmits<{ retry: []; openJob: [id: string] }>()

const MERGE = 'merge'
// Fewer merges than this in the last hour while merges wait is slow.
const SLOW_BELOW = 2

interface ActivityRow {
  profile: string
  label: string
  /** Oldest hour first. */
  bars: number[]
  lastHour: number
  total: number
}

const rows = computed<ActivityRow[]>(() => {
  const profiles = props.feed?.jobs_24h.profiles ?? {}
  return Object.entries(profiles)
    .map(([profile, stats]) => {
      const hours = stats.runs_per_hour
      return {
        profile,
        label: profile ? `@${profile}` : 'No profile',
        bars: [...hours].reverse(),
        lastHour: hours[0] ?? 0,
        total: hours.reduce((sum, count) => sum + count, 0),
      }
    })
    .filter((row) => row.total > 0)
    .sort(
      (a, b) =>
        Number(b.profile === MERGE) - Number(a.profile === MERGE) ||
        b.total - a.total ||
        a.profile.localeCompare(b.profile),
    )
})

const peak = computed(() => Math.max(1, ...rows.value.flatMap((row) => row.bars)))
const failed = computed(() => props.feed?.jobs_24h.failed_jobs ?? [])
const mergesWaiting = computed(() => props.feed?.queue.entries.filter((entry) => entry.profile === MERGE).length ?? 0)
const mergeLastHour = computed(() => props.feed?.jobs_24h.profiles[MERGE]?.runs_per_hour[0] ?? 0)
const slow = computed(() => mergesWaiting.value > 0 && mergeLastHour.value < SLOW_BELOW)

function barHeight(count: number) {
  return count ? `${Math.max(12, Math.round((count / peak.value) * 100))}%` : ''
}

function hoursAgo(index: number) {
  const ago = 23 - index
  return ago ? `${ago}–${ago + 1} h ago` : 'the last hour'
}

function barTitle(count: number, index: number) {
  return `${count} ${count === 1 ? 'run' : 'runs'}, ${hoursAgo(index)}`
}

function barsLabel(row: ActivityRow) {
  return `${row.label} runs per hour, oldest first: ${row.bars.join(', ')}`
}

/** The job's page on this instance: the feed's links are absolute. */
function jobPath(job: StatusFailedJob) {
  try {
    const url = new URL(job.job_url, window.location.origin)
    return `${url.pathname}${url.search}`
  } catch {
    return job.job_url
  }
}

function jobId(job: StatusFailedJob) {
  try {
    return new URL(job.job_url, window.location.origin).searchParams.get('job')
  } catch {
    return null
  }
}

// A plain click opens the job's drawer on this page; a modified click keeps the link's own behaviour.
function openJob(event: MouseEvent, job: StatusFailedJob) {
  const id = jobId(job)
  if (!id || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
  event.preventDefault()
  emit('openJob', id)
}
</script>

<style scoped>
.activity {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.activity__header {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 10px;
}

.activity__title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
}

.activity__note,
.activity__empty {
  margin: 0;
  font-size: 13px;
  color: var(--color-muted);
}

.activity__error {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px 12px;
  font-size: 13px;
  color: var(--color-danger-strong);
}

.activity__warning {
  display: flex;
  align-items: flex-start;
  gap: 6px;
  margin: 0;
  padding: 6px 10px;
  border-radius: 6px;
  font-size: 13px;
  color: var(--color-warning-text);
  background: color-mix(in oklab, var(--color-warning) 14%, transparent);
}

.activity__warning-icon {
  flex: none;
  width: 16px;
  height: 16px;
  margin-top: 1px;
}

.activity__rows {
  display: grid;
  grid-template-columns: max-content minmax(0, 240px) 1fr;
  align-items: center;
  gap: 8px 14px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.activity__row {
  display: contents;
}

.activity__profile {
  font-size: 13px;
  font-weight: 600;
}

.activity__bars {
  display: grid;
  grid-template-columns: repeat(24, minmax(0, 1fr));
  align-items: end;
  gap: 2px;
  height: 22px;
}

.activity__bar {
  display: block;
  border-radius: 1px;
  background: var(--color-accent);
}

.activity__bar--zero {
  height: 2px;
  background: var(--color-border);
}

.activity__counts {
  font-size: 13px;
  color: var(--color-muted);
  font-variant-numeric: tabular-nums;
}

.activity__counts strong,
.activity__footer strong {
  color: var(--color-fg);
}

.activity__axis {
  display: flex;
  justify-content: space-between;
  margin-top: -4px;
  font-size: 11px;
  color: var(--color-muted);
}

.activity__footer {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 20px;
  padding-top: 8px;
  border-top: 1px solid var(--color-border);
  font-size: 13px;
}

@media (max-width: 640px) {
  /* One column: the name sits above its bars, so a long name can't narrow every row's bars (DEV-1481). */
  .activity__rows {
    grid-template-columns: minmax(0, 1fr);
    gap: 4px;
  }

  .activity__profile {
    overflow-wrap: anywhere;
  }

  .activity__counts {
    margin-bottom: 6px;
  }

  .activity__row--axis > span:empty {
    display: none;
  }

  .activity__footer {
    flex-direction: column;
  }
}
</style>
