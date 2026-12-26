import type { SprintListItem } from '../api/types'
import { parseTaskDate, startOfLocalDay, toDateKey } from './date'
import { recordId } from './recordFolders'
import { shownSprintTimes } from './sprintDates'

export interface SprintCalendarDayEntry {
    id: number
    label: string
    state: SprintListItem['state']
    isStart: boolean
    isEnd: boolean
    startDate: Date // planned window start
    endDate: Date // planned window end
    actualStartDate: Date | null
    actualEndDate: Date | null
    isActualStart: boolean
    isActualEnd: boolean
    beforeActualStart: boolean
    afterActualEnd: boolean
}

interface SprintWindow {
    plannedStart: Date
    plannedEnd: Date
    actualStart: Date | null
    actualEnd: Date | null
}

function parseDate(value?: string | null): Date | null {
    const parsed = value ? parseTaskDate(value) : null
    return parsed ? startOfLocalDay(parsed) : null
}

function parsePlanLengthDays(value?: string | null): number | null {
    if (!value) return null
    const trimmed = value.trim()
    if (!trimmed) return null
    const normalized = trimmed.toLowerCase()
    const suffix = normalized[normalized.length - 1]
    if (suffix === 'd' || suffix === 'w') {
        const num = normalized.slice(0, -1).trim()
        const parsed = Number(num)
        if (!Number.isFinite(parsed) || parsed <= 0) return null
        return suffix === 'd' ? parsed : parsed * 7
    }
    const parts = normalized.split(/\s+/)
    if (parts.length === 2) {
        const numeric = Number(parts[0])
        if (!Number.isFinite(numeric) || numeric <= 0) return null
        const unit = parts[1] ?? ''
        if (unit.startsWith('d')) return numeric
        if (unit.startsWith('w')) return numeric * 7
    }
    return null
}

function normalizeSprintWindow(sprint: SprintListItem): SprintWindow | null {
    const times = shownSprintTimes(sprint)
    const plannedStart = parseDate(times.planned_start) || parseDate(times.actual_start)
    if (!plannedStart) {
        return null
    }

    const actualStart = parseDate(times.actual_start)
    const actualEnd = parseDate(times.actual_end)

    // `computed_end` is the moment after the last day a length covers, so count the days instead.
    // Like the server, count from the actual start, unless that ends before the planned one.
    const days = parsePlanLengthDays(sprint.plan_length)
    const lastDayFrom = (start: Date) => (days ? addDays(start, Math.max(1, Math.floor(days)) - 1) : null)
    const plannedEnd =
        [
            parseDate(times.planned_end) || lastDayFrom(actualStart ?? plannedStart) || actualEnd,
            lastDayFrom(plannedStart),
        ].find((end) => end && end >= plannedStart) ?? plannedStart

    return { plannedStart, plannedEnd, actualStart, actualEnd }
}

function labelForSprint(sprint: SprintListItem): string {
    return sprint.display_name || sprint.label || `Sprint ${recordId(sprint.id)}`
}

function addDays(date: Date, days: number): Date {
    return new Date(date.getFullYear(), date.getMonth(), date.getDate() + days)
}

export function buildSprintSchedule(
    sprints: SprintListItem[] | undefined,
    rangeStart: Date,
    rangeEnd: Date,
): Record<string, SprintCalendarDayEntry[]> {
    const normalizedStart = startOfLocalDay(rangeStart)
    const normalizedEnd = startOfLocalDay(rangeEnd)
    const schedule: Record<string, SprintCalendarDayEntry[]> = {}

    if (!sprints?.length) {
        return schedule
    }

    for (const sprint of sprints) {
        const window = normalizeSprintWindow(sprint)
        if (!window) {
            continue
        }
        const startEpoch = window.plannedStart.getTime()
        const endEpoch = window.plannedEnd.getTime()
        const actualStartEpoch = window.actualStart?.getTime() ?? null
        const actualEndEpoch = window.actualEnd?.getTime() ?? null
        const clampStart = new Date(Math.max(startEpoch, normalizedStart.getTime()))
        const clampEnd = new Date(Math.min(endEpoch, normalizedEnd.getTime()))

        if (clampEnd.getTime() < normalizedStart.getTime() || clampStart.getTime() > normalizedEnd.getTime()) {
            continue
        }

        for (let cursor = new Date(clampStart); cursor.getTime() <= clampEnd.getTime(); cursor = addDays(cursor, 1)) {
            const key = toDateKey(cursor)
            const cursorEpoch = cursor.getTime()
            const entry: SprintCalendarDayEntry = {
                id: sprint.id,
                label: labelForSprint(sprint),
                state: sprint.state,
                isStart: toDateKey(window.plannedStart) === key,
                isEnd: toDateKey(window.plannedEnd) === key,
                startDate: window.plannedStart,
                endDate: window.plannedEnd,
                actualStartDate: window.actualStart,
                actualEndDate: window.actualEnd,
                isActualStart: actualStartEpoch !== null && cursorEpoch === actualStartEpoch,
                isActualEnd: actualEndEpoch !== null && cursorEpoch === actualEndEpoch,
                beforeActualStart: actualStartEpoch !== null && cursorEpoch < actualStartEpoch,
                afterActualEnd: actualEndEpoch !== null && cursorEpoch > actualEndEpoch,
            }
            ;(schedule[key] ??= []).push(entry)
        }
    }

    for (const key of Object.keys(schedule)) {
        ;(schedule[key] ??= []).sort((a, b) => {
            const startDiff = a.startDate.getTime() - b.startDate.getTime()
            if (startDiff !== 0) {
                return startDiff
            }
            return a.label.localeCompare(b.label)
        })
    }

    return schedule
}

export function __test_only_normalizeSprintWindow(sprint: SprintListItem): SprintWindow | null {
    return normalizeSprintWindow(sprint)
}

export const __test_only_parsePlanLengthDays = parsePlanLengthDays
