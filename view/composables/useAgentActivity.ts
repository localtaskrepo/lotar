import { computed, getCurrentScope, onScopeDispose, ref, type ComputedRef } from 'vue'
import { api } from '../api/client'
import type { AgentJob, AgentJobQuestion } from '../api/types'
import { useSse } from './useSse'

/** A job that is running or waiting to run for a task (DEV-249). */
export interface AgentActivity {
    jobId: string
    taskId: string
    status: 'running' | 'queued'
    agent: string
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
}

const ACTIVE = new Set(['running', 'queued', 'pending', 'starting'])
const DONE_EVENTS = new Set(['agent_job_completed', 'agent_job_failed', 'agent_job_cancelled', 'agent_job_paused'])
const WARNINGS: Record<string, string> = { agent_job_orphaned: 'Taken over', agent_job_stalled: 'Stalled' }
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
        message: job.last_message?.trim() || null,
        question: job.question?.title.trim() || null,
        warning: null,
        startedAt: job.started_at ?? null,
    }
}

async function reload() {
    try {
        const response = await api.listAgentJobs({ active: true })
        const next = new Map<string, AgentActivity>()
        for (const job of response.jobs) {
            const activity = fromJob(job)
            if (activity) next.set(activity.jobId, activity)
        }
        jobs.value = next
    } catch {
        // Advisory only: the indicator stays as it was.
    }
}

/** Apply one live job event; exported for tests. */
interface AgentJobEventPayload {
    id?: string
    ticket_id?: string
    agent?: string | null
    runner?: string
    message?: string | null
    started_at?: string | null
    status?: string
    sequence?: number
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
    // A note logged after the job ended carries its ended status.
    if (DONE_EVENTS.has(kind) || (payload.status && !ACTIVE.has(payload.status))) {
        next.delete(payload.id)
    } else {
        const previous = next.get(payload.id)
        const text = typeof payload.message === 'string' ? payload.message.trim() || null : null
        // As the server: a tool's start or failure says what the agent does now,
        // its completion does not (DEV-789).
        const setsMessage =
            kind === 'agent_job_progress' ||
            kind === 'agent_job_message' ||
            (kind === 'agent_job_tool' && payload.tool?.status !== 'completed')
        const message = setsMessage && typeof payload.message === 'string' ? text : (previous?.message ?? null)
        // Only the job's own process holds the question; elsewhere its event is
        // all there is, and the agent's next event says it went on.
        const question = kind === 'agent_job_question' ? text : payload.question?.title.trim() || null
        const warningLabel = WARNINGS[kind]
        const warning = warningLabel ? { label: warningLabel, text } : null
        const jobId = payload.id
        const taskId = payload.ticket_id || previous?.taskId
        if (!taskId) return
        next.set(jobId, {
            jobId,
            taskId,
            status: 'running',
            agent: payload.agent || payload.runner || previous?.agent || 'Agent',
            message,
            question,
            warning,
            startedAt: payload.started_at || previous?.startedAt || null,
        })
    }
    jobs.value = next
}

function connect() {
    void reload()
    try {
        stream = useSse('/api/events', { kinds: EVENTS.join(',') })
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
    // Events missed while disconnected: reconcile from the job list.
    const onOpen = () => void reload()
    stream.on('open', onOpen)
    unsubscribers.push(() => stream?.off('open', onOpen))
}

function disconnect() {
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
                lastSequence.clear()
            }, STREAM_GRACE_MS)
        })
    }
    const byTask = computed(() => {
        const map = new Map<string, AgentActivity[]>()
        for (const activity of jobs.value.values()) {
            const list = map.get(activity.taskId) ?? []
            list.push(activity)
            map.set(activity.taskId, list)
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
        : activity.question
          ? `${activity.agent} asks: ${activity.question}`
          : activity.message
            ? `${activity.agent} is working on this: ${activity.message}`
            : `${activity.agent} is working on this task`
}
