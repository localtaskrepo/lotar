import type { TaskDTO } from '../api/types'

/** One line of a hover card: a part of the number it explains, its total, or a note. */
export interface BreakdownRow {
    key: string
    label: string
    value?: string | number
    /** What the line is; `total` gets a rule above it. */
    part: 'status' | 'total' | 'swimlane' | 'limit' | 'more' | 'unloaded' | (string & {})
    warn?: boolean
    muted?: boolean
}

export interface PartCount {
    key: string
    label: string
    count: number
}

/**
 * A count's parts and their total. Null, so the number stays plain, when one part covers it or the parts
 * don't add up to it.
 */
export function countRows(parts: readonly PartCount[], total: number, part = 'status'): BreakdownRow[] | null {
    const filled = parts.filter((entry) => entry.count > 0)
    if (filled.length < 2 || filled.reduce((sum, entry) => sum + entry.count, 0) !== total) return null
    return [
        ...filled.map((entry) => ({ key: entry.key, label: entry.label, value: entry.count, part })),
        totalRow(total),
    ]
}

export function totalRow(value: string | number): BreakdownRow {
    return { key: ':total', label: 'Total', value, part: 'total' }
}

/** Tickets per status: open statuses first, the largest on top, then the done ones. */
export function statusCounts(tickets: ReadonlyArray<{ status: string; done: boolean }>): PartCount[] {
    const counts = new Map<string, PartCount & { done: boolean }>()
    for (const { status, done } of tickets) {
        const key = status.trim() || '(none)'
        const entry = counts.get(key)
        if (!entry) counts.set(key, { key, label: key, count: 1, done })
        else {
            entry.count += 1
            entry.done &&= done
        }
    }
    return [...counts.values()].sort(
        (a, b) => Number(a.done) - Number(b.done) || b.count - a.count || a.label.localeCompare(b.label),
    )
}

/** The rows per status of loaded tasks, or null when there is nothing to break down. */
export function taskStatusRows(tasks: readonly TaskDTO[]): BreakdownRow[] | null {
    const tickets = tasks.map((task) => ({ status: task.status, done: Boolean(task.task_state?.is_done) }))
    return countRows(statusCounts(tickets), tasks.length)
}

/** One line of a hover card's list: a ticket (ID, title, status) or a file name. */
export interface HoverListItem {
    key: string
    id?: string
    text?: string
    note?: string
}
