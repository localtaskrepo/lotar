import { mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import BurndownChart from '../components/analytics/BurndownChart.vue'

const drawn = vi.hoisted(() => ({ labels: [] as string[] }))

vi.mock('chart.js', () => {
    class Chart {
        static register() {}
        constructor(_context: unknown, config: { data: { labels: string[] } }) {
            drawn.labels = config.data.labels
        }
        destroy() {}
    }
    const part = {}
    return {
        Chart,
        CategoryScale: part,
        Legend: part,
        LineController: part,
        LineElement: part,
        LinearScale: part,
        PointElement: part,
        Tooltip: part,
    }
})

function labelsFor(dates: string[]) {
    const series = dates.map((date) => ({ date, remaining_tasks: 1, ideal_tasks: 1 }))
    mount(BurndownChart, { props: { series } }).unmount()
    return drawn.labels
}

function label(month: number, day: number) {
    return new Date(2026, month - 1, day).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
}

// The UI tests run in America/Los_Angeles (view/vitest.config.ts).
describe('BurndownChart labels (DEV-1788)', () => {
    beforeEach(() => {
        vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({} as never)
    })

    it.each([
        ['east of the browser', '+01:00'],
        ['far east of the browser', '+14:00'],
        ['in UTC', '+00:00'],
        ['west of the browser', '-10:00'],
    ])('shows the days a server %s counted', (_where, offset) => {
        expect(labelsFor([`2026-12-28T00:00:00${offset}`, `2026-12-29T00:00:00${offset}`])).toEqual([
            label(12, 28),
            label(12, 29),
        ])
    })
})
