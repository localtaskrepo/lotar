import type {
    AgentFolderQueue,
    AgentProviderHold,
    AgentQueueOverview,
    AgentQueuePause,
    AgentQueueStats,
    QueueStall,
    StatusMachine,
} from '../../api/agentTypes'
import { formatDateTime, formatRelativeTime } from '../../utils/date'
import { agentCapabilities, holdLabel } from './capabilities'

/** One served folder's queue (DEV-1326): the merged `queue` hides which folder a hold is in. */
export interface QueueFolder {
    repo: string
    queue: AgentQueueOverview
    stats: AgentQueueStats | null
}

/** One thing that holds a folder's work back. */
export interface QueueItem {
    key: string
    kind: string
    label: string
    text: string
    since?: string
    markdown?: boolean
}

/** What the queue parts of the Agents page read. */
export interface QueueReading {
    queue: AgentQueueOverview
    stats: AgentQueueStats | null
    queues?: Record<string, AgentFolderQueue> | null
    /** This machine's current reading (`/api/status` `machine`), as Hosts shows it (DEV-1513). */
    machine?: StatusMachine | null
}

export function queueFolders({ queue, stats, queues }: QueueReading): QueueFolder[] {
    const entries = Object.entries(queues ?? {})
    if (!entries.length) return [{ repo: '.', queue, stats }]
    // The server's own folder first: it alone reads the machine's load supervisor and check lock.
    return entries
        .map(([repo, folder]) => ({ repo, queue: folder.queue, stats: folder.queue_stats }))
        .sort((a, b) => (a.repo === '.' ? -1 : b.repo === '.' ? 1 : a.repo.localeCompare(b.repo)))
}

/** "12 min", "2 h 5 min". */
export const stallDuration = (minutes: number) =>
    minutes < 60 ? `${minutes} min` : `${Math.floor(minutes / 60)} h ${minutes % 60} min`

/** What a stall (DEV-1479) holds up: "4 jobs could start, 1 running (fewer than 2). Waiting: 3 for a free slot." */
export function stallText(stall: QueueStall): string {
    const waits = stall.waits
        .map((wait) =>
            wait.waits_for === 'starting' ? `${wait.count} starting` : `${wait.count} for ${wait.waits_for}`,
        )
        .join(', ')
    const jobs = stall.queued === 1 ? '1 job' : `${stall.queued} jobs`
    return `${jobs} could start, ${stall.running} running (fewer than ${stall.threshold})${waits ? `. Waiting: ${waits}` : ''}.`
}

/** A wait reason on one line, without its markdown. */
export function plainReason(text: string): string {
    const plain = text.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/`/g, '')
    return plain.charAt(0).toUpperCase() + plain.slice(1)
}

/** The first clause of a wait reason, without its markdown: "waiting for a free slot (…)" reads "Waiting for a free slot". */
export function shortReason(text: string) {
    const plain = plainReason(text)
    const first = (plain.split(/ \(|: |; |\. /)[0] ?? plain).trim()
    return first.length > 60 ? `${first.slice(0, 59)}…` : first
}

/** The few words of a reason the collapsed section shows: "Provider hold" reads "Provider", "Waiting for the claude usage hold until …"
 * reads "Claude hold". */
function briefReason(label: string) {
    const hold = agentCapabilities.value.holds.find((entry) => entry.label === label)
    if (hold) return hold.short_label
    const words = label
        .replace(/^waiting for (the |a |an |its )?/i, '')
        .split(/ until | since | to /)[0]
        ?.replace(/ usage hold$/, ' hold')
        .trim()
    const short = words || label
    return short.charAt(0).toUpperCase() + short.slice(1)
}

// A hold's reason, unless it is the default the queue names when none was given.
export function holdReason(hold: AgentProviderHold) {
    const fallback = hold.function ? `${hold.provider} ${hold.function} quota hold` : `${hold.provider} usage hold`
    return hold.reason && hold.reason !== fallback ? hold.reason : ''
}

/** Why the queue is paused, in words. */
export function pauseCause(pause: AgentQueuePause) {
    const provider = pause.provider ?? 'provider'
    const causes: Record<AgentQueuePause['reason'], string> = {
        signing: 'commit signing fails',
        disk: 'the disk is full',
        auth: `the ${provider} login fails`,
        network: `the ${provider} API can't be reached`,
        runner: `the ${pause.runner ?? 'runner'} runner's server doesn't run`,
        usage: `the ${provider} usage limit is reached`,
    }
    return causes[pause.reason]
}

// The saved check updates only when a job is about to start, so on an idle queue it can say nothing while the
// current reading, which the Hosts card shows, is past a limit (DEV-1513): name what would hold the next job.
// Only the server's own folder reads this machine; a saved hold wins over the reading.
function readingItems({ repo, queue }: QueueFolder, machine?: StatusMachine | null): QueueItem[] {
    if (!machine || repo !== '.') return []
    const list: QueueItem[] = []
    const add = (kind: string, detail: string | undefined, id = kind) => {
        const text = `would hold the next job${detail ? `: ${detail}` : ''}`
        if (!list.some((item) => item.text === text)) {
            list.push({ key: `reading-${id}`, kind, label: holdLabel(kind), text })
        }
    }
    if (!queue.memory_hold) {
        if (machine.memory.holds) add('memory', machine.memory.detail)
        if (machine.load.holds) add('memory', machine.load.detail, 'load')
    }
    if (!queue.disk_hold && machine.disk.holds) add('disk', machine.disk.detail)
    return list
}

function itemsOf(folder: QueueFolder, machine?: StatusMachine | null): QueueItem[] {
    const { queue } = folder
    const list: QueueItem[] = []
    // The reason `lotar agent queue` prints as `Queue: …` (DEV-1328). With a
    // worker running it names the first of: a pause, the memory or disk gate,
    // a usage limit, a full slot, the tickets' running jobs, jobs `lotar serve`
    // holds; the items below already show the first three.
    const covered =
        queue.worker_state !== 'stopped' &&
        (Boolean(queue.memory_hold || queue.disk_hold) ||
            (queue.pauses ?? []).some((pause) => pause.reason !== 'usage'))
    if (queue.reason && !covered) {
        const stopped = queue.worker_state === 'stopped'
        list.push({
            key: 'reason',
            kind: stopped ? 'worker' : 'queue',
            label: stopped ? 'Worker' : 'Queue',
            text: queue.reason,
            markdown: true,
        })
    }
    if (queue.memory_hold) {
        list.push({
            key: 'memory',
            kind: 'memory',
            label: holdLabel('memory'),
            text: queue.memory_hold.reason,
            since: queue.memory_hold.since,
        })
    }
    if (queue.memory_error) {
        list.push({
            key: 'memory-error',
            kind: 'memory-error',
            label: holdLabel('memory-error'),
            text: `${queue.memory_error}; the queue doesn't wait for memory or CPU`,
        })
    }
    if (queue.disk_hold) {
        list.push({
            key: 'disk',
            kind: 'disk',
            label: holdLabel('disk'),
            text: queue.disk_hold.reason,
            since: queue.disk_hold.since,
        })
    }
    const allowance = queue.load_allowance
    if (allowance?.overloaded_since) {
        list.push({
            key: 'load',
            kind: 'load',
            label: holdLabel('load'),
            text: allowance.why,
            since: allowance.overloaded_since,
        })
    }
    for (const hold of queue.provider_holds ?? []) {
        const what = hold.function
            ? `${hold.provider} jobs of quota function ${hold.function}`
            : `${hold.provider} usage`
        const reason = holdReason(hold)
        list.push({
            key: `provider:${hold.provider}:${hold.function ?? ''}`,
            kind: 'provider',
            label: holdLabel('provider'),
            text: `${what} held until ${formatDateTime(hold.until)}${reason ? ` · ${reason}` : ''}`,
            since: hold.since,
        })
    }
    // Usage pauses are the provider holds above.
    for (const pause of (queue.pauses ?? []).filter((pause) => pause.reason !== 'usage')) {
        const what = pauseCause(pause)
        const job = pause.ticket_id
            ? ` (${pause.ticket_id}: ${pause.message})`
            : pause.message
              ? ` (${pause.message})`
              : ''
        list.push({
            key: `pause:${pause.reason}:${pause.runner ?? pause.provider ?? ''}`,
            kind: 'pause',
            label: holdLabel('pause'),
            text: `${what}${job}; one held job tries again ${formatRelativeTime(pause.next_try_at)}`,
            since: pause.since,
        })
    }
    for (const paused of queue.load_paused ?? []) {
        list.push({
            key: `load-paused:${paused.job_id}`,
            kind: 'load-paused',
            label: holdLabel('load-paused'),
            text: `${paused.ticket_id} by the load supervisor: ${paused.why}`,
            since: paused.since,
        })
    }
    if (queue.check_lock) {
        const next = queue.check_lock.next ? `; next in line: ${queue.check_lock.next}` : ''
        list.push({
            key: 'check-lock',
            kind: 'check-lock',
            label: holdLabel('check-lock'),
            text: `held by ${queue.check_lock.held_by}${next}`,
        })
    }
    list.push(...readingItems(folder, machine))
    return list
}

// Holds of this machine or a provider's account: every folder reports the same one, so it is listed once, in the
// first folder that has it (DEV-1576).
const SHARED_KINDS = ['provider', 'memory', 'memory-error', 'disk']
const sharedKey = (item: QueueItem) => (item.kind === 'provider' ? `${item.key} ${item.text}` : item.key)

export interface FolderItems {
    folder: QueueFolder
    items: QueueItem[]
    /** Its holds are all listed with an earlier folder. */
    sharedOnly: boolean
}

/** What holds each folder's work back, a shared hold with the first folder only. */
export function folderItems(folders: QueueFolder[], machine?: StatusMachine | null): FolderItems[] {
    const lists = folders.map((folder) => ({ folder, items: itemsOf(folder, machine) }))
    const shared = new Map<string, QueueItem>()
    const count = new Map<string, number>()
    for (const item of lists.flatMap((list) => list.items)) {
        if (!SHARED_KINDS.includes(item.kind)) continue
        const key = sharedKey(item)
        count.set(key, (count.get(key) ?? 0) + 1)
        const first = shared.get(key)
        if (!first) shared.set(key, item)
        else if (item.since && first.since && Date.parse(item.since) < Date.parse(first.since)) first.since = item.since
    }
    return lists.map(({ folder, items }) => {
        const listed = items
            .filter((item) => !SHARED_KINDS.includes(item.kind) || shared.get(sharedKey(item)) === item)
            .map((item) => {
                const times = SHARED_KINDS.includes(item.kind) ? (count.get(sharedKey(item)) ?? 1) : 1
                return times > 1 ? { ...item, text: `${item.text} · in ${times} folders` } : item
            })
        return { folder, items: listed, sharedOnly: items.length > 0 && !listed.length }
    })
}

export interface WaitReason {
    label: string
    count: number
}

/** How many entries wait for each reason, over every folder. */
export function waitReasons(lists: FolderItems[]): WaitReason[] {
    const counts = new Map<string, number>()
    const add = (label: string) => counts.set(label, (counts.get(label) ?? 0) + 1)
    for (const { folder, items } of lists) {
        for (const entry of folder.queue.pending) add(shortReason(entry.waits_for))
        for (const item of items) {
            // The queue's own reason is its first waiting entry's, counted above; a folder without waiting entries
            // still says why (a stopped worker, jobs `lotar serve` holds).
            if (item.kind === 'queue' || item.kind === 'worker') {
                if (!folder.queue.pending.length) add(shortReason(item.text))
            } else add(item.label)
        }
    }
    return [...counts].map(([label, count]) => ({ label, count }))
}

// The collapsed section names this many reasons; the open one all of them.
const NOTE_REASONS = 3

/** The collapsed section's line: a stopped worker, then the most common reasons, those that read the same together. */
export function waitNote(reading: QueueReading): string {
    const folders = queueFolders(reading)
    const counts = new Map<string, number>()
    for (const reason of waitReasons(folderItems(folders, reading.machine))) {
        const brief = briefReason(reason.label)
        counts.set(brief, (counts.get(brief) ?? 0) + reason.count)
    }
    const sorted = [...counts].sort((a, b) => b[1] - a[1])
    const parts = sorted.slice(0, NOTE_REASONS).map(([label, count]) => `${label} ${count}`)
    if (sorted.length > NOTE_REASONS) parts.push(`${sorted.length - NOTE_REASONS} more`)
    if (folders.some((folder) => folder.queue.worker_state === 'stopped')) parts.unshift('Worker stopped')
    return parts.length ? parts.join(' · ') : 'nothing holds work back'
}

/**
 * The jobs of every folder against the one global limit: "2 of 4 slots", "Paused (max_parallel 0)", or the running
 * count without a limit. Every folder reports the server's global limit, read once from its own folder, listed first
 * (DEV-1508).
 */
export function slotsText(folders: QueueFolder[]): string {
    const stats = folders.map((folder) => folder.stats).filter((each): each is AgentQueueStats => Boolean(each))
    if (!stats.length) return ''
    const running = stats.reduce((sum, each) => sum + each.running, 0)
    const max = folders[0]?.stats?.max_parallel
    if (max === null || max === undefined) return `${running} running`
    return max === 0 ? 'Paused (max_parallel 0)' : `${running} of ${max} slots`
}
