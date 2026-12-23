/**
 * Insights helpers (DEV-91). The server computes the history-based numbers
 * (`GET /api/insights`, DEV-1364); these pure functions format them and
 * break down the open tasks it returns.
 */
import { parseEffort } from './taskSort'

export const DAY_MS = 86_400_000

export type PeriodKey = '7d' | '30d' | '90d' | '180d' | '365d' | 'all'

export const PERIOD_OPTIONS: Array<{ value: PeriodKey; label: string; days: number | null }> = [
    { value: '7d', label: 'Last 7 days', days: 7 },
    { value: '30d', label: 'Last 30 days', days: 30 },
    { value: '90d', label: 'Last 90 days', days: 90 },
    { value: '180d', label: 'Last 6 months', days: 180 },
    { value: '365d', label: 'Last 12 months', days: 365 },
    { value: 'all', label: 'All time', days: null },
]

export function isPeriodKey(value: unknown): value is PeriodKey {
    return PERIOD_OPTIONS.some((option) => option.value === value)
}

/** Half-open time range [start, end) in epoch milliseconds. */
export interface Range {
    start: number
    end: number
}

function parseTime(value: string | null | undefined): number | null {
    if (!value) return null
    const at = Date.parse(value)
    return Number.isNaN(at) ? null : at
}

/** Relative change; null when growing from zero. */
export function changeRatio(current: number, previous: number): number | null {
    if (previous === 0) return current === 0 ? 0 : null
    return (current - previous) / previous
}

export interface Bucket {
    start: number
    end: number
    label: string
    /** Only part of this bucket lies inside the selected range. */
    partial: boolean
}

export type BucketUnit = 'day' | 'week' | 'month'

/** How many whole units the range spans (for "per week" rates). */
export function unitsIn(range: Range, unit: BucketUnit): number {
    const unitDays = unit === 'day' ? 1 : unit === 'week' ? 7 : 365.25 / 12
    return Math.max(1, (range.end - range.start) / DAY_MS / unitDays)
}

const SHORT_DATE = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' })
const MONTH = new Intl.DateTimeFormat(undefined, { month: 'short', year: '2-digit' })

/** A chart label for a bucket starting at `start`: "Dec 7" for days and weeks, month and year for months. */
export function bucketLabel(start: number, unit: BucketUnit): string {
    return (unit === 'month' ? MONTH : SHORT_DATE).format(start)
}

export interface CountEntry {
    key: string
    count: number
}

/** Count tasks per key, largest first (ties alphabetical); blanks become `blank`. */
export function countBy<T>(
    tasks: readonly T[],
    keyOf: (task: T) => string | string[] | null | undefined,
    blank = '(none)',
): CountEntry[] {
    const counts = new Map<string, number>()
    for (const task of tasks) {
        const raw = keyOf(task)
        const keys = Array.isArray(raw) ? raw : [raw]
        const cleaned = keys.map((key) => (key ?? '').trim()).filter(Boolean)
        for (const key of cleaned.length ? cleaned : Array.isArray(raw) ? [] : [blank]) {
            counts.set(key, (counts.get(key) ?? 0) + 1)
        }
    }
    return [...counts.entries()]
        .map(([key, count]) => ({ key, count }))
        .sort((a, b) => b.count - a.count || a.key.localeCompare(b.key))
}

/** Order entries by a configured label order; unknown keys follow by count. */
export function orderByConfigured(entries: CountEntry[], order: readonly string[]): CountEntry[] {
    const rank = new Map(order.map((label, index) => [label.trim().toLowerCase(), index]))
    return [...entries].sort((a, b) => {
        const ra = rank.get(a.key.toLowerCase()) ?? Infinity
        const rb = rank.get(b.key.toLowerCase()) ?? Infinity
        return ra - rb || b.count - a.count || a.key.localeCompare(b.key)
    })
}

/** Labels of the server's cycle time bins (`cycle_histogram`). */
export const DURATION_BIN_LABELS = ['<1d', '1–3d', '3–7d', '1–2w', '2–4w', '1–3mo', '3mo+']

export interface EffortTotals {
    hours: number
    points: number
    estimated: number
}

/**
 * Add two totals, capped at the largest finite number like the backend's `add_capped`: several huge values can add up
 * to infinity.
 */
function addCapped(total: number, amount: number): number {
    return Math.min(total + amount, Number.MAX_VALUE)
}

/** Round to one decimal. Numbers too large to have decimals stay as they are: `value * 10` could be infinite. */
export function roundTenth(value: number): number {
    return Math.abs(value) > Number.MAX_SAFE_INTEGER ? value : Math.round(value * 10) / 10
}

/** Sum estimates without mixing units; `estimated` counts tasks with one. */
export function effortTotals(tasks: ReadonlyArray<{ effort?: string | null }>): EffortTotals {
    const totals: EffortTotals = { hours: 0, points: 0, estimated: 0 }
    for (const task of tasks) {
        const parsed = parseEffort(task.effort)
        if (!parsed) continue
        totals.estimated += 1
        if (parsed.kind === 'hours') totals.hours = addCapped(totals.hours, parsed.value)
        else totals.points = addCapped(totals.points, parsed.value)
    }
    return totals
}

/** Parse a due value; bare dates are local calendar days. */
export function parseDue(value: string | null | undefined): number | null {
    if (!value) return null
    if (/^\d{4}-\d{2}-\d{2}$/.test(value)) return new Date(`${value}T00:00:00`).getTime()
    return parseTime(value)
}

/** Bug-like task types (Bug, Defect, Incident, Regression...). */
export function isBugType(type: string | null | undefined): boolean {
    return /\b(bug|defect|incident|regression|hotfix)s?\b/i.test(type ?? '')
}

/** Format a day count compactly: "4h", "2.5d", "3w". */
export function formatDays(days: number | null | undefined): string {
    if (days == null || !Number.isFinite(days)) return '—'
    if (days * 24 < 1) return '<1h'
    if (days < 1) return `${Math.round(days * 24)}h`
    if (days < 14) return `${days < 10 ? Math.round(days * 10) / 10 : Math.round(days)}d`
    if (days < 90) return `${Math.round(days / 7)}w`
    return `${Math.round(days / 30)}mo`
}
