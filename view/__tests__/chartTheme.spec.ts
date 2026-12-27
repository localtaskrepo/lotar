import { mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import BarChart from '../components/BarChart.vue'
import BurndownChart from '../components/analytics/BurndownChart.vue'
import PieChart from '../components/PieChart.vue'
import { applyAccentPreference, applyThemeName, applyThemePreference } from '../utils/theme'

type Drawn = { data: { datasets: Record<string, unknown>[] }; options: Record<string, unknown>; updates: number }

const drawn = vi.hoisted(() => ({ chart: null as unknown }))

vi.mock('chart.js', () => {
    class Chart {
        static register() {}
        data: unknown
        options: unknown
        updates = 0
        constructor(_context: unknown, config: { data: unknown; options: unknown }) {
            this.data = config.data
            this.options = config.options
            drawn.chart = this
        }
        update() {
            this.updates += 1
        }
        destroy() {}
    }
    const part = {}
    return {
        Chart,
        ArcElement: part,
        BarController: part,
        BarElement: part,
        CategoryScale: part,
        DoughnutController: part,
        Legend: part,
        LineController: part,
        LineElement: part,
        LinearScale: part,
        PointElement: part,
        Tooltip: part,
    }
})

const VARIABLES = ['accent', 'accent-soft', 'bg', 'border', 'muted', 'chart-1', 'chart-2']
const declare = (theme: string) => VARIABLES.map((name) => `--color-${name}: ${theme}-${name};`).join(' ')

const chart = () => drawn.chart as Drawn
/** Every colour the chart was last drawn with. */
const colors = () => {
    const { data, options } = chart()
    return [
        ...new Set(
            JSON.stringify([data.datasets, options]).match(/(?:light|dark|ocean|skin)-[a-z0-9-]+|#[0-9a-f]{6}/g),
        ),
    ].sort()
}
/** The observer reports the change, then Vue runs the watcher. */
const settle = async () => {
    await new Promise((resolve) => setTimeout(resolve))
    await nextTick()
}

const charts = [
    {
        name: 'pie',
        used: ['bg', 'chart-1', 'chart-2'],
        open: () =>
            mount(PieChart, {
                props: {
                    data: [
                        { label: 'a', value: 1 },
                        { label: 'b', value: 2 },
                    ],
                },
            }),
    },
    {
        name: 'velocity',
        used: ['border', 'chart-1', 'chart-2', 'muted'],
        open: () => mount(BarChart, { props: { series: [{ key: 'S1', values: { committed: 2, completed: 1 } }] } }),
    },
    {
        name: 'burndown',
        used: ['accent', 'accent-soft', 'border', 'muted'],
        open: () =>
            mount(BurndownChart, {
                props: { series: [{ date: '2026-12-28T00:00:00Z', remaining_tasks: 1, ideal_tasks: 1 }] },
            }),
    },
]

describe.each(charts)('an open $name chart (DEV-2079)', ({ used, open }) => {
    let wrapper: VueWrapper
    let style: HTMLStyleElement
    const from = (theme: string) => used.map((variable) => `${theme}-${variable}`)

    beforeEach(() => {
        vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({} as never)
        style = document.createElement('style')
        style.textContent = `
            :root { ${declare('light')} }
            :root[data-mode="dark"] { ${declare('dark')} }
            :root[data-theme-palette="ocean"] { ${declare('ocean')} }`
        document.head.append(style)
        applyThemeName('classic')
        applyThemePreference('light')
        wrapper = open()
    })

    afterEach(() => {
        wrapper.unmount()
        applyAccentPreference(null)
        applyThemeName(null)
        style.remove()
        vi.restoreAllMocks()
    })

    it('takes the colours of a new mode, palette and accent', async () => {
        expect(colors()).toEqual(from('light'))
        applyThemePreference('dark')
        await settle()
        expect(colors()).toEqual(from('dark'))
        applyThemeName('classic:ocean')
        await settle()
        expect(colors()).toEqual(from('ocean'))
        applyAccentPreference('#aa3366')
        await settle()
        const withAccent = from('ocean').map((color) => (color === 'ocean-accent' ? '#aa3366' : color))
        expect(colors()).toEqual(withAccent)
    })

    it('stops watching when it closes', async () => {
        const updates = chart().updates
        wrapper.unmount()
        applyThemePreference('dark')
        await settle()
        expect(chart().updates).toBe(updates)
        expect(colors()).toEqual(from('light'))
    })
})

it('redraws when the repository skin has loaded again (DEV-2079)', async () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({} as never)
    const link = document.createElement('link')
    link.setAttribute('href', '/api/branding/theme.css')
    const style = document.createElement('style')
    style.textContent = `:root { ${declare('light')} }`
    document.head.append(link, style)
    const wrapper = mount(PieChart, { props: { data: [{ label: 'a', value: 1 }] } })
    try {
        style.textContent = `:root { ${declare('skin')} }`
        link.dispatchEvent(new Event('load'))
        await settle()
        expect(colors()).toEqual(['skin-bg', 'skin-chart-1'])
    } finally {
        wrapper.unmount()
        link.remove()
        style.remove()
        vi.restoreAllMocks()
    }
})
