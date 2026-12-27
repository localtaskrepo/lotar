<template>
  <div class="timeline__job" data-testid="timeline-job">
    <div class="timeline__job-line">
      <span class="timeline__status" :class="`timeline__status--${job.status}`">{{ job.status }}</span>
      <span class="timeline__job-settings">{{ settings }}</span>
      <span v-if="jobDuration(job, now)" class="timeline__job-detail">{{ jobDuration(job, now) }}</span>
      <span
        v-if="job.usage?.cost_usd != null"
        class="timeline__job-detail"
        :title="usageDetail(job.usage) || undefined"
        >{{ formatCost(job.usage.cost_usd) }}</span
      >
    </div>
    <MarkdownContent
      v-if="(job.summary || job.last_message) && !open"
      class="timeline__text--clamped"
      :source="job.summary || job.last_message || ''"
      task-references
    />
    <button type="button" class="timeline__toggle" :aria-expanded="open" @click="toggle">
      {{ open ? 'Hide thread' : 'Show thread' }}
    </button>
    <div v-if="open" class="timeline__thread">
      <UiLoader v-if="loading" size="sm">Loading thread…</UiLoader>
      <p v-else-if="error" class="error">{{ error }}</p>
      <p v-else-if="!thread.length" class="muted">The thread is empty.</p>
      <AgentJobLog
        v-else
        v-model:instructions-open="instructionsOpen"
        :entries="thread"
        :job="job"
        instructions
        viewer="task"
      />
      <AgentRunInputs v-if="loading || error || !thread.length" v-model:open="instructionsOpen" :job-id="job.id" />
      <AgentJobTranscript v-if="job.runner !== 'command'" :job-id="job.id" />
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { api } from '../../api/client'
import type { AgentJobLogEntry } from '../../api/agentTypes'
import type { TaskTimelineEntry } from '../../api/types'
import MarkdownContent from '../../components/MarkdownContent.vue'
import UiLoader from '../../components/UiLoader.vue'
import { errorText } from '../../utils/errors'
import AgentJobLog from './AgentJobLog.vue'
import AgentJobTranscript from './AgentJobTranscript.vue'
import { formatCost, jobDuration, runSettings, usageDetail } from './agentJobs'
import AgentRunInputs from './AgentRunInputs.vue'
import { useAgentJobsFeed } from './useAgentJobsFeed'

/** An agent run in a task's timeline; its thread loads when opened and follows a running job's events. */
const props = defineProps<{ entry: Extract<TaskTimelineEntry, { kind: 'job' }> }>()

const job = computed(() => props.entry.job)
const settings = computed(() =>
  [job.value.runner, runSettings(job.value.model, job.value.effort)].filter(Boolean).join(' · '),
)

const open = ref(false)
// The Instructions panel, shared by the button shown while the thread loads and the log's own.
const instructionsOpen = ref(false)
const thread = ref<AgentJobLogEntry[]>([])
const loading = ref(false)
const error = ref('')
let stopFeed: (() => void) | null = null

function merge(incoming: AgentJobLogEntry[]) {
  const bySequence = new Map(thread.value.map((entry) => [entry.sequence, entry]))
  for (const entry of incoming) bySequence.set(entry.sequence, entry)
  thread.value = [...bySequence.values()].sort((a, b) => a.sequence - b.sequence)
}

function follow() {
  stopFeed = useAgentJobsFeed({
    onJob: (kind, { id, sequence, at, message = null, tool = null, plan = null, transcript = null }) => {
      if (id !== job.value.id || typeof sequence !== 'number' || !at) return
      merge([{ kind, sequence, at, message, tool, plan, transcript }])
    },
  })
}

async function toggle() {
  open.value = !open.value
  if (!open.value) {
    stopFeed?.()
    return
  }
  follow()
  loading.value = true
  try {
    merge((await api.getAgentJobLogs(job.value.id)).events)
    error.value = ''
  } catch (err) {
    error.value = errorText(err)
  } finally {
    loading.value = false
  }
}

const now = ref(Date.now())
let clock: ReturnType<typeof setInterval> | null = null
function stopClock() {
  if (clock) clearInterval(clock)
  clock = null
}
watch(
  () => job.value.status === 'running',
  (running) => {
    stopClock()
    if (running) clock = setInterval(() => (now.value = Date.now()), 1000)
  },
  { immediate: true },
)

onBeforeUnmount(() => {
  stopFeed?.()
  stopClock()
})
</script>

<style scoped>
.timeline__text--clamped {
  font-size: var(--text-sm, 0.875rem);
  overflow-wrap: anywhere;
  display: -webkit-box;
  -webkit-line-clamp: 4;
  line-clamp: 4;
  -webkit-box-orient: vertical;
  overflow: hidden;
}

.timeline__job {
  min-width: 0;
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: var(--space-1, 0.25rem);
}

.timeline__job-line {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2, 0.5rem);
  align-items: baseline;
  font-size: var(--text-sm, 0.875rem);
}

.timeline__job-settings,
.timeline__job-detail {
  color: var(--color-muted);
}

.timeline__status {
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
  padding: 0 var(--space-2, 0.5rem);
  border-radius: 999px;
  border: 1px solid var(--color-border);
}

.timeline__status--running,
.timeline__status--queued {
  color: var(--color-accent-strong);
  border-color: color-mix(in oklab, var(--color-accent) 50%, var(--color-border));
}

.timeline__status--completed {
  color: var(--color-success);
  border-color: color-mix(in oklab, var(--color-success) 50%, var(--color-border));
}

.timeline__status--failed,
.timeline__status--cancelled {
  color: var(--color-danger-strong);
  border-color: color-mix(in oklab, var(--color-danger) 50%, var(--color-border));
}

.timeline__toggle {
  justify-self: start;
  border: 0;
  padding: 0;
  background: none;
  font: inherit;
  font-size: var(--text-sm, 0.875rem);
  color: var(--color-accent);
  cursor: pointer;
  text-decoration: underline;
}

.timeline__thread {
  border-top: 1px solid var(--color-border);
  padding-top: var(--space-2, 0.5rem);
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}
</style>
