import type { AgentJob, AgentJobPlanEntry, AgentJobTool, AgentJobTranscriptRef } from '../../api/agentTypes'
import { useSse } from '../../composables/useSse'
import type { TaskEvent } from '../../api/types'
import { onJson } from '../../utils/sseJson'

/** Every event an agent job sends; the job's log has the same kinds. */
const JOB_EVENTS = [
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
    'agent_job_transcript',
] as const
export type AgentJobEventKind = (typeof JOB_EVENTS)[number]

/** The events after which a job no longer runs. */
export const JOB_END_EVENTS: ReadonlySet<string> = new Set<AgentJobEventKind>([
    'agent_job_completed',
    'agent_job_failed',
    'agent_job_cancelled',
    'agent_job_paused',
])

/** A job started or ended: its status, summary and cost changed. */
export const changesJobState = (kind: string) => kind === 'agent_job_started' || JOB_END_EVENTS.has(kind)

/** Job and queue events that change which tasks an `agent:` filter matches (DEV-1292). */
export const AGENT_STATE_EVENTS: readonly string[] = [
    'agent_job_started',
    'agent_job_question',
    'agent_job_input',
    ...JOB_END_EVENTS,
    'agent_queue_changed',
]

/** An `agent_job_*` event: the job's fields plus the event's message, time and log sequence. */
export type AgentJobEvent = Partial<Omit<AgentJob, 'last_message'>> & {
    message?: string | null
    tool?: AgentJobTool | null
    plan?: AgentJobPlanEntry[] | null
    transcript?: AgentJobTranscriptRef | null
    at?: string
    sequence?: number
}

interface AgentJobsFeedHandlers {
    onJob?: (kind: AgentJobEventKind, event: AgentJobEvent) => void
    /** Kinds the caller has no use for. */
    ignore?: readonly AgentJobEventKind[]
    onQueueChanged?: () => void
    /** The stream opened, first or again: events sent before it were missed. */
    onOpen?: () => void
    onTaskUpdated?: (taskId: string) => void
}

/** Live agent job and queue events, on the page's shared stream; the returned function stops them. */
export function useAgentJobsFeed(handlers: AgentJobsFeedHandlers): () => void {
    const { onJob, onQueueChanged, onOpen, onTaskUpdated, ignore = [] } = handlers
    const stream = useSse('/api/events')
    if (onJob) {
        for (const kind of JOB_EVENTS) {
            if (!ignore.includes(kind)) onJson<AgentJobEvent>(stream, kind, (payload) => onJob(kind, payload))
        }
    }
    if (onQueueChanged) stream.on('agent_queue_changed', () => onQueueChanged())
    if (onTaskUpdated) {
        onJson<TaskEvent>(stream, 'task_updated', ({ id }) => {
            if (typeof id === 'string') onTaskUpdated(id)
        })
    }
    if (onOpen) stream.on('open', () => onOpen())
    return () => stream.close()
}
