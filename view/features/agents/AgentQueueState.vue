<template>
  <div class="queue-state" data-testid="agent-queue-state">
    <div class="queue-state__line" data-testid="agent-queue-state-line">
      <span :class="workerClass">{{ workerText }}</span>
      <span v-if="slots" class="queue-state__slots" data-testid="agent-queue-state-line-slots">{{ slots }}</span>
      <span class="queue-state__reasons">
        <span v-if="!reasons.length" class="queue-state__clear">Nothing holds work back</span>
        <span
          v-for="reason in reasons"
          :key="reason.label"
          class="queue-state__reason"
          data-testid="agent-queue-state-reason"
          ><span class="queue-state__reason-label">{{ reason.label }}</span
          >&nbsp;<strong>{{ reason.count }}</strong></span
        >
      </span>
    </div>
    <section
      v-for="{ folder, items, sharedOnly } in lists"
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
        <span data-testid="agent-queue-state-slots">{{ folderSlots(folder) }}</span>
      </div>
      <ul v-if="items.length" class="queue-state__items">
        <li
          v-for="item in items"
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
        {{ sharedOnly ? 'Only the shared holds listed above.' : 'Nothing holds work back.' }}
      </p>
    </section>
    <RouterLink :to="QUEUE_LIMITS_LINK" class="queue-state__limits" data-testid="agent-queue-state-limits"
      >Change the queue limits</RouterLink
    >
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { formatDateTime, formatRelativeTime } from '../../utils/date'
import MarkdownContent from '../../components/MarkdownContent.vue'
import { QUEUE_LIMITS_LINK } from './queueLimits'
import { folderItems, queueFolders, slotsText, waitReasons, type QueueFolder, type QueueReading } from './queueState'

// "Why work waits": what `lotar agent queue` says about it, one row per served folder (DEV-1326).
const props = defineProps<QueueReading>()

const folders = computed(() => queueFolders(props))
const lists = computed(() => folderItems(folders.value, props.machine))
const reasons = computed(() => waitReasons(lists.value))
const slots = computed(() => slotsText(folders.value))

// The first line (DEV-1360): the worker's state and how many entries wait for each reason.
const workerText = computed(() => {
  const states = folders.value.map((folder) => folder.queue.worker_state)
  const distinct = [...new Set(states)]
  if (distinct.length === 1) return `Worker ${distinct[0]}`
  return `Workers: ${distinct.map((state) => `${states.filter((each) => each === state).length} ${state}`).join(', ')}`
})
const workerClass = computed(() => {
  const states = folders.value.map((folder) => folder.queue.worker_state)
  const state = states.includes('stopped') ? 'stopped' : states.includes('active') ? 'active' : states[0]
  return `queue-state__worker queue-state__worker--${state}`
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

function folderSlots({ queue, stats }: QueueFolder) {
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
</script>

<style scoped>
.queue-state {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.queue-state__line {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 2px 12px;
  font-size: 13px;
  color: var(--color-muted);
}

/* A line breaks after the dot, at the space, never between a label and its count (the no-break space, DEV-1801). */
.queue-state__reason + .queue-state__reason::before {
  content: '· ';
  margin: 0 0.25em 0 0.5em;
}

.queue-state__reason strong {
  color: var(--color-fg);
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
  color: var(--color-danger-strong);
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
