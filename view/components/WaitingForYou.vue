<template>
  <!-- DEV-1480: the tickets that wait for the signed-in person (in a status
       issue.waiting_states lists, assigned to them, every project), next to
       "+ Task" in every layout. Not shown while no waiting status is configured. -->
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
import type { WaitingForYouEvent } from '../api/types'
import { useActiveFilterBar } from '../composables/useFilterCommands'
import { useSse } from '../composables/useSse'
import IconGlyph from './IconGlyph.vue'

const route = useRoute()
const router = useRouter()
const filterBar = useActiveFilterBar()
/**
 * The event stream sends the count and the configured waiting statuses when
 * it opens and when they change, so the badge asks for nothing.
 */
const waiting = ref<Waiting>(last)
/** The all-projects board with the counted tickets. */
const filters = computed(() => ({ assignee: '@me', status: waiting.value.statuses.join(',') }))
const board = computed(() => `/boards?${new URLSearchParams(filters.value).toString()}`)
const label = computed(() => {
  const count = waiting.value.count
  if (count === 0) return 'Waiting for you: none'
  return `Waiting for you: ${count} ${count === 1 ? 'ticket' : 'tickets'}`
})

let stream: ReturnType<typeof useSse> | null = null

function onWaiting(event: MessageEvent) {
  try {
    const data = JSON.parse(String(event.data)) as Partial<WaitingForYouEvent>
    if (typeof data.count !== 'number' || !Array.isArray(data.statuses)) return
    last = { count: data.count, statuses: data.statuses.filter((status) => typeof status === 'string') }
    waiting.value = last
  } catch {
    // A malformed event keeps the last count.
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
    void router.push(board.value)
    return
  }
  bar.clear()
  await nextTick()
  bar.setProject('')
  bar.apply(filters.value)
}

onMounted(() => {
  if (typeof EventSource === 'undefined') return
  stream = useSse('/api/events')
  stream.on('waiting_for_you', onWaiting)
})

onBeforeUnmount(() => stream?.close())
</script>

<script lang="ts">
interface Waiting {
  count: number
  statuses: string[]
}

/** The stream sends the count once per connection: a badge mounted later (another layout) starts from it. */
let last: Waiting = { count: 0, statuses: [] }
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
