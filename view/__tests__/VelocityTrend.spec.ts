import { mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { SprintVelocityResponse } from '../api/types'
import VelocityTrend from '../components/analytics/VelocityTrend.vue'

type DrawnConfig = {
    data: { labels: string[]; datasets: Array<{ label: string; data: number[]; stack?: string }> }
    options: {
        scales: Record<
            'x' | 'y',
            {
                stacked?: boolean
                beginAtZero?: boolean
                ticks: { callback?: (this: { getLabelForValue: (value: number) => string }, value: number) => string }
            }
        >
    }
}

const drawn = vi.hoisted(() => ({ config: null as unknown }))

vi.mock('chart.js', () => {
    class Chart {
        static register() {}
        data: unknown
        options: unknown
        constructor(_context: unknown, config: { data: unknown; options: unknown }) {
            this.data = config.data
            this.options = config.options
            drawn.config = this
        }
        update() {}
        destroy() {}
    }
    const part = {}
    return {
        Chart,
        BarController: part,
        BarElement: part,
        CategoryScale: part,
        Legend: part,
        LinearScale: part,
        Tooltip: part,
    }
})

type Sprint = { id: number; label?: string; committed: number; completed: number }

/** The server lists the newest sprint first. */
function velocity(sprints: Sprint[]) {
    return {
        status: 'ok',
        metric: 'tasks',
        count: sprints.length,
        truncated: false,
        entries: sprints.map(({ id, label, committed, completed }) => ({
            summary: { id, label },
            committed,
            completed,
        })),
    } as unknown as SprintVelocityResponse
}

function chart() {
    return drawn.config as DrawnConfig
}

function bars() {
    return Object.fromEntries(chart().data.datasets.map(({ label, data }) => [label, data]))
}

describe('VelocityTrend chart (DEV-1803)', () => {
    beforeEach(() => {
        drawn.config = null
        vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({} as never)
    })

    it('draws committed and completed from zero, not on top of each other', () => {
        const response = velocity([{ id: 1, label: 'Example sprint', committed: 6, completed: 1 }])
        const wrapper = mount(VelocityTrend, { props: { response } })

        expect(chart().data.labels).toEqual(['Example sprint'])
        expect(bars()).toEqual({ Committed: [6], Completed: [1] })
        const { x, y } = chart().options.scales
        expect(y.beginAtZero).toBe(true)
        expect(x.stacked || y.stacked).toBeFalsy()
        expect(chart().data.datasets.some((dataset) => dataset.stack)).toBe(false)
        wrapper.unmount()
    })

    it('shows sprints oldest first and follows new data', async () => {
        const wrapper = mount(VelocityTrend, {
            props: {
                response: velocity([
                    { id: 2, committed: 4, completed: 4 },
                    { id: 1, committed: 6, completed: 1 },
                ]),
            },
        })
        expect(chart().data.labels).toEqual(['#1', '#2'])
        expect(bars()).toEqual({ Committed: [6, 4], Completed: [1, 4] })

        await wrapper.setProps({ response: velocity([{ id: 3, committed: 5, completed: 2 }]) })
        expect(chart().data.labels).toEqual(['#3'])
        expect(bars()).toEqual({ Committed: [5], Completed: [2] })
        wrapper.unmount()
    })

    it('keeps "Completed" in the legend when nothing is completed yet', () => {
        const wrapper = mount(VelocityTrend, {
            props: { response: velocity([{ id: 1, committed: 6, completed: 0 }]) },
        })
        expect(bars()).toEqual({ Committed: [6], Completed: [0] })
        wrapper.unmount()
    })

    it('shortens a long sprint name on the axis and keeps it whole for the tooltip', () => {
        const long = 'Example sprint with a very long name'
        const wrapper = mount(VelocityTrend, {
            props: {
                response: velocity([
                    { id: 2, label: long, committed: 6, completed: 1 },
                    { id: 1, label: 'Example sprint', committed: 5, completed: 5 },
                ]),
            },
        })
        const { labels } = chart().data
        expect(labels).toEqual(['Example sprint', long])
        const axis = { getLabelForValue: (value: number) => labels[value] ?? '' }
        const ticks = labels.map((_label, index) => chart().options.scales.x.ticks.callback?.call(axis, index))
        expect(ticks).toEqual(['Example sprint', 'Example sprint…'])
        wrapper.unmount()
    })

    it('says that sprints that have not started are left out, without offering a switch (DEV-2097)', () => {
        const response = velocity([{ id: 1, committed: 6, completed: 1 }])
        const hint = (extra: Partial<SprintVelocityResponse>) => {
            const wrapper = mount(VelocityTrend, { props: { response: { ...response, ...extra } } })
            const hints = wrapper.findAll('.velocity-trend__hint').map((node) => node.text())
            wrapper.unmount()
            return hints
        }
        expect(hint({ include_active: true, skipped_incomplete: true })).toEqual([
            "Sprints that haven't started aren't counted.",
        ])
        expect(hint({ include_active: true, skipped_incomplete: false })).toEqual([])
    })
})
