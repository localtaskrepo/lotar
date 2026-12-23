import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { baseTask, boardQueryHandles, configStore, route, setStatusMock, taskMap, taskVersion } from './boardHarness'
// After the harness: its mocks must be registered before these load.
import Board from '../pages/Board.vue'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'

const LAYOUT_KEY = 'lotar.boardColumns::ACME'
const savedSections = (grouping: string) => localStorage.getItem(`lotar.boardCollapsedSections::ACME::${grouping}`)
const saveLayout = (...columns: string[][]) =>
    localStorage.setItem(
        LAYOUT_KEY,
        JSON.stringify({ version: 2, columns: columns.map((statuses) => ({ statuses })), hidden: [] }),
    )

describe('Board status sections collapse in a stacked lane (DEV-1607)', () => {
    let wrapper: VueWrapper
    beforeEach(() => {
        route.state.query = { project: 'ACME' }
        boardQueryHandles.clear()
        configStore.statuses.value = ['Todo', 'Doing', 'Review']
        configStore.priorities.value = ['Low', 'High']
        setStatusMock.mockClear()
        invalidateCompletionPolicies()
        localStorage.clear()
        saveLayout(['todo'], ['doing', 'review'])
        const tasks = [
            baseTask({ id: 'ACME-1', status: 'Todo', priority: 'High' }),
            baseTask({ id: 'ACME-2', status: 'Doing', priority: 'High' }),
            baseTask({ id: 'ACME-3', status: 'Doing', priority: 'Low' }),
            baseTask({ id: 'ACME-4', status: 'Review', priority: 'Low' }),
        ]
        taskMap.value = new Map(tasks.map((task) => [task.id, task]))
        taskVersion.value++
    })
    afterEach(() => {
        wrapper.unmount()
        configStore.statuses.value = ['Todo', 'Doing', 'Done']
        configStore.priorities.value = ['low', 'med', 'high']
        localStorage.clear()
    })

    async function open() {
        wrapper = mount(Board, { global: { stubs: { teleport: true } } })
        await flushPromises()
    }
    async function reopen() {
        wrapper.unmount()
        await open()
    }
    const toggles = () => wrapper.findAll('.section-toggle')
    const states = () => toggles().map((toggle) => [toggle.text().replace('▶', ''), toggle.attributes('aria-expanded')])
    const cards = () => wrapper.findAll('article.task').map((card) => /ACME-\d/.exec(card.text())?.[0])
    const doing = () => wrapper.find('.column-section--stacked[data-status="Doing"]')

    it('folds a section to its label and count, keeps it after a reload and opens it again', async () => {
        await open()
        // The lane with one status has no toggle.
        expect(states()).toEqual([
            ['Doing', 'true'],
            ['Review', 'true'],
        ])
        await toggles()[0]!.trigger('click')
        expect(states()).toEqual([
            ['Doing', 'false'],
            ['Review', 'true'],
        ])
        expect(cards()).toEqual(['ACME-1', 'ACME-4'])
        expect(doing().find('.column-section__count').text()).toBe('2')
        expect(savedSections('none')).toBe('["doing"]')

        await reopen()
        expect(cards()).toEqual(['ACME-1', 'ACME-4'])
        await toggles()[0]!.trigger('click')
        expect(cards()).toHaveLength(4)
        expect(savedSections('none')).toBe('[]')
    })

    it('folds a status in every swimlane, saved per grouping', async () => {
        await open()
        await wrapper.find('[data-testid="board-groupby"]').setValue('priority')
        expect(toggles().map((toggle) => toggle.attributes('aria-label'))).toEqual([
            'Doing in High',
            'Review in High',
            'Doing in Low',
            'Review in Low',
        ])
        await toggles()[2]!.trigger('click')
        expect(cards()).toEqual(['ACME-1', 'ACME-4'])
        expect(states()).toEqual([
            ['Doing', 'false'],
            ['Review', 'true'],
            ['Doing', 'false'],
            ['Review', 'true'],
        ])
        expect(savedSections('priority')).toBe('["doing"]')
        expect(savedSections('none')).toBeNull()

        await wrapper.find('[data-testid="board-groupby"]').setValue('none')
        expect(cards()).toHaveLength(4)
        await wrapper.find('[data-testid="board-groupby"]').setValue('priority')
        expect(cards()).toEqual(['ACME-1', 'ACME-4'])
    })

    it.each(['none', 'priority'])('moves a card dropped on a collapsed section (group by %s)', async (grouping) => {
        localStorage.setItem('lotar.boardGroupBy::ACME', grouping)
        localStorage.setItem(`lotar.boardCollapsedSections::ACME::${grouping}`, '["doing"]')
        await open()
        const card = wrapper.findAll('article.task').find((entry) => entry.text().includes('ACME-1'))!
        await card.trigger('dragstart')
        await toggles()[0]!.trigger('drop')
        await flushPromises()
        expect(setStatusMock).toHaveBeenCalledExactlyOnceWith('ACME-1', 'Doing')
    })

    it('shows a status on its own column whatever was saved, and ignores a broken entry', async () => {
        saveLayout(['todo'], ['doing'], ['review'])
        localStorage.setItem('lotar.boardCollapsedSections::ACME::none', '["doing"]')
        await open()
        expect(toggles()).toHaveLength(0)
        expect(cards()).toHaveLength(4)

        saveLayout(['todo'], ['doing', 'review'])
        localStorage.setItem('lotar.boardCollapsedSections::ACME::none', '{"doing":true}')
        await reopen()
        expect(cards()).toHaveLength(4)
    })
})
