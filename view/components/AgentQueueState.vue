<template>
  <UiCard class="queue-state" data-testid="agent-queue-state" aria-label="Why work waits">
    <h2 class="queue-state__title">Why work waits</h2>
    <section
      v-for="folder in folders"
      :key="folder.repo"
      class="queue-state__folder"
      data-testid="agent-queue-state-folder"
      :data-repo="folder.repo"
      :aria-label="folders.length > 1 ? folderName(folder.repo) : undefined"
    >
      <div class="queue-state__summary">
        <strong v-if="folders.length > 1" class="queue-state__repo">{{ folderName(folder.repo) }}</strong>
        <span :class="`queue-state__worker queue-state__worker--${folder.queue.worker_state}`">
          Worker {{ folder.queue.worker_state }}
        </span>
        <span data-testid="agent-queue-state-slots">{{ slotsText(folder) }}</span>
      </div>
      <ul v-if="items(folder).length" class="queue-state__items">
        <li
          v-for="item in items(folder)"
          :key="item.key"
          class="queue-state__item"
          :class="`queue-state__item--${item.kind}`"
          :data-testid="item.kind === 'provider' ? 'agent-provider-hold' : 'agent-queue-state-item'"
          :data-kind="item.kind"
        >
          <span class="queue-state__label">{{ item.label }}</span>{{ ' ' }}
          <MarkdownContent v-if="item.markdown" class="queue-state__text" :source="item.text" />
          <span v-else class="queue-state__text">{{ item.text }}</span>{{ item.since ? ' ' : '' }}
          <span v-if="item.since" class="queue-state__since">
            since <time :datetime="item.since" :title="formatDateTime(item.since)">{{ relative(item.since) }}</time>
          </span>
        </li>
      </ul>
      <p v-else class="queue-state__clear">Nothing holds work back.</p>
    </section>
  </UiCard>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import type { AgentFolderQueue, AgentProviderHold, AgentQueueOverview, AgentQueueStats } from '../api/types'
import { formatDateTime, formatRelativeTime } from '../utils/date'
import MarkdownContent from './MarkdownContent.vue'
import UiCard from './UiCard.vue'

// What `lotar agent queue` says about why work waits, one row per served
// folder (DEV-1326): the merged `queue` hides which folder a hold is in.
const props = defineProps<{
  queue: AgentQueueOverview
  stats: AgentQueueStats | null
  queues?: Record<string, AgentFolderQueue> | null
}>()

interface Folder {
  repo: string
  queue: AgentQueueOverview
  stats: AgentQueueStats | null
}

interface Item {
  key: string
  kind: string
  label: string
  text: string
  since?: string
  markdown?: boolean
}

const folders = computed<Folder[]>(() => {
  const entries = Object.entries(props.queues ?? {})
  if (!entries.length) return [{ repo: '.', queue: props.queue, stats: props.stats }]
  // The server's own folder first: it alone reads the machine's load supervisor and check lock.
  return entries
    .map(([repo, folder]) => ({ repo, queue: folder.queue, stats: folder.queue_stats }))
    .sort((a, b) => (a.repo === '.' ? -1 : b.repo === '.' ? 1 : a.repo.localeCompare(b.repo)))
})

const folderName = (repo: string) => (repo === '.' ? 'This folder' : repo)

// Relative times go stale while the page stays open.
const now = ref(Date.now())
let clock: ReturnType<typeof setInterval> | null = null
onMounted(() => {
  clock = setInterval(() => (now.value = Date.now()), 30_000)
})
onBeforeUnmount(() => {
  if (clock) clearInterval(clock)
})
const relative = (value: string) => {
  void now.value
  return formatRelativeTime(value)
}

function slotsText({ queue, stats }: Folder) {
  const parts: string[] = []
  if (stats) {
    const max = stats.max_parallel
    parts.push(
      max === null || max === undefined
        ? `${stats.running} running, no max_parallel`
        : max === 0
          ? `${stats.running} running, max_parallel 0 (paused)`
          : `${stats.running} of max_parallel ${max} running`,
    )
  }
  if (queue.load_allowance) parts.push(`the load supervisor allows ${queue.load_allowance.jobs} now`)
  return parts.join(' · ')
}

// A hold's reason, unless it is the default the queue names when none was given.
function holdReason(hold: AgentProviderHold) {
  const fallback = hold.function ? `${hold.provider} ${hold.function} quota hold` : `${hold.provider} usage hold`
  return hold.reason && hold.reason !== fallback ? hold.reason : ''
}

const PAUSES: Record<string, string> = {
  signing: 'commit signing fails',
  disk: 'the disk is full',
  auth: 'login fails',
}

function items({ queue }: Folder): Item[] {
  const list: Item[] = []
  // The reason `lotar agent queue` prints as `Queue: …` (DEV-1328). With a
  // worker running it names the first of: a pause, the memory or disk gate,
  // a usage limit, a full slot, the tickets' running jobs, jobs `lotar serve`
  // holds; the items below already show the first three.
  const covered =
    queue.worker_state !== 'stopped' &&
    (Boolean(queue.memory_hold || queue.disk_hold) || (queue.pauses ?? []).some((pause) => pause.reason !== 'usage'))
  if (queue.reason && !covered) {
    const stopped = queue.worker_state === 'stopped'
    list.push({
      key: 'reason',
      kind: stopped ? 'worker' : 'queue',
      label: stopped ? 'Worker' : 'Queue',
      text: queue.reason,
      markdown: true,
    })
  }
  if (queue.memory_hold) {
    list.push({
      key: 'memory',
      kind: 'memory',
      label: 'Memory gate',
      text: queue.memory_hold.reason,
      since: queue.memory_hold.since,
    })
  }
  if (queue.memory_error) {
    list.push({
      key: 'memory-error',
      kind: 'memory-error',
      label: 'Memory reading failed',
      text: `${queue.memory_error}; the queue doesn't wait for memory or CPU`,
    })
  }
  if (queue.disk_hold) {
    list.push({
      key: 'disk',
      kind: 'disk',
      label: 'Disk gate',
      text: queue.disk_hold.reason,
      since: queue.disk_hold.since,
    })
  }
  const allowance = queue.load_allowance
  if (allowance?.overloaded_since) {
    list.push({
      key: 'load',
      kind: 'load',
      label: 'Load supervisor',
      text: allowance.why,
      since: allowance.overloaded_since,
    })
  }
  for (const hold of queue.provider_holds ?? []) {
    const what = hold.function ? `${hold.provider} jobs of quota function ${hold.function}` : `${hold.provider} usage`
    const reason = holdReason(hold)
    list.push({
      key: `provider:${hold.provider}:${hold.function ?? ''}`,
      kind: 'provider',
      label: 'Provider hold',
      text: `${what} held until ${formatDateTime(hold.until)}${reason ? ` · ${reason}` : ''}`,
      since: hold.since,
    })
  }
  // Usage pauses are the provider holds above.
  for (const pause of (queue.pauses ?? []).filter((pause) => pause.reason !== 'usage')) {
    const what = pause.reason === 'auth' ? `the ${pause.provider ?? 'provider'} login fails` : PAUSES[pause.reason]
    const job = pause.ticket_id ? ` (${pause.ticket_id}: ${pause.message})` : pause.message ? ` (${pause.message})` : ''
    list.push({
      key: `pause:${pause.reason}:${pause.provider ?? ''}`,
      kind: 'pause',
      label: 'Queue paused',
      text: `${what}${job}; one held job tries again ${formatRelativeTime(pause.next_try_at)}`,
      since: pause.since,
    })
  }
  for (const paused of queue.load_paused ?? []) {
    list.push({
      key: `load-paused:${paused.job_id}`,
      kind: 'load-paused',
      label: 'Job paused',
      text: `${paused.ticket_id} by the load supervisor: ${paused.why}`,
      since: paused.since,
    })
  }
  if (queue.check_lock) {
    const next = queue.check_lock.next ? `; next in line: ${queue.check_lock.next}` : ''
    list.push({
      key: 'check-lock',
      kind: 'check-lock',
      label: 'Check lock',
      text: `held by ${queue.check_lock.held_by}${next}`,
    })
  }
  return list
}
</script>

<style scoped>
.queue-state {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.queue-state__title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
}

.queue-state__folder {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.queue-state__folder + .queue-state__folder {
  padding-top: 10px;
  border-top: 1px solid var(--color-border);
}

.queue-state__summary {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 12px;
  font-size: 13px;
  color: var(--color-muted);
}

.queue-state__repo {
  color: var(--color-fg);
}

.queue-state__worker--active {
  color: var(--color-success);
}

.queue-state__worker--stopped {
  color: var(--color-danger);
}

.queue-state__items {
  display: grid;
  gap: 4px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.queue-state__item {
  display: flex;
  flex-wrap: wrap;
  gap: 2px 8px;
  font-size: 13px;
  overflow-wrap: anywhere;
}

.queue-state__label {
  font-weight: 600;
}

.queue-state__since,
.queue-state__clear {
  color: var(--color-muted);
}

.queue-state__text :deep(p) {
  margin: 0;
}

.queue-state__clear {
  margin: 0;
  font-size: 13px;
}
</style>
