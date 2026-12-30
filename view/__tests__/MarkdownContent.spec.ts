import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import MarkdownContent from '../components/MarkdownContent.vue'

describe('MarkdownContent', () => {
    it('renders basic markdown', () => {
        const wrapper = mount(MarkdownContent, {
            props: {
                source: 'Hello **world**',
            },
        })

        const strong = wrapper.find('strong')
        expect(strong.exists()).toBe(true)
        expect(strong.text()).toBe('world')
    })

    it('sanitizes unsafe HTML', () => {
        const wrapper = mount(MarkdownContent, {
            props: {
                source: 'Hi <script>alert(1)</script> there',
            },
        })

        expect(wrapper.html()).not.toContain('<script')
        expect(wrapper.text()).toContain('Hi')
        expect(wrapper.text()).toContain('there')
    })
})

const referenceMocks = vi.hoisted(() => ({
    getTask: vi.fn(),
    listProjects: vi.fn(async () => ({ projects: [{ name: 'Dev', prefix: 'DEV' }], total: 1, limit: 500, offset: 0 })),
    navigateTask: vi.fn(async () => {}),
}))

vi.mock('../api/client', () => ({
    api: {
        getTask: referenceMocks.getTask,
        listProjects: referenceMocks.listProjects,
        showConfig: vi.fn(async () => ({})),
    },
}))

vi.mock('../composables/useTaskPanelController', () => ({
    useTaskPanelController: () => ({ state: { open: false }, navigateTask: referenceMocks.navigateTask }),
}))

describe('MarkdownContent task references', () => {
    beforeEach(() => {
        referenceMocks.getTask.mockReset()
        referenceMocks.navigateTask.mockClear()
    })

    afterEach(() => {
        document.body.innerHTML = ''
    })

    async function mountWithReference(source: string) {
        const wrapper = mount(MarkdownContent, { props: { source }, attachTo: document.body })
        await flushPromises()
        return wrapper
    }

    it('shows the shared hover card with every field, custom fields included', async () => {
        referenceMocks.getTask.mockResolvedValue({
            id: 'DEV-41',
            title: 'Referenced work',
            status: 'InProgress',
            priority: 'High',
            task_type: 'Feature',
            assignee: 'priya',
            tags: ['ui'],
            sprints: [],
            custom_fields: { team: 'Platform' },
            modified: '',
            due_date: '',
        })
        const wrapper = await mountWithReference('Blocked by DEV-41 until Friday')
        const link = wrapper.find('a.task-ref')
        expect(link.attributes('href')).toBe('/task/DEV-41')

        await link.trigger('mouseover')
        await flushPromises()

        const card = document.body.querySelector('.task-hover-card.is-open')
        expect(card?.textContent).toContain('Referenced work')
        expect(card?.textContent).toContain('InProgress')
        expect(card?.textContent).toContain('Platform')
        expect(referenceMocks.getTask).toHaveBeenCalledWith('DEV-41')

        await link.trigger('mouseout')
        expect(document.body.querySelector('.task-hover-card')).toBeNull()
        wrapper.unmount()
    })

    it('opens the task on click without reaching clickable parents', async () => {
        const wrapper = await mountWithReference('See DEV-42')
        const parentClick = vi.fn()
        wrapper.find('.markdown-content').element.parentElement?.addEventListener('click', parentClick)

        await wrapper.find('a.task-ref').trigger('click', { button: 0 })

        expect(referenceMocks.navigateTask).toHaveBeenCalledWith('DEV-42')
        expect(parentClick).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('leaves modifier clicks to the browser', async () => {
        const wrapper = await mountWithReference('See DEV-43')
        let defaultPrevented: boolean | null = null
        wrapper.find('.markdown-content').element.addEventListener('click', (event) => {
            defaultPrevented = event.defaultPrevented
            event.preventDefault() // jsdom cannot follow the link
        })
        await wrapper.find('a.task-ref').trigger('click', { button: 0, metaKey: true })
        expect(defaultPrevented).toBe(false)
        expect(referenceMocks.navigateTask).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('does not link when references are turned off', async () => {
        const wrapper = mount(MarkdownContent, { props: { source: 'See DEV-44', taskReferences: false } })
        await flushPromises()
        expect(wrapper.find('a.task-ref').exists()).toBe(false)
    })
})

describe('MarkdownContent chart blocks', () => {
    const block = (spec: object | string) =>
        `\`\`\`chart\n${typeof spec === 'string' ? spec : JSON.stringify(spec)}\n\`\`\``
    // Charts load on demand (DEV-1084): wait for the chart component.
    const mountCharts = async (source: string) => {
        const wrapper = mount(MarkdownContent, { props: { source } })
        await vi.dynamicImportSettled()
        await flushPromises()
        return wrapper
    }

    it('draws bar, line and pie blocks between the text', async () => {
        const x = ['Mon', 'Tue', 'Wed']
        const series = [{ name: 'jobs', values: [3, 5, 2] }]
        const source = [
            'Numbers:',
            block({ type: 'bar', title: 'Jobs', x, series }),
            block({ type: 'line', x, series }),
            block({ type: 'pie', unit: '%', x, series }),
            'Done.',
        ].join('\n\n')
        const wrapper = await mountCharts(source)

        const charts = wrapper.findAll('[data-testid="markdown-chart"]')
        expect(charts.map((chart) => chart.attributes('data-chart-type'))).toEqual(['bar', 'line', 'pie'])
        expect(charts[0]?.find('figcaption').text()).toBe('Jobs')
        expect(charts[0]?.find('.column-chart svg').attributes('aria-label')).toBe(
            'Bar chart of Jobs. jobs: Mon 3, Tue 5, Wed 2',
        )
        expect(charts[1]?.find('.trend-chart svg').exists()).toBe(true)
        expect(charts[2]?.find('figcaption').text()).toBe('%')
        expect(wrapper.find('code.language-chart').exists()).toBe(false)
        expect(wrapper.text()).toContain('Numbers:')
        expect(wrapper.text()).toContain('Done.')
    })

    it('labels small decimal values with their digits', async () => {
        const x = ['a', 'b', 'c']
        const series = [{ name: 'share', values: [0.04, 0.049, 0.041] }]
        const source = [block({ type: 'bar', x, series }), block({ type: 'line', x, series })].join('\n\n')
        const wrapper = await mountCharts(source)

        const [bar, line] = wrapper.findAll('[data-testid="markdown-chart"]')
        const ticks = (chart: typeof bar) => chart?.findAll('g[class$="__grid"] text').map((tick) => tick.text())
        expect(ticks(bar)).toEqual(['0', '0.02', '0.04', '0.06'])
        expect(ticks(line)).toEqual(['0', '0.02', '0.04', '0.06'])

        await bar?.findAll('.column-chart__hit')[2]?.trigger('pointerenter')
        expect(bar?.find('.column-chart__tooltip').text()).toContain('0.041')
    })

    it('fits y ticks at both ends of the value range', async () => {
        const x = ['a', 'b', 'c']
        const source = [
            block({ type: 'line', x, series: [{ name: 'tokens', values: [1200000, 2500000, 1800000] }] }),
            block({ type: 'bar', x, series: [{ name: 'top', values: [1e12, 5e11, 2e11] }] }),
            block({ type: 'bar', x: ['a', 'b'], series: [{ name: 'tiny', values: [0.00002, 0.000035] }] }),
        ].join('\n\n')
        const wrapper = await mountCharts(source)

        const [line, large, tiny] = wrapper.findAll('[data-testid="markdown-chart"]')
        const ticks = (chart: typeof line) => chart?.findAll('g[class$="__grid"] text') ?? []
        expect(ticks(line).map((tick) => tick.text())).toEqual(['0', '1M', '2M', '3M'])
        expect(ticks(large).map((tick) => tick.text())).toEqual(['0', '500B', '1T'])
        expect(ticks(tiny).map((tick) => tick.text())).toEqual(['0', '0.00001', '0.00002', '0.00003', '0.00004'])
        // Labels end 6px left of the plot; a 7-character tick needs about 49px, more than the 40px default.
        const tickX = Number(ticks(tiny)[0]?.attributes('x'))
        expect(tickX).toBeGreaterThanOrEqual('0.00004'.length * 7)
    })

    describe('at phone width', () => {
        // The chart measures its host: a 390px phone leaves about 316px for the chart.
        beforeEach(() => {
            vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(316)
        })
        afterEach(() => vi.restoreAllMocks())

        it('keeps the last x label of a line inside the chart', async () => {
            const x = ['Development', 'Staging', 'Production']
            const source = block({ type: 'line', x, series: [{ name: 'deploys', values: [4, 7, 5] }] })
            const wrapper = await mountCharts(source)

            const svg = wrapper.get('.trend-chart svg')
            expect(svg.attributes('width')).toBe('316')
            const labels = svg.findAll('.trend-chart__xlabel')
            const last = labels[labels.length - 1]
            expect(last?.text()).toBe('Production')
            // Centered on x, about 7px per character.
            const halfWidth = ('Production'.length * 7) / 2
            expect(Number(last?.attributes('x')) + halfWidth).toBeLessThanOrEqual(316)
            expect(Number(labels[0]?.attributes('x')) - ('Development'.length * 7) / 2).toBeGreaterThanOrEqual(0)
        })

        it('keeps a line with long end labels left to right and its labels inside the chart', async () => {
            const x = [
                'North America production inference (West region)',
                'Europe production inference (Central region)',
            ]
            const source = block({ type: 'line', x, series: [{ name: 'jobs', values: [2, 7] }] })
            const wrapper = await mountCharts(source)

            const svg = wrapper.get('.trend-chart svg')
            const points = (svg.find('.trend-chart__line').attributes('d') ?? '')
                .match(/[ML](-?[\d.]+)/g)
                ?.map((part) => Number(part.slice(1)))
            expect(points).toHaveLength(2)
            const [first = 0, second = 0] = points ?? []
            // The plot keeps most of the chart: the points stay in order, far apart.
            expect(second - first).toBeGreaterThanOrEqual(316 / 2)
            const labels = svg.findAll('.trend-chart__xlabel')
            expect(labels.map((label) => label.isVisible())).toEqual([true, true])
            labels.forEach((label, index) => {
                const half = (label.text().length * 7) / 2
                expect(Number(label.attributes('x')) - half).toBeGreaterThanOrEqual(0)
                expect(Number(label.attributes('x')) + half).toBeLessThanOrEqual(316)
                // Shortened on the axis, whole in the tooltip.
                expect(label.text()).toMatch(/…$/)
                expect(x[index]?.startsWith(label.text().slice(0, -1))).toBe(true)
            })
            await svg.trigger('pointermove', { clientX: 316 })
            expect(wrapper.get('.trend-chart__tooltip-title').text()).toBe(x[1])
        })

        it('keeps grouped bars of 30 days and four series inside their own day', async () => {
            const x = Array.from({ length: 30 }, (_, day) => `Day ${day + 1}`)
            const series = ['a', 'b', 'c', 'd'].map((name) => ({ name, values: x.map(() => 5) }))
            const wrapper = await mountCharts(block({ type: 'bar', x, series }))

            const groups = wrapper.findAll('.column-chart__group')
            const hits = wrapper.findAll('.column-chart__hit')
            expect(groups).toHaveLength(30)
            const edges = (d: string) => (d.match(/[MH](-?[\d.]+)/g) ?? []).map((part) => Number(part.slice(1)))
            groups.forEach((group, day) => {
                const bandLeft = Number(hits[day]?.attributes('x'))
                const bandRight = bandLeft + Number(hits[day]?.attributes('width'))
                const xs = group.findAll('path').flatMap((path) => edges(path.attributes('d') ?? ''))
                expect(xs).toHaveLength(8)
                expect(Math.min(...xs)).toBeGreaterThanOrEqual(bandLeft)
                expect(Math.max(...xs)).toBeLessThanOrEqual(bandRight)
            })
        })
    })

    it('shows an invalid spec as code with the reason', async () => {
        const source = block(
            '{"type":"bar","x":["a"],"series":[{"name":"n","values":["<img src=x onerror=alert(1)>"]}]}',
        )
        const wrapper = await mountCharts(source)

        const invalid = wrapper.get('[data-testid="markdown-chart-invalid"]')
        expect(invalid.find('code.language-chart').text()).toContain('"type":"bar"')
        expect(invalid.text()).toContain('Chart not drawn: series 1 values must be numbers.')
        expect(wrapper.find('img').exists()).toBe(false)
        expect(wrapper.find('[data-testid="markdown-chart"]').exists()).toBe(false)
    })
})
