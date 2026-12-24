<template>
  <UiCard class="queue-state" data-testid="agent-queue-state" aria-label="Why work waits">
    <p v-if="stall" class="queue-state__stall" role="alert" data-testid="agent-queue-stall" :title="stallTitle">
      <strong>{{ phone ? `Stalled ${stallFor}:` : `Queues stalled for ${stallFor}:` }}</strong>
      {{ phone ? `${stall.queued} wait, ${stall.running} run` : stallText }}
    </p>
    <details class="queue-state__details">
      <summary class="queue-state__line" data-testid="agent-queue-state-line">
        <h2 class="queue-state__title" aria-label="Why work waits">{{ phone ? 'Waits' : 'Why work waits' }}</h2>
        <span :class="workerClass" :title="phone ? workerText : undefined">{{ phone ? workerShort : workerText }}</span>
        <span
          v-if="slotsLine"
          class="queue-state__slots"
          data-testid="agent-queue-state-line-slots"
          :title="phone ? slotsLine : undefined"
          >{{ phone ? slotsShort : slotsLine }}</span
        >
        <span class="queue-state__reasons" :title="reasonsTitle">
          <span v-if="!reasons.length" class="queue-state__clear">{{
            phone ? 'Nothing waits' : 'Nothing holds work back'
          }}</span>
          <span
            v-for="reason in lineReasons"
            :key="reason.label"
            class="queue-state__reason"
            data-testid="agent-queue-state-reason"
            ><span class="queue-state__reason-label">{{ reason.label }}</span> <strong>{{ reason.count }}</strong></span
          >
        </span>
      </summary>
      <div class="queue-state__body">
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
          <ul v-if="itemsOf(folder).length" class="queue-state__items">
            <li
              v-for="item in itemsOf(folder)"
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
          <p v-else class="queue-state__clear">
            {{ items(folder).length ? 'Only the shared holds listed above.' : 'Nothing holds work back.' }}
          </p>
        </section>
        <RouterLink :to="QUEUE_LIMITS_LINK" class="queue-state__limits" data-testid="agent-queue-state-limits"
          >Change the queue limits</RouterLink
        >
      </div>
    </details>
  </UiCard>
</template>

<script setup lang="ts">
import { agentCapabilities, holdLabel } from './capabilities'
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import type {
  AgentFolderQueue,
  AgentProviderHold,
  AgentQueueOverview,
  AgentQueueStats,
  QueueStall,
  StatusMachine,
} from '../../api/agentTypes'
import { NARROW_QUERY } from '../../composables/useCompactLayout'
import { formatDateTime, formatRelativeTime } from '../../utils/date'
import MarkdownContent from '../../components/MarkdownContent.vue'
import { QUEUE_LIMITS_LINK } from './queueLimits'
import UiCard from '../../components/UiCard.vue'

// What `lotar agent queue` says about why work waits, one row per served
// folder (DEV-1326): the merged `queue` hides which folder a hold is in.
const props = defineProps<{
  queue: AgentQueueOverview
  stats: AgentQueueStats | null
  queues?: Record<string, AgentFolderQueue> | null
  stall?: QueueStall | null
  /** This machine's current reading (`/api/status` `machine`), as the Hosts card shows it (DEV-1513). */
  machine?: StatusMachine | null
}>()

// A stall `lotar serve` sees (DEV-1479): work that could start waits while too few jobs run.
const stallFor = computed(() => {
  const minutes = props.stall?.minutes ?? 0
  return minutes < 60 ? `${minutes} min` : `${Math.floor(minutes / 60)} h ${minutes % 60} min`
})
const stallText = computed(() => {
  const stall = props.stall
  if (!stall) return ''
  const waits = stall.waits
    .map((wait) => (wait.waits_for === 'starting' ? `${wait.count} starting` : `${wait.count} for ${wait.waits_for}`))
    .join(', ')
  const jobs = (count: number) => (count === 1 ? '1 job' : `${count} jobs`)
  return `${jobs(stall.queued)} could start, ${stall.running} running (fewer than ${stall.threshold})${waits ? `. Waiting: ${waits}` : ''}.`
})
const stallTitle = computed(() =>
  props.stall
    ? `Since ${formatDateTime(props.stall.since)}, last looked ${formatDateTime(props.stall.checked_at)}`
    : undefined,
)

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

// The closed line (DEV-1360): the worker's state and how many entries wait for each reason.
const workerText = computed(() => {
  const states = folders.value.map((folder) => folder.queue.worker_state)
  const distinct = [...new Set(states)]
  if (distinct.length === 1) return `Worker ${distinct[0]}`
  return `Workers: ${distinct.map((state) => `${states.filter((each) => each === state).length} ${state}`).join(', ')}`
})
// On a phone the closed line uses short words, so the worker, slots and reasons fit on it (390 px).
const phone = ref(false)
let phoneQuery: MediaQueryList | null = null
const onPhoneChange = (event: MediaQueryListEvent) => (phone.value = event.matches)
onMounted(() => {
  phoneQuery = typeof window.matchMedia === 'function' ? window.matchMedia(NARROW_QUERY) : null
  phone.value = phoneQuery?.matches ?? false
  phoneQuery?.addEventListener('change', onPhoneChange)
})
onBeforeUnmount(() => phoneQuery?.removeEventListener('change', onPhoneChange))
const workerShort = computed(() => {
  const states = [...new Set(folders.value.map((folder) => folder.queue.worker_state))]
  const short = states.length === 1 ? (states[0] ?? '') : states.join('/')
  return short.charAt(0).toUpperCase() + short.slice(1)
})
const workerClass = computed(() => {
  const states = folders.value.map((folder) => folder.queue.worker_state)
  const state = states.includes('stopped') ? 'stopped' : states.includes('active') ? 'active' : states[0]
  return `queue-state__worker queue-state__worker--${state}`
})

/** The first clause of a wait reason, without its markdown: "waiting for a free slot (…)" reads "Waiting for a free slot". */
function shortReason(text: string) {
  const plain = text.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/`/g, '')
  const first = (plain.split(/ \(|: |; |\. /)[0] ?? plain).trim()
  const short = first.length > 60 ? `${first.slice(0, 59)}…` : first
  return short.charAt(0).toUpperCase() + short.slice(1)
}

/** The few words of a reason a phone shows: "Provider hold" reads "Provider", "Waiting for the claude usage hold until …"
 * reads "Claude hold". */
function phoneReason(label: string) {
  const hold = agentCapabilities.value.holds.find((entry) => entry.label === label)
  if (hold) return hold.short_label
  const words = label
    .replace(/^waiting for (the |a |an |its )?/i, '')
    .split(/ until | since | to /)[0]
    ?.replace(/ usage hold$/, ' hold')
    .trim()
  const short = words || label
  return short.charAt(0).toUpperCase() + short.slice(1)
}

// Holds of this machine or a provider's account: every folder reports the same one, so it is listed once, in the
// first folder that has it (DEV-1576).
const SHARED_KINDS = ['provider', 'memory', 'memory-error', 'disk']
const sharedKey = (item: Item) => (item.kind === 'provider' ? `${item.key} ${item.text}` : item.key)
const folderItems = computed(() => {
  const lists = folders.value.map((folder) => ({ folder, items: items(folder) }))
  const shared = new Map<string, Item>()
  const count = new Map<string, number>()
  for (const item of lists.flatMap((list) => list.items)) {
    if (!SHARED_KINDS.includes(item.kind)) continue
    const key = sharedKey(item)
    count.set(key, (count.get(key) ?? 0) + 1)
    const first = shared.get(key)
    if (!first) shared.set(key, item)
    else if (item.since && first.since && Date.parse(item.since) < Date.parse(first.since)) first.since = item.since
  }
  return new Map(
    lists.map(({ folder, items }) => [
      folder.repo,
      items
        .filter((item) => !SHARED_KINDS.includes(item.kind) || shared.get(sharedKey(item)) === item)
        .map((item) => {
          const times = SHARED_KINDS.includes(item.kind) ? (count.get(sharedKey(item)) ?? 1) : 1
          return times > 1 ? { ...item, text: `${item.text} · in ${times} folders` } : item
        }),
    ]),
  )
})
const itemsOf = (folder: Folder) => folderItems.value.get(folder.repo) ?? []

const reasons = computed(() => {
  const counts = new Map<string, number>()
  const add = (label: string) => counts.set(label, (counts.get(label) ?? 0) + 1)
  for (const folder of folders.value) {
    for (const entry of folder.queue.pending) add(shortReason(entry.waits_for))
    for (const item of itemsOf(folder)) {
      // The queue's own reason is its first waiting entry's, counted above; a folder without waiting entries
      // still says why (a stopped worker, jobs `lotar serve` holds).
      if (item.kind === 'queue' || item.kind === 'worker') {
        if (!folder.queue.pending.length) add(shortReason(item.text))
      } else add(item.label)
    }
  }
  return [...counts].map(([label, count]) => ({ label, count }))
})
// The reasons the closed line shows: on a phone in short words, those that read the same counted together.
const lineReasons = computed(() => {
  if (!phone.value) return reasons.value
  const counts = new Map<string, number>()
  for (const reason of reasons.value) {
    const short = phoneReason(reason.label)
    counts.set(short, (counts.get(short) ?? 0) + reason.count)
  }
  return [...counts].map(([label, count]) => ({ label, count }))
})
const reasonsTitle = computed(
  () => reasons.value.map((reason) => `${reason.label} ${reason.count}`).join(' · ') || undefined,
)

// The jobs of every folder against the one global limit: "2 of 4 slots", "paused (max_parallel 0)", or the
// running count without a limit. Every folder reports the server's global limit, read once from its own
// folder, listed first (DEV-1508).
const slotsLine = computed(() => {
  const stats = folders.value.map((folder) => folder.stats).filter((each): each is AgentQueueStats => Boolean(each))
  if (!stats.length) return ''
  const running = stats.reduce((sum, each) => sum + each.running, 0)
  const max = folders.value[0]?.stats?.max_parallel
  if (max === null || max === undefined) return `${running} running`
  return max === 0 ? 'Paused (max_parallel 0)' : `${running} of ${max} slots`
})
const slotsShort = computed(() =>
  slotsLine.value.replace(/^(\d+) of (\d+) slots$/, '$1/$2').replace(' (max_parallel 0)', ''),
)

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

// The saved check updates only when a job is about to start, so on an idle queue it can say nothing while the
// current reading, which the Hosts card shows, is past a limit (DEV-1513): name what would hold the next job.
// Only the server's own folder reads this machine; a saved hold wins over the reading.
function readingItems({ repo, queue }: Folder): Item[] {
  const machine = props.machine
  if (!machine || repo !== '.') return []
  const list: Item[] = []
  const add = (kind: string, detail: string | undefined, id = kind) => {
    const text = `would hold the next job${detail ? `: ${detail}` : ''}`
    if (!list.some((item) => item.text === text)) {
      list.push({ key: `reading-${id}`, kind, label: holdLabel(kind), text })
    }
  }
  if (!queue.memory_hold) {
    if (machine.memory.holds) add('memory', machine.memory.detail)
    if (machine.load.holds) add('memory', machine.load.detail, 'load')
  }
  if (!queue.disk_hold && machine.disk.holds) add('disk', machine.disk.detail)
  return list
}

function items(folder: Folder): Item[] {
  const { queue } = folder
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
      label: holdLabel('memory'),
      text: queue.memory_hold.reason,
      since: queue.memory_hold.since,
    })
  }
  if (queue.memory_error) {
    list.push({
      key: 'memory-error',
      kind: 'memory-error',
      label: holdLabel('memory-error'),
      text: `${queue.memory_error}; the queue doesn't wait for memory or CPU`,
    })
  }
  if (queue.disk_hold) {
    list.push({
      key: 'disk',
      kind: 'disk',
      label: holdLabel('disk'),
      text: queue.disk_hold.reason,
      since: queue.disk_hold.since,
    })
  }
  const allowance = queue.load_allowance
  if (allowance?.overloaded_since) {
    list.push({
      key: 'load',
      kind: 'load',
      label: holdLabel('load'),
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
      label: holdLabel('provider'),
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
      label: holdLabel('pause'),
      text: `${what}${job}; one held job tries again ${formatRelativeTime(pause.next_try_at)}`,
      since: pause.since,
    })
  }
  for (const paused of queue.load_paused ?? []) {
    list.push({
      key: `load-paused:${paused.job_id}`,
      kind: 'load-paused',
      label: holdLabel('load-paused'),
      text: `${paused.ticket_id} by the load supervisor: ${paused.why}`,
      since: paused.since,
    })
  }
  if (queue.check_lock) {
    const next = queue.check_lock.next ? `; next in line: ${queue.check_lock.next}` : ''
    list.push({
      key: 'check-lock',
      kind: 'check-lock',
      label: holdLabel('check-lock'),
      text: `held by ${queue.check_lock.held_by}${next}`,
    })
  }
  list.push(...readingItems(folder))
  return list
}
</script>

<style scoped>
.queue-state {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.queue-state__stall {
  margin: 0;
  padding: 6px 10px;
  border-left: 3px solid var(--color-danger);
  border-radius: 4px;
  background: color-mix(in oklab, var(--color-danger) 12%, transparent);
  color: var(--color-fg);
  font-size: 13px;
}

.queue-state__stall strong {
  color: var(--color-danger);
}

.queue-state__title {
  display: inline;
  margin: 0;
  font-size: 15px;
  font-weight: 600;
  color: var(--color-fg);
}

.queue-state__line {
  display: flex;
  align-items: baseline;
  gap: 12px;
  min-width: 0;
  white-space: nowrap;
  font-size: 13px;
  color: var(--color-muted);
  cursor: pointer;
  list-style: none;
}

.queue-state__line::before {
  content: '▸';
  color: var(--color-muted);
}

.queue-state__details[open] > .queue-state__line::before {
  content: '▾';
}

.queue-state__line::-webkit-details-marker {
  display: none;
}

.queue-state__line > :not(.queue-state__reasons) {
  flex-shrink: 0;
}

/* One line at any width: where the reasons don't fit, their labels shorten with an ellipsis, never their counts;
   the tooltip and the details hold them in full. */
.queue-state__reasons {
  display: flex;
  flex: 1;
  align-items: baseline;
  min-width: 0;
  overflow: hidden;
}

/* Each label, count and separator is an item of the reasons' row, so a label can shrink to its first letter. */
.queue-state__reason {
  display: contents;
}

.queue-state__reason + .queue-state__reason::before {
  content: '·';
  margin: 0 0.5em;
}

.queue-state__reasons > .queue-state__clear {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}

.queue-state__reason-label {
  flex: 0 1 auto;
  min-width: 1.2em;
  overflow: hidden;
  text-overflow: ellipsis;
}

.queue-state__reason strong {
  flex-shrink: 0;
  margin-left: 0.3em;
}

@media (max-width: 640px) {
  .queue-state__line {
    gap: 6px;
    font-size: 12px;
  }

  .queue-state__title {
    font-size: 14px;
  }

  /* The bold counts part the reasons; the narrow gap and labels leave room for seven reasons at 390 px. */
  .queue-state__reason + .queue-state__reason::before {
    content: '';
    margin: 0 0 0 0.35em;
  }

  .queue-state__reason-label {
    min-width: 1em;
  }
}

.queue-state__reason strong {
  color: var(--color-fg);
}

.queue-state__body {
  display: flex;
  flex-direction: column;
  gap: 10px;
  margin-top: 10px;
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
