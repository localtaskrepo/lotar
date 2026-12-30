import type { ChildStatus, TaskDTO } from '../api/types'
import { completionStatusKey } from '../composables/useCompletionPolicy'
import { countBy } from './insightsMetrics'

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

/** `unresolved` marks a child that can't be read, so its status is unknown. */
type StatusTicket = Pick<ChildStatus, 'status' | 'configured_status' | 'done' | 'unresolved'>

/** The status as the ticket's project configures it, else as stored; the page may have changed it since the load. */
export function configuredSpelling(status: string, configured: string | null | undefined): string {
    return configured && completionStatusKey(configured) === completionStatusKey(status) ? configured : status
}

/** A row's name: the spelling most of its tickets have. */
function statusLabel(tickets: readonly StatusTicket[]): string {
    if (tickets[0]?.unresolved) return 'unresolved'
    return countBy(tickets, (ticket) => configuredSpelling(ticket.status, ticket.configured_status))[0]?.key ?? '(none)'
}

/**
 * Tickets per status: open statuses first, the largest on top, then the done ones. Letter case doesn't count,
 * as in the board's swimlanes (DEV-2369).
 */
export function statusCounts(tickets: readonly StatusTicket[]): PartCount[] {
    const groups = new Map<string, StatusTicket[]>()
    for (const ticket of tickets) {
        const key = ticket.unresolved ? ':unresolved' : completionStatusKey(ticket.status.trim())
        const group = groups.get(key)
        if (group) group.push(ticket)
        else groups.set(key, [ticket])
    }
    return [...groups]
        .map(([key, group]) => ({
            key,
            label: statusLabel(group),
            count: group.length,
            done: group.every((ticket) => ticket.done),
        }))
        .sort((a, b) => Number(a.done) - Number(b.done) || b.count - a.count || a.label.localeCompare(b.label))
}

/** The rows per status of loaded tasks, or null when there is nothing to break down. */
export function taskStatusRows(tasks: readonly TaskDTO[]): BreakdownRow[] | null {
    const tickets = tasks.map((task) => ({
        status: task.status,
        configured_status: task.task_state?.configured_status,
        done: Boolean(task.task_state?.is_done),
    }))
    return countRows(statusCounts(tickets), tasks.length)
}

/** One line of a hover card's list: a ticket (ID, title, status) or a file name. */
export interface HoverListItem {
    key: string
    id?: string
    text?: string
    note?: string
}
