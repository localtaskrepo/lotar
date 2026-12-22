<template>
  <!-- DEV-1480: the tickets that wait for the signed-in person (in a status
       issue.waiting_states lists, assigned to them, every project), next to
       "+ Task" in every layout. Not shown while no waiting status is configured.
       DEV-1487: the statuses kept from the last visit place it at once; the
       event stream fills in the count, a REST read when it fails or is slow. -->
  <a
    v-if="waiting.statuses.length"
    class="btn ghost icon-only waiting-for-you"
    data-testid="waiting-for-you"
    :href="board"
    :aria-label="label"
    :title="label"
    @click.prevent="void open()"
  >
    <IconGlyph name="help" />
    <span v-if="waiting.count" class="waiting-for-you__count" aria-hidden="true">{{
      waiting.count > 99 ? '99+' : waiting.count
    }}</span>
  </a>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api } from '../api/client'
import type { WaitingForYouEvent } from '../api/types'
import { useActiveFilterBar } from '../composables/useFilterCommands'
import { useSse } from '../composables/useSse'
import { eventJson } from '../utils/sseJson'
import { storageGetJson, storageSetJson } from '../utils/storage'
import IconGlyph from './IconGlyph.vue'

const route = useRoute()
const router = useRouter()
const filterBar = useActiveFilterBar()
/**
 * The event stream sends the count and the configured waiting statuses when
 * it opens and when they change; a REST read covers a stream that is slow or
 * down (DEV-1487).
 */
const waiting = ref<Waiting>(last)
/**
 * The all-projects board with the counted tickets: `has:waiting` applies each
 * project's own waiting statuses, as the count does (DEV-1488).
 */
const filters = { assignee: '@me', has: 'waiting' }
const board = `/boards?${new URLSearchParams(filters).toString()}`
const label = computed(() => {
  const count = waiting.value.count
  if (count === null) return 'Waiting for you'
  if (count === 0) return 'Waiting for you: none'
  return `Waiting for you: ${count} ${count === 1 ? 'ticket' : 'tickets'}`
})

let stream: ReturnType<typeof useSse> | null = null

function take(data: Partial<WaitingForYouEvent>) {
  if (typeof data.count !== 'number' || !Array.isArray(data.statuses)) return
  last = { count: data.count, statuses: data.statuses.filter((status) => typeof status === 'string') }
  storageSetJson(STORAGE_KEY, last.statuses)
  waiting.value = last
}

function onWaiting(event: MessageEvent) {
  streamed = true
  const data = eventJson<WaitingForYouEvent>(event)
  if (data) take(data)
  // A malformed event keeps the last count.
}

/**
 * The stream failed or is slow: read the count once, unless the stream
 * answers first. A failed read tries again at the stream's next error.
 */
async function read() {
  if (streamed || reading) return
  reading = true
  try {
    const data = await api.waitingForYou()
    if (!streamed) take(data)
  } catch {
    reading = false
  }
}

/**
 * The open board keeps its filter when only the URL changes: set it there, as
 * the command palette does. The bar takes the cleared filter back a tick
 * later, so the new one goes in after that.
 */
async function open() {
  const bar = filterBar.value
  if (route.path !== '/boards' || !bar) {
    void router.push(board)
    return
  }
  bar.clear()
  await nextTick()
  bar.setProject('')
  bar.apply(filters)
}

let slow: ReturnType<typeof setTimeout> | undefined
const readNow = () => void read()

onMounted(() => {
  if (typeof EventSource === 'undefined') {
    readNow()
    return
  }
  stream = useSse('/api/events')
  stream.on('waiting_for_you', onWaiting)
  stream.on('error', readNow)
  slow = setTimeout(readNow, SLOW_STREAM_MS)
})

onBeforeUnmount(() => {
  clearTimeout(slow)
  stream?.close()
})
</script>

<script lang="ts">
interface Waiting {
  /** null until the read or the stream sends one: no number. */
  count: number | null
  statuses: string[]
}

/** The statuses of the last count, kept for the next page load (DEV-1487). */
const STORAGE_KEY = 'lotar.waitingForYou.statuses'

function keptStatuses(): string[] {
  const kept = storageGetJson(STORAGE_KEY)
  return Array.isArray(kept) ? kept.filter((status): status is string => typeof status === 'string') : []
}

/** The stream sends the count once per connection: a badge mounted later (another layout) starts from it. */
let last: Waiting = { count: null, statuses: keptStatuses() }
/** Whether the stream has sent a count: it is newer than any read. */
let streamed = false
/** Whether a read runs or has answered: one per page. */
let reading = false
/** A stream that sends no count this long is read around (DEV-1487). */
const SLOW_STREAM_MS = 3000
</script>

<style scoped>
.waiting-for-you {
  position: relative;
  text-decoration: none;
}

/* A count, not a status: the label says what it counts. */
.waiting-for-you__count {
  position: absolute;
  top: -2px;
  right: -4px;
  min-width: 1.1rem;
  height: 1.1rem;
  padding: 0 0.3rem;
  box-sizing: border-box;
  border-radius: 999px;
  background: var(--color-accent);
  color: var(--color-accent-contrast);
  font-size: 0.68rem;
  font-weight: 700;
  line-height: 1.1rem;
  text-align: center;
  pointer-events: none;
}
</style>
