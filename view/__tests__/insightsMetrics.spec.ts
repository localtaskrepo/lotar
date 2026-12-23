import { describe, expect, it } from 'vitest'
import type { TaskDTO } from '../api/types'
import { effortText, median } from '../components/insights/insightsContext'
import {
    bucketLabel,
    changeRatio,
    countBy,
    DAY_MS,
    effortTotals,
    formatDays,
    isBugType,
    orderByConfigured,
    roundTenth,
    unitsIn,
} from '../utils/insightsMetrics'

// The history-based numbers are computed on the server (services/insights.rs, DEV-1364); these are the helpers the
// lenses still use on the open tasks and the server's answer.

const T0 = Date.parse('2026-03-02T09:00:00Z')

function task(id: string, fields: Partial<TaskDTO> = {}): TaskDTO {
    return {
        id,
        title: id,
        status: 'Todo',
        priority: 'Medium',
        task_type: 'Feature',
        created: new Date(T0).toISOString(),
        modified: new Date(T0).toISOString(),
        tags: [],
        relationships: {},
        comments: [],
        references: [],
        sprints: [],
        releases: [],
        history: [],
        custom_fields: {},
        ...fields,
    }
}

describe('aggregates', () => {
    it('computes medians and change ratios', () => {
        expect(median([])).toBeNull()
        expect(median([4, null, 1, 3, 2])).toBe(2.5)
        expect(changeRatio(15, 10)).toBe(0.5)
        expect(changeRatio(0, 0)).toBe(0)
        expect(changeRatio(3, 0)).toBeNull()
    })

    it('counts by key, with blanks and multi-valued keys', () => {
        const tasks = [
            task('A-1', { assignee: 'ana', tags: ['ui', 'api'] }),
            task('A-2', { assignee: 'ana', tags: ['ui'] }),
            task('A-3', { tags: [] }),
        ]
        expect(countBy(tasks, (t) => t.assignee)).toEqual([
            { key: 'ana', count: 2 },
            { key: '(none)', count: 1 },
        ])
        expect(countBy(tasks, (t) => t.tags)).toEqual([
            { key: 'ui', count: 2 },
            { key: 'api', count: 1 },
        ])
        expect(
            orderByConfigured(
                [
                    { key: 'High', count: 1 },
                    { key: 'Low', count: 5 },
                ],
                ['Low', 'High'],
            ).map((e) => e.key),
        ).toEqual(['Low', 'High'])
    })

    it('totals effort without mixing hours and points', () => {
        const totals = effortTotals([
            task('A-1', { effort: '2d' }),
            task('A-2', { effort: '3pt' }),
            task('A-3', { effort: '' }),
        ])
        expect(totals.estimated).toBe(2)
        expect(totals.points).toBe(3)
        expect(totals.hours).toBeGreaterThan(0)
    })

    it.each([
        ['points', '1e308pt', 'pt'],
        ['hours', '1e308h', 'h'],
    ] as const)('caps %s that add up past the largest number (DEV-1664)', (unit, effort, suffix) => {
        const huge = [task('A-1', { effort }), task('A-2', { effort })]
        expect(effortTotals(huge)[unit]).toBe(Number.MAX_VALUE)
        expect(effortText(huge)).toBe(`${Number.MAX_VALUE}${suffix}`)
    })

    it('rounds to one decimal without overflowing', () => {
        expect(roundTenth(2.34)).toBe(2.3)
        expect(roundTenth(5)).toBe(5)
        expect(roundTenth(Number.MAX_VALUE)).toBe(Number.MAX_VALUE)
    })

    it('recognises bug-like types and formats durations', () => {
        expect(['Bug', 'defect', 'Incident', 'Regression'].every(isBugType)).toBe(true)
        expect(isBugType('Debugging spike')).toBe(false)
        expect(formatDays(0.25)).toBe('6h')
        expect(formatDays(0.01)).toBe('<1h')
        expect(formatDays(2.34)).toBe('2.3d')
        expect(formatDays(21)).toBe('3w')
        expect(formatDays(120)).toBe('4mo')
        expect(formatDays(null)).toBe('—')
    })
})

describe('rates and labels', () => {
    it('computes rates over whole units', () => {
        expect(unitsIn({ start: T0 - 30 * DAY_MS, end: T0 }, 'week')).toBeCloseTo(30 / 7)
        expect(unitsIn({ start: T0 - DAY_MS, end: T0 }, 'week')).toBe(1)
    })

    it('labels days and weeks by date and months by month and year', () => {
        const at = new Date(2026, 2, 2).getTime()
        expect(bucketLabel(at, 'week')).toBe(
            new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' }).format(at),
        )
        expect(bucketLabel(at, 'month')).toBe(
            new Intl.DateTimeFormat(undefined, { month: 'short', year: '2-digit' }).format(at),
        )
    })
})
