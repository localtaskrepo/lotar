<template>
  <AgentCard
    title="Queue"
    :note="loaded ? `${count} waiting${count ? ' · next to start' : ''}` : ''"
    what="the queue"
    :loaded="loaded"
    :loading="loading"
    :error="error"
    data-testid="agent-queue"
    @retry="emit('retry')"
  >
    <template v-if="loaded && total" #action>
      <button
        type="button"
        class="agent-link"
        data-testid="agent-queue-toggle"
        :aria-expanded="open"
        :aria-controls="listId"
        @click="emit('toggle')"
      >
        {{ open ? 'Show less' : total > SHOWN ? `Show all ${total}` : 'Show details' }}
      </button>
    </template>
    <div v-if="moveError" class="queue-error" role="alert">{{ moveError }}</div>
    <p v-if="!total" class="queue-empty">Nothing waits.</p>
    <div v-else :id="listId">
      <ol v-if="shown.length" class="queue-list">
        <li
          v-for="(entry, index) in shown"
          :key="queueKey(entry)"
          class="queue-row"
          :class="{ 'queue-row--full': open }"
          data-testid="agent-queue-entry"
          :data-ticket-id="entry.ticket_id"
        >
          <span class="queue-row__place">{{ index + 1 }}</span>
          <button
            class="queue-row__id"
            type="button"
            :aria-label="`Open ${entry.ticket_id}`"
            @click="emit('openTask', entry.ticket_id)"
          >
            {{ entry.ticket_id }}
          </button>
          <span class="queue-row__title">{{ titles[entry.ticket_id]?.title }}</span>
          <template v-if="open">
            <div v-if="!entry.starting" class="queue-row__actions" role="group" :aria-label="`Move ${entry.ticket_id}`">
              <UiButton
                v-for="action in moveActions"
                :key="action.to"
                type="button"
                variant="ghost"
                icon-only
                :aria-label="`${action.label}: ${entry.ticket_id}`"
                :title="action.label"
                :disabled="moving !== null || !canMove(index, action.to)"
                :data-testid="`agent-queue-move-${action.to}`"
                @click="move(entry, action.to)"
              >
                <IconGlyph :name="action.icon" />
              </UiButton>
            </div>
            <div class="queue-row__more">
              <span class="queue-kind" :class="{ 'queue-kind--first': firstKinds.has(entry.kind) }">{{
                entry.kind
              }}</span>
              <span class="queue-row__priority">{{ entry.priority || 'No priority' }}</span>
              <span>{{ entry.agent ? `@${entry.agent}` : entry.runner }}</span>
              <span :title="formatDateTime(entry.queued_at)"
                >Queued {{ formatRelativeTime(entry.queued_at, { now }) }}</span
              >
              <span
                v-if="entry.pinned && !entry.starting"
                class="queue-row__kept"
                title="Moved here, or a paused job's retry: new entries don't push it down"
                >Kept in place</span
              >
            </div>
            <div class="queue-row__waits">
              <MarkdownContent
                :source="entry.waits_for.charAt(0).toUpperCase() + entry.waits_for.slice(1)"
                :file-project="projectOf(entry.ticket_id)"
              />
            </div>
          </template>
          <span v-else class="queue-row__waits queue-row__waits--short" :title="plainReason(entry.waits_for)">{{
            plainReason(entry.waits_for)
          }}</span>
        </li>
      </ol>
      <ul v-if="shownJobs.length" class="queue-list">
        <li v-for="job in shownJobs" :key="job.id">
          <button
            type="button"
            class="queue-row queue-row--job"
            :class="{ 'queue-row--selected': job.id === selectedId }"
            data-testid="agent-queued-job"
            :data-job-id="job.id"
            @click="emit('select', job)"
          >
            <span class="queue-row__place"></span>
            <span class="queue-row__id">{{ job.ticket_id }}</span>
            <span class="queue-row__title">{{ titles[job.ticket_id]?.title }}</span>
            <span class="queue-row__waits queue-row__waits--short"
              >Queued in this server {{ formatRelativeTime(job.created_at, { now }) }}</span
            >
          </button>
        </li>
      </ul>
    </div>
  </AgentCard>
</template>

<script setup lang="ts">
import { computed, ref, useId } from 'vue'
import { api } from '../../api/client'
import type { AgentJob, AgentQueuedTicket, AgentQueueMove, AgentQueueOverview } from '../../api/agentTypes'
import IconGlyph from '../../components/IconGlyph.vue'
import MarkdownContent from '../../components/MarkdownContent.vue'
import UiButton from '../../components/UiButton.vue'
import { formatDateTime, formatRelativeTime } from '../../utils/date'
import { errorText } from '../../utils/errors'
import { projectOf } from '../../utils/text'
import AgentCard from './AgentCard.vue'
import { agentCapabilities } from './capabilities'
import { plainReason } from './queueState'

/** What waits, in start order: the next few entries, or with `open` every one with its move buttons. */
const props = defineProps<{
  queue: AgentQueueOverview | null
  /** Jobs this server queued itself. */
  jobs: AgentJob[]
  /** The server's own count of what waits. */
  count: number
  titles: Record<string, { title: string }>
  open: boolean
  selectedId: string | null
  /** The page's clock: keeps the ages current. */
  now: number
  loaded: boolean
  loading: boolean
  error: string
}>()
const emit = defineEmits<{
  retry: []
  toggle: []
  openTask: [id: string]
  select: [job: AgentJob]
  moved: [queue: AgentQueueOverview]
}>()

const SHOWN = 4
const listId = useId()
const pending = computed(() => props.queue?.pending ?? [])
const total = computed(() => pending.value.length + props.jobs.length)
const shown = computed(() => (props.open ? pending.value : pending.value.slice(0, SHOWN)))
const shownJobs = computed(() =>
  props.open ? props.jobs : props.jobs.slice(0, Math.max(0, SHOWN - pending.value.length)),
)

// Moving a waiting entry (DEV-786): entries being started sit first and can't move.
/** The entry being moved: the page doesn't read the queue again meanwhile. */
const moving = defineModel<string | null>('moving', { required: true })
const moveError = ref('')
const moveActions = [
  { to: 'first', label: 'Move to the top', icon: 'chevrons-up' },
  { to: 'up', label: 'Move up', icon: 'chevron-up' },
  { to: 'down', label: 'Move down', icon: 'chevron-down' },
  { to: 'last', label: 'Move to the bottom', icon: 'chevrons-down' },
] as const

const queueKey = (entry: AgentQueuedTicket) => `${entry.ticket_id}:${entry.agent}:${entry.runner ?? ''}`

// Kinds the queue starts ahead of others stand out.
const firstKinds = computed(
  () => new Set(agentCapabilities.value.kinds.filter((kind) => kind.starts_first).map((kind) => kind.name)),
)

function canMove(index: number, to: AgentQueueMove) {
  const first = pending.value.findIndex((entry) => !entry.starting)
  return to === 'first' || to === 'up' ? index > first : index < pending.value.length - 1
}

async function move(entry: AgentQueuedTicket, to: AgentQueueMove) {
  moving.value = queueKey(entry)
  try {
    const response = await api.moveAgentQueueEntry({ ticket_id: entry.ticket_id, agent: entry.agent || null, to })
    emit('moved', response.queue)
    moveError.value = ''
  } catch (err) {
    moveError.value = `Couldn't move ${entry.ticket_id}: ${errorText(err)}`
  } finally {
    moving.value = null
  }
}
</script>

<style scoped src="./agentLink.css"></style>
<style scoped>
.queue-empty {
  margin: 0;
  color: var(--color-muted);
}

.queue-error {
  color: var(--color-danger-strong);
}

.queue-list {
  margin: 0;
  padding: 0;
  list-style: none;
}

.queue-row {
  display: grid;
  grid-template-columns: 18px 76px minmax(0, 1fr) minmax(0, 200px);
  align-items: baseline;
  gap: 2px 10px;
  width: 100%;
  padding: 5px 0;
  border: 0;
  border-top: 1px solid var(--color-border);
  background: none;
  color: var(--color-fg);
  font: inherit;
  text-align: left;
}

.queue-row--full {
  grid-template-columns: 26px 76px minmax(0, 1fr) max-content;
}

.queue-row--job {
  cursor: pointer;
}

.queue-row--job:hover {
  background: var(--color-surface);
}

.queue-row--selected {
  background: color-mix(in oklab, var(--color-accent) 12%, transparent);
}

.queue-row__place {
  font-size: 12px;
  font-variant-numeric: tabular-nums;
  color: var(--color-muted);
}

.queue-row__id {
  padding: 0;
  border: 0;
  background: none;
  color: var(--color-fg);
  font: inherit;
  font-size: 12.5px;
  font-weight: 600;
  text-align: left;
  overflow-wrap: anywhere;
  cursor: pointer;
}

.queue-row__id:hover {
  text-decoration: underline;
}

.queue-row__id:focus-visible,
.queue-row--job:focus-visible {
  outline: none;
  border-radius: var(--radius-sm);
  box-shadow: var(--focus-ring);
}

.queue-row__title {
  overflow-wrap: anywhere;
}

.queue-row__more,
.queue-row__waits {
  font-size: 12px;
  color: var(--color-muted);
}

.queue-row__more {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 2px 10px;
}

.queue-row__waits {
  overflow-wrap: anywhere;
}

.queue-row__waits--short {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* The title's line holds the move buttons at its end; what else is known sits below, under the title. */
.queue-row--full > .queue-row__more,
.queue-row--full > .queue-row__waits {
  grid-column: 3 / -1;
}

.queue-row__actions {
  display: flex;
  gap: 2px;
  align-self: center;
}

.queue-kind {
  font-weight: 600;
}

.queue-kind--first {
  color: var(--color-accent-strong);
}

.queue-row__priority {
  color: var(--color-fg);
}

.queue-row__kept {
  font-weight: 600;
  color: var(--color-warning-strong);
}

@container agents (max-width: 560px) {
  .queue-row,
  .queue-row--full {
    grid-template-columns: 22px 74px minmax(0, 1fr);
  }

  .queue-row__waits--short,
  .queue-row--full > .queue-row__more,
  .queue-row--full > .queue-row__waits,
  .queue-row__actions {
    grid-column: 2 / -1;
  }

  .queue-row__actions {
    order: 1;
    justify-self: start;
  }
}
</style>
