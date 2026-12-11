<template>
  <section class="col agents-page">
    <PageHeader reload-label="Refresh jobs" :reloading="loading" @reload="refresh()">
      <template #title>Agents</template>
      <template #subtitle>Run agents on tickets and follow their jobs.</template>
      <template #toolbar>
        <UiButton
          variant="primary"
          type="button"
          data-testid="agent-run-open"
          :disabled="!profiles.length"
          :title="profiles.length ? undefined : 'Set up an agent first'"
          @click="openRunDialog()"
        >
          Run agent
        </UiButton>
        <UiButton variant="danger" type="button" :disabled="loading || !hasCancelableJobs" @click="cancelAll">
          Stop all
        </UiButton>
      </template>
    </PageHeader>

    <div class="agents-overview">
      <div v-if="queueStats" class="queue-stats-card" aria-label="Queue">
        <span class="stat-item"
          ><span class="stat-value running">{{ queueStats.running }}</span>
          <span class="stat-label">Running</span></span
        >
        <span class="stat-item"
          ><span class="stat-value queued">{{ queueStats.queued }}</span> <span class="stat-label">Queued</span></span
        >
        <span class="stat-item"
          ><span class="stat-value">{{ queueStats.max_parallel ?? '∞' }}</span>
          <span class="stat-label">Max parallel{{ queueStats.max_parallel === 0 ? ' (paused)' : '' }}</span></span
        >
      </div>
      <div v-if="profiles.length" class="profile-list" aria-label="Agent profiles">
        <button
          v-for="profile in profiles"
          :key="profile.name"
          type="button"
          class="profile-chip"
          :title="`Run @${profile.name} on a ticket`"
          @click="openRunDialog({ agent: profile.name })"
        >
          <span class="profile-chip__name">@{{ profile.name }}</span>
          <span class="profile-chip__meta">{{ profileSummary(profile) }}</span>
        </button>
      </div>
    </div>

    <UiCard
      v-if="queue?.provider_holds?.length"
      class="queue-card"
      aria-label="Provider usage holds"
      data-testid="agent-provider-holds"
    >
      <ul class="provider-holds">
        <li
          v-for="hold in queue.provider_holds"
          :key="`${hold.provider}:${hold.function ?? ''}`"
          data-testid="agent-provider-hold"
        >
          <template v-if="hold.function">
            <strong>{{ hold.provider }}</strong> jobs of quota function <strong>{{ hold.function }}</strong> held until
          </template>
          <template v-else>
            <strong>{{ hold.provider }}</strong> held for usage until
          </template>
          <time :datetime="hold.until">{{ formatDate(hold.until) }}</time>
          <span v-if="holdReason(hold)" class="provider-holds__reason"> · {{ holdReason(hold) }}</span>
        </li>
      </ul>
    </UiCard>

    <AgentSetupPanel
      v-if="profilesLoaded && !profiles.length"
      :installed="installedRunners"
      :project="profilesProject"
      @added="loadProfiles"
    />

    <template v-if="profiles.length || jobs.length || !profilesLoaded">
      <div class="filter-tabs" role="tablist" aria-label="Filter jobs">
        <button
          v-for="tab in tabs"
          :key="tab.value"
          class="filter-tab"
          :class="{ active: activeTab === tab.value }"
          type="button"
          role="tab"
          :aria-selected="activeTab === tab.value"
          @click="activeTab = tab.value"
        >
          {{ tab.label }}
          <span v-if="tab.count !== undefined" class="tab-count">{{ tab.count }}</span>
        </button>
      </div>

      <div v-if="showFilters" class="job-filters" role="search" aria-label="Find jobs">
        <UiInput
          v-model="jobSearch"
          type="search"
          class="job-filters__search"
          placeholder="Search ticket, title or summary"
          aria-label="Search jobs"
        />
        <UiSelect v-model="profileFilter" aria-label="Agent">
          <option value="">All agents</option>
          <option v-for="option in profileOptions" :key="option.value" :value="option.value">{{ option.label }}</option>
        </UiSelect>
        <UiInput v-model="ticketFilter" class="job-filters__ticket" placeholder="Ticket ID" aria-label="Ticket" />
        <button v-if="hasJobFilters" type="button" class="link-button" @click="clearJobFilters">Clear</button>
      </div>

      <UiCard v-if="showQueue && queue" class="queue-card" data-testid="agent-queue" aria-label="Waiting in the queue">
        <div class="queue-card__header">
          <h2 class="queue-card__title">Waiting in the queue</h2>
          <span class="queue-card__state" data-testid="agent-queue-worker">Worker {{ queue.worker_state }}</span>
          <span v-if="queue.pending.length" class="queue-card__hint"
            >Starts top first: priority, then kind, then arrival.</span
          >
        </div>
        <div v-if="moveError" class="queue-card__error" role="alert">{{ moveError }}</div>
        <ol v-if="queue.pending.length" class="queue-list">
          <li
            v-for="(entry, index) in queue.pending"
            :key="queueKey(entry)"
            class="queue-row"
            data-testid="agent-queue-entry"
            :data-ticket-id="entry.ticket_id"
          >
            <span class="queue-row__place">{{ index + 1 }}</span>
            <div class="queue-row__main">
              <div class="queue-row__identity">
                <button class="chip" type="button" @click="openTask(entry.ticket_id)">{{ entry.ticket_id }}</button>
                <span class="queue-kind" :class="`queue-kind--${kindClass(entry.kind)}`">{{ entry.kind }}</span>
                <span class="queue-row__priority">{{ entry.priority || 'No priority' }}</span>
                <span class="phase-chip">{{ entry.agent ? `@${entry.agent}` : entry.runner }}</span>
                <span v-if="ticketInfo[entry.ticket_id]?.title" class="ticket-title">{{
                  ticketInfo[entry.ticket_id]?.title
                }}</span>
                <span class="queue-row__time" :title="formatDate(entry.queued_at)"
                  >Queued {{ formatRelativeTime(entry.queued_at) }}</span
                >
                <span
                  v-if="entry.pinned && !entry.starting"
                  class="queue-row__kept"
                  title="Moved here, or a paused job's retry: new entries don't push it down"
                  >Kept in place</span
                >
              </div>
              <div class="queue-row__waits">
                <MarkdownContent :source="capitalize(entry.waits_for)" :file-project="projectOf(entry.ticket_id)" />
              </div>
            </div>
            <div v-if="!entry.starting" class="queue-row__actions" role="group" :aria-label="`Move ${entry.ticket_id}`">
              <UiButton
                v-for="action in moveActions"
                :key="action.to"
                type="button"
                variant="ghost"
                icon-only
                :aria-label="`${action.label}: ${entry.ticket_id}`"
                :title="action.label"
                :disabled="movingKey !== null || !canMove(index, action.to)"
                :data-testid="`agent-queue-move-${action.to}`"
                @click="moveQueueEntry(entry, action.to)"
              >
                <IconGlyph :name="action.icon" />
              </UiButton>
            </div>
          </li>
        </ol>
        <template v-if="queue.waiting_for_prerequisites.length">
          <h3 class="queue-card__subtitle">Waiting for prerequisites</h3>
          <ul class="queue-list">
            <li
              v-for="entry in queue.waiting_for_prerequisites"
              :key="`${entry.ticket_id}:${entry.agent}`"
              class="queue-row"
              data-testid="agent-queue-parked"
            >
              <div class="queue-row__identity">
                <button class="chip" type="button" @click="openTask(entry.ticket_id)">{{ entry.ticket_id }}</button>
                <span v-if="entry.agent" class="phase-chip">@{{ entry.agent }}</span>
                <span v-if="ticketInfo[entry.ticket_id]?.title" class="ticket-title">{{
                  ticketInfo[entry.ticket_id]?.title
                }}</span>
                <span class="queue-row__time" :title="formatDate(entry.parked_at)"
                  >Held back {{ formatRelativeTime(entry.parked_at) }}</span
                >
              </div>
            </li>
          </ul>
        </template>
      </UiCard>

      <div v-if="loading && !jobs.length" class="muted">Loading jobs…</div>
      <div v-else-if="error" class="error">{{ error }}</div>

      <UiEmptyState
        v-else-if="!jobs.length && !showQueue"
        :title="hasJobFilters ? 'No jobs match' : activeTab === 'all' ? 'No agent jobs yet' : `No ${activeTab} jobs`"
        :description="
          hasJobFilters
            ? 'Change the search or the filters to see more jobs.'
            : activeTab === 'all'
              ? 'Assign a ticket to an agent profile (for example @implement), or use Run agent to start a job.'
              : 'Jobs with this status will show up here.'
        "
      />

      <div v-else class="col" style="gap: 12px">
        <UiCard v-for="group in groupedJobs" :key="group.ticketId" class="ticket-group-card">
          <div class="ticket-group-card__header">
            <div class="ticket-group-card__identity">
              <div class="ticket-group-card__title-row">
                <button class="chip" type="button" @click="openTask(group.ticketId)">{{ group.ticketId }}</button>
                <span v-if="group.ticket?.title" class="ticket-title">{{ group.ticket.title }}</span>
              </div>
              <div class="ticket-meta">
                <span v-if="group.ticket" class="ticket-status">{{ group.ticket.status }}</span>
                <span v-if="group.ticket?.assignee">{{ group.ticket.assignee }}</span>
                <span>{{ group.jobs.length }} {{ group.jobs.length === 1 ? 'job' : 'jobs' }}</span>
                <span v-if="group.cost !== null" class="ticket-cost" title="Total cost of these jobs">{{
                  formatCost(group.cost)
                }}</span>
              </div>
              <ol v-if="group.jobs.length > 1" class="phase-trail" aria-label="Job sequence">
                <li v-for="job in group.jobs" :key="job.id" :class="`phase-step phase-step--${job.status}`">
                  {{ job.agent ? `@${job.agent}` : job.runner }}
                </li>
              </ol>
            </div>
            <UiButton
              variant="ghost"
              type="button"
              class="ticket-group-card__run"
              :disabled="!profiles.length"
              @click="openRunDialog({ ticket: group.ticketId, agent: group.latest?.agent })"
            >
              Run again
            </UiButton>
          </div>

          <div class="ticket-group-jobs">
            <article
              v-for="job in group.jobs"
              :id="`job-${job.id}`"
              :key="job.id"
              class="job-card"
              :class="`job-${job.status}`"
            >
              <div class="job-card__top">
                <div class="job-card__identity">
                  <span class="status-chip" :class="`status-${job.status}`">{{ job.status }}</span>
                  <span v-if="job.agent" class="phase-chip">@{{ job.agent }}</span>
                  <span class="job-runner"
                    >{{ job.runner
                    }}<span v-if="job.model || job.effort" data-testid="agent-job-settings">
                      · {{ runSettings(job.model, job.effort) }}</span
                    ></span
                  >
                </div>
                <div class="job-card__actions">
                  <UiButton variant="ghost" type="button" @click="toggleLogs(job.id)">
                    {{ isLogsOpen(job.id) ? 'Hide logs' : 'Show logs' }}
                  </UiButton>
                  <UiButton v-if="isActiveJob(job)" variant="danger" type="button" @click="cancel(job.id)">
                    {{ job.status === 'queued' ? 'Remove' : 'Stop' }}
                  </UiButton>
                </div>
              </div>

              <div class="job-card__meta">
                <span :title="formatDate(job.created_at)">{{ jobTiming(job) }}</span>
                <span
                  v-if="job.exit_code !== null && job.exit_code !== undefined && job.exit_code !== 0"
                  class="job-exit"
                  >exit {{ job.exit_code }}</span
                >
                <span v-if="describeUsage(job.usage)" class="job-usage" :title="usageDetail(job.usage) || undefined">{{
                  describeUsage(job.usage)
                }}</span>
                <span v-if="job.worktree_branch" class="branch-chip" :title="job.worktree_path || undefined">{{
                  job.worktree_branch
                }}</span>
              </div>

              <div v-if="job.last_message && !isLogsOpen(job.id)" class="job-summary">
                <p v-if="isToolLine(job.last_message)" class="job-summary__text job-summary__text--tool">
                  {{ job.last_message }}
                </p>
                <MarkdownContent
                  v-else
                  :file-project="projectOf(job.ticket_id)"
                  class="job-summary__text"
                  :class="{
                    'job-summary__text--clamped': isLongSummary(job.last_message) && !expandedSummaries[job.id],
                  }"
                  :source="job.last_message"
                />
                <button
                  v-if="isLongSummary(job.last_message)"
                  type="button"
                  class="link-button"
                  @click="expandedSummaries[job.id] = !expandedSummaries[job.id]"
                >
                  {{ expandedSummaries[job.id] ? 'Show less' : 'Show more' }}
                </button>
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
                    @click="answerQuestion(job, option.id)"
                  >
                    {{ option.name }}
                  </UiButton>
                </div>
              </div>

              <div v-if="isLogsOpen(job.id)" class="log-panel">
                <AgentT3Thread v-if="job.runner === 't3'" :job-id="job.id" />
                <div v-if="logsLoading[job.id]" class="muted">Loading logs…</div>
                <div v-else-if="logsError[job.id]" class="error">{{ logsError[job.id] }}</div>
                <div v-else-if="(logsByJob[job.id] || []).length === 0" class="muted">No log entries yet.</div>
                <AgentJobLog
                  v-else
                  v-model:instructions-open="instructionsOpen[job.id]"
                  :entries="logsByJob[job.id] || []"
                  :job="job"
                  instructions
                  viewer="agents"
                />
                <AgentRunInputs
                  v-if="logsLoading[job.id] || logsError[job.id] || !(logsByJob[job.id] || []).length"
                  v-model:open="instructionsOpen[job.id]"
                  :job-id="job.id"
                />

                <form v-if="canMessage(job)" class="job-message" @submit.prevent="sendMessage(job.id)">
                  <UiInput
                    :model-value="messageDrafts[job.id] || ''"
                    placeholder="Send a message to the agent"
                    aria-label="Message to the agent"
                    @update:modelValue="(value: string) => setMessageDraft(job.id, value)"
                  />
                  <UiButton variant="ghost" type="submit" :disabled="!messageDrafts[job.id]"> Send </UiButton>
                </form>
              </div>
            </article>
          </div>
        </UiCard>
        <div v-if="nextBefore" class="load-more">
          <UiButton
            variant="ghost"
            type="button"
            data-testid="agent-jobs-load-more"
            :disabled="loadingMore"
            @click="loadMore"
          >
            {{ loadingMore ? 'Loading…' : 'Load older jobs' }}
          </UiButton>
        </div>
      </div>
    </template>
  </section>

  <AgentRunDialog
    :open="runDialog.open"
    :profiles="profiles"
    :ticket-suggestions="ticketSuggestions"
    :initial-ticket="runDialog.ticket"
    :initial-agent="runDialog.agent"
    @close="runDialog.open = false"
    @started="onRunStarted"
  />

  <UiModal
    :open="stopAllDialogOpen"
    aria-label="Stop all agent jobs"
    :aria-labelledby="stopAllHeadingId"
    :aria-describedby="stopAllBodyId"
    size="sm"
    :dismissible="!stopAllSubmitting"
    @close="closeStopAllDialog"
  >
    <div class="stop-all-dialog">
      <h2 :id="stopAllHeadingId" class="stop-all-dialog__title">Stop all agent jobs</h2>
      <p :id="stopAllBodyId" class="stop-all-dialog__message">Stop all queued and running agent jobs?</p>
      <p v-if="stopAllError" class="error stop-all-dialog__error" data-testid="stop-all-dialog-error">
        {{ stopAllError }}
      </p>
      <div class="stop-all-dialog__actions">
        <UiButton
          variant="ghost"
          type="button"
          data-autofocus
          :disabled="stopAllSubmitting"
          @click="closeStopAllDialog"
        >
          Cancel
        </UiButton>
        <UiButton variant="danger" type="button" :disabled="stopAllSubmitting" @click="confirmStopAll">
          {{ stopAllSubmitting ? 'Stopping…' : 'Stop all' }}
        </UiButton>
      </div>
    </div>
  </UiModal>
</template>

<script setup lang="ts">
import { errorText } from '../utils/errors'
import PageHeader from '../components/PageHeader.vue'
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, useId, watch } from 'vue'
import { api } from '../api/client'
import { formatDateTime, formatRelativeTime } from '../utils/date'
import { projectOf } from '../utils/text'
import type {
  AgentJob,
  AgentJobListQuery,
  AgentJobListResponse,
  AgentJobLogEntry,
  AgentJobPlanEntry,
  AgentJobTool,
  AgentProfileInfo,
  AgentProviderHold,
  AgentQueueMove,
  AgentQueueOverview,
  AgentQueueStats,
  AgentQueuedTicket,
} from '../api/types'
import AgentJobLog from '../components/AgentJobLog.vue'
import AgentRunInputs from '../components/AgentRunInputs.vue'
import AgentT3Thread from '../components/AgentT3Thread.vue'
import AgentRunDialog from '../components/AgentRunDialog.vue'
import IconGlyph from '../components/IconGlyph.vue'
import AgentSetupPanel from '../components/AgentSetupPanel.vue'
import MarkdownContent from '../components/MarkdownContent.vue'
import {
  describeUsage,
  formatCost,
  isActiveJob,
  isFailedJob,
  isToolLine,
  jobDuration,
  runSettings,
  usageDetail,
} from '../utils/agentJobs'
import UiButton from '../components/UiButton.vue'
import UiCard from '../components/UiCard.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiInput from '../components/UiInput.vue'
import UiModal from '../components/UiModal.vue'
import UiSelect from '../components/UiSelect.vue'
import { useSse } from '../composables/useSse'
import { useTaskPanelController } from '../composables/useTaskPanelController'

const jobs = ref<AgentJob[]>([])
const queueStats = ref<AgentQueueStats | null>(null)
// The tickets waiting in the queue of every process, which have no job yet (DEV-771).
const queue = ref<AgentQueueOverview | null>(null)
const loading = ref(true)
const error = ref('')
type JobTab = 'all' | 'running' | 'queued' | 'completed' | 'failed'
const activeTab = ref<JobTab>('all')
// The page reads one page of jobs at a time; the server filters, counts and
// names the tickets (DEV-1325), so a history of thousands of jobs stays cheap.
const PAGE_SIZE = 50
const nextBefore = ref<string | null>(null)
const loadingMore = ref(false)
const statusCounts = ref<Record<string, number>>({})
const agentNames = ref<string[]>([])
const TAB_STATUSES: Record<JobTab, string[]> = {
  all: [],
  running: ['running', 'starting'],
  queued: ['queued', 'pending'],
  completed: ['completed'],
  failed: ['failed', 'cancelled'],
}
const { openTaskPanel } = useTaskPanelController()
const logsByJob = ref<Record<string, AgentJobLogEntry[]>>({})
const logsLoading = ref<Record<string, boolean>>({})
const logsError = ref<Record<string, string>>({})
const openLogs = ref<Record<string, boolean>>({})
// The Instructions panel per job, shared by the button shown while the log loads and the log's own.
const instructionsOpen = ref<Record<string, boolean>>({})
const messageDrafts = ref<Record<string, string>>({})

const profiles = ref<AgentProfileInfo[]>([])
const profilesLoaded = ref(false)
const installedRunners = ref<string[]>([])
const profilesProject = ref<string | null>(null)
const ticketInfo = ref<Record<string, { title: string; status: string; assignee?: string | null }>>({})
const expandedSummaries = ref<Record<string, boolean>>({})
const runDialog = reactive<{ open: boolean; ticket?: string; agent?: string | null }>({ open: false })
// Ticks while a job runs so its duration stays current.
const now = ref(Date.now())
let clock: ReturnType<typeof setInterval> | null = null
// Other processes change the queue without job events; read it again now and then.
let queuePoll: ReturnType<typeof setInterval> | null = null
const QUEUE_POLL_MS = 15000

// Tickets waiting in the queue count as queued, like the Queued count at the
// top; jobs waiting for prerequisites don't, but All counts them (DEV-798).
const queuePending = computed(() => queue.value?.pending.length ?? 0)
const queueParked = computed(() => queue.value?.waiting_for_prerequisites.length ?? 0)
const queueWaiting = computed(() => queuePending.value + queueParked.value)
const showQueue = computed(() => queueWaiting.value > 0 && (activeTab.value === 'all' || activeTab.value === 'queued'))

function applyQueue(response: AgentJobListResponse) {
  queueStats.value = response.queue_stats || null
  queue.value = response.queue || null
  statusCounts.value = response.status_counts ?? {}
  agentNames.value = response.agents ?? []
  applyTickets(response)
}

function applyTickets(response: AgentJobListResponse) {
  if (response.tickets) ticketInfo.value = { ...ticketInfo.value, ...response.tickets }
}

/** The server-side filters of what the page shows. */
function viewQuery(): AgentJobListQuery {
  const statuses = TAB_STATUSES[activeTab.value]
  return {
    status: statuses.length ? statuses.join(',') : undefined,
    agent: profileFilter.value || undefined,
    ticket_id: ticketFilter.value.trim() || undefined,
    q: jobSearch.value.trim() || undefined,
    tickets: true,
  }
}

// The queue and the tab counts without any job (limit 0).
async function refreshQueue() {
  try {
    applyQueue(await api.listAgentJobs({ ...viewQuery(), limit: 0 }))
  } catch {
    // The next refresh tries again.
  }
}

// Job events come in bursts; read the queue once they settle.
let queueTimer: ReturnType<typeof setTimeout> | null = null
function scheduleQueueRefresh() {
  if (queueTimer) clearTimeout(queueTimer)
  queueTimer = setTimeout(() => {
    queueTimer = null
    void refreshQueue()
  }, 500)
}

// Moving a waiting entry (DEV-786): entries being started sit first and can't move.
const movingKey = ref<string | null>(null)
const moveError = ref('')
const moveActions = [
  { to: 'first', label: 'Move to the top', icon: 'chevrons-up' },
  { to: 'up', label: 'Move up', icon: 'chevron-up' },
  { to: 'down', label: 'Move down', icon: 'chevron-down' },
  { to: 'last', label: 'Move to the bottom', icon: 'chevrons-down' },
] as const

const queueKey = (entry: AgentQueuedTicket) => `${entry.ticket_id}:${entry.agent}:${entry.runner ?? ''}`

function kindClass(kind: string) {
  return ['release', 'merge', 'review', 'fix', 'run'].includes(kind) ? kind : 'other'
}

function canMove(index: number, to: AgentQueueMove) {
  const pending = queue.value?.pending ?? []
  const first = pending.findIndex((entry) => !entry.starting)
  return to === 'first' || to === 'up' ? index > first : index < pending.length - 1
}

async function moveQueueEntry(entry: AgentQueuedTicket, to: AgentQueueMove) {
  movingKey.value = queueKey(entry)
  try {
    const response = await api.moveAgentQueueEntry({ ticket_id: entry.ticket_id, agent: entry.agent || null, to })
    queue.value = response.queue
    moveError.value = ''
  } catch (err) {
    moveError.value = `Couldn't move ${entry.ticket_id}: ${errorText(err)}`
  } finally {
    movingKey.value = null
  }
}

const capitalize = (text: string) => text.charAt(0).toUpperCase() + text.slice(1)

// Search and filters next to the status tabs; the tabs count what they leave.
// The server applies them; a job an event adds is checked here (matchesView).
const jobSearch = ref('')
const profileFilter = ref('')
const ticketFilter = ref('')
const hasJobFilters = computed(() => !!(jobSearch.value.trim() || profileFilter.value || ticketFilter.value))
function clearJobFilters() {
  jobSearch.value = ''
  profileFilter.value = ''
  ticketFilter.value = ''
}

// The agent profiles that ran a job; one picked stays listed.
const profileOptions = computed(() =>
  [...new Set([...agentNames.value, ...(profileFilter.value ? [profileFilter.value] : [])])]
    .sort()
    .map((name) => ({ value: name, label: `@${name}` })),
)

/** Whether a job belongs in the list as filtered; `inserting` also checks the search text. */
function matchesView(job: AgentJob, inserting: boolean) {
  const statuses = TAB_STATUSES[activeTab.value]
  if (statuses.length && !statuses.includes(job.status)) return false
  if (profileFilter.value && job.agent !== profileFilter.value) return false
  const ticket = ticketFilter.value.trim()
  if (ticket && job.ticket_id.toLowerCase() !== ticket.toLowerCase()) return false
  const query = jobSearch.value.trim().toLowerCase()
  if (!inserting || !query) return true
  const text = [
    job.ticket_id,
    ticketInfo.value[job.ticket_id]?.title,
    job.summary,
    job.last_message,
    job.agent,
    job.runner,
  ]
  return text.some((value) => value?.toLowerCase().includes(query))
}

const countOf = (...statuses: string[]) => statuses.reduce((sum, status) => sum + (statusCounts.value[status] ?? 0), 0)
const jobTotal = computed(() => Object.values(statusCounts.value).reduce((sum, count) => sum + count, 0))
const tabs = computed(() => [
  { value: 'all' as const, label: 'All', count: jobTotal.value + queueWaiting.value },
  { value: 'running' as const, label: 'Running', count: countOf(...TAB_STATUSES.running) },
  { value: 'queued' as const, label: 'Queued', count: countOf(...TAB_STATUSES.queued) + queuePending.value },
  { value: 'completed' as const, label: 'Completed', count: countOf(...TAB_STATUSES.completed) },
  { value: 'failed' as const, label: 'Failed', count: countOf(...TAB_STATUSES.failed) },
])
const showFilters = computed(() => jobs.value.length > 0 || jobTotal.value > 0 || hasJobFilters.value)

const groupedJobs = computed(() => {
  const grouped = new Map<string, AgentJob[]>()

  jobs.value.forEach((job) => {
    const bucket = grouped.get(job.ticket_id) || []
    bucket.push(job)
    grouped.set(job.ticket_id, bucket)
  })

  return Array.from(grouped.entries())
    .map(([ticketId, ticketJobs]) => {
      const latest = [...ticketJobs].sort((a, b) => b.created_at.localeCompare(a.created_at))[0]
      const jobs = [...ticketJobs].sort((a, b) => a.created_at.localeCompare(b.created_at))
      return {
        ticketId,
        ticket: ticketInfo.value[ticketId],
        latest,
        jobs,
        cost: ticketJobs.some((job) => job.usage?.cost_usd !== undefined)
          ? ticketJobs.reduce((sum, job) => sum + (job.usage?.cost_usd ?? 0), 0)
          : null,
        counts: {
          running: ticketJobs.filter((job) => job.status === 'running').length,
          queued: ticketJobs.filter((job) => job.status === 'queued').length,
          completed: ticketJobs.filter((job) => job.status === 'completed').length,
          failed: ticketJobs.filter(isFailedJob).length,
        },
      }
    })
    .sort((a, b) => (b.latest?.created_at ?? '').localeCompare(a.latest?.created_at ?? ''))
})

// An active job may sit past the loaded page or outside the filters; the counts know it.
const hasCancelableJobs = computed(
  () => jobs.value.some(isActiveJob) || countOf(...TAB_STATUSES.running, ...TAB_STATUSES.queued) > 0,
)
const ticketSuggestions = computed(() => [...new Set(jobs.value.map((job) => job.ticket_id))])

async function loadProfiles() {
  try {
    const response = await api.listAgentProfiles()
    profiles.value = response?.profiles ?? []
    installedRunners.value = response?.installed_runners ?? []
    profilesProject.value = response?.project ?? null
  } catch {
    profiles.value = []
  } finally {
    profilesLoaded.value = true
  }
}

const ticketRequests = new Set<string>()
async function loadTicket(id: string) {
  if (ticketRequests.has(id)) return
  ticketRequests.add(id)
  try {
    const task = await api.getTask(id)
    if (task) {
      ticketInfo.value = {
        ...ticketInfo.value,
        [id]: { title: task.title, status: task.status, assignee: task.assignee },
      }
    }
  } catch {
    // The ticket may be deleted or unreadable; the group still shows its ID.
  } finally {
    ticketRequests.delete(id)
  }
}

// Automation moves the ticket right after a job event; read it again shortly after.
function refreshTicketSoon(id: string) {
  setTimeout(() => void loadTicket(id), 400)
}

function profileSummary(profile: AgentProfileInfo) {
  return [
    profile.runner,
    runSettings(profile.model, profile.effort),
    profile.permissions !== 'workspace' ? profile.permissions : '',
  ]
    .filter(Boolean)
    .join(' · ')
}

function jobTiming(job: AgentJob) {
  if (job.status === 'queued') return `Queued ${formatRelativeTime(job.created_at)}`
  if (!job.started_at) return `Removed ${formatRelativeTime(job.finished_at || job.created_at)}`
  const duration = jobDuration(job, now.value)
  const started = `Started ${formatRelativeTime(job.started_at)}`
  if (!duration) return started
  return job.status === 'running' ? `${started} · running for ${duration}` : `${started} · ran ${duration}`
}

const isLongSummary = (text: string) => text.length > 280 || text.split('\n').length > 3

// A message is the next turn of the job's session; a command runner has none.
const canMessage = (job: AgentJob) => job.status === 'running' && job.runner !== 'command'

function openRunDialog(prefill: { ticket?: string; agent?: string | null } = {}) {
  runDialog.ticket = prefill.ticket
  runDialog.agent = prefill.agent
  runDialog.open = true
}

function onRunStarted(job: AgentJob) {
  runDialog.open = false
  if (activeTab.value === 'all' && !hasJobFilters.value) mergeJob(job)
  activeTab.value = 'all'
  clearJobFilters()
}

let sse: ReturnType<typeof useSse> | null = null
const sseUnsubscribers: Array<() => void> = []

// Events can arrive while a list request is still in flight (and events
// delivered before the stream opens are lost entirely). Each applied event
// bumps the sequence and records its derived job so a late response can be
// detected and merged instead of overwriting newer live state.
let eventSeq = 0
const recentEventJobs = new Map<string, { job: AgentJob; seq: number }>()
// Concurrent list requests can complete out of order (separate connections);
// only the most recently issued refresh may apply its snapshot.
let refreshSeq = 0

async function refresh(options: { silent?: boolean } = {}) {
  const myRefresh = ++refreshSeq
  const reportErrors = !options.silent || loading.value
  // A silent reconcile (stream-open) never blanks the visible list or the
  // error state; it only updates data when it lands.
  if (!options.silent) {
    loading.value = true
    error.value = ''
  }
  const seqAtRequest = eventSeq
  try {
    const jobsResponse = await api.listAgentJobs({ ...viewQuery(), limit: PAGE_SIZE })
    if (myRefresh !== refreshSeq) {
      // A newer refresh superseded this one; its snapshot is at least as
      // fresh and owns the application (and the loading flag).
      return
    }
    // The response is a snapshot from before any event that arrived during
    // the flight; those events win and are merged back over the list.
    const byId = new Map(jobsResponse.jobs.map((existing) => [existing.id, existing]))
    for (const { job: next, seq } of recentEventJobs.values()) {
      if (seq <= seqAtRequest) continue
      const existing = byId.get(next.id)
      if (existing) byId.set(next.id, mergeJobFields(existing, next))
      else if (matchesView(next, true)) byId.set(next.id, next)
    }
    jobs.value = sortJobs([...byId.values()])
    nextBefore.value = jobsResponse.next_before ?? null
    applyQueue(jobsResponse)
  } catch (err) {
    if (reportErrors && myRefresh === refreshSeq) {
      error.value = errorText(err)
    }
  } finally {
    if (myRefresh === refreshSeq) {
      loading.value = false
    }
  }
}

// The next page of older jobs, under the same filters.
async function loadMore() {
  const before = nextBefore.value
  if (!before || loadingMore.value) return
  const myRefresh = refreshSeq
  loadingMore.value = true
  try {
    const response = await api.listAgentJobs({ ...viewQuery(), limit: PAGE_SIZE, before })
    if (myRefresh !== refreshSeq) return
    const known = new Set(jobs.value.map((job) => job.id))
    jobs.value.push(...response.jobs.filter((job) => !known.has(job.id)))
    nextBefore.value = response.next_before ?? null
    applyTickets(response)
  } catch (err) {
    error.value = errorText(err)
  } finally {
    loadingMore.value = false
  }
}

// A filter or tab change reads the first page again; typing waits for a pause.
watch([activeTab, profileFilter], () => void refresh())
let typingTimer: ReturnType<typeof setTimeout> | null = null
watch([jobSearch, ticketFilter], () => {
  if (typingTimer) clearTimeout(typingTimer)
  typingTimer = setTimeout(() => {
    typingTimer = null
    void refresh()
  }, 300)
})

/** An agent_job_* SSE payload: the job's fields plus the event's message, time and log sequence. */
type AgentJobEventPayload = Partial<Omit<AgentJob, 'last_message'>> & {
  message?: string | null
  tool?: AgentJobTool | null
  plan?: AgentJobPlanEntry[] | null
  at: string
  sequence: number
}

const LOG_ONLY_KINDS = new Set(['agent_job_thought', 'agent_job_plan', 'agent_job_orphaned', 'agent_job_stalled'])

function updateFromEvent(payload: AgentJobEventPayload | null, kind: string) {
  if (!payload?.id) return
  const next: AgentJob = {
    id: payload.id,
    ticket_id: payload.ticket_id || 'UNKNOWN',
    agent: payload.agent ?? null,
    runner: payload.runner || 'unknown',
    status: payload.status || 'running',
    created_at: payload.created_at || new Date().toISOString(),
    started_at: payload.started_at || null,
    finished_at: payload.finished_at || null,
    exit_code: payload.exit_code ?? null,
    // Thinking, plans, takeovers and stalls are no status line: they stay in the
    // log (DEV-766, DEV-774, DEV-1013). A finished tool keeps the line, as on the
    // server (DEV-789).
    last_message:
      (!LOG_ONLY_KINDS.has(kind) &&
        !(kind === 'agent_job_tool' && payload.tool?.status === 'completed') &&
        payload.message) ||
      null,
    summary: payload.summary || null,
    session_id: payload.session_id || null,
    worktree_path: payload.worktree_path || null,
    worktree_branch: payload.worktree_branch || null,
    model: payload.model || null,
    effort: payload.effort || null,
    usage: payload.usage || null,
    question: payload.question ?? null,
  }
  mergeJob(next)
  recentEventJobs.set(next.id, { job: next, seq: ++eventSeq })
  if (kind.startsWith('agent_job_')) {
    const entry: AgentJobLogEntry = {
      kind,
      at: payload.at,
      message: payload.message ?? null,
      sequence: payload.sequence,
      tool: payload.tool ?? null,
      plan: payload.plan ?? null,
    }
    updateLogEntries(next.id, [entry])
  }
  // Update queue stats on job state changes
  if (
    [
      'agent_job_started',
      'agent_job_completed',
      'agent_job_failed',
      'agent_job_cancelled',
      'agent_job_paused',
    ].includes(kind)
  ) {
    refreshTicketSoon(next.ticket_id)
    scheduleQueueRefresh()
  }
}

/**
 * Applies a job from an event or an answer in place: a new job joins at its
 * place when it matches the filters, a changed one leaves when it no longer
 * does (a finished job on the Running tab).
 */
function mergeJob(next: AgentJob) {
  const list = jobs.value
  const idx = list.findIndex((job) => job.id === next.id)
  if (idx === -1) {
    if (!matchesView(next, true)) return
    const at = list.findIndex((job) => compareJobs(next, job) < 0)
    // Older than every loaded job while more pages remain: it is on a later page.
    if (at === -1 && nextBefore.value) return
    list.splice(at === -1 ? list.length : at, 0, next)
    if (!ticketInfo.value[next.ticket_id]) void loadTicket(next.ticket_id)
    return
  }
  const existing = list[idx]
  if (!existing) return
  const merged = mergeJobFields(existing, next)
  recount(existing.status, merged.status)
  if (matchesView(merged, false)) list[idx] = merged
  else list.splice(idx, 1)
}

// A loaded job changed status: move it between the tab counts until the next read.
function recount(from: string, to: string) {
  const counts = statusCounts.value
  if (from === to || !counts[from]) return
  statusCounts.value = { ...counts, [from]: counts[from] - 1, [to]: (counts[to] ?? 0) + 1 }
}

/** Field-level merge of an event-derived job over known state; event wins. */
function mergeJobFields(existing: AgentJob, next: AgentJob): AgentJob {
  return {
    ...existing,
    ...next,
    agent: next.agent ?? existing.agent ?? null,
    last_message: next.last_message || existing.last_message,
    summary: next.summary || existing.summary,
    session_id: next.session_id || existing.session_id,
    usage: next.usage ?? existing.usage ?? null,
  }
}

// Newest first, as the server pages them.
const compareJobs = (a: AgentJob, b: AgentJob) => b.created_at.localeCompare(a.created_at) || b.id.localeCompare(a.id)

function sortJobs(list: AgentJob[]): AgentJob[] {
  return [...list].sort(compareJobs)
}

async function toggleLogs(id: string) {
  openLogs.value[id] = !openLogs.value[id]
  // A cache entry only proves live events arrived, not that the persisted
  // history was loaded: progress emitted before the stream went live is
  // missing from it. Fetch on every newly-open so the server history is
  // visible while the job is still running; loadLogs dedupes concurrent
  // requests per job.
  if (openLogs.value[id]) {
    await loadLogs(id)
  }
}

function isLogsOpen(id: string) {
  return !!openLogs.value[id]
}

const logEvents = new Map<string, Map<number, AgentJobLogEntry>>()
const logEvictionFloors = new Map<string, number>()
const LOG_BUFFER_LIMIT = 1000

async function loadLogs(id: string) {
  if (logsLoading.value[id]) return
  logsLoading.value[id] = true
  logsError.value[id] = ''
  try {
    const response = await api.getAgentJobLogs(id)
    updateLogEntries(id, response.events)
  } catch (err) {
    logsError.value[id] = errorText(err)
  } finally {
    logsLoading.value[id] = false
  }
}

// Both sources share event identity, so late snapshots and queued broadcasts
// can join without overwriting live output or matching identical chunks.
function updateLogEntries(id: string, entries: AgentJobLogEntry[]) {
  const retained = logEvents.get(id) ?? new Map<number, AgentJobLogEntry>()
  const floor = logEvictionFloors.get(id) ?? 0
  for (const entry of entries) {
    if (!Number.isSafeInteger(entry.sequence) || entry.sequence <= floor || retained.has(entry.sequence)) continue
    retained.set(entry.sequence, entry)
  }
  const ordered = [...retained.values()].sort((a, b) => a.sequence - b.sequence)
  const evicted = ordered.splice(0, Math.max(0, ordered.length - LOG_BUFFER_LIMIT))
  for (const entry of evicted) retained.delete(entry.sequence)
  const newestEvicted = evicted[evicted.length - 1]
  if (newestEvicted) logEvictionFloors.set(id, newestEvicted.sequence)
  logEvents.set(id, retained)
  logsByJob.value = {
    ...logsByJob.value,
    [id]: ordered,
  }
}

async function cancel(id: string) {
  try {
    const response = await api.cancelAgentJob(id)
    if (response.job) {
      mergeJob(response.job)
    }
    scheduleQueueRefresh()
  } catch (err) {
    error.value = errorText(err)
  }
}

const stopAllDialogOpen = ref(false)
const stopAllSubmitting = ref(false)
const stopAllError = ref<string | null>(null)
const stopAllHeadingId = useId()
const stopAllBodyId = useId()

function cancelAll() {
  if (!hasCancelableJobs.value) return
  stopAllError.value = null
  stopAllDialogOpen.value = true
}

function closeStopAllDialog() {
  if (stopAllSubmitting.value) return
  stopAllDialogOpen.value = false
}

async function confirmStopAll() {
  if (stopAllSubmitting.value) return
  // Jobs may have finished while the dialog was open; never mutate without work to do.
  if (!hasCancelableJobs.value) {
    stopAllDialogOpen.value = false
    return
  }
  stopAllError.value = null
  stopAllSubmitting.value = true
  try {
    const response = await api.cancelAllAgentJobs()
    for (const job of response.jobs) mergeJob(job)
    await refreshQueue()
    stopAllDialogOpen.value = false
  } catch (err) {
    // Keep the dialog open so the failure is visible and retry remains possible.
    stopAllError.value = errorText(err)
  } finally {
    stopAllSubmitting.value = false
  }
}

function setMessageDraft(id: string, value: string) {
  messageDrafts.value = {
    ...messageDrafts.value,
    [id]: value,
  }
}

async function sendMessage(id: string) {
  const message = messageDrafts.value[id]?.trim()
  if (!message) return
  try {
    const response = await api.sendAgentJobMessage({ id, message })
    mergeJob(response.job)
    // The input entry renders from its agent_job_input SSE echo, which
    // carries the server sequence and timestamp; a local append could not
    // participate in the sequence-keyed dedup.
    setMessageDraft(id, '')
  } catch (err) {
    error.value = errorText(err)
  }
}

async function answerQuestion(job: AgentJob, option: string) {
  if (!job.question) return
  try {
    const response = await api.answerAgentJob({ id: job.id, request: job.question.request, option })
    mergeJob(response.job)
  } catch (err) {
    error.value = errorText(err)
  }
}

function openTask(taskId: string) {
  openTaskPanel({ taskId })
}

const formatDate = (value?: string | null) => formatDateTime(value, { empty: 'unknown' })

// A hold's reason, unless it is the default the queue names when none was given.
const holdReason = (hold: AgentProviderHold) => {
  const fallback = hold.function ? `${hold.provider} ${hold.function} quota hold` : `${hold.provider} usage hold`
  return hold.reason && hold.reason !== fallback ? hold.reason : ''
}

function setupSse() {
  if (sse) sse.close()
  sseUnsubscribers.splice(0).forEach((fn) => fn())
  sse = useSse('/api/events', {
    kinds: [
      'agent_job_started',
      'agent_job_init',
      'agent_job_progress',
      'agent_job_message',
      'agent_job_tool',
      'agent_job_thought',
      'agent_job_plan',
      'agent_job_input',
      'agent_job_question',
      'agent_job_result',
      'agent_job_completed',
      'agent_job_failed',
      'agent_job_cancelled',
      'agent_job_paused',
      'agent_job_orphaned',
      'agent_job_stalled',
      'agent_queue_changed',
      'task_updated',
    ].join(','),
  })

  const onTaskUpdated = (ev: MessageEvent) => {
    try {
      const id = JSON.parse(ev.data || '{}')?.id
      if (typeof id === 'string' && ticketInfo.value[id]) void loadTicket(id)
    } catch {
      // Ignore malformed payloads.
    }
  }
  sse?.on('task_updated', onTaskUpdated)
  sseUnsubscribers.push(() => sse?.off('task_updated', onTaskUpdated))
  sse?.on('agent_queue_changed', scheduleQueueRefresh)
  sseUnsubscribers.push(() => sse?.off('agent_queue_changed', scheduleQueueRefresh))

  const handlers = [
    'agent_job_started',
    'agent_job_init',
    'agent_job_progress',
    'agent_job_message',
    'agent_job_tool',
    'agent_job_thought',
    'agent_job_plan',
    'agent_job_input',
    'agent_job_question',
    'agent_job_result',
    'agent_job_completed',
    'agent_job_failed',
    'agent_job_cancelled',
    'agent_job_paused',
    'agent_job_orphaned',
    'agent_job_stalled',
  ]

  handlers.forEach((kind) => {
    const wrapped = (ev: MessageEvent) => {
      if (!ev.data) return
      try {
        updateFromEvent(JSON.parse(String(ev.data)) as AgentJobEventPayload | null, kind)
      } catch (err) {
        console.warn('Failed to parse agent job SSE payload', err)
      }
    }
    sse?.on(kind, wrapped)
    sseUnsubscribers.push(() => sse?.off(kind, wrapped))
  })

  // Reconcile whenever the stream (re)opens: events delivered before the
  // first open are lost, and events during a disconnect gap are missed, so
  // the pre-open snapshot cannot be trusted once the stream is live. The
  // reconcile is silent so a slow or dropped fetch can never blank the
  // already-visible list.
  // The first open starts the first load instead (onMounted waits for it), so
  // a page open reads the jobs once.
  sse?.on('open', () => {
    if (!firstLoadStarted) {
      streamOpened?.()
      return
    }
    void refresh({ silent: true })
  })
}

// How long the first load waits for the event stream to open (it usually opens
// within a tenth of a second); past it, the load starts and the open reconciles.
const STREAM_OPEN_WAIT_MS = 1000
let firstLoadStarted = false
let streamOpened: (() => void) | null = null

function waitForStreamOpen(): Promise<void> {
  if (!sse) return Promise.resolve()
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, STREAM_OPEN_WAIT_MS)
    streamOpened = () => {
      clearTimeout(timer)
      resolve()
    }
  })
}

onMounted(async () => {
  setupSse()
  clock = setInterval(() => {
    if (jobs.value.some((job) => job.status === 'running')) now.value = Date.now()
  }, 1000)
  queuePoll = setInterval(() => {
    if (document.visibilityState === 'visible' && movingKey.value === null) void refreshQueue()
  }, QUEUE_POLL_MS)
  void loadProfiles()
  await waitForStreamOpen()
  streamOpened = null
  firstLoadStarted = true
  await refresh()
  await openLinkedJob()
})

// `/agents?job=<id>` (the log's Link) opens that job's log, also when the job
// joins the list later (a job another process runs shows up after the first load).
// A job past the first page shows with its ticket's jobs.
const linkedJob = ref(new URLSearchParams(window.location.search).get('job'))
let linkedJobLookedUp = false
watch(jobs, () => void openLinkedJob())

async function openLinkedJob() {
  const id = linkedJob.value
  if (!id) return
  if (!jobs.value.some((job) => job.id === id)) {
    if (linkedJobLookedUp || loading.value) return
    linkedJobLookedUp = true
    try {
      const { job } = await api.getAgentJob(id)
      activeTab.value = 'all'
      profileFilter.value = ''
      jobSearch.value = ''
      ticketFilter.value = job.ticket_id
    } catch {
      // Not found yet: a job another process runs may still join the list.
      linkedJobLookedUp = false
    }
    return
  }
  linkedJob.value = null
  if (!isLogsOpen(id)) await toggleLogs(id)
  await nextTick()
  document.getElementById(`job-${id}`)?.scrollIntoView?.({ block: 'start' })
}

onBeforeUnmount(() => {
  if (clock) clearInterval(clock)
  if (queuePoll) clearInterval(queuePoll)
  if (queueTimer) clearTimeout(queueTimer)
  if (typingTimer) clearTimeout(typingTimer)
  sseUnsubscribers.splice(0).forEach((fn) => fn())
  sse?.close()
})
</script>

<style scoped>
.agents-page {
  gap: 16px;
}

.agents-overview {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 12px 24px;
}

/* DEV-1059: the queue reads as one line of text ("1 Running · 0 Queued ·
   2 Max parallel"), not as large counters. */
.queue-stats-card {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
  align-items: baseline;
  font-size: 13px;
}

.stat-item {
  display: inline-flex;
  align-items: baseline;
  gap: 4px;
}

.stat-item + .stat-item::before {
  content: '·';
  margin-right: 4px;
  color: var(--color-muted);
}

.stat-value {
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

.stat-label {
  color: var(--color-muted);
}

.queue-card {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.provider-holds {
  display: grid;
  gap: 0.35rem;
  margin: 0;
  padding: 0;
  list-style: none;
}

.provider-holds__reason {
  color: var(--color-muted);
}

.queue-card__header {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  justify-content: space-between;
  gap: 4px 12px;
}

.queue-card__title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
}

.queue-card__subtitle {
  margin: 6px 0 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--color-muted);
}

.queue-card__state {
  font-size: 13px;
  color: var(--color-muted);
}

.queue-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.queue-row {
  display: grid;
  grid-template-columns: 2ch minmax(0, 1fr) auto;
  align-items: start;
  gap: 10px;
  padding: 8px 0;
  border-top: 1px solid var(--color-border);
}

.queue-row__place {
  padding-top: 3px;
  font-size: 13px;
  font-variant-numeric: tabular-nums;
  text-align: right;
  color: var(--color-muted);
}

.queue-row__main {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.queue-row__actions {
  display: flex;
  gap: 2px;
}

.queue-kind {
  padding: 1px 8px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-pill);
  font-size: 12px;
  font-weight: 600;
}

.queue-kind--release,
.queue-kind--merge,
.queue-kind--review {
  border-color: var(--color-accent);
  color: var(--color-accent-strong);
}

.queue-row__priority {
  font-size: 13px;
  font-weight: 600;
}

.queue-row__kept {
  font-size: 12px;
  font-weight: 600;
  color: var(--color-warning-strong);
}

.queue-card__hint {
  flex-basis: 100%;
  font-size: 13px;
  color: var(--color-muted);
}

.queue-card__error {
  font-size: 13px;
  color: var(--color-danger-strong);
}

@media (max-width: 600px) {
  .queue-row {
    grid-template-columns: 2ch minmax(0, 1fr);
  }

  .queue-row__actions {
    grid-column: 2;
  }
}

.queue-row__identity {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.queue-row__time {
  font-size: 12px;
  color: var(--color-muted);
}

.queue-row__waits {
  font-size: 13px;
  color: var(--color-muted);
  overflow-wrap: anywhere;
}

.profile-list {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.profile-chip {
  display: inline-flex;
  align-items: baseline;
  gap: 6px;
  padding: 4px 10px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-pill);
  background: var(--color-surface);
  color: var(--color-fg);
  font-size: 13px;
  cursor: pointer;
}

.profile-chip:hover,
.profile-chip:focus-visible {
  border-color: var(--color-accent);
}

.profile-chip__name {
  font-weight: 600;
}

.profile-chip__meta {
  color: var(--color-muted);
  font-size: 12px;
}

.job-filters {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}

.job-filters__search {
  flex: 1 1 16rem;
  min-width: 0;
}

.job-filters__ticket {
  flex: 0 1 9rem;
  min-width: 0;
}

.load-more {
  display: flex;
  justify-content: center;
}

.filter-tabs {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
  border-bottom: 1px solid var(--color-border);
  padding-bottom: 8px;
}

.filter-tab {
  background: transparent;
  border: none;
  padding: 6px 10px;
  cursor: pointer;
  color: var(--color-muted);
  font-size: 14px;
  border-radius: var(--radius-md);
  display: flex;
  align-items: center;
  gap: 6px;
}

.filter-tab:hover {
  background: var(--color-surface);
  color: var(--color-fg);
}

.filter-tab.active {
  color: var(--color-fg);
  font-weight: 600;
  background: var(--color-surface);
}

.tab-count {
  background: var(--color-border);
  padding: 1px 6px;
  border-radius: var(--radius-popover);
  font-size: 11px;
  font-variant-numeric: tabular-nums;
}

.ticket-group-card {
  padding: 16px;
}

.ticket-group-card__header {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
  padding-bottom: 12px;
  border-bottom: 1px solid var(--color-border);
}

.ticket-group-card__identity {
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
}

.ticket-group-card__title-row {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.ticket-title {
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ticket-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 12px;
  font-size: 12px;
  color: var(--color-muted);
}

.ticket-status {
  font-weight: 600;
  color: var(--color-fg);
}

.ticket-group-card__run {
  flex-shrink: 0;
}

.phase-trail {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
  margin: 0;
  padding: 0;
  list-style: none;
  font-size: 12px;
}

.phase-step {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  color: var(--color-muted);
}

.phase-step + .phase-step::before {
  content: '→';
  margin-right: 4px;
  color: var(--color-muted);
}

.phase-step::after {
  content: '';
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--color-border-strong, var(--color-border));
}

.phase-step--completed::after {
  background: var(--color-success);
}

.phase-step--running::after {
  background: var(--color-accent);
}

.phase-step--queued::after,
.phase-step--paused::after {
  background: var(--color-warning);
}

.phase-step--failed::after,
.phase-step--cancelled::after {
  background: var(--color-danger);
}

.ticket-group-jobs {
  display: grid;
  gap: 10px;
  margin-top: 12px;
}

.job-card {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px 14px;
  border-radius: var(--radius-popover);
  background: var(--color-surface);
  border-left: 3px solid var(--color-border);
  min-width: 0;
}

.job-card.job-running {
  border-left-color: var(--color-accent);
}

.job-card.job-queued,
.job-card.job-paused {
  border-left-color: var(--color-warning);
}

.job-card.job-completed {
  border-left-color: var(--color-success);
}

.job-card.job-failed,
.job-card.job-cancelled {
  border-left-color: var(--color-danger);
}

.job-card__top {
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
}

.job-card__identity {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.job-card__actions {
  display: flex;
  gap: 6px;
  margin-left: auto;
}

.job-runner {
  font-size: 13px;
  color: var(--color-muted);
}

.job-card__meta {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px 12px;
  font-size: 12px;
  color: var(--color-muted);
}

.job-usage {
  font-variant-numeric: tabular-nums;
}

.ticket-cost {
  font-variant-numeric: tabular-nums;
}

.job-exit {
  color: var(--color-danger);
  font-weight: 600;
}

.branch-chip {
  font-family: var(--font-mono);
  font-size: 11px;
  padding: 1px 6px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--color-border);
  color: var(--color-fg);
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.job-summary {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 2px;
}

.job-summary__text {
  font-size: 14px;
  line-height: 1.5;
  overflow-wrap: anywhere;
}

.job-summary__text--tool {
  margin: 0;
  font-family: var(--font-mono);
  font-size: 12px;
  color: var(--color-muted);
  white-space: pre-wrap;
}

.ticket-group-card__title-row .chip {
  flex-shrink: 0;
  white-space: nowrap;
}

.job-summary__text--clamped {
  max-height: 4.5em;
  overflow: hidden;
  /* Mask: only alpha matters, so the colour is irrelevant to theming. */
  mask-image: linear-gradient(to bottom, #000 60%, transparent);
}

.link-button {
  padding: 0;
  border: none;
  background: none;
  color: var(--color-accent-strong);
  font-size: 12px;
  cursor: pointer;
}

.status-chip,
.phase-chip {
  display: inline-flex;
  align-items: center;
  border-radius: var(--radius-pill);
  padding: 1px 8px;
  font-size: 12px;
  font-weight: 600;
}

.status-chip {
  font-size: 12px;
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
  color: var(--color-danger);
  background: color-mix(in oklab, var(--color-danger) 15%, transparent);
}

.phase-chip {
  border: 1px solid var(--color-border);
  color: var(--color-fg);
  font-weight: 500;
}

.log-panel {
  margin-top: 4px;
  padding-top: 10px;
  border-top: 1px solid var(--color-border);
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.job-message {
  display: flex;
  gap: 8px;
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

.job-message :deep(input) {
  flex: 1 1 auto;
  min-width: 0;
}

.stop-all-dialog {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.stop-all-dialog__title {
  margin: 0;
  font-size: 18px;
}

.stop-all-dialog__message {
  margin: 0;
  color: var(--color-muted);
}

.stop-all-dialog__error {
  margin: 0;
}

.stop-all-dialog__actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}

@media (max-width: 640px) {
  .ticket-group-card {
    padding: 12px;
  }

  .ticket-group-card__header {
    flex-direction: column;
  }

  .ticket-title {
    white-space: normal;
  }
}
</style>
