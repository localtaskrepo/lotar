import { computed, getCurrentScope, onScopeDispose, ref, type ComputedRef } from 'vue'
import { api } from '../api/client'
import type { AgentJob, AgentJobListResponse, AgentJobQuestion, AgentQueuedTicket } from '../api/types'
import { useSse } from './useSse'

/**
 * A job that is running or waiting to run for a task (DEV-249), or a queue
 * entry that has no job yet (DEV-1362).
 */
export interface AgentActivity {
    /** Null for a queue entry without a job. */
    jobId: string | null
    taskId: string
    /**
     * Paused: a running job the load supervisor paused, or a queue entry that
     * waits for a pause or a usage limit's reset (DEV-1362).
     */
    status: 'running' | 'queued' | 'paused'
    /** The agent profile, else the runner. */
    agent: string
    runner: string | null
    model: string | null
    /** Latest progress text the agent reported, if any. */
    message: string | null
    /** What the agent asks and waits for (a permission request), if anything. */
    question: string | null
    /**
     * A takeover or a stall the job just reported (DEV-1013), kept apart from
     * the progress text; the job's next event clears it.
     */
    warning: { label: string; text: string | null } | null
    startedAt: string | null
    /** When it was queued, for a queued or paused entry. */
    queuedAt: string | null
    /** When the agent reported `message`, as the job list or the event that set it says. */
    messageAt: string | null
    /** A paused entry's next try, when known. */
    pausedUntil: string | null
    /** What a queued or paused entry waits for, as the queue says. */
    waitsFor: string | null
    /** A queue entry a worker is starting the job of. */
    starting?: boolean
}

const ACTIVE = new Set(['running', 'queued', 'pending', 'starting'])
const DONE_EVENTS = new Set(['agent_job_completed', 'agent_job_failed', 'agent_job_cancelled', 'agent_job_paused'])
const TAKEN_OVER = 'Taken over'
const STALLED = 'Stalled'
const WARNINGS: Record<string, string> = { agent_job_orphaned: TAKEN_OVER, agent_job_stalled: STALLED }
const EVENTS = [
    'agent_job_started',
    'agent_job_init',
    'agent_job_progress',
    'agent_job_message',
    'agent_job_input',
    'agent_job_question',
    'agent_job_result',
    'agent_job_tool',
    'agent_job_completed',
    'agent_job_failed',
    'agent_job_cancelled',
    'agent_job_paused',
    'agent_job_orphaned',
    'agent_job_stalled',
]

/**
 * How long the stream stays open after the last indicator left (DEV-1365):
 * the rows' fade-out can take over a second in a background tab, whose timers
 * the browser slows.
 */
export const STREAM_GRACE_MS = 5000

const jobs = ref(new Map<string, AgentActivity>())
/** Queue entries and the jobs the load supervisor paused, from the last reload. */
const queued = ref<AgentActivity[]>([])
const loadPaused = ref(new Set<string>())
const QUEUE_RELOAD_MS = 500
let queueTimer: ReturnType<typeof setTimeout> | null = null
/**
 * Live events counted, so a reload knows what reached the stream while its
 * request ran: such an event is newer than the response, which must not
 * bring back a job that ended meanwhile, nor drop one that started.
 */
let eventCount = 0
/** The event count at each job's newest live event. */
const touchedAt = new Map<string, number>()
/** The event count at which a live event ended each job. */
const endedAt = new Map<string, number>()
/** The newest reload asked for; an older one's response is stale. */
let reloadCount = 0
/**
 * The newest event sequence seen per job: a job another process runs reaches
 * the stream from its log (DEV-765), and an event seen already, or one older
 * than the newest, must not bring back what a later one changed.
 */
const lastSequence = new Map<string, number>()
let users = 0
let stream: ReturnType<typeof useSse> | null = null
let unsubscribers: Array<() => void> = []
let graceTimer: ReturnType<typeof setTimeout> | null = null

function fromJob(job: AgentJob): AgentActivity | null {
    if (!job.id || !job.ticket_id || !ACTIVE.has(job.status)) return null
    return {
        jobId: job.id,
        taskId: job.ticket_id,
        status: job.status === 'running' || job.status === 'starting' ? 'running' : 'queued',
        agent: job.agent || job.runner || 'Agent',
        runner: job.usage?.provider || job.runner || null,
        model: job.model ?? null,
        message: job.last_message?.trim() || null,
        question: job.question?.title.trim() || null,
        warning: job.stalled_since
            ? { label: STALLED, text: null }
            : job.orphaned_since
              ? { label: TAKEN_OVER, text: null }
              : null,
        startedAt: job.started_at ?? null,
        queuedAt: job.queued_at ?? job.created_at,
        messageAt: job.last_message_at ?? null,
        pausedUntil: null,
        waitsFor: null,
    }
}

/**
 * A queue entry: paused while a queue pause or a usage limit's reset holds it
 * back, as the queue says per entry (a pause holds every entry in its scope,
 * not only its own ticket's), else queued.
 */
function fromQueueEntry(entry: AgentQueuedTicket): AgentActivity {
    return {
        jobId: null,
        taskId: entry.ticket_id,
        status: entry.held_until ? 'paused' : 'queued',
        agent: entry.agent || entry.runner || 'Agent',
        runner: entry.provider || entry.runner || null,
        model: entry.model || null,
        message: null,
        question: null,
        warning: null,
        startedAt: null,
        starting: entry.starting,
        queuedAt: entry.queued_at || null,
        messageAt: null,
        pausedUntil: entry.held_until || null,
        waitsFor: entry.waits_for || null,
    }
}

function fromQueue(response: AgentJobListResponse): { entries: AgentActivity[]; paused: Set<string> } {
    const queue = response.queue
    if (!queue) return { entries: [], paused: new Set() }
    return {
        entries: queue.pending.map(fromQueueEntry),
        paused: new Set((queue.load_paused ?? []).map((job) => job.job_id)),
    }
}

/**
 * The snapshot, without losing what a live event newer than it said: a
 * takeover or stall warning stays until the job's next event, and the newer
 * message keeps its own time; a message and its time always go together.
 */
function reconcile(snapshot: AgentActivity, live: AgentActivity | undefined): AgentActivity {
    if (!live) return snapshot
    const warning = snapshot.warning ?? live.warning
    const liveNewer = Boolean(
        live.messageAt && (!snapshot.messageAt || Date.parse(live.messageAt) > Date.parse(snapshot.messageAt)),
    )
    if (!liveNewer) return { ...snapshot, warning }
    return { ...snapshot, warning, message: live.message, messageAt: live.messageAt }
}

async function reload() {
    const request = ++reloadCount
    const since = eventCount
    let response: AgentJobListResponse | null
    try {
        // A stubbed or empty answer has no body.
        response = (await api.listAgentJobs({ active: true })) as AgentJobListResponse | null
    } catch {
        // Advisory only: the indicator stays as it was.
        return
    }
    // A newer reload answers for this one; an answer without a job list changes nothing.
    if (request !== reloadCount || !Array.isArray(response?.jobs)) return
    const changedSince = (counts: Map<string, number>, id: string) => (counts.get(id) ?? -1) >= since
    const next = new Map<string, AgentActivity>()
    for (const job of response.jobs) {
        const activity = fromJob(job)
        if (!activity?.jobId || changedSince(endedAt, activity.jobId)) continue
        next.set(activity.jobId, reconcile(activity, jobs.value.get(activity.jobId)))
    }
    // A job whose first events came while the request ran isn't in its answer yet.
    for (const [id, live] of jobs.value) {
        if (!next.has(id) && changedSince(touchedAt, id)) next.set(id, live)
    }
    jobs.value = next
    const queue = fromQueue(response)
    queued.value = queue.entries
    loadPaused.value = queue.paused
    for (const counts of [endedAt, touchedAt]) {
        for (const [id, count] of counts) if (count < since) counts.delete(id)
    }
}

/** One reload for a burst of queue changes, not one per event or per ticket. */
function scheduleReload() {
    if (queueTimer) clearTimeout(queueTimer)
    queueTimer = setTimeout(() => {
        queueTimer = null
        void reload()
    }, QUEUE_RELOAD_MS)
}

/** Apply one live job event; exported for tests. */
interface AgentJobEventPayload {
    id?: string
    ticket_id?: string
    agent?: string | null
    runner?: string
    message?: string | null
    started_at?: string | null
    model?: string | null
    status?: string
    sequence?: number
    /** When the job recorded the event. */
    at?: string
    question?: AgentJobQuestion | null
    tool?: { status?: string } | null
}

export function applyAgentJobEvent(kind: string, payload: AgentJobEventPayload | null | undefined) {
    if (!payload?.id) return
    if (typeof payload.sequence === 'number') {
        if (payload.sequence <= (lastSequence.get(payload.id) ?? 0)) return
        lastSequence.set(payload.id, payload.sequence)
    }
    const next = new Map(jobs.value)
    eventCount += 1
    // A note logged after the job ended carries its ended status.
    if (DONE_EVENTS.has(kind) || (payload.status && !ACTIVE.has(payload.status))) {
        next.delete(payload.id)
        endedAt.set(payload.id, eventCount)
        touchedAt.delete(payload.id)
    } else {
        const previous = next.get(payload.id)
        const text = typeof payload.message === 'string' ? payload.message.trim() || null : null
        // The server's rule (`shows_as_last_message`): progress, a reply, a
        // tool's start or failure says what the agent does now; its completion,
        // a thought or a note does not (DEV-789). The message keeps its own time.
        const setsMessage =
            typeof payload.message === 'string' &&
            (kind === 'agent_job_progress' ||
                kind === 'agent_job_message' ||
                (kind === 'agent_job_tool' && payload.tool?.status !== 'completed'))
        const message = setsMessage ? text : (previous?.message ?? null)
        // Only the job's own process holds the question; elsewhere its event is
        // all there is, and the agent's next event says it went on.
        const question = kind === 'agent_job_question' ? text : payload.question?.title.trim() || null
        const warningLabel = WARNINGS[kind]
        const warning = warningLabel ? { label: warningLabel, text } : null
        const jobId = payload.id
        const taskId = payload.ticket_id || previous?.taskId
        if (!taskId) return
        touchedAt.set(jobId, eventCount)
        next.set(jobId, {
            jobId,
            taskId,
            status: 'running',
            agent: payload.agent || payload.runner || previous?.agent || 'Agent',
            runner: payload.runner || previous?.runner || null,
            model: payload.model || previous?.model || null,
            message,
            question,
            warning,
            startedAt: payload.started_at || previous?.startedAt || null,
            queuedAt: previous?.queuedAt ?? null,
            messageAt: setsMessage ? payload.at || null : (previous?.messageAt ?? null),
            pausedUntil: null,
            waitsFor: null,
        })
    }
    jobs.value = next
}

function connect() {
    void reload()
    try {
        stream = useSse('/api/events', { kinds: [...EVENTS, 'agent_queue_changed'].join(',') })
    } catch {
        // No event stream (tests, very old browsers): the list load still shows jobs.
        stream = null
        return
    }
    for (const kind of EVENTS) {
        const handler = (event: MessageEvent) => {
            try {
                applyAgentJobEvent(kind, JSON.parse(String(event.data || '{}')) as AgentJobEventPayload | null)
            } catch {
                // Ignore malformed payloads.
            }
        }
        stream.on(kind, handler)
        unsubscribers.push(() => stream?.off(kind, handler))
    }
    // A queued, paused or retried entry shows in the queue, which has no event per entry.
    stream.on('agent_queue_changed', scheduleReload)
    unsubscribers.push(() => stream?.off('agent_queue_changed', scheduleReload))
    // Events missed while disconnected: reconcile from the job list.
    const onOpen = () => void reload()
    stream.on('open', onOpen)
    unsubscribers.push(() => stream?.off('open', onOpen))
}

function disconnect() {
    if (queueTimer) clearTimeout(queueTimer)
    queueTimer = null
    unsubscribers.forEach((off) => off())
    unsubscribers = []
    stream?.close()
    stream = null
}

/**
 * Which tasks an agent is working on right now, kept live from the job list
 * and agent job events. One connection is shared by every user.
 */
export function useAgentActivity() {
    users += 1
    if (graceTimer) {
        clearTimeout(graceTimer)
        graceTimer = null
    }
    if (users === 1 && !stream) connect()
    if (getCurrentScope()) {
        onScopeDispose(() => {
            users -= 1
            if (users > 0) return
            // A list that re-renders its rows fades the old ones out before
            // the new indicators mount: keep the stream for them (DEV-1365).
            // One timer, from the last user leaving to the next one arriving.
            graceTimer = setTimeout(() => {
                graceTimer = null
                disconnect()
                jobs.value = new Map()
                queued.value = []
                loadPaused.value = new Set()
                lastSequence.clear()
                touchedAt.clear()
                endedAt.clear()
            }, STREAM_GRACE_MS)
        })
    }
    const byTask = computed(() => {
        const map = new Map<string, AgentActivity[]>()
        const add = (activity: AgentActivity) => {
            const list = map.get(activity.taskId) ?? []
            list.push(activity)
            map.set(activity.taskId, list)
        }
        for (const activity of jobs.value.values()) {
            add(loadPaused.value.has(activity.jobId ?? '') ? { ...activity, status: 'paused' } : activity)
        }
        // Each queue entry shows, but for one a job already stands for: a worker
        // starts the entry's job, or its job is queued on the same profile.
        for (const entry of queued.value) {
            const represented = (map.get(entry.taskId) ?? []).some(
                (job) => job.agent === entry.agent && (entry.starting || job.status === 'queued'),
            )
            if (!represented) add(entry)
        }
        return map
    })
    function activityFor(taskId: () => string | null | undefined): ComputedRef<AgentActivity[]> {
        return computed(() => {
            const id = taskId()
            return id ? (byTask.value.get(id) ?? []) : []
        })
    }
    return { byTask, activityFor, reload }
}

const RANK: Record<AgentActivity['status'], number> = { running: 0, paused: 1, queued: 2 }

/** What a ticket's badge shows when it has several: running over paused, paused over queued. */
export function leadingStatus(activities: AgentActivity[]): AgentActivity['status'] | null {
    let best: AgentActivity['status'] | null = null
    for (const activity of activities) {
        if (best === null || RANK[activity.status] < RANK[best]) best = activity.status
    }
    return best
}

/** One line for a tooltip: who is doing what. */
export function describeAgentActivity(activities: AgentActivity[]): string {
    return activities
        .map((activity) => {
            const line = describeOne(activity)
            const { warning } = activity
            return warning ? `${line}\n${warning.label}${warning.text ? `: ${warning.text}` : ''}` : line
        })
        .join('\n')
}

function describeOne(activity: AgentActivity): string {
    return activity.status === 'queued'
        ? `${activity.agent} is queued to work on this task`
        : activity.status === 'paused'
          ? `${activity.agent} is paused on this task`
          : activity.question
            ? `${activity.agent} asks: ${activity.question}`
            : activity.message
              ? `${activity.agent} is working on this: ${activity.message}`
              : `${activity.agent} is working on this task`
}
