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

    <!-- Outside the block below, which unmounts while profiles load: one usage read per visit. -->
    <AgentUsagePanel />

    <AgentSetupPanel
      v-if="profilesLoaded && !profiles.length"
      :installed="installedRunners"
      :project="profilesProject"
      @added="loadProfiles"
    />

    <template v-if="profiles.length || jobs.length || activeJobs.length || !profilesLoaded">
      <div v-if="error" class="error" role="alert">{{ error }}</div>

      <UiCard
        v-if="odd.length"
        class="agents-section agents-attention"
        data-testid="agent-attention"
        aria-label="Needs attention"
      >
        <div class="agents-section__header">
          <h2 class="section-title">Needs attention</h2>
          <span class="section-note">Agent work that runs away</span>
        </div>
        <ul class="attention-rows">
          <li
            v-for="entry in odd"
            :key="`${entry.kind}:${entry.profile ?? entry.ticket_id}`"
            class="attention-row"
            data-testid="agent-attention-entry"
            :data-kind="entry.kind"
          >
            <button v-if="entry.ticket_id" class="chip" type="button" @click="openTask(entry.ticket_id)">
              {{ entry.ticket_id }}
            </button>
            <span class="attention-row__text">{{ attentionText(entry) }}</span>
            <button type="button" class="link-button" data-testid="agent-attention-show" @click="showOdd(entry)">
              Show jobs
            </button>
          </li>
        </ul>
      </UiCard>

      <AgentActivity24h
        :feed="statusFeed"
        :error="statusError"
        :loading="statusLoading"
        @retry="loadStatus()"
        @open-job="openJobById"
      />

      <UiCard class="agents-section" data-testid="agent-running" aria-label="Running now">
        <div class="agents-section__header">
          <h2 class="section-title">Running now</h2>
          <span v-if="activeLoaded" class="section-note">{{ runningJobs.length }}</span>
        </div>
        <div v-if="activeError" class="read-error" role="alert">
          <span>Couldn't load the running jobs: {{ activeError }}</span>
          <UiButton
            type="button"
            data-testid="agent-running-retry"
            aria-label="Retry loading the running jobs"
            :disabled="activeLoading"
            @click="refreshActive()"
            >Retry</UiButton
          >
        </div>
        <p v-else-if="!activeLoaded" class="section-empty">Loading…</p>
        <p v-else-if="!runningJobs.length" class="section-empty">Nothing is running.</p>
        <ul v-if="runningJobs.length" class="job-rows">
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
          <span v-if="activeLoaded" class="section-note" data-testid="agent-queue-count"
            >{{ queueCount }} waiting<template v-if="queueCount"> · starts top first</template></span
          >
        </div>
        <div v-if="moveError" class="queue-error" role="alert">{{ moveError }}</div>
        <div v-if="activeError" class="read-error" role="alert">
          <span>Couldn't load the queue: {{ activeError }}</span>
          <UiButton
            type="button"
            data-testid="agent-queue-retry"
            aria-label="Retry loading the queue"
            :disabled="activeLoading"
            @click="refreshActive()"
            >Retry</UiButton
          >
        </div>
        <p v-else-if="!activeLoaded" class="section-empty">Loading…</p>
        <p v-else-if="!queueCount && !queueParked && !queue?.pending.length" class="section-empty">Nothing waits.</p>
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
                <span class="queue-kind" :class="{ 'queue-kind--first': firstKinds.has(entry.kind) }">{{
                  entry.kind
                }}</span>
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

      <AgentHostsCard
        :feed="statusFeed"
        :error="statusError"
        :loading="statusLoading"
        @retry="loadStatus()"
        @open-job="openJobById"
      />

      <AgentQueueState
        v-if="queue"
        :queue="queue"
        :stats="queueStats"
        :queues="queues"
        :stall="stall"
        :machine="statusFeed?.machine"
      />

      <UiCard class="agents-section" data-testid="agent-history" aria-label="History">
        <div class="agents-section__header">
          <h2 v-if="traceTicket" class="section-title" data-testid="agent-trace-title">
            Jobs on {{ traceTicket }}<template v-if="withChildren"> and its sub-tickets</template>
          </h2>
          <h2 v-else class="section-title">History</h2>
          <span v-if="traceTicket" class="section-note" data-testid="agent-trace-note">{{ traceNote }}</span>
          <span v-else-if="activeTab === 'all'" class="section-note">failures first</span>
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
            <span v-if="tab.count !== null" class="tab-count">{{ tab.count }}</span>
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
          <UiInput v-model="ticketFilter" class="job-filters__ticket" placeholder="Ticket ID" aria-label="Ticket" />
          <label v-if="traceTicket" class="job-filters__children">
            <input v-model="withChildren" type="checkbox" data-testid="agent-trace-children" />
            With sub-tickets
          </label>
          <UiSelect v-if="projectOptions.length > 1 || projectFilter" v-model="projectFilter" aria-label="Project">
            <option value="">All projects</option>
            <option v-for="name in projectOptions" :key="name" :value="name">{{ name }}</option>
          </UiSelect>
          <UiSelect v-model="profileFilter" aria-label="Agent">
            <option value="">All agents</option>
            <option v-for="option in profileOptions" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </UiSelect>
          <UiSelect v-if="providerOptions.length > 1 || providerFilter" v-model="providerFilter" aria-label="Provider">
            <option value="">All providers</option>
            <option v-for="name in providerOptions" :key="name" :value="name">{{ name }}</option>
          </UiSelect>
          <UiSelect v-if="modelOptions.length > 1 || modelFilter" v-model="modelFilter" aria-label="Model">
            <option value="">All models</option>
            <option v-for="name in modelOptions" :key="name" :value="name">{{ name }}</option>
          </UiSelect>
          <UiSelect v-model="rangeFilter" aria-label="Time range">
            <option v-for="option in RANGE_OPTIONS" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </UiSelect>
          <button v-if="hasJobFilters" type="button" class="link-button" @click="clearJobFilters">Clear</button>
        </div>

        <div v-if="loading && !jobs.length" class="muted">Loading jobs…</div>
        <div v-else-if="historyError && !jobs.length" class="read-error" role="alert" data-testid="agent-history-error">
          <span>Couldn't read the jobs: {{ historyError }}</span>
          <UiButton variant="ghost" type="button" @click="refresh()">Retry</UiButton>
        </div>
        <UiEmptyState
          v-else-if="!jobs.length"
          :title="
            traceTicket && !jobSearch.trim() && activeTab === 'all'
              ? `No jobs on ${traceTicket}${withChildren ? ' or its sub-tickets' : ''}`
              : hasJobFilters
                ? 'No jobs match'
                : activeTab === 'all'
                  ? 'No finished jobs yet'
                  : `No ${activeTab} jobs`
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
          <ol v-if="traceTicket" class="trace-rows" data-testid="agent-trace">
            <li
              v-for="job in jobs"
              :key="job.id"
              class="trace-row"
              :class="{ 'trace-row--selected': job.id === selectedJobId }"
              data-testid="agent-trace-job"
              :data-job-id="job.id"
            >
              <div class="trace-row__line">
                <time class="trace-row__when" :datetime="job.started_at || job.created_at">{{
                  formatDate(job.started_at || job.created_at)
                }}</time>
                <button class="chip" type="button" @click="openTask(job.ticket_id)">{{ job.ticket_id }}</button>
                <span class="ticket-title">{{ ticketInfo[job.ticket_id]?.title }}</span>
                <span class="job-row__status" :class="`job-row__status--${job.status}`">{{
                  statusLabel(job.status)
                }}</span>
                <span class="job-row__num">{{ costOf(job) }}</span>
              </div>
              <div class="trace-row__line trace-row__meta">
                <span class="job-row__agent">{{ job.agent ? `@${job.agent}` : 'no profile' }}</span>
                <span>{{ job.runner }}</span>
                <span v-if="providerModel(job)">{{ providerModel(job) }}</span>
                <span v-if="jobDuration(job, now)">{{ jobDuration(job, now) }}</span>
                <a
                  v-if="threadLinks[job.id]"
                  class="trace-row__link"
                  :href="threadLinks[job.id]"
                  target="_blank"
                  rel="noopener"
                  data-testid="agent-trace-thread"
                  >Open in T3 Code</a
                >
                <button type="button" class="link-button" data-testid="agent-trace-log" @click="selectJob(job)">
                  Job log
                </button>
              </div>
            </li>
          </ol>
          <ul v-else class="job-rows">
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
            <span v-if="historyTotal !== null" class="section-note">{{ jobs.length }} of {{ historyTotal }}</span>
            <UiButton
              v-if="nextBefore"
              variant="ghost"
              type="button"
              data-testid="agent-jobs-load-more"
              :disabled="loadingMore"
              @click="loadMore"
            >
              {{ loadingMore ? 'Loading…' : traceTicket ? 'Newer jobs' : 'Older jobs' }}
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
import { errorText } from '../../utils/errors'
import PageHeader from '../../components/PageHeader.vue'
import { computed, inject, nextTick, onBeforeUnmount, onMounted, reactive, ref, useId, watch } from 'vue'
import { routerKey } from 'vue-router'
import { api } from '../../api/client'
import { formatDateTime, formatRelativeTime } from '../../utils/date'
import { projectOf } from '../../utils/text'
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
  StatusFeed,
  AgentQueueStats,
  AgentQueuedTicket,
  QueueStall,
  StatusOdd,
} from '../../api/agentTypes'
import AgentHostsCard from './AgentHostsCard.vue'
import AgentActivity24h from './AgentActivity24h.vue'
import AgentJobDetail from './AgentJobDetail.vue'
import AgentProfilesTable from './AgentProfilesTable.vue'
import AgentQueueState from './AgentQueueState.vue'
import AgentUsagePanel from './AgentUsagePanel.vue'
import AgentRunDialog from './AgentRunDialog.vue'
import IconGlyph from '../../components/IconGlyph.vue'
import AgentSetupPanel from './AgentSetupPanel.vue'
import MarkdownContent from '../../components/MarkdownContent.vue'
import { formatCost, isFailedJob, jobDuration } from './agentJobs'
import UiButton from '../../components/UiButton.vue'
import UiCard from '../../components/UiCard.vue'
import UiEmptyState from '../../components/UiEmptyState.vue'
import UiInput from '../../components/UiInput.vue'
import UiModal from '../../components/UiModal.vue'
import UiSelect from '../../components/UiSelect.vue'
import { agentCapabilities } from './capabilities'
import { changesJobState, useAgentJobsFeed, type AgentJobEvent, type AgentJobEventKind } from './useAgentJobsFeed'
import { useTaskPanelController } from '../../composables/useTaskPanelController'

// The page in sections (DEV-1327, the owner's layout A): what runs, what waits,
// the finished jobs paged with failures first, and one job's details in a drawer.

/** The finished jobs of the History tab; the running and queued ones are in `activeJobs`. */
const jobs = ref<AgentJob[]>([])
/** Running and queued jobs, read apart from the history's filters. */
const activeJobs = ref<AgentJob[]>([])
// Running now and Queue say they are empty only after a reply (DEV-1577); a failed read shows there with a retry.
const activeLoaded = ref(false)
const activeLoading = ref(false)
const activeError = ref('')
const queueStats = ref<AgentQueueStats | null>(null)
// The tickets waiting in the queue of every process, which have no job yet (DEV-771).
const queue = ref<AgentQueueOverview | null>(null)
// Each served folder's queue on a hub, for the state strip (DEV-1326).
const queues = ref<Record<string, AgentFolderQueue> | null>(null)
// The queues' stall, while `lotar serve` sees one (DEV-1479).
const stall = ref<QueueStall | null>(null)
const loading = ref(true)
const error = ref('')
// A failed read of the history shows in its card with a retry, never as an empty list.
const historyError = ref('')
type JobTab = 'all' | 'failed' | 'completed'
// The history's filters live in the URL (DEV-1360), so a filtered view or a ticket's trace is a link.
const urlFilters = new URLSearchParams(window.location.search)
const urlFilter = (key: string) => urlFilters.get(key)?.trim() ?? ''
const tabOf = (status: string): JobTab => (status === 'failed' || status === 'completed' ? status : 'all')
const activeTab = ref<JobTab>(tabOf(urlFilter('status')))
// The history reads one page at a time; the server filters, counts and names the
// tickets (DEV-1325), so a history of thousands of jobs stays cheap.
const PAGE_SIZE = 50
// A ticket's trace reads its jobs at once, oldest first; more would be a page of its own.
const TRACE_LIMIT = 500
// Running and queued jobs read at once; more would be a stuck queue, not a page.
const ACTIVE_LIMIT = 200
const nextBefore = ref<string | null>(null)
const loadingMore = ref(false)
/** The history's jobs per status; null until a reply, and after a failed read, so no count shows as 0 (DEV-1577). */
const statusCounts = ref<Record<string, number> | null>(null)
const agentNames = ref<string[]>([])
const projectNames = ref<string[]>([])
const providerNames = ref<string[]>([])
const modelNames = ref<string[]>([])
// The T3 Code thread of each t3 job in a trace.
const threadLinks = ref<Record<string, string>>({})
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
// The server's own count, so it agrees with `lotar agent queue` and `/api/status`: a listed entry whose job already
// starts is a running job, and the list is one page of the queued jobs (DEV-1576).
const queueCount = computed(
  () => queueStats.value?.queued ?? (queue.value?.pending.length ?? 0) + queuedJobs.value.length,
)

function applyQueue(response: AgentJobListResponse) {
  queueStats.value = response.queue_stats || null
  queue.value = response.queue || null
  queues.value = response.queues ?? null
  stall.value = response.stall ?? null
  applyTickets(response)
}

function applyTickets(response: AgentJobListResponse) {
  if (response.tickets) ticketInfo.value = { ...ticketInfo.value, ...response.tickets }
}

/** The statuses a tab lists: a trace's All also lists the running and queued jobs. */
function tabStatuses(tab: JobTab) {
  return traceTicket.value && tab === 'all' ? [...TAB_STATUSES.all, ...ACTIVE_STATUSES] : TAB_STATUSES[tab]
}

/** The server-side filters of the history. */
function viewQuery(): AgentJobListQuery {
  const trace = Boolean(traceTicket.value)
  return {
    status: tabStatuses(activeTab.value).join(','),
    agent: profileFilter.value || undefined,
    ticket_id: traceTicket.value || undefined,
    children: trace && withChildren.value ? true : undefined,
    threads: trace || undefined,
    project: projectFilter.value || undefined,
    provider: providerFilter.value || undefined,
    model: modelFilter.value || undefined,
    since: rangeSince() ?? undefined,
    q: jobSearch.value.trim() || undefined,
    order: trace ? 'oldest_first' : activeTab.value === 'all' ? 'failed_first' : undefined,
    tickets: true,
  }
}

const pageLimit = () => (traceTicket.value ? TRACE_LIMIT : PAGE_SIZE)

// Job events come in bursts; read the running jobs and the queue once they settle.
let queueTimer: ReturnType<typeof setTimeout> | null = null
// The "Last 24 hours" and Hosts cards (DEV-1476): read with the page, when jobs start, end or the queue changes, and with the queue poll.
const statusFeed = ref<StatusFeed | null>(null)
const statusError = ref('')
const statusLoading = ref(false)
// The last read failed: Needs attention shows nothing rather than a stale list (DEV-1486); the other cards keep their readings.
const statusFailed = ref(false)
let statusSeq = 0
async function loadStatus(options: { silent?: boolean } = {}) {
  const mine = ++statusSeq
  statusLoading.value = true
  try {
    const feed = await api.status()
    if (mine !== statusSeq) return
    statusFeed.value = feed
    statusError.value = ''
    statusFailed.value = false
  } catch (err) {
    if (mine === statusSeq) statusFailed.value = true
    // A silent read that fails keeps the card on screen; the next one tries again.
    if (mine === statusSeq && (!options.silent || !statusFeed.value)) statusError.value = errorText(err)
  } finally {
    if (mine === statusSeq) statusLoading.value = false
  }
}
function scheduleQueueRefresh() {
  if (queueTimer) clearTimeout(queueTimer)
  queueTimer = setTimeout(() => {
    queueTimer = null
    void refreshActive({ silent: true })
    void loadStatus({ silent: true })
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

// Kinds the queue starts ahead of others stand out.
const firstKinds = computed(
  () => new Set(agentCapabilities.value.kinds.filter((kind) => kind.starts_first).map((kind) => kind.name)),
)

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

/** The provider and model of a job, as the trace shows them. */
function providerModel(job: AgentJob) {
  const provider = job.usage?.provider
  return [provider && provider !== job.runner ? provider : '', job.model ?? ''].filter(Boolean).join(' · ')
}

function statusLabel(status: string) {
  if (status === 'running' || status === 'starting') return '● Running'
  if (status === 'queued' || status === 'pending') return '◌ Queued'
  if (status === 'completed') return '✓ Done'
  if (status === 'failed') return '✕ Failed'
  if (status === 'cancelled') return '✕ Stopped'
  if (status === 'paused') return '⏸ Paused'
  return status
}

// Search and filters of the history; the tabs count what they leave.
// The server applies them; a job an event adds is checked here (matchesView).
const jobSearch = ref(urlFilter('q'))
const profileFilter = ref(urlFilter('agent'))
const ticketFilter = ref(urlFilter('ticket'))
const projectFilter = ref(urlFilter('project').toUpperCase())
const providerFilter = ref(urlFilter('provider').toLowerCase())
const modelFilter = ref(urlFilter('model'))
const RANGE_OPTIONS = [
  { value: '', label: 'Any time' },
  { value: '24h', label: 'Last 24 hours' },
  { value: '7d', label: 'Last 7 days' },
  { value: '30d', label: 'Last 30 days' },
] as const
const RANGE_MS: Record<string, number> = { '24h': 86_400_000, '7d': 7 * 86_400_000, '30d': 30 * 86_400_000 }
const rangeOf = (range: string) => (RANGE_MS[range] ? range : '')
const rangeFilter = ref(rangeOf(urlFilter('range')))
/** The start of the picked time range, read at each request so the range keeps moving. */
function rangeSince() {
  const span = RANGE_MS[rangeFilter.value]
  return span ? new Date(Date.now() - span).toISOString() : null
}
// A ticket's trace (DEV-1360): every job on it and, unless turned off, on its sub-tickets, oldest first.
const withChildren = ref(urlFilter('children') !== '0')
const traceTicket = computed(() => ticketFilter.value.trim().toUpperCase())
const traceCost = computed(() => {
  const costs = jobs.value.map((job) => job.usage?.cost_usd).filter((cost): cost is number => cost !== undefined)
  return costs.length ? formatCost(costs.reduce((sum, cost) => sum + cost, 0)) : ''
})
const hasJobFilters = computed(
  () =>
    !!(
      jobSearch.value.trim() ||
      profileFilter.value ||
      ticketFilter.value.trim() ||
      projectFilter.value ||
      providerFilter.value ||
      modelFilter.value ||
      rangeFilter.value
    ),
)
function clearJobFilters() {
  jobSearch.value = ''
  profileFilter.value = ''
  ticketFilter.value = ''
  projectFilter.value = ''
  providerFilter.value = ''
  modelFilter.value = ''
  rangeFilter.value = ''
  withChildren.value = true
}

/** Every filter as the URL `get` names it. */
function applyFilters(get: (key: string) => string) {
  activeTab.value = tabOf(get('status'))
  jobSearch.value = get('q')
  profileFilter.value = get('agent')
  ticketFilter.value = get('ticket')
  projectFilter.value = get('project').toUpperCase()
  providerFilter.value = get('provider').toLowerCase()
  modelFilter.value = get('model')
  rangeFilter.value = rangeOf(get('range'))
  withChildren.value = get('children') !== '0'
}

// The names to pick from; one picked stays listed.
const withPicked = (names: string[], picked: string) => [...new Set([...names, ...(picked ? [picked] : [])])].sort()
const projectOptions = computed(() => withPicked(projectNames.value, projectFilter.value))
const providerOptions = computed(() => withPicked(providerNames.value, providerFilter.value))
const modelOptions = computed(() => withPicked(modelNames.value, modelFilter.value))

// The agent profiles that ran a job; one picked stays listed.
const profileOptions = computed(() =>
  [...new Set([...agentNames.value, ...(profileFilter.value ? [profileFilter.value] : [])])]
    .sort()
    .map((name) => ({ value: name, label: `@${name}` })),
)

/** Whether a job belongs in the history as filtered; `inserting` also checks the search text. */
function matchesView(job: AgentJob, inserting: boolean) {
  return tabStatuses(activeTab.value).includes(job.status) && matchesFilters(job, inserting)
}

/** Whether a job matches the history's filters besides the tab, which the counts follow. */
function matchesFilters(job: AgentJob, inserting: boolean) {
  if (profileFilter.value && job.agent !== profileFilter.value) return false
  // A trace's sub-tickets are the ones its jobs already name.
  const ticket = traceTicket.value
  if (
    ticket &&
    job.ticket_id.toUpperCase() !== ticket &&
    !(withChildren.value && jobs.value.some((listed) => listed.ticket_id === job.ticket_id))
  )
    return false
  if (projectFilter.value && (job.project ?? projectOf(job.ticket_id)).toUpperCase() !== projectFilter.value)
    return false
  if (providerFilter.value && (job.usage?.provider ?? job.runner).toLowerCase() !== providerFilter.value) return false
  if (modelFilter.value && job.model !== modelFilter.value) return false
  const since = rangeSince()
  if (since && job.created_at < since) return false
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

function countOf(...statuses: string[]) {
  const counts = statusCounts.value
  return counts && statuses.reduce((sum, status) => sum + (counts[status] ?? 0), 0)
}
const tabs = computed(() => [
  { value: 'all' as const, label: 'All', count: countOf(...tabStatuses('all')) },
  { value: 'failed' as const, label: 'Failed', count: countOf(...TAB_STATUSES.failed) },
  { value: 'completed' as const, label: 'Completed', count: countOf(...TAB_STATUSES.completed) },
])
const historyTotal = computed(() => countOf(...tabStatuses(activeTab.value)))
const traceNote = computed(() => {
  const total = historyTotal.value
  if (total === null) return 'oldest first'
  const partial = jobs.value.length < total
  const count = partial ? `${jobs.value.length} of ${total} jobs loaded` : `${total} ${total === 1 ? 'job' : 'jobs'}`
  const cost = traceCost.value && ` · ${traceCost.value}${partial ? ' for those' : ''}`
  return `oldest first · ${count}${cost}`
})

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
// Cleared when the page closes, as its other timers are.
const ticketTimers = new Set<ReturnType<typeof setTimeout>>()
function refreshTicketSoon(id: string) {
  const timer = setTimeout(() => {
    ticketTimers.delete(timer)
    void loadTicket(id)
  }, 400)
  ticketTimers.add(timer)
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

let stopFeed: (() => void) | null = null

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

// Runaway agent work (DEV-1478): a looping profile, a ticket with many jobs in a day, from the "Last 24 hours" read.
const odd = computed<StatusOdd[]>(() => (statusFailed.value ? [] : (statusFeed.value?.odd ?? [])))

// The ticket's chip names it already, so its line drops the leading "ID: ".
function attentionText(entry: StatusOdd) {
  const prefix = entry.ticket_id ? `${entry.ticket_id}: ` : ''
  return prefix && entry.text.startsWith(prefix) ? entry.text.slice(prefix.length) : entry.text
}

// Like following the entry's link: only its profile's or ticket's jobs, read at once.
async function showOdd(entry: StatusOdd) {
  const filters: Record<string, string> = entry.ticket_id ? { ticket: entry.ticket_id } : { agent: entry.profile ?? '' }
  followingUrl = true
  if (typingTimer) clearTimeout(typingTimer)
  typingTimer = null
  applyFilters((key) => filters[key] ?? '')
  await nextTick()
  followingUrl = false
  void refresh()
}

/** The running and queued jobs and the queue, without the history's filters. */
async function refreshActive(options: { silent?: boolean } = {}) {
  const mine = ++activeSeq
  activeLoading.value = true
  const seqAtRequest = eventSeq
  try {
    const response = await api.listAgentJobs({ active: true, limit: ACTIVE_LIMIT, tickets: true })
    if (mine !== activeSeq) return
    activeJobs.value = sortActive(withRecentEvents(response.jobs, seqAtRequest, isActiveStatus))
    applyQueue(response)
    activeLoaded.value = true
    activeError.value = ''
  } catch (err) {
    // A silent read that fails keeps the lists on screen; the next one tries again.
    if (mine === activeSeq && (!options.silent || !activeLoaded.value)) activeError.value = errorText(err)
  } finally {
    if (mine === activeSeq) activeLoading.value = false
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
    const jobsResponse = await api.listAgentJobs({ ...viewQuery(), limit: pageLimit() })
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
    projectNames.value = jobsResponse.projects ?? []
    providerNames.value = jobsResponse.providers ?? []
    modelNames.value = jobsResponse.models ?? []
    threadLinks.value = jobsResponse.thread_links ?? {}
    historyError.value = ''
    applyTickets(jobsResponse)
  } catch (err) {
    if (reportErrors && myRefresh === refreshSeq) {
      // The list on screen answered other filters: it and its counts give way to the error and its retry.
      jobs.value = []
      statusCounts.value = null
      nextBefore.value = null
      historyError.value = errorText(err)
    }
  } finally {
    if (myRefresh === refreshSeq) {
      loading.value = false
    }
  }
}

function refreshAll(options: { silent?: boolean } = {}) {
  return Promise.all([refresh(options), refreshActive(options), loadStatus(options)])
}

// The next page under the same filters: older jobs, or in a trace newer ones.
async function loadMore() {
  const before = nextBefore.value
  if (!before || loadingMore.value) return
  const myRefresh = refreshSeq
  loadingMore.value = true
  try {
    const response = await api.listAgentJobs({ ...viewQuery(), limit: pageLimit(), before })
    if (myRefresh !== refreshSeq) return
    const known = new Set(jobs.value.map((job) => job.id))
    jobs.value = sortJobs([...jobs.value, ...response.jobs.filter((job) => !known.has(job.id))])
    threadLinks.value = { ...threadLinks.value, ...response.thread_links }
    nextBefore.value = response.next_before ?? null
    applyTickets(response)
  } catch (err) {
    error.value = errorText(err)
  } finally {
    loadingMore.value = false
  }
}

// A filter or tab change reads the first page again; typing waits for a pause.
// Filters a link sets all at once read the page once, without the typing pause (`followingUrl`).
let followingUrl = false
watch([activeTab, profileFilter, projectFilter, providerFilter, modelFilter, rangeFilter, withChildren], () => {
  if (!followingUrl) void refresh()
})
let typingTimer: ReturnType<typeof setTimeout> | null = null
watch([jobSearch, ticketFilter], () => {
  if (followingUrl) return
  if (typingTimer) clearTimeout(typingTimer)
  typingTimer = setTimeout(() => {
    typingTimer = null
    void refresh()
  }, 300)
})

const LOG_ONLY_KINDS = new Set(['agent_job_thought', 'agent_job_plan', 'agent_job_orphaned', 'agent_job_stalled'])

function updateFromEvent(kind: AgentJobEventKind, payload: AgentJobEvent) {
  if (!payload.id) return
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
  if (payload.at && typeof payload.sequence === 'number') {
    updateLogEntries(next.id, [
      {
        kind,
        at: payload.at,
        message: payload.message ?? null,
        sequence: payload.sequence,
        tool: payload.tool ?? null,
        plan: payload.plan ?? null,
      },
    ])
  }
  if (changesJobState(kind)) {
    refreshTicketSoon(next.ticket_id)
    scheduleQueueRefresh()
    if (mayJoinTrace(next)) scheduleTraceRefresh()
  }
}

// An open trace's sub-tickets are known on the server: a job on a ticket the trace doesn't list yet may be a
// child's first, so the trace is read again (DEV-1360).
function mayJoinTrace(job: AgentJob) {
  const ticket = traceTicket.value
  if (!ticket || !withChildren.value) return false
  const id = job.ticket_id.toUpperCase()
  return id !== ticket && !jobs.value.some((listed) => listed.ticket_id.toUpperCase() === id)
}
let traceTimer: ReturnType<typeof setTimeout> | null = null
function scheduleTraceRefresh() {
  if (traceTimer) clearTimeout(traceTimer)
  traceTimer = setTimeout(() => {
    traceTimer = null
    void refresh({ silent: true })
  }, 500)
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
    recount(known?.status, merged.status)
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

// A job is new or changed status: keep the tab counts current until the next read.
function recount(from: string | undefined, to: string) {
  if (!statusCounts.value || from === to) return
  const counts = { ...statusCounts.value, [to]: (statusCounts.value[to] ?? 0) + 1 }
  if (from) counts[from] = Math.max(0, (counts[from] ?? 0) - 1)
  statusCounts.value = counts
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

// Newest first, as the server pages them; on All failed and cancelled jobs first; a trace oldest first, as the
// server pages it.
const failedRank = (job: AgentJob) => (activeTab.value === 'all' && !isFailedJob(job) ? 1 : 0)
const compareJobs = (a: AgentJob, b: AgentJob) =>
  traceTicket.value
    ? a.created_at.localeCompare(b.created_at) || a.id.localeCompare(b.id)
    : failedRank(a) - failedRank(b) || b.created_at.localeCompare(a.created_at) || b.id.localeCompare(a.id)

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

function followEvents() {
  stopFeed = useAgentJobsFeed({
    onJob: updateFromEvent,
    // The transcript button reads its own state.
    ignore: ['agent_job_transcript'],
    onQueueChanged: scheduleQueueRefresh,
    onTaskUpdated: (id) => {
      if (ticketInfo.value[id]) void loadTicket(id)
    },
    // Reconcile whenever the stream (re)opens: events delivered before the
    // first open are lost, and events during a disconnect gap are missed, so
    // the pre-open snapshot cannot be trusted once the stream is live. The
    // reconcile is silent so a slow or dropped fetch can never blank the
    // already-visible list.
    // The first open starts the first load instead (onMounted waits for it), so
    // a page open reads the jobs once.
    onOpen: () => {
      if (firstLoadStarted) void refreshAll({ silent: true })
      else streamOpened?.()
    },
  })
}

// How long the first load waits for the event stream to open (it usually opens
// within a tenth of a second); past it, the load starts and the open reconciles.
const STREAM_OPEN_WAIT_MS = 1000
let firstLoadStarted = false
let streamOpened: (() => void) | null = null

function waitForStreamOpen(): Promise<void> {
  if (!stopFeed) return Promise.resolve()
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, STREAM_OPEN_WAIT_MS)
    streamOpened = () => {
      clearTimeout(timer)
      resolve()
    }
  })
}

onMounted(async () => {
  followEvents()
  clock = setInterval(() => {
    if (activeJobs.value.length) now.value = Date.now()
  }, 1000)
  // The poll also rereads the status feed, so This machine's load, memory and disk stay current on an idle page (DEV-1485).
  queuePoll = setInterval(() => {
    if (document.visibilityState !== 'visible') return
    if (movingKey.value === null) void refreshActive({ silent: true })
    void loadStatus({ silent: true })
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
  if (id) await openJobById(id)
}

async function openJobById(id: string) {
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

// The filters into the URL, replacing the entry so Back leaves the page rather than undoing each pick.
function filterQuery(): Record<string, string> {
  const query: Record<string, string> = {
    project: projectFilter.value,
    ticket: ticketFilter.value.trim(),
    agent: profileFilter.value,
    provider: providerFilter.value,
    model: modelFilter.value,
    status: activeTab.value === 'all' ? '' : activeTab.value,
    range: rangeFilter.value,
    q: jobSearch.value.trim(),
    children: traceTicket.value && !withChildren.value ? '0' : '',
  }
  return Object.fromEntries(Object.entries(query).filter(([, value]) => value))
}

const FILTER_KEYS = ['project', 'ticket', 'agent', 'provider', 'model', 'status', 'range', 'q', 'children']
watch(filterQuery, (filters) => {
  if (!router) return
  const route = router.currentRoute.value
  const kept = Object.fromEntries(Object.entries(route.query).filter(([key]) => !FILTER_KEYS.includes(key)))
  void router.replace({ path: route.path, query: { ...kept, ...filters }, hash: route.hash })
})

// A link to another trace or view on this page (the task panel's timeline, Back) changes the URL without a new
// page: the filters follow it. The URL of the filters as they stand is skipped, so typing isn't trimmed.
const sameFilters = (a: Record<string, string>, b: Record<string, string>) =>
  FILTER_KEYS.every((key) => (a[key] ?? '') === (b[key] ?? ''))
if (router) {
  watch(
    () => router.currentRoute.value.query,
    async (query) => {
      if (router.currentRoute.value.path !== '/agents') return
      const get = (key: string) => {
        const value = query[key]
        return ((Array.isArray(value) ? value[0] : value) ?? '').trim()
      }
      const fromUrl = Object.fromEntries(FILTER_KEYS.map((key) => [key, get(key)]))
      if (sameFilters(fromUrl, filterQuery())) return
      followingUrl = true
      if (typingTimer) clearTimeout(typingTimer)
      typingTimer = null
      applyFilters(get)
      await nextTick()
      followingUrl = false
      void refresh()
    },
  )
}

onBeforeUnmount(() => {
  if (clock) clearInterval(clock)
  if (queuePoll) clearInterval(queuePoll)
  if (queueTimer) clearTimeout(queueTimer)
  if (traceTimer) clearTimeout(traceTimer)
  if (typingTimer) clearTimeout(typingTimer)
  ticketTimers.forEach((timer) => clearTimeout(timer))
  stopFeed?.()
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

.attention-rows {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.attention-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px 10px;
  font-size: 13px;
}

.agents-attention {
  border-left: 3px solid var(--color-warning);
}

.attention-row__text {
  flex: 1 1 16rem;
  min-width: 0;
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

.read-error {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px 12px;
  color: var(--color-danger-strong);
  font-size: 13px;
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

.queue-kind--first {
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

.job-filters__children {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  white-space: nowrap;
}

.trace-rows {
  display: flex;
  flex-direction: column;
  margin: 0;
  padding: 0;
  list-style: none;
}

.trace-row {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 8px 6px;
  border-top: 1px solid var(--color-border);
}

.trace-row--selected {
  background: color-mix(in oklab, var(--color-accent) 12%, transparent);
}

.trace-row__line {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 10px;
  min-width: 0;
}

.trace-row__line .ticket-title {
  flex: 1 1 12rem;
  min-width: 0;
}

.trace-row__when {
  font-size: 12px;
  color: var(--color-muted);
  font-variant-numeric: tabular-nums;
}

.trace-row__meta {
  font-size: 12px;
  color: var(--color-muted);
}

.trace-row__link {
  font-size: 12px;
  color: var(--color-accent-strong);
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

  .job-filters {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .job-filters__search,
  .job-filters .link-button {
    grid-column: 1 / -1;
  }
}
</style>
