<template>
  <section class="col agents-page">
    <PageHeader reload-label="Refresh jobs" :reloading="loading" @reload="refreshAll()">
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

    <AgentQueueState v-if="queue" :queue="queue" :stats="queueStats" :queues="queues" />

    <AgentSetupPanel
      v-if="profilesLoaded && !profiles.length"
      :installed="installedRunners"
      :project="profilesProject"
      @added="loadProfiles"
    />

    <template v-if="profiles.length || jobs.length || activeJobs.length || !profilesLoaded">
      <div v-if="error" class="error" role="alert">{{ error }}</div>

      <UiCard class="agents-section" data-testid="agent-running" aria-label="Running now">
        <div class="agents-section__header">
          <h2 class="section-title">Running now</h2>
          <span class="section-note">{{ runningJobs.length }}</span>
        </div>
        <p v-if="!runningJobs.length" class="section-empty">Nothing is running.</p>
        <ul v-else class="job-rows">
          <li v-for="job in runningJobs" :key="job.id">
            <button
              type="button"
              class="job-row job-row--running"
              :class="{ 'job-row--selected': job.id === selectedJobId }"
              data-testid="agent-running-job"
              :data-job-id="job.id"
              @click="selectJob(job)"
            >
              <span class="job-row__ticket">
                <span class="ticket-id">{{ job.ticket_id }}</span>
                <span class="ticket-title">{{ ticketInfo[job.ticket_id]?.title }}</span>
              </span>
              <span class="job-row__agent">{{ job.agent ? `@${job.agent}` : job.runner }}</span>
              <span class="job-row__num" :title="formatDate(job.started_at || job.created_at)">{{
                jobDuration(job, now) || job.status
              }}</span>
              <span class="job-row__last">
                <span v-if="job.question" class="job-row__asks">Asks: {{ job.question.title }}</span>
                <template v-else>{{ firstLine(job.last_message) }}</template>
              </span>
              <span class="job-row__num">{{ costOf(job) }}</span>
            </button>
          </li>
        </ul>
      </UiCard>

      <UiCard class="agents-section" data-testid="agent-queue" aria-label="Queue">
        <div class="agents-section__header">
          <h2 class="section-title">Queue</h2>
          <span class="section-note" data-testid="agent-queue-count"
            >{{ queueCount }} waiting<template v-if="queueCount"> · starts top first</template></span
          >
        </div>
        <div v-if="moveError" class="queue-error" role="alert">{{ moveError }}</div>
        <p v-if="!queueCount && !queueParked" class="section-empty">Nothing waits.</p>
        <ol v-if="queue?.pending.length" class="queue-list">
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
        <ul v-if="queuedJobs.length" class="job-rows">
          <li v-for="job in queuedJobs" :key="job.id">
            <button
              type="button"
              class="job-row job-row--queued"
              :class="{ 'job-row--selected': job.id === selectedJobId }"
              data-testid="agent-queued-job"
              :data-job-id="job.id"
              @click="selectJob(job)"
            >
              <span class="job-row__ticket">
                <span class="ticket-id">{{ job.ticket_id }}</span>
                <span class="ticket-title">{{ ticketInfo[job.ticket_id]?.title }}</span>
              </span>
              <span class="job-row__agent">{{ job.agent ? `@${job.agent}` : job.runner }}</span>
              <span class="job-row__num" :title="formatDate(job.created_at)">{{ ageOf(job.created_at) }}</span>
              <span class="job-row__last">Queued in this server</span>
              <span class="job-row__num"></span>
            </button>
          </li>
        </ul>
        <details v-if="queueParked" class="queue-parked" data-testid="agent-queue-parked-group">
          <summary>
            Waiting for prerequisites <strong>{{ queueParked }}</strong>
          </summary>
          <ul class="queue-list">
            <li
              v-for="entry in queue?.waiting_for_prerequisites"
              :key="`${entry.ticket_id}:${entry.agent}`"
              class="queue-row queue-row--parked"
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
        </details>
      </UiCard>

      <UiCard class="agents-section" data-testid="agent-history" aria-label="History">
        <div class="agents-section__header">
          <h2 class="section-title">History</h2>
          <span v-if="activeTab === 'all'" class="section-note">failures first</span>
        </div>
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
            <span class="tab-count">{{ tab.count }}</span>
          </button>
        </div>

        <div class="job-filters" role="search" aria-label="Find jobs">
          <UiInput
            v-model="jobSearch"
            type="search"
            class="job-filters__search"
            placeholder="Search ticket, title or summary"
            aria-label="Search jobs"
          />
          <UiSelect v-model="profileFilter" aria-label="Agent">
            <option value="">All agents</option>
            <option v-for="option in profileOptions" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </UiSelect>
          <UiInput v-model="ticketFilter" class="job-filters__ticket" placeholder="Ticket ID" aria-label="Ticket" />
          <button v-if="hasJobFilters" type="button" class="link-button" @click="clearJobFilters">Clear</button>
        </div>

        <div v-if="loading && !jobs.length" class="muted">Loading jobs…</div>
        <UiEmptyState
          v-else-if="!jobs.length"
          :title="
            hasJobFilters ? 'No jobs match' : activeTab === 'all' ? 'No finished jobs yet' : `No ${activeTab} jobs`
          "
          :description="
            hasJobFilters
              ? 'Change the search or the filters to see more jobs.'
              : activeTab === 'all'
                ? 'Assign a ticket to an agent profile (for example @implement), or use Run agent to start a job.'
                : 'Jobs with this status will show up here.'
          "
        />
        <template v-else>
          <ul class="job-rows">
            <li v-for="job in jobs" :key="job.id">
              <button
                type="button"
                class="job-row job-row--history"
                :class="{ 'job-row--selected': job.id === selectedJobId }"
                data-testid="agent-history-job"
                :data-job-id="job.id"
                @click="selectJob(job)"
              >
                <span class="job-row__status" :class="`job-row__status--${job.status}`">{{
                  statusLabel(job.status)
                }}</span>
                <span class="job-row__ticket">
                  <span class="ticket-id">{{ job.ticket_id }}</span>
                  <span class="ticket-title">{{ ticketInfo[job.ticket_id]?.title }}</span>
                </span>
                <span class="job-row__agent">{{ job.agent ? `@${job.agent}` : job.runner }}</span>
                <span class="job-row__num" :title="formatDate(job.finished_at || job.created_at)">{{
                  formatRelativeTime(job.finished_at || job.created_at)
                }}</span>
                <span class="job-row__num">{{ costOf(job) }}</span>
              </button>
            </li>
          </ul>
          <div class="history-footer">
            <span class="section-note">{{ jobs.length }} of {{ historyTotal }}</span>
            <UiButton
              v-if="nextBefore"
              variant="ghost"
              type="button"
              data-testid="agent-jobs-load-more"
              :disabled="loadingMore"
              @click="loadMore"
            >
              {{ loadingMore ? 'Loading…' : 'Older jobs' }}
            </UiButton>
          </div>
        </template>
      </UiCard>

      <AgentProfilesTable v-if="profiles.length" :profiles="profiles" @run="(agent) => openRunDialog({ agent })" />
    </template>
  </section>

  <AgentJobDetail
    v-model:instructions-open="detailInstructionsOpen"
    v-model:message-draft="detailMessageDraft"
    :job="selectedJob"
    :ticket="selectedJob ? ticketInfo[selectedJob.ticket_id] : undefined"
    :entries="selectedJob ? logsByJob[selectedJob.id] || [] : []"
    :logs-loading="!!(selectedJob && logsLoading[selectedJob.id])"
    :logs-error="(selectedJob && logsError[selectedJob.id]) || ''"
    :now="now"
    :can-run="profiles.length > 0"
    @close="closeDetail"
    @select="selectJob"
    @cancel="cancel"
    @send="sendMessage"
    @answer="answerQuestion"
    @open-ticket="openTicketFromDetail"
    @run-again="runAgain"
  />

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
import { computed, inject, onBeforeUnmount, onMounted, reactive, ref, useId, watch } from 'vue'
import { routerKey } from 'vue-router'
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
  AgentFolderQueue,
  AgentQueueMove,
  AgentQueueOverview,
  AgentQueueStats,
  AgentQueuedTicket,
} from '../api/types'
import AgentJobDetail from '../components/AgentJobDetail.vue'
import AgentProfilesTable from '../components/AgentProfilesTable.vue'
import AgentQueueState from '../components/AgentQueueState.vue'
import AgentRunDialog from '../components/AgentRunDialog.vue'
import IconGlyph from '../components/IconGlyph.vue'
import AgentSetupPanel from '../components/AgentSetupPanel.vue'
import MarkdownContent from '../components/MarkdownContent.vue'
import { formatCost, isFailedJob, jobDuration } from '../utils/agentJobs'
import UiButton from '../components/UiButton.vue'
import UiCard from '../components/UiCard.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiInput from '../components/UiInput.vue'
import UiModal from '../components/UiModal.vue'
import UiSelect from '../components/UiSelect.vue'
import { useSse } from '../composables/useSse'
import { useTaskPanelController } from '../composables/useTaskPanelController'

// The page in sections (DEV-1327, the owner's layout A): what runs, what waits,
// the finished jobs paged with failures first, and one job's details in a drawer.

/** The finished jobs of the History tab; the running and queued ones are in `activeJobs`. */
const jobs = ref<AgentJob[]>([])
/** Running and queued jobs, read apart from the history's filters. */
const activeJobs = ref<AgentJob[]>([])
const queueStats = ref<AgentQueueStats | null>(null)
// The tickets waiting in the queue of every process, which have no job yet (DEV-771).
const queue = ref<AgentQueueOverview | null>(null)
// Each served folder's queue on a hub, for the state strip (DEV-1326).
const queues = ref<Record<string, AgentFolderQueue> | null>(null)
const loading = ref(true)
const error = ref('')
type JobTab = 'all' | 'failed' | 'completed'
const activeTab = ref<JobTab>('all')
// The history reads one page at a time; the server filters, counts and names the
// tickets (DEV-1325), so a history of thousands of jobs stays cheap.
const PAGE_SIZE = 50
// Running and queued jobs read at once; more would be a stuck queue, not a page.
const ACTIVE_LIMIT = 200
const nextBefore = ref<string | null>(null)
const loadingMore = ref(false)
const statusCounts = ref<Record<string, number>>({})
const agentNames = ref<string[]>([])
const RUNNING_STATUSES = ['running', 'starting']
const QUEUED_STATUSES = ['queued', 'pending']
const ACTIVE_STATUSES = [...RUNNING_STATUSES, ...QUEUED_STATUSES]
const TAB_STATUSES: Record<JobTab, string[]> = {
  all: ['failed', 'cancelled', 'paused', 'completed'],
  failed: ['failed', 'cancelled'],
  completed: ['completed'],
}
const { openTaskPanel } = useTaskPanelController()
const logsByJob = ref<Record<string, AgentJobLogEntry[]>>({})
const logsLoading = ref<Record<string, boolean>>({})
const logsError = ref<Record<string, string>>({})
const messageDrafts = ref<Record<string, string>>({})
const instructionsOpen = ref<Record<string, boolean>>({})

const profiles = ref<AgentProfileInfo[]>([])
const profilesLoaded = ref(false)
const installedRunners = ref<string[]>([])
const profilesProject = ref<string | null>(null)
const ticketInfo = ref<Record<string, { title: string; status: string; assignee?: string | null }>>({})
const runDialog = reactive<{ open: boolean; ticket?: string; agent?: string | null }>({ open: false })
// Ticks while a job runs so its duration stays current.
const now = ref(Date.now())
// A queued job's age, kept current by the clock while jobs are active.
function ageOf(value: string): string {
  return now.value ? formatRelativeTime(value) : ''
}
let clock: ReturnType<typeof setInterval> | null = null
// Other processes change the queue without job events; read it again now and then.
let queuePoll: ReturnType<typeof setInterval> | null = null
const QUEUE_POLL_MS = 15000

const runningJobs = computed(() => activeJobs.value.filter((job) => RUNNING_STATUSES.includes(job.status)))
const queuedJobs = computed(() => activeJobs.value.filter((job) => QUEUED_STATUSES.includes(job.status)))
const queueParked = computed(() => queue.value?.waiting_for_prerequisites.length ?? 0)
const queueCount = computed(() => (queue.value?.pending.length ?? 0) + queuedJobs.value.length)

function applyQueue(response: AgentJobListResponse) {
  queueStats.value = response.queue_stats || null
  queue.value = response.queue || null
  queues.value = response.queues ?? null
  applyTickets(response)
}

function applyTickets(response: AgentJobListResponse) {
  if (response.tickets) ticketInfo.value = { ...ticketInfo.value, ...response.tickets }
}

/** The server-side filters of the history. */
function viewQuery(): AgentJobListQuery {
  return {
    status: TAB_STATUSES[activeTab.value].join(','),
    agent: profileFilter.value || undefined,
    ticket_id: ticketFilter.value.trim() || undefined,
    q: jobSearch.value.trim() || undefined,
    order: activeTab.value === 'all' ? 'failed_first' : undefined,
    tickets: true,
  }
}

// Job events come in bursts; read the running jobs and the queue once they settle.
let queueTimer: ReturnType<typeof setTimeout> | null = null
function scheduleQueueRefresh() {
  if (queueTimer) clearTimeout(queueTimer)
  queueTimer = setTimeout(() => {
    queueTimer = null
    void refreshActive()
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
const firstLine = (text?: string | null) => (text ?? '').split('\n', 1)[0] ?? ''
const costOf = (job: AgentJob) => (job.usage?.cost_usd !== undefined ? formatCost(job.usage.cost_usd) : '')

function statusLabel(status: string) {
  if (status === 'completed') return '✓ Done'
  if (status === 'failed') return '✕ Failed'
  if (status === 'cancelled') return '✕ Stopped'
  if (status === 'paused') return '⏸ Paused'
  return status
}

// Search and filters of the history; the tabs count what they leave.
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

/** Whether a job belongs in the history as filtered; `inserting` also checks the search text. */
function matchesView(job: AgentJob, inserting: boolean) {
  return TAB_STATUSES[activeTab.value].includes(job.status) && matchesFilters(job, inserting)
}

/** Whether a job matches the history's filters besides the tab, which the counts follow. */
function matchesFilters(job: AgentJob, inserting: boolean) {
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
const tabs = computed(() => [
  { value: 'all' as const, label: 'All', count: countOf(...TAB_STATUSES.all) },
  { value: 'failed' as const, label: 'Failed', count: countOf(...TAB_STATUSES.failed) },
  { value: 'completed' as const, label: 'Completed', count: countOf(...TAB_STATUSES.completed) },
])
const historyTotal = computed(() => countOf(...TAB_STATUSES[activeTab.value]))

// The running and queued jobs are read apart from the history, and events keep them current.
const hasCancelableJobs = computed(() => activeJobs.value.length > 0)
const ticketSuggestions = computed(() => [...new Set([...activeJobs.value, ...jobs.value].map((job) => job.ticket_id))])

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
    // The ticket may be deleted or unreadable; the row still shows its ID.
  } finally {
    ticketRequests.delete(id)
  }
}

// Automation moves the ticket right after a job event; read it again shortly after.
function refreshTicketSoon(id: string) {
  setTimeout(() => void loadTicket(id), 400)
}

function openRunDialog(prefill: { ticket?: string; agent?: string | null } = {}) {
  runDialog.ticket = prefill.ticket
  runDialog.agent = prefill.agent
  runDialog.open = true
}

// The run dialog opens over the page, so the drawer closes first.
function runAgain(job: AgentJob) {
  void closeDetail()
  openRunDialog({ ticket: job.ticket_id, agent: job.agent })
}

function onRunStarted(job: AgentJob) {
  runDialog.open = false
  mergeJob(job)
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
let activeSeq = 0

/** A list response with the events that arrived during its flight merged over it. */
function withRecentEvents(listed: AgentJob[], seqAtRequest: number, belongs: (job: AgentJob) => boolean) {
  const byId = new Map(listed.map((existing) => [existing.id, existing]))
  for (const { job: next, seq } of recentEventJobs.values()) {
    if (seq <= seqAtRequest) continue
    const existing = byId.get(next.id)
    const merged = existing ? mergeJobFields(existing, next) : next
    if (belongs(merged)) byId.set(next.id, merged)
    else byId.delete(next.id)
  }
  return [...byId.values()]
}

const isActiveStatus = (job: AgentJob) => ACTIVE_STATUSES.includes(job.status)

/** The running and queued jobs and the queue, without the history's filters. */
async function refreshActive() {
  const mine = ++activeSeq
  const seqAtRequest = eventSeq
  try {
    const response = await api.listAgentJobs({ active: true, limit: ACTIVE_LIMIT, tickets: true })
    if (mine !== activeSeq) return
    activeJobs.value = sortActive(withRecentEvents(response.jobs, seqAtRequest, isActiveStatus))
    applyQueue(response)
  } catch {
    // The next refresh tries again.
  }
}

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
    jobs.value = sortJobs(withRecentEvents(jobsResponse.jobs, seqAtRequest, (job) => matchesView(job, true)))
    nextBefore.value = jobsResponse.next_before ?? null
    statusCounts.value = jobsResponse.status_counts ?? {}
    agentNames.value = jobsResponse.agents ?? []
    applyTickets(jobsResponse)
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

function refreshAll(options: { silent?: boolean } = {}) {
  return Promise.all([refresh(options), refreshActive()])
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
 * Applies a job from an event or an answer in place: a running or queued job
 * is in Running or Queue, a finished one joins the history at its place when
 * it matches the filters, and leaves it when it no longer does.
 */
function mergeJob(next: AgentJob) {
  const activeIdx = activeJobs.value.findIndex((job) => job.id === next.id)
  const historyIdx = jobs.value.findIndex((job) => job.id === next.id)
  const known =
    activeJobs.value[activeIdx] ??
    jobs.value[historyIdx] ??
    (detailJob.value?.id === next.id ? detailJob.value : undefined)
  const merged = known ? mergeJobFields(known, next) : next
  if (matchesFilters(merged, !known)) {
    if (known) recount(known.status, merged.status)
    else statusCounts.value = { ...statusCounts.value, [merged.status]: (statusCounts.value[merged.status] ?? 0) + 1 }
  }
  if (detailJob.value?.id === merged.id) detailJob.value = merged

  if (isActiveStatus(merged)) {
    if (activeIdx === -1) activeJobs.value = sortActive([...activeJobs.value, merged])
    else activeJobs.value[activeIdx] = merged
  } else if (activeIdx !== -1) {
    activeJobs.value.splice(activeIdx, 1)
  }

  const list = jobs.value
  if (historyIdx === -1) {
    if (!matchesView(merged, true)) return
    const at = list.findIndex((job) => compareJobs(merged, job) < 0)
    // Past every loaded job while more pages remain: it is on a later page.
    if (at === -1 && nextBefore.value) return
    list.splice(at === -1 ? list.length : at, 0, merged)
    if (!ticketInfo.value[merged.ticket_id]) void loadTicket(merged.ticket_id)
    return
  }
  if (matchesView(merged, false)) list[historyIdx] = merged
  else list.splice(historyIdx, 1)
  if (!known && !ticketInfo.value[merged.ticket_id]) void loadTicket(merged.ticket_id)
}

// A job changed status: move it between the tab counts until the next read.
function recount(from: string, to: string) {
  const counts = statusCounts.value
  if (from === to) return
  statusCounts.value = { ...counts, [from]: Math.max(0, (counts[from] ?? 0) - 1), [to]: (counts[to] ?? 0) + 1 }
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
    worktree_path: next.worktree_path || existing.worktree_path,
    worktree_branch: next.worktree_branch || existing.worktree_branch,
    usage: next.usage ?? existing.usage ?? null,
  }
}

// Newest first, as the server pages them; on All failed and cancelled jobs first.
const failedRank = (job: AgentJob) => (activeTab.value === 'all' && !isFailedJob(job) ? 1 : 0)
const compareJobs = (a: AgentJob, b: AgentJob) =>
  failedRank(a) - failedRank(b) || b.created_at.localeCompare(a.created_at) || b.id.localeCompare(a.id)

function sortJobs(list: AgentJob[]): AgentJob[] {
  return [...list].sort(compareJobs)
}

// Running jobs oldest first, so a new one joins at the bottom; the queue in its order.
function sortActive(list: AgentJob[]): AgentJob[] {
  return [...list].sort((a, b) => a.created_at.localeCompare(b.created_at) || a.id.localeCompare(b.id))
}

// The job the drawer shows: the live one of the lists, else the one picked from
// the chain or a link.
const selectedJobId = ref<string | null>(null)
const detailJob = ref<AgentJob | null>(null)
const selectedJob = computed(() => {
  const id = selectedJobId.value
  if (!id) return null
  return activeJobs.value.find((job) => job.id === id) ?? jobs.value.find((job) => job.id === id) ?? detailJob.value
})

const detailInstructionsOpen = computed({
  get: () => (selectedJobId.value ? !!instructionsOpen.value[selectedJobId.value] : false),
  set: (value: boolean) => {
    if (selectedJobId.value) instructionsOpen.value = { ...instructionsOpen.value, [selectedJobId.value]: value }
  },
})
const detailMessageDraft = computed({
  get: () => (selectedJobId.value ? (messageDrafts.value[selectedJobId.value] ?? '') : ''),
  set: (value: string) => {
    if (selectedJobId.value) messageDrafts.value = { ...messageDrafts.value, [selectedJobId.value]: value }
  },
})

function selectJob(job: AgentJob) {
  selectedJobId.value = job.id
  detailJob.value = job
  if (!ticketInfo.value[job.ticket_id]) void loadTicket(job.ticket_id)
  // A log a live event started holds only what arrived since; read the saved one.
  void loadLogs(job.id)
}

function closeDetail(): Promise<void> {
  selectedJobId.value = null
  detailJob.value = null
  return forgetJobLink()
}

// The task panel writes its query from the current route: drop `?job=` first.
async function openTicketFromDetail(id: string) {
  await closeDetail()
  openTask(id)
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
    await refreshActive()
    stopAllDialogOpen.value = false
  } catch (err) {
    // Keep the dialog open so the failure is visible and retry remains possible.
    stopAllError.value = errorText(err)
  } finally {
    stopAllSubmitting.value = false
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
    messageDrafts.value = { ...messageDrafts.value, [id]: '' }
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

const JOB_EVENT_KINDS = [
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

function setupSse() {
  if (sse) sse.close()
  sseUnsubscribers.splice(0).forEach((fn) => fn())
  sse = useSse('/api/events', {
    kinds: [...JOB_EVENT_KINDS, 'agent_queue_changed', 'task_updated'].join(','),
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

  JOB_EVENT_KINDS.forEach((kind) => {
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
    void refreshAll({ silent: true })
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
    if (activeJobs.value.length) now.value = Date.now()
  }, 1000)
  queuePoll = setInterval(() => {
    if (document.visibilityState === 'visible' && movingKey.value === null) void refreshActive()
  }, QUEUE_POLL_MS)
  void loadProfiles()
  await waitForStreamOpen()
  streamOpened = null
  firstLoadStarted = true
  await refreshAll()
  await openLinkedJob()
})

// `/agents?job=<id>` (the log's Link) opens that job's drawer, also for a job
// past the first page or one no list shows yet.
async function openLinkedJob() {
  const id = new URLSearchParams(window.location.search).get('job')
  if (!id) return
  const listed = activeJobs.value.find((job) => job.id === id) ?? jobs.value.find((job) => job.id === id)
  if (listed) {
    selectJob(listed)
    return
  }
  try {
    const { job } = await api.getAgentJob(id)
    selectJob(job)
  } catch (err) {
    error.value = `Couldn't open job ${id}: ${errorText(err)}`
  }
}

const router = inject(routerKey, null)

// Closing the drawer drops `?job=` so a reload doesn't open it again (DEV-1343).
// Through the router, so `route.query` agrees and the task panel doesn't write it back.
async function forgetJobLink() {
  if (!router) return
  const route = router.currentRoute.value
  if (route.query.job === undefined) return
  const { job: _job, ...query } = route.query
  await router.replace({ path: route.path, query, hash: route.hash })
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

.agents-section {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.agents-section__header {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 10px;
}

.section-title {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
}

.section-note {
  font-size: 13px;
  color: var(--color-muted);
  font-variant-numeric: tabular-nums;
}

.section-empty {
  margin: 0;
  font-size: 13px;
  color: var(--color-muted);
}

.job-rows {
  display: flex;
  flex-direction: column;
  margin: 0;
  padding: 0;
  list-style: none;
}

.job-row {
  display: grid;
  grid-template-columns: minmax(0, 2.4fr) minmax(5rem, 0.6fr) 7.5rem minmax(0, 2fr) 4.5rem;
  align-items: center;
  gap: 4px 12px;
  width: 100%;
  padding: 8px;
  border: 0;
  border-top: 1px solid var(--color-border);
  background: transparent;
  color: var(--color-fg);
  font: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}

.job-row--history {
  grid-template-columns: 6.5rem minmax(0, 3fr) minmax(5rem, 0.8fr) 7.5rem 4.5rem;
}

.job-row:hover {
  background: var(--color-surface);
}

.job-row:focus-visible {
  outline: none;
  box-shadow: var(--focus-ring);
}

.job-row--selected {
  background: color-mix(in oklab, var(--color-accent) 12%, transparent);
}

.job-row__ticket {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.ticket-id {
  flex-shrink: 0;
  padding: 1px 6px;
  border-radius: var(--radius-sm);
  background: var(--color-surface);
  border: 1px solid var(--color-border);
  font-family: var(--font-mono);
  font-size: 12px;
  font-weight: 600;
}

.ticket-title {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.job-row__agent {
  font-weight: 600;
  color: var(--color-accent-strong);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.job-row__num {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  text-align: right;
  color: var(--color-muted);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

.job-row__last {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-family: var(--font-mono);
  font-size: 12px;
  color: var(--color-muted);
}

.job-row__asks {
  font-family: var(--font-sans, inherit);
  font-weight: 600;
  color: var(--color-warning-strong);
}

.job-row__status {
  font-weight: 600;
  white-space: nowrap;
}

.job-row__status--completed {
  color: var(--color-success);
}

.job-row__status--failed,
.job-row__status--cancelled {
  color: var(--color-danger);
}

.job-row__status--paused {
  color: var(--color-warning);
}

.history-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.queue-list {
  display: flex;
  flex-direction: column;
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

.queue-row--parked {
  display: block;
  padding-left: 8px;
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

.queue-row__identity {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.queue-row__identity .ticket-title {
  font-weight: 600;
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

.queue-row__time {
  font-size: 12px;
  color: var(--color-muted);
}

.queue-row__waits {
  font-size: 13px;
  color: var(--color-muted);
  overflow-wrap: anywhere;
}

.queue-error {
  font-size: 13px;
  color: var(--color-danger-strong);
}

.queue-parked {
  border-top: 1px solid var(--color-border);
  padding-top: 8px;
  font-size: 13px;
}

.queue-parked summary {
  cursor: pointer;
  color: var(--color-muted);
}

.phase-chip {
  display: inline-flex;
  align-items: center;
  border-radius: var(--radius-pill);
  padding: 1px 8px;
  border: 1px solid var(--color-border);
  font-size: 12px;
  font-weight: 500;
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

.filter-tabs {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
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

.link-button {
  padding: 0;
  border: none;
  background: none;
  color: var(--color-accent-strong);
  font-size: 12px;
  cursor: pointer;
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

@media (max-width: 760px) {
  .job-row,
  .job-row--history {
    grid-template-columns: minmax(0, 1fr) auto;
  }

  .job-row__ticket {
    grid-column: 1 / -1;
  }

  .job-row__ticket .ticket-title {
    white-space: normal;
  }

  .job-row__last {
    grid-column: 1 / -1;
  }

  .queue-row {
    grid-template-columns: 2ch minmax(0, 1fr);
  }

  .queue-row__actions {
    grid-column: 2;
  }
}
</style>
