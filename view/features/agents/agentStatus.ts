import type { StatusAgentHost, StatusFeed, StatusGate, StatusMachine } from '../../api/agentTypes'

// What the sections of the Agents page share from `/api/status`.

/** A job link's page on this instance: the feed's links are absolute. */
export function jobPath(jobUrl: string): string {
    try {
        const url = new URL(jobUrl, window.location.origin)
        return `${url.pathname}${url.search}`
    } catch {
        return jobUrl
    }
}

export function jobIdOf(jobUrl: string): string | null {
    try {
        return new URL(jobUrl, window.location.origin).searchParams.get('job')
    } catch {
        return null
    }
}

/** A plain click acts on this page; a modified one keeps the link's own behaviour (a new tab). */
export const isPlainClick = (event: MouseEvent) =>
    event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey

/** The gates that hold new jobs on this machine. */
export function heldGates(machine?: StatusMachine | null): StatusGate[] {
    return machine ? [machine.load, machine.memory, machine.disk].filter((gate) => gate.holds) : []
}

/** An agent host that should answer and doesn't; one switched on only when needed may be off. */
export const isHostDown = (host: StatusAgentHost) => host.reachable === false && !host.on_demand

/** Hosts' header count: this machine and the agent hosts, and how many need a look. */
export function hostsNote(feed: StatusFeed): string {
    const hosts = feed.hosts
    const attention = hosts.filter(isHostDown).length + Number(heldGates(feed.machine).length > 0)
    const total = `${hosts.length + 1}`
    return attention ? `${total} · ${attention} need${attention === 1 ? 's' : ''} a look` : total
}

export interface ProfileRuns {
    /** The profile's name; empty for a bare runner. */
    profile: string
    total: number
    lastHour: number
    failed: number
}

export interface DayRuns {
    /** Runs per hour, oldest first. */
    hours: number[]
    total: number
    lastHour: number
    failed: number
    /** Most runs first. */
    profiles: ProfileRuns[]
}

/** The last 24 hours over every profile, by the hour a run was queued (DEV-1476). */
export function dayRuns(feed: StatusFeed): DayRuns {
    const newestFirst: number[] = Array.from({ length: 24 }, () => 0)
    const profiles = Object.entries(feed.jobs_24h.profiles).map(([profile, stats]) => {
        stats.runs_per_hour.forEach((count, hour) => (newestFirst[hour] = (newestFirst[hour] ?? 0) + count))
        return {
            profile,
            total: stats.runs_per_hour.reduce((sum, count) => sum + count, 0),
            lastHour: stats.runs_per_hour[0] ?? 0,
            failed: stats.failed,
        }
    })
    return {
        hours: [...newestFirst].reverse(),
        total: newestFirst.reduce((sum, count) => sum + count, 0),
        lastHour: newestFirst[0] ?? 0,
        failed: feed.jobs_24h.failed_jobs.length,
        profiles: profiles.sort((a, b) => b.total - a.total || a.profile.localeCompare(b.profile)),
    }
}
