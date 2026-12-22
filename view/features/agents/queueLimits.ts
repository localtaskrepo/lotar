import type { AgentPlannerConfig, ProviderUsageReading, StatusFeed } from '../../api/agentTypes'
import type { ResolvedConfigDTO } from '../../api/types'
import type { ConfigFormState } from '../../composables/useConfigForm'
import {
    findDuplicateValue,
    text,
    toTriToggle,
    wholeNumberError,
    type ConfigCheck,
    type ConfigFieldRule,
} from '../../utils/configFieldRules'
import { safeTimestamp } from '../../utils/date'
import { windowName } from './providerUsage'

/**
 * The queue's limits on the Config page (DEV-1595): `agent.provider_gate`,
 * `provider_health`, `memory_gate`, `disk_gate` and `planner`. Global only.
 */

/** The card's anchor, which the Agents page links to. */
export const QUEUE_LIMITS_ID = 'queue-limits'
export const QUEUE_LIMITS_LINK = `/config?section=agents#${QUEUE_LIMITS_ID}`

/** One `agent.planner` entry as the form edits it; blank `reserve` and `window` are the defaults. */
export interface PlannerRow {
    provider: string
    eligible: string
    tag: string
    assign: string
    reserve: string
    window: string
    /** The entry's settings the page doesn't show, as JSON, kept on save. */
    kept: string
}

const GATES = {
    agent_provider_gate: ['max_parallel_jobs', 'max_used_percent', 'reserve_window_hours'],
    agent_provider_health: ['failures', 'window', 'hold'],
    agent_memory_gate: ['max_swap_percent', 'warn_min_free_percent', 'max_load_per_core', 'settle_seconds'],
    agent_disk_gate: ['min_free_gb', 'clean_below_gb', 'idle_hours'],
} as const

type Gate = keyof typeof GATES

export type LimitField =
    | 'queueProviderJobs'
    | 'queueProviderUsed'
    | 'queueReserveHours'
    | 'queueFailures'
    | 'queueFailureWindow'
    | 'queueFailureHold'
    | 'queueSwap'
    | 'queueFreeMemory'
    | 'queueLoad'
    | 'queueSettle'
    | 'queueDiskFree'
    | 'queueDiskClean'
    | 'queueDiskIdle'

export interface Limit {
    field: LimitField
    gate: Gate
    name: (typeof GATES)[Gate][number]
    label: string
    hint: string
    unit: string
    default: number
    /** The highest value the server takes. */
    max?: number
}

/** The setting's flat name, for `POST /api/config/set`, its source and its error. */
export const limitKey = (limit: Limit) => `${limit.gate}_${limit.name}`

/** The groups of the "Queue limits" card, in order. */
export const LIMIT_GROUPS: { id: Gate; title: string; description: string; limits: Limit[] }[] = [
    {
        id: 'agent_provider_gate',
        title: 'Providers',
        description: 'How many jobs run on one provider, and when its usage holds new ones.',
        limits: [
            {
                field: 'queueProviderJobs',
                gate: 'agent_provider_gate',
                name: 'max_parallel_jobs',
                label: 'Jobs per provider at once',
                hint: 'Further jobs on that provider wait. 0: no limit.',
                unit: 'jobs',
                default: 3,
            },
            {
                field: 'queueProviderUsed',
                gate: 'agent_provider_gate',
                name: 'max_used_percent',
                label: 'Hold at usage',
                hint: 'No new jobs once a usage window reaches this. 0: off.',
                unit: '%',
                default: 90,
                max: 100,
            },
            {
                field: 'queueReserveHours',
                gate: 'agent_provider_gate',
                name: 'reserve_window_hours',
                label: 'Use up the reserve before a reset',
                hint: 'Within this time of the reset, jobs run on to 100%. 0: never.',
                unit: 'hours',
                default: 0,
            },
        ],
    },
    {
        id: 'agent_provider_health',
        title: 'Failing providers',
        description: "When a provider's jobs keep failing, it is held and tried again later.",
        limits: [
            {
                field: 'queueFailures',
                gate: 'agent_provider_health',
                name: 'failures',
                label: 'Failures that hold it',
                hint: '0: off.',
                unit: 'failures',
                default: 3,
            },
            {
                field: 'queueFailureWindow',
                gate: 'agent_provider_health',
                name: 'window',
                label: 'Counted within',
                hint: 'How long a failure counts.',
                unit: 'minutes',
                default: 30,
            },
            {
                field: 'queueFailureHold',
                gate: 'agent_provider_health',
                name: 'hold',
                label: 'Held for',
                hint: 'Doubles each time the retry fails, up to 6 hours.',
                unit: 'minutes',
                default: 60,
            },
        ],
    },
    {
        id: 'agent_memory_gate',
        title: 'Memory and load',
        description: 'New jobs wait while this machine is short of memory or its CPU is overloaded.',
        limits: [
            {
                field: 'queueSwap',
                gate: 'agent_memory_gate',
                name: 'max_swap_percent',
                label: 'Swap in use',
                hint: 'Holds from here while less than 20% of memory is free.',
                unit: '%',
                default: 85,
                max: 100,
            },
            {
                field: 'queueFreeMemory',
                gate: 'agent_memory_gate',
                name: 'warn_min_free_percent',
                label: 'Free memory under pressure',
                hint: 'While macOS warns about memory, holds below this.',
                unit: '% free',
                default: 30,
                max: 100,
            },
            {
                field: 'queueLoad',
                gate: 'agent_memory_gate',
                name: 'max_load_per_core',
                label: 'Load per core',
                hint: '5-minute average. 0: off.',
                unit: '',
                default: 4,
                max: 255,
            },
            {
                field: 'queueSettle',
                gate: 'agent_memory_gate',
                name: 'settle_seconds',
                label: 'Settle time',
                hint: 'How long readings stay normal before held jobs start.',
                unit: 'seconds',
                default: 120,
            },
        ],
    },
    {
        id: 'agent_disk_gate',
        title: 'Disk space',
        description: 'For jobs in worktrees.',
        limits: [
            {
                field: 'queueDiskFree',
                gate: 'agent_disk_gate',
                name: 'min_free_gb',
                label: 'Free space needed',
                hint: 'New jobs wait below this. 0: off.',
                unit: 'GB',
                default: 60,
            },
            {
                field: 'queueDiskClean',
                gate: 'agent_disk_gate',
                name: 'clean_below_gb',
                label: 'Clear old builds below',
                hint: 'Removes idle builds without holding jobs. 0: at the limit above.',
                unit: 'GB',
                default: 0,
            },
            {
                field: 'queueDiskIdle',
                gate: 'agent_disk_gate',
                name: 'idle_hours',
                label: 'A build is idle after',
                hint: 'Hours without a job, a build or a commit.',
                unit: 'hours',
                default: 6,
            },
        ],
    },
]

const LIMITS = LIMIT_GROUPS.flatMap((group) => group.limits)

/** The limit in effect. */
export function limitValue(config: ResolvedConfigDTO | null | undefined, limit: Limit): number {
    const gate = config?.[limit.gate] as Partial<Record<string, number>> | undefined
    return gate?.[limit.name] ?? limit.default
}

function limitError(raw: string, { max, default: fallback }: Limit): string | null {
    const range = max === undefined ? 'a whole number, 0 or more' : `a whole number from 0 to ${max}`
    const message = `Enter ${range}, or leave it empty for the default (${fallback}).`
    return wholeNumberError(raw, message) ?? (max !== undefined && Number(raw) > max ? message : null)
}

// ---- Budget planner --------------------------------------------------------

/** What the server uses when an entry leaves it out. */
export const PLANNER_DEFAULTS = { reserve: 5, window: 'seven_day' }

export const newPlannerRow = (): PlannerRow => ({
    provider: '',
    eligible: '',
    tag: '',
    assign: '',
    reserve: '',
    window: '',
    kept: '{}',
})

function plannerRows(planner: Record<string, AgentPlannerConfig> | undefined): PlannerRow[] {
    return Object.entries(planner ?? {}).map(([provider, { eligible, start, reserve, window, ...kept }]) => ({
        provider,
        eligible,
        tag: start.tag ?? '',
        assign: start.assign ?? '',
        reserve: String(reserve),
        window,
        kept: JSON.stringify(kept),
    }))
}

/** The whole `agent.planner` map as JSON; blank removes the planner. */
function plannerValue(rows: PlannerRow[]): string {
    if (!rows.length) return ''
    const entries = rows.map((row) => {
        const start = { tag: row.tag.trim(), assign: row.assign.trim() }
        return [
            row.provider.trim(),
            {
                ...(JSON.parse(row.kept) as object),
                eligible: row.eligible.trim(),
                start: Object.fromEntries(Object.entries(start).filter(([, value]) => value)),
                ...(row.reserve.trim() && { reserve: Number(row.reserve) }),
                ...(row.window.trim() && { window: row.window.trim() }),
            },
        ]
    })
    return JSON.stringify(Object.fromEntries(entries))
}

export interface PlannerProblem {
    index: number
    field: 'provider' | 'eligible' | 'tag' | 'reserve'
    message: string
}

/** The first thing the server would refuse, and the field it is in. */
export function plannerProblem(rows: PlannerRow[]): PlannerProblem | null {
    for (const [index, row] of rows.entries()) {
        const problem = (field: PlannerProblem['field'], message: string) => ({ index, field, message })
        if (!row.provider.trim()) return problem('provider', 'Choose a provider.')
        if (findDuplicateValue(rows.slice(0, index + 1).map((entry) => entry.provider))) {
            return problem('provider', `"${row.provider}" already has an entry.`)
        }
        if (!row.eligible.trim()) return problem('eligible', 'Enter a search for the tickets it may start.')
        if (!row.tag.trim() && !row.assign.trim()) return problem('tag', 'Enter a tag, someone to assign, or both.')
        const reserve = row.reserve.trim()
        if (reserve && !(/^\d+(\.\d+)?$/.test(reserve) && Number(reserve) < 100)) {
            return problem('reserve', 'Enter a number from 0 to under 100.')
        }
    }
    return null
}

// ---- Form rules ------------------------------------------------------------

/** On, off or unset: unset follows the system. */
const memoryEnabled: ConfigFieldRule = {
    fields: ['queueMemoryEnabled'],
    scope: 'global',
    populate: (form, { effective }) => {
        form.queueMemoryEnabled = toTriToggle(effective.agent_memory_gate?.enabled)
    },
    build: ({ current, base, payload }) => {
        const value = current.queueMemoryEnabled
        if (value !== base.queueMemoryEnabled) payload.agent_memory_gate_enabled = value === 'inherit' ? '' : value
    },
}

const planner: ConfigFieldRule = {
    fields: ['queuePlanner'],
    scope: 'global',
    populate: (form, { effective }) => {
        form.queuePlanner = plannerRows(effective.agent_planner)
    },
    build: ({ current, base, payload }) => {
        const value = plannerValue(current.queuePlanner)
        if (value !== plannerValue(base.queuePlanner)) payload.agent_planner = value
    },
}

export const queueLimitRules: ConfigFieldRule[] = [
    ...LIMITS.map((limit) =>
        text(limit.field, limitKey(limit), ({ effective }) => String(limitValue(effective, limit)), {
            scope: 'global',
        }),
    ),
    memoryEnabled,
    planner,
]

export const queueLimitChecks: Record<string, ConfigCheck> = {
    ...Object.fromEntries(
        LIMITS.map((limit): [string, ConfigCheck] => [
            limitKey(limit),
            { scope: 'global', run: ({ form }) => limitError(form[limit.field], limit) },
        ]),
    ),
    agent_planner: { scope: 'global', run: ({ form }) => plannerProblem(form.queuePlanner)?.message ?? null },
}

type QueueLimitForm = Pick<ConfigFormState, LimitField | 'queueMemoryEnabled' | 'queuePlanner'>

export const initialQueueLimits = (): QueueLimitForm => ({
    ...(Object.fromEntries(LIMITS.map((limit) => [limit.field, ''])) as Record<LimitField, string>),
    queueMemoryEnabled: 'inherit',
    queuePlanner: [],
})

// ---- Current readings ------------------------------------------------------

/** What a limit is compared with now. */
export interface LimitReading {
    name: string
    value: string
    /** How much of the bar is filled, 0 to 1; null without a bar. */
    fill: number | null
    /** At its limit: it holds new jobs, or would. */
    full: boolean
}

export interface ProviderWindow {
    used: number
    window: string | null
    resetsAt: number
}

/** A provider's usage window with the most used that hasn't reset yet; only `window`, when given. */
export function mostUsed(
    readings: ProviderUsageReading[],
    provider: string,
    now: number,
    window?: string,
): ProviderWindow | null {
    let most: ProviderWindow | null = null
    for (const reading of readings) {
        if (reading.provider !== provider || (window !== undefined && reading.window !== window)) continue
        const resetsAt = safeTimestamp(reading.resets_at)
        const used = reading.status === 'rejected' ? 100 : reading.used_percent
        if (used === null || resetsAt === null || resetsAt <= now) continue
        if (!most || used > most.used) most = { used, window: reading.window, resetsAt }
    }
    return most
}

const HOUR = 3_600_000

/** The time to `at`, such as `3 days`. */
export function timeUntil(at: number, now: number): string {
    const hours = (at - now) / HOUR
    const [count, unit] =
        hours >= 48
            ? [Math.round(hours / 24), 'day']
            : hours >= 1
              ? [Math.round(hours), 'hour']
              : [Math.max(1, Math.round(hours * 60)), 'minute']
    return `${count} ${unit}${count === 1 ? '' : 's'}`
}

const windowLength = (window: string) => (window === 'seven_day' ? '7 days' : windowName(window))
const share = (value: number, of: number) => Math.max(0, Math.min(1, of > 0 ? value / of : 1))

export interface QueueReadings {
    feed: StatusFeed | null
    usage: ProviderUsageReading[]
    now: number
}

/** The providers that ran, failed or reported their usage on this machine. */
export function readProviders({ feed, usage }: QueueReadings): string[] {
    const names = [...(feed?.providers ?? []), ...usage].map((entry) => entry.provider)
    return [...new Set(names)].sort((a, b) => a.localeCompare(b))
}

function providerReadings(limit: Limit, value: number, readings: QueueReadings): LimitReading[] {
    const { feed, usage, now } = readings
    const rows = readProviders(readings).map((name): LimitReading | null => {
        const state = feed?.providers.find((entry) => entry.provider === name)
        const most = mostUsed(usage, name, now)
        switch (limit.field) {
            case 'queueProviderJobs': {
                if (!feed) return null
                const running = state?.running ?? 0
                if (value === 0) return { name, value: `${running} running`, fill: null, full: false }
                const full = running >= value
                return {
                    name,
                    value: `${running} of ${value}${full ? ' · full' : ''}`,
                    fill: share(running, value),
                    full,
                }
            }
            case 'queueProviderUsed': {
                if (!most) return null
                const of = most.window ? ` of ${windowLength(most.window)}` : ' used'
                const full = value > 0 && most.used >= value
                return { name, value: `${Math.round(most.used)}%${of}`, fill: share(most.used, 100), full }
            }
            case 'queueReserveHours':
                return most && { name, value: `resets in ${timeUntil(most.resetsAt, now)}`, fill: null, full: false }
            case 'queueFailures': {
                if (!feed || value === 0) return null
                const failures = state?.failures ?? 0
                const text = `${failures} failure${failures === 1 ? '' : 's'}`
                return { name, value: text, fill: share(failures, value), full: failures >= value }
            }
            case 'queueFailureHold': {
                const until = safeTimestamp(state?.held_until)
                if (until === null || until <= now) return null
                return { name, value: `held for ${timeUntil(until, now)} more`, fill: null, full: true }
            }
            default:
                return null
        }
    })
    return rows.filter((row) => row !== null)
}

function machineReading(limit: Limit, value: number, feed: StatusFeed): LimitReading | null {
    const { machine } = feed
    const now = (text: string, fill: number | null = null, full = false) => ({ name: 'Now', value: text, fill, full })
    switch (limit.field) {
        case 'queueSwap': {
            const swap = machine.swap_percent
            return swap === undefined ? null : now(`${Math.round(swap)}%`, share(swap, 100), swap >= value)
        }
        case 'queueLoad': {
            const load = machine.load_per_core
            return load === undefined
                ? null
                : now(load.toFixed(1), value > 0 ? share(load, value) : null, load > value && value > 0)
        }
        case 'queueFreeMemory': {
            if (machine.memory.error) return now("can't be read")
            const free = machine.memory.value
            return free == null ? null : now(`${Math.round(free)}% free`, null, free < value)
        }
        case 'queueDiskFree':
        case 'queueDiskClean': {
            if (machine.disk.error) return now("can't be read")
            const free = machine.disk.value
            return free == null ? null : now(`${Math.round(free)} GB free`, null, free < value)
        }
        default:
            return null
    }
}

/** The current readings beside a limit, against the saved `value`. */
export function limitReadings(limit: Limit, value: number, readings: QueueReadings): LimitReading[] {
    const machine = readings.feed && machineReading(limit, value, readings.feed)
    return machine ? [machine] : providerReadings(limit, value, readings)
}

/** Where an entry's window stands, as the planner budgets it. */
export function plannerStatus(row: PlannerRow, { usage, now }: QueueReadings): string {
    if (!row.provider) return ''
    const window = row.window.trim() || PLANNER_DEFAULTS.window
    const reading = mostUsed(usage, row.provider, now, window)
    if (!reading) return `Now: no reading of ${row.provider}'s ${windowLength(window)} usage yet.`
    // The planner spends the reserve on the last day.
    const kept = reading.resetsAt - now <= 24 * HOUR ? 0 : Number(row.reserve.trim() || PLANNER_DEFAULTS.reserve)
    const left = Math.max(0, Math.round(100 - (Number.isFinite(kept) ? kept : 0) - reading.used))
    return `Now: ${row.provider} ${Math.round(reading.used)}% used, ${left}% left to spend before the reset in ${timeUntil(reading.resetsAt, now)}.`
}
