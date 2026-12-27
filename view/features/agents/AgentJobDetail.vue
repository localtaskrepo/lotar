<template>
  <UiModal
    :open="!!job"
    size="drawer"
    :aria-label="job ? `Job of ${job.ticket_id}` : 'Agent job'"
    initial-focus="[data-detail-close]"
    @close="$emit('close')"
  >
    <article v-if="job" class="job-detail" data-testid="agent-job-detail" :data-job-id="job.id">
      <header class="job-detail__head">
        <span class="chip job-detail__id">{{ job.ticket_id }}</span>
        <span class="status-chip" :class="`status-${job.status}`" data-testid="agent-job-detail-status">{{
          job.status
        }}</span>
        <div class="job-detail__actions">
          <UiButton variant="ghost" type="button" data-testid="agent-job-detail-open-ticket" @click="openTicket">
            Open ticket
          </UiButton>
          <UiButton v-if="canRun" variant="ghost" type="button" @click="$emit('run-again', job)">Run again</UiButton>
          <UiButton v-if="isActiveJob(job)" variant="danger" type="button" @click="$emit('cancel', job.id)">
            {{ job.status === 'queued' ? 'Remove' : 'Stop' }}
          </UiButton>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            aria-label="Close job details"
            title="Close"
            data-detail-close
            @click="$emit('close')"
          >
            <IconGlyph name="close" />
          </UiButton>
        </div>
      </header>

      <h2 class="job-detail__title">{{ ticket?.title || job.ticket_id }}</h2>

      <dl class="job-detail__facts">
        <template v-if="ticket">
          <dt>Ticket</dt>
          <dd data-testid="agent-job-detail-ticket">
            {{ ticket.status }}<template v-if="ticket.assignee"> · {{ ticket.assignee }}</template>
          </dd>
        </template>
        <dt>Job</dt>
        <dd>
          <span v-if="job.agent" class="job-detail__agent">@{{ job.agent }} · </span>
          <span data-testid="agent-job-settings">{{
            [job.runner, runSettings(job.model, job.effort)].filter(Boolean).join(' · ')
          }}</span>
          <span :title="formatDate(job.created_at)"> · {{ timing }}</span>
          <span
            v-if="job.exit_code !== null && job.exit_code !== undefined && job.exit_code !== 0"
            class="job-detail__exit"
          >
            · exit {{ job.exit_code }}</span
          >
        </dd>
        <template v-if="describeUsage(job.usage)">
          <dt>Usage</dt>
          <dd class="job-detail__num" :title="usageDetail(job.usage) || undefined">{{ describeUsage(job.usage) }}</dd>
        </template>
        <template v-if="job.worktree_branch || job.worktree_path">
          <dt>Branch</dt>
          <dd class="job-detail__branch">
            <span v-if="job.worktree_branch" class="branch-chip">{{ job.worktree_branch }}</span>
            <span v-if="job.worktree_path" class="job-detail__path">{{ job.worktree_path }}</span>
          </dd>
        </template>
      </dl>

      <div v-if="job.last_message" class="job-detail__summary">
        <p v-if="isToolLine(job.last_message)" class="job-detail__tool">{{ job.last_message }}</p>
        <MarkdownContent v-else :source="job.last_message" :file-project="projectOf(job.ticket_id)" />
      </div>

      <div
        v-if="job.question && job.status === 'running'"
        class="job-question"
        role="group"
        :aria-label="`The agent asks: ${job.question.title}`"
      >
        <p class="job-question__title">The agent asks: {{ job.question.title }}</p>
        <div class="job-question__options">
          <UiButton
            v-for="option in job.question.options"
            :key="option.id"
            type="button"
            :variant="option.kind.startsWith('allow') ? 'primary' : 'ghost'"
            @click="$emit('answer', job, option.id)"
          >
            {{ option.name }}
          </UiButton>
        </div>
      </div>

      <section class="job-detail__section" aria-label="Job chain" data-testid="agent-job-detail-chain">
        <h3 class="job-detail__heading">
          Job chain<span v-if="chainCost !== null" class="job-detail__num"> · {{ formatCost(chainCost) }}</span>
        </h3>
        <div v-if="chainError" class="error">{{ chainError }}</div>
        <div v-else-if="chainLoading && !chain.length" class="muted">Loading…</div>
        <ol v-else class="job-chain">
          <li v-for="step in chain" :key="step.id">
            <button
              type="button"
              class="job-chain__step"
              :class="[`job-chain__step--${step.status}`, { 'job-chain__step--current': step.id === job.id }]"
              :aria-current="step.id === job.id ? 'true' : undefined"
              :title="`${step.status}, ${formatDate(step.created_at)}`"
              @click="$emit('select', step)"
            >
              <span class="job-chain__glyph" aria-hidden="true">{{ statusGlyph(step.status) }}</span>
              {{ step.agent ? `@${step.agent}` : step.runner }}
              <span v-if="step.usage?.cost_usd !== undefined" class="job-detail__num">{{
                formatCost(step.usage.cost_usd)
              }}</span>
            </button>
          </li>
        </ol>
      </section>

      <section class="job-detail__section" aria-label="Related tickets" data-testid="agent-job-detail-related">
        <h3 class="job-detail__heading">Related tickets</h3>
        <div v-if="relatedError" class="error">{{ relatedError }}</div>
        <div v-else-if="relatedLoading && !related.length" class="muted">Loading…</div>
        <p v-else-if="!related.length" class="muted job-detail__none">None.</p>
        <ul v-else class="related-list">
          <li v-for="item in related" :key="`${item.kind}:${item.id}`" class="related-row">
            <span class="related-row__kind">{{ item.label }}</span>
            <button type="button" class="chip" @click="openRelated(item.id)">{{ item.id }}</button>
            <span class="related-row__title">{{ item.title }}</span>
            <span class="related-row__status">{{ item.status }}</span>
          </li>
        </ul>
      </section>

      <section class="job-detail__section" aria-label="Log">
        <h3 class="job-detail__heading">Log</h3>
        <AgentT3Thread v-if="job.runner === 't3' && hasAgentFeature('t3')" :job-id="job.id" />
        <div class="job-detail__log">
          <div v-if="logsLoading" class="muted">Loading logs…</div>
          <div v-else-if="logsError" class="error">{{ logsError }}</div>
          <div v-else-if="!entries.length" class="muted">No log entries yet.</div>
          <AgentJobLog
            v-else
            v-model:instructions-open="instructionsOpen"
            :entries="entries"
            :job="job"
            instructions
            viewer="agents"
          />
          <AgentRunInputs
            v-if="logsLoading || logsError || !entries.length"
            v-model:open="instructionsOpen"
            :job-id="job.id"
          />
        </div>
        <form v-if="canMessage" class="job-message" @submit.prevent="$emit('send', job.id)">
          <UiInput v-model="messageDraft" placeholder="Send a message to the agent" aria-label="Message to the agent" />
          <UiButton variant="ghost" type="submit" :disabled="!messageDraft">Send</UiButton>
        </form>
      </section>
    </article>
  </UiModal>
</template>

<script setup lang="ts">
import { hasAgentFeature } from './capabilities'
import { computed, ref, watch } from 'vue'
import { api } from '../../api/client'
import type { AgentJob, AgentJobLogEntry } from '../../api/agentTypes'
import type { TaskRelationships } from '../../api/types'
import { formatDateTime, formatRelativeTime } from '../../utils/date'
import { errorText } from '../../utils/errors'
import { projectOf } from '../../utils/text'
import { describeUsage, formatCost, isActiveJob, isToolLine, jobDuration, runSettings, usageDetail } from './agentJobs'
import AgentJobLog from './AgentJobLog.vue'
import AgentRunInputs from './AgentRunInputs.vue'
import AgentT3Thread from './AgentT3Thread.vue'
import IconGlyph from '../../components/IconGlyph.vue'
import MarkdownContent from '../../components/MarkdownContent.vue'
import UiButton from '../../components/UiButton.vue'
import UiInput from '../../components/UiInput.vue'
import UiModal from '../../components/UiModal.vue'

// The Agents page's drawer for one job and its ticket (DEV-1327): the job, its
// ticket's chain of jobs, the related tickets, the log and the message box.
const props = defineProps<{
  job: AgentJob | null
  ticket?: { title: string; status: string; assignee?: string | null }
  entries: AgentJobLogEntry[]
  logsLoading: boolean
  logsError: string
  /** Ticks while a job runs, for its runtime. */
  now: number
  canRun: boolean
}>()

const emit = defineEmits<{
  close: []
  select: [job: AgentJob]
  cancel: [id: string]
  send: [id: string]
  answer: [job: AgentJob, option: string]
  'open-ticket': [id: string]
  'run-again': [job: AgentJob]
}>()

const instructionsOpen = defineModel<boolean>('instructionsOpen', { default: false })
const messageDraft = defineModel<string>('messageDraft', { default: '' })

const formatDate = (value?: string | null) => formatDateTime(value, { empty: 'unknown' })

const timing = computed(() => {
  const job = props.job
  if (!job) return ''
  if (!job.started_at) return `queued ${formatRelativeTime(job.created_at)}`
  const duration = jobDuration(job, props.now)
  const started = `started ${formatRelativeTime(job.started_at)}`
  if (!duration) return started
  return job.status === 'running' ? `${started}, running ${duration}` : `${started}, ran ${duration}`
})

// A message is the next turn of the job's session; a command runner has none.
const canMessage = computed(() => props.job?.status === 'running' && props.job.runner !== 'command')

function statusGlyph(status: string) {
  if (status === 'completed') return '✓'
  if (status === 'failed' || status === 'cancelled') return '✕'
  if (status === 'running' || status === 'starting') return '▶'
  if (status === 'paused') return '⏸'
  return '…'
}

// The ticket's jobs, oldest first.
const chain = ref<AgentJob[]>([])
const chainLoading = ref(false)
const chainError = ref('')
const chainCost = computed(() =>
  chain.value.some((step) => step.usage?.cost_usd !== undefined)
    ? chain.value.reduce((sum, step) => sum + (step.usage?.cost_usd ?? 0), 0)
    : null,
)

const CHAIN_LIMIT = 50
let chainSeq = 0
async function loadChain(ticketId: string) {
  const mine = ++chainSeq
  chainLoading.value = true
  chainError.value = ''
  try {
    const response = await api.listAgentJobs({ ticket_id: ticketId, limit: CHAIN_LIMIT })
    if (mine !== chainSeq) return
    chain.value = [...response.jobs].reverse()
  } catch (err) {
    if (mine === chainSeq) chainError.value = `Couldn't read the ticket's jobs: ${errorText(err)}`
  } finally {
    if (mine === chainSeq) chainLoading.value = false
  }
}

// The live job replaces its own step, so the chain shows its current status and cost.
watch(
  () => props.job,
  (job) => {
    if (!job) return
    const index = chain.value.findIndex((step) => step.id === job.id)
    if (index !== -1) chain.value[index] = job
  },
)

interface RelatedTicket {
  kind: string
  label: string
  id: string
  title: string
  status: string
}

const RELATION_LABELS: Array<[keyof TaskRelationships, string]> = [
  ['depends_on', 'Depends on'],
  ['blocks', 'Blocks'],
  ['parent', 'Parent'],
  ['children', 'Child'],
  ['fixes', 'Fixes'],
  ['duplicate_of', 'Duplicate of'],
  ['related', 'Related'],
]
// Each related ticket is one request; a ticket with many links shows the first ones.
const RELATED_LIMIT = 20

const related = ref<RelatedTicket[]>([])
const relatedLoading = ref(false)
const relatedError = ref('')

let relatedSeq = 0
async function loadRelated(ticketId: string) {
  const mine = ++relatedSeq
  relatedLoading.value = true
  relatedError.value = ''
  related.value = []
  try {
    const task = await api.getTask(ticketId)
    if (mine !== relatedSeq) return
    const links: Array<{ kind: string; label: string; id: string }> = []
    for (const [kind, label] of RELATION_LABELS) {
      const value = task.relationships?.[kind]
      const ids = Array.isArray(value) ? value : value ? [value] : []
      for (const id of ids) {
        if (!links.some((link) => link.id === id)) links.push({ kind, label, id })
      }
    }
    const shown = links.slice(0, RELATED_LIMIT)
    const tasks = await Promise.all(shown.map((link) => api.getTask(link.id).catch(() => null)))
    if (mine !== relatedSeq) return
    related.value = shown.map((link, index) => ({
      ...link,
      title: tasks[index]?.title ?? '',
      status: tasks[index]?.status ?? (tasks[index] ? '' : 'not found'),
    }))
  } catch (err) {
    if (mine === relatedSeq) relatedError.value = `Couldn't read the ticket: ${errorText(err)}`
  } finally {
    if (mine === relatedSeq) relatedLoading.value = false
  }
}

watch(
  () => props.job?.ticket_id,
  (ticketId) => {
    if (!ticketId) return
    chain.value = []
    void loadChain(ticketId)
    void loadRelated(ticketId)
  },
  { immediate: true },
)

// A job that starts or ends may have started the next job of the chain.
watch(
  () => props.job?.status,
  (status, before) => {
    if (props.job && before && status !== before) void loadChain(props.job.ticket_id)
  },
)

function openTicket() {
  if (props.job) emit('open-ticket', props.job.ticket_id)
}

function openRelated(id: string) {
  emit('open-ticket', id)
}
</script>

<style scoped>
.job-detail {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
}

.job-detail__head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}

.job-detail__actions {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-left: auto;
}

.job-detail__title {
  margin: 0;
  font-size: 18px;
  overflow-wrap: anywhere;
}

.job-detail__facts {
  display: grid;
  grid-template-columns: max-content minmax(0, 1fr);
  gap: 4px 12px;
  margin: 0;
  font-size: 13px;
}

.job-detail__facts dt {
  color: var(--color-muted);
}

.job-detail__facts dd {
  margin: 0;
  overflow-wrap: anywhere;
}

.job-detail__agent {
  font-weight: 600;
  color: var(--color-accent-strong);
}

.job-detail__exit {
  color: var(--color-danger-strong);
  font-weight: 600;
}

.job-detail__num {
  font-variant-numeric: tabular-nums;
}

.job-detail__branch {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}

.job-detail__path {
  font-family: var(--font-mono);
  font-size: 12px;
  color: var(--color-muted);
}

.branch-chip {
  font-family: var(--font-mono);
  font-size: 11px;
  padding: 1px 6px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--color-border);
}

.job-detail__summary {
  font-size: 14px;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.job-detail__tool {
  margin: 0;
  font-family: var(--font-mono);
  font-size: 12px;
  color: var(--color-muted);
  white-space: pre-wrap;
}

.job-detail__section {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding-top: 10px;
  border-top: 1px solid var(--color-border);
}

.job-detail__heading {
  margin: 0;
  font-size: 12px;
  font-weight: 700;
  letter-spacing: 0.04em;
  text-transform: uppercase;
  color: var(--color-muted);
}

.job-detail__none {
  margin: 0;
  font-size: 13px;
}

.job-chain {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.job-chain li {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}

.job-chain li + li::before {
  content: '→';
  color: var(--color-muted);
}

.job-chain__step {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 2px 8px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-sm);
  background: var(--color-surface);
  color: var(--color-fg);
  font-size: 12px;
  cursor: pointer;
}

.job-chain__step--current {
  border-color: var(--color-accent);
  box-shadow: inset 0 0 0 1px var(--color-accent);
}

.job-chain__step--completed .job-chain__glyph {
  color: var(--color-success);
}

.job-chain__step--failed .job-chain__glyph,
.job-chain__step--cancelled .job-chain__glyph {
  color: var(--color-danger-strong);
}

.job-chain__step--running .job-chain__glyph {
  color: var(--color-accent-strong);
}

.related-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.related-row {
  display: grid;
  grid-template-columns: 7rem max-content minmax(0, 1fr) max-content;
  align-items: center;
  gap: 8px;
  font-size: 13px;
}

.related-row__kind,
.related-row__status {
  color: var(--color-muted);
}

.related-row__title {
  overflow-wrap: anywhere;
}

.status-chip {
  display: inline-flex;
  align-items: center;
  border-radius: var(--radius-pill);
  padding: 1px 8px;
  font-size: 12px;
  font-weight: 600;
  color: var(--color-muted);
  background: color-mix(in oklab, var(--color-muted) 15%, transparent);
}

.status-chip.status-running {
  color: var(--color-accent-strong);
  background: color-mix(in oklab, var(--color-accent) 15%, transparent);
}

.status-chip.status-queued,
.status-chip.status-paused {
  color: var(--color-warning);
  background: color-mix(in oklab, var(--color-warning) 15%, transparent);
}

.status-chip.status-completed {
  color: var(--color-success);
  background: color-mix(in oklab, var(--color-success) 15%, transparent);
}

.status-chip.status-failed,
.status-chip.status-cancelled {
  color: var(--color-danger-strong);
  background: color-mix(in oklab, var(--color-danger) 15%, transparent);
}

.job-question {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 8px 10px;
  border: 1px solid var(--color-warning);
  border-radius: 6px;
}

.job-question__title {
  margin: 0;
  overflow-wrap: anywhere;
}

.job-question__options {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.job-message {
  display: flex;
  gap: 8px;
}

.job-message :deep(input) {
  flex: 1 1 auto;
  min-width: 0;
}

@media (max-width: 640px) {
  .related-row {
    grid-template-columns: max-content minmax(0, 1fr) max-content;
  }

  .related-row__kind {
    grid-column: 1 / -1;
  }
}
</style>
