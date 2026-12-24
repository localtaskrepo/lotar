import type { AgentQueueOverview, QueueStall, StatusFeed, StatusOdd } from '../../api/agentTypes'
import { formatRelativeTime } from '../../utils/date'
import { heldGates, jobIdOf } from './agentStatus'
import { formatReset, providerName } from './providerUsage'
import { holdReason, PAUSES, plainReason, stallDuration, stallText } from './queueState'

/** Where an issue's link leads. */
export type IssueTarget =
    { to: 'job'; id: string; href?: string } | { to: 'queue' | 'waits' | 'hosts' } | { to: 'odd'; entry: StatusOdd }

/** One line of the Agents page's Issues. */
export interface AgentIssue {
    key: string
    kind: 'stall' | 'hold' | 'paused' | 'failed' | 'slow' | 'host' | 'repeats'
    /** The kind in one word, as the line starts. */
    word: string
    severe: boolean
    text: string
    detail?: string
    link: string
    target: IssueTarget
}

export interface IssueSources {
    /** Null while the queue isn't read, or its last read failed. */
    queue: AgentQueueOverview | null
    stall: QueueStall | null
    /** Null while `/api/status` isn't read, or its last read failed. */
    feed: StatusFeed | null
    /** Why a listed job failed, when the page already has the job. */
    failureOf?: (jobId: string) => string
    now: number
}

// Fewer merges than this in the last hour while merges wait is slow (DEV-1476).
const SLOW_BELOW = 2

const jobs = (count: number, verb: string) => (count === 1 ? `1 job ${verb}s` : `${count} jobs ${verb}`)

function stallIssue(stall: QueueStall): AgentIssue {
    return {
        key: 'stall',
        kind: 'stall',
        word: 'Stall',
        severe: true,
        text: `The queue stalled for ${stallDuration(stall.minutes)}`,
        detail: stallText(stall),
        link: 'Show why',
        target: { to: 'waits' },
    }
}

function holdIssues(queue: AgentQueueOverview, now: number): AgentIssue[] {
    const holds = queue.provider_holds ?? []
    return holds.map((hold) => {
        const name = providerName(hold.provider)
        const until = formatReset(Date.parse(hold.until), now)
        const reason = holdReason(hold)
        // An entry doesn't name its quota function, so a function's hold has no count.
        const waiting = hold.function
            ? 0
            : queue.pending.filter((entry) => entry.held_until && entry.provider === hold.provider).length
        const text = hold.function
            ? `${name} jobs of quota function ${hold.function} are held until ${until}`
            : reason
              ? `${name} is held until ${until}`
              : `${name} is out until ${until}`
        return {
            key: `hold:${hold.provider}:${hold.function ?? ''}`,
            kind: 'hold' as const,
            word: 'Hold',
            severe: true,
            text,
            detail: [reason, waiting ? jobs(waiting, 'wait') : ''].filter(Boolean).join(' · ') || undefined,
            ...(waiting
                ? { link: 'Show jobs', target: { to: 'queue' as const } }
                : { link: 'Show why', target: { to: 'waits' as const } }),
        }
    })
}

function pauseIssues(queue: AgentQueueOverview): AgentIssue[] {
    // Usage pauses are the provider holds.
    const pauses = (queue.pauses ?? []).filter((pause) => pause.reason !== 'usage')
    return [
        ...pauses.map((pause) => {
            const why =
                pause.reason === 'auth' ? `the ${pause.provider ?? 'provider'} login fails` : PAUSES[pause.reason]
            const cause = pause.ticket_id ? `${pause.ticket_id}: ${pause.message}` : pause.message
            return {
                key: `pause:${pause.reason}:${pause.provider ?? ''}`,
                kind: 'paused' as const,
                word: 'Paused',
                severe: true,
                text: `The queue is paused: ${why}`,
                detail:
                    [cause && plainReason(cause), `tries again ${formatRelativeTime(pause.next_try_at)}`]
                        .filter(Boolean)
                        .join(' · ') || undefined,
                ...(pause.job_id
                    ? { link: 'Open job', target: { to: 'job' as const, id: pause.job_id } }
                    : { link: 'Show why', target: { to: 'waits' as const } }),
            }
        }),
        ...(queue.load_paused ?? []).map((paused) => ({
            key: `load-paused:${paused.job_id}`,
            kind: 'paused' as const,
            word: 'Paused',
            severe: false,
            text: `${paused.ticket_id} is paused by the load supervisor`,
            detail: paused.why,
            link: 'Open job',
            target: { to: 'job' as const, id: paused.job_id },
        })),
    ]
}

function failedIssues(feed: StatusFeed, failureOf: (jobId: string) => string): AgentIssue[] {
    return [...feed.jobs_24h.failed_jobs]
        .sort((a, b) => Date.parse(b.finished_at) - Date.parse(a.finished_at))
        .map((job) => {
            const id = jobIdOf(job.job_url) ?? ''
            return {
                key: `failed:${job.job_url}`,
                kind: 'failed',
                word: 'Failed',
                severe: true,
                text: `${job.ticket_id}${job.profile ? ` @${job.profile}` : ''} failed ${formatRelativeTime(job.finished_at)}`,
                detail: failureOf(id) || undefined,
                link: 'Open job',
                target: { to: 'job', id, href: job.job_url },
            }
        })
}

/** Few merges while more wait: the profiles whose waiting entries the queue calls merges. */
function slowIssue(queue: AgentQueueOverview, feed: StatusFeed): AgentIssue[] {
    const merges = queue.pending.filter((entry) => entry.kind === 'merge')
    const profiles = new Set(merges.map((entry) => entry.agent))
    const lastHour = [...profiles].reduce(
        (sum, profile) => sum + (feed.jobs_24h.profiles[profile]?.runs_per_hour[0] ?? 0),
        0,
    )
    if (!merges.length || lastHour >= SLOW_BELOW) return []
    return [
        {
            key: 'slow',
            kind: 'slow',
            word: 'Slow',
            severe: false,
            text: `Merges: ${lastHour} in the last hour`,
            detail: merges.length === 1 ? '1 merge waits' : `${merges.length} merges wait`,
            link: 'Show jobs',
            target: { to: 'queue' },
        },
    ]
}

function hostIssues(queue: AgentQueueOverview | null, feed: StatusFeed | null): AgentIssue[] {
    // The current reading, and the queue's own hold where the reading doesn't say so.
    const gates = heldGates(feed?.machine)
    const saved = [queue?.memory_hold?.reason, queue?.disk_hold?.reason].filter((reason) => reason !== undefined)
    const why = gates.length ? gates.flatMap((gate) => gate.detail ?? []) : saved
    const machine: AgentIssue[] =
        gates.length || saved.length
            ? [
                  {
                      key: 'host:this-machine',
                      kind: 'host',
                      word: 'Host',
                      severe: false,
                      text: 'This machine holds new jobs',
                      detail: [...new Set(why)].join(' · ') || undefined,
                      link: 'Open hosts',
                      target: { to: 'hosts' },
                  },
              ]
            : []
    const unreachable = (feed?.hosts ?? []).filter((host) => host.reachable === false)
    return [
        ...machine,
        ...unreachable.map((host) => ({
            key: `host:${host.name}`,
            kind: 'host' as const,
            word: 'Host',
            severe: false,
            text: `${host.name} is unreachable`,
            detail: host.last_seen_at
                ? `last seen ${formatRelativeTime(host.last_seen_at)}`
                : 'not seen since the server started',
            link: 'Open hosts',
            target: { to: 'hosts' as const },
        })),
    ]
}

function repeatIssues(feed: StatusFeed): AgentIssue[] {
    return feed.odd.map((entry) => ({
        key: `repeats:${entry.kind}:${entry.profile ?? entry.ticket_id}`,
        kind: 'repeats',
        word: 'Repeats',
        severe: false,
        text: entry.text,
        link: 'Show jobs',
        target: { to: 'odd', entry },
    }))
}

/** What needs a look on the Agents page, worst first (DEV-1613), from the sources that answered. */
export function agentIssues({ queue, stall, feed, failureOf = () => '', now }: IssueSources): AgentIssue[] {
    const seen = stall ?? feed?.stall
    return [
        ...(seen ? [stallIssue(seen)] : []),
        ...(queue ? holdIssues(queue, now) : []),
        ...(queue ? pauseIssues(queue) : []),
        ...(feed ? failedIssues(feed, failureOf) : []),
        ...(queue && feed ? slowIssue(queue, feed) : []),
        ...hostIssues(queue, feed),
        ...(feed ? repeatIssues(feed) : []),
    ]
}
