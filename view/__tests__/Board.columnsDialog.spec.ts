import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
    baseTask,
    boardQueryHandles,
    configStore,
    openTaskPanelMock,
    route,
    setStatusMock,
    taskMap,
    taskVersion,
} from './boardHarness'
// After the harness: its mocks must be registered before these load.
import Board from '../pages/Board.vue'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'

describe('Board columns dialog: order, stacking, hiding, WIP and card rules (DEV-130)', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        boardQueryHandles.clear()
        configStore.statuses.value = ['Todo', 'Doing', 'Review', 'Done', 'WontDo']
        configStore.priorities.value = ['Low', 'Medium', 'High']
        setStatusMock.mockClear()
        openTaskPanelMock.mockClear()
        invalidateCompletionPolicies()
        if (typeof localStorage !== 'undefined') localStorage.clear()
        const tasks = [
            baseTask({ id: 'ACME-1', status: 'Todo', priority: 'High' }),
            baseTask({ id: 'ACME-2', status: 'Review', priority: 'High' }),
            baseTask({ id: 'ACME-3', status: 'Done', priority: 'Low' }),
            baseTask({ id: 'ACME-4', status: 'WontDo', priority: 'High' }),
            baseTask({ id: 'ACME-5', status: 'WontDo', priority: 'Low' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++
    })
    afterEach(() => {
        configStore.statuses.value = ['Todo', 'Doing', 'Done']
        vi.useRealTimers()
    })

    const mountBoard = () => mount(Board, { global: { stubs: { teleport: true } } })
    const laneTitles = (wrapper: ReturnType<typeof mount>) =>
        wrapper.findAll('.board.grid > .col.column').map((lane) => lane.find('.lane-header__title').text())
    async function openDialog(wrapper: ReturnType<typeof mount>) {
        await wrapper.find('[data-testid="board-columns-button"]').trigger('click')
        await flushPromises()
        return wrapper.find('[data-testid="board-columns-dialog"]')
    }
    const statusRow = (dialog: ReturnType<ReturnType<typeof mount>['find']>, status: string) =>
        dialog.find(`[data-layout-status="${status}"]`)
    async function apply(wrapper: ReturnType<typeof mount>) {
        await wrapper.find('[data-testid="board-columns-apply"]').trigger('click')
        await flushPromises()
    }

    it('stacks any statuses into one column, keeps per-status sections and drops, and persists', async () => {
        const wrapper = mountBoard()
        await flushPromises()
        expect(laneTitles(wrapper)).toEqual(['Todo', 'Doing', 'Review', 'Done', 'WontDo'])

        await openDialog(wrapper)
        // Move WontDo in with Todo (not adjacent), and give Done + Review a shared column.
        const menuMove = async (label: string, item: string) => {
            const button = statusRow(wrapper.find('[data-testid="board-columns-dialog"]'), label)
                .findAll('.board-columns-dialog__menu-item')
                .find((b) => b.text() === item)!
            await button.trigger('click')
        }
        await menuMove('WontDo', 'Move to Todo')
        await menuMove('Review', 'Move to Done')
        await apply(wrapper)

        expect(wrapper.find('[data-testid="board-columns-dialog"]').exists()).toBe(false)
        expect(laneTitles(wrapper)).toEqual(['Todo · WontDo', 'Doing', 'Done · Review'])
        expect(wrapper.find('.board.grid').attributes('style')).toContain('repeat(3')
        const stacked = wrapper.find('.board.grid > .col.column.column--stacked')
        expect(stacked.attributes('data-column-kind')).toBe('stack')
        const sections = stacked.findAll('.column-section--stacked')
        expect(sections.map((s) => s.attributes('data-status'))).toEqual(['Todo', 'WontDo'])
        expect(stacked.find('.lane-header__count').text()).toBe('3')
        expect(sections[1]!.find('.column-section__count').text()).toBe('2')

        const card = wrapper.findAll('article.card.task').find((c) => c.text().includes('ACME-3'))!
        await card.trigger('dragstart')
        await sections[1]!.find('.col-cards').trigger('drop')
        await flushPromises()
        expect(setStatusMock).toHaveBeenLastCalledWith('ACME-3', 'WontDo')

        // The stacked header's add menu offers each status.
        const items = stacked.findAll('.lane-add-menu__item')
        expect(items.map((i) => i.text())).toEqual(['Add in Todo', 'Add in WontDo'])
        await items[1]!.trigger('click')
        expect(openTaskPanelMock).toHaveBeenLastCalledWith(expect.objectContaining({ initialStatus: 'WontDo' }))

        const stored = JSON.parse(localStorage.getItem('lotar.boardColumns::ACME') || '{}')
        expect(stored.version).toBe(2)
        expect(stored.columns.map((c: { statuses: string[] }) => c.statuses.join('+'))).toEqual([
            'todo+wontdo',
            'doing',
            'done+review',
        ])
        wrapper.unmount()
        const again = mountBoard()
        await flushPromises()
        expect(laneTitles(again)).toEqual(['Todo · WontDo', 'Doing', 'Done · Review'])
        again.unmount()
    })

    it('reorders and names columns, hides statuses, and cancels without saving', async () => {
        const wrapper = mountBoard()
        await flushPromises()
        // Re-query the dialog after every action: re-renders replace its element.
        const dialog = () => wrapper.find('[data-testid="board-columns-dialog"]')
        async function edit() {
            await openDialog(wrapper)
            // Done moves one column to the right (keyboard path of the column drag).
            await dialog().findAll('.board-columns-dialog__grip')[3]!.trigger('keydown', { key: 'ArrowRight' })
            await statusRow(dialog(), 'Doing').find('[aria-label="Hide Doing"]').trigger('click')
            expect(statusRow(dialog(), 'Doing').find('[aria-label="Show Doing"]').exists()).toBe(true)
            await dialog().find('[aria-label="Rename column Todo"]').trigger('click')
            await dialog().find('input.board-columns-dialog__rename').setValue('Backlog')
            await dialog().find('input.board-columns-dialog__rename').trigger('keydown', { key: 'Enter' })
        }
        await edit()
        await dialog()
            .findAll('button')
            .find((b) => b.text() === 'Cancel')!
            .trigger('click')
        await flushPromises()
        expect(laneTitles(wrapper)).toEqual(['Todo', 'Doing', 'Review', 'Done', 'WontDo'])

        await edit()
        await apply(wrapper)
        expect(laneTitles(wrapper)).toEqual(['Backlog', 'Review', 'WontDo', 'Done'])
        const note = wrapper.find('[data-testid="board-hidden-columns"]')
        expect(note.text()).toContain('1 column hidden (Doing) · 0 tasks')
        await note.find('button').trigger('click')
        await flushPromises()
        expect(laneTitles(wrapper)).toEqual(['Backlog', 'Doing', 'Review', 'WontDo', 'Done'])

        await openDialog(wrapper)
        await dialog()
            .findAll('button')
            .find((b) => b.text() === 'Reset to defaults')!
            .trigger('click')
        await apply(wrapper)
        expect(laneTitles(wrapper)).toEqual(['Todo', 'Doing', 'Review', 'Done', 'WontDo'])
        wrapper.unmount()
    })

    it('applies a column WIP limit across stacked statuses and per-column card rules', async () => {
        localStorage.setItem(
            'lotar.boardColumns::ACME',
            JSON.stringify({
                version: 2,
                columns: [
                    { statuses: ['todo'] },
                    { statuses: ['doing'] },
                    { statuses: ['review'] },
                    { statuses: ['done', 'wontdo'], name: 'Closed', wipLimit: 2, maxVisible: 1 },
                ],
                hidden: [],
            }),
        )
        const wrapper = mountBoard()
        await flushPromises()
        const closed = wrapper.find('.board.grid > .col.column.column--stacked')
        expect(closed.find('.lane-header__title').text()).toBe('Closed')
        // Card rule keeps one card per status section; the limit counts both sections.
        expect(closed.findAll('.column-section--stacked').map((s) => s.findAll('article.card.task').length)).toEqual([
            1, 1,
        ])
        expect(closed.find('.lane-header__count').text()).toBe('2 / 2')
        expect(closed.classes()).not.toContain('over-limit')

        await openDialog(wrapper)
        const closedSettings = () =>
            wrapper
                .findAll('[data-testid="board-columns-dialog"] .board-columns-dialog__column')[3]!
                .findAll('.board-columns-dialog__settings input')
        await closedSettings()[0]!.setValue('1')
        await closedSettings()[2]!.setValue('')
        await apply(wrapper)
        const updated = wrapper.find('.board.grid > .col.column.column--stacked')
        expect(updated.find('.lane-header__count').text()).toBe('3 / 1')
        expect(updated.classes()).toContain('over-limit')
        wrapper.unmount()
    })

    it('hides cards that entered their status before the age limit, including cards created in it (DEV-133)', async () => {
        vi.setSystemTime(new Date('2026-03-01T12:00:00Z'))
        localStorage.setItem(
            'lotar.boardColumns::ACME',
            JSON.stringify({
                version: 2,
                columns: [
                    { statuses: ['todo'] },
                    { statuses: ['doing'] },
                    { statuses: ['review'] },
                    { statuses: ['done'], maxAgeDays: 7 },
                    { statuses: ['wontdo'] },
                ],
                hidden: [],
            }),
        )
        const statusChange = (at: string, value: string) => ({
            at,
            changes: [{ field: 'status', old: 'Doing', new: value }],
        })
        taskMap.value = new Map(
            [
                // Created directly as Done long ago, never moved: previously stayed forever.
                baseTask({
                    id: 'ACME-1',
                    status: 'Done',
                    created: '2026-01-01T00:00:00Z',
                    modified: '2026-02-28T00:00:00Z',
                    history: [],
                }),
                // Moved into Done recently, recorded in lower case.
                baseTask({
                    id: 'ACME-2',
                    status: 'Done',
                    created: '2026-01-01T00:00:00Z',
                    history: [statusChange('2026-02-27T00:00:00Z', 'done')] as any,
                }),
                // Moved into Done a month ago.
                baseTask({
                    id: 'ACME-3',
                    status: 'Done',
                    created: '2026-01-01T00:00:00Z',
                    history: [statusChange('2026-01-30T00:00:00Z', 'Done')] as any,
                }),
                // Recently created as Done.
                baseTask({ id: 'ACME-4', status: 'Done', created: '2026-02-28T00:00:00Z', history: [] }),
                // Undatable cards stay visible.
                baseTask({ id: 'ACME-5', status: 'Done', created: 'unknown', history: [] }),
            ].map((t) => [t.id, t]),
        )
        taskVersion.value++
        const wrapper = mountBoard()
        await flushPromises()
        const done = wrapper.find('.board.grid > .col.column[data-status="Done"]')
        expect(
            done
                .findAll('article.card.task')
                .map((c) => c.find('.id').text())
                .sort(),
        ).toEqual(['ACME-2', 'ACME-4', 'ACME-5'])
        wrapper.unmount()
    })

    it('keeps statuses distinct inside stacked lanes when grouped by priority, with one header row', async () => {
        localStorage.setItem(
            'lotar.boardColumns::ACME',
            JSON.stringify({
                version: 2,
                columns: [
                    { statuses: ['todo'] },
                    { statuses: ['review'] },
                    { statuses: ['done', 'wontdo'] },
                    { statuses: ['doing'] },
                ],
                hidden: ['doing'],
            }),
        )
        localStorage.setItem('lotar.boardGroupBy::ACME', 'priority')
        const wrapper = mountBoard()
        await flushPromises()

        const headers = wrapper.findAll('.board-col-header')
        expect(headers.map((h) => h.find('.lane-header__title').text())).toEqual(['Todo', 'Review', 'Done · WontDo'])
        // One compact row per header, also for the stacked lane.
        expect(headers[2]!.findAll('.lane-header__title')).toHaveLength(1)
        expect(wrapper.find('.board.grid').attributes('style')).toContain('repeat(3')

        const cells = wrapper.findAll('.column-group-cell--stacked')
        expect(cells.length).toBe(2) // High and Low swimlanes
        const high = cells[0]!.findAll('.column-section--stacked')
        expect(high.map((s) => s.find('.column-section__label').text())).toEqual(['Done', 'WontDo'])
        expect(high[1]!.find('article.card.task').text()).toContain('ACME-4')

        const card = wrapper.findAll('article.card.task').find((c) => c.text().includes('ACME-2'))!
        await card.trigger('dragstart')
        await high[0]!.find('.col-cards').trigger('drop')
        await flushPromises()
        expect(setStatusMock).toHaveBeenLastCalledWith('ACME-2', 'Done')
        wrapper.unmount()
    })

    describe("a stacked lane's count card (DEV-1606)", () => {
        const stackLanes = (groupBy: string) => {
            localStorage.setItem(
                'lotar.boardColumns::ACME',
                JSON.stringify({
                    version: 2,
                    columns: [
                        { statuses: ['todo'] },
                        { statuses: ['doing'] },
                        { statuses: ['wontdo', 'review', 'done'] },
                    ],
                    hidden: [],
                }),
            )
            localStorage.setItem('lotar.boardGroupBy::ACME', groupBy)
        }
        async function openCard(header: string) {
            const wrapper = mountBoard()
            await flushPromises()
            const count = wrapper.get(`${header}.lane-header--stacked .lane-header__count`)
            await count.trigger('mouseenter')
            await flushPromises()
            const rows = (part: string) => wrapper.findAll(`[data-part="${part}"]`).map((row) => row.text())
            return { wrapper, count, rows }
        }

        it('lists each status in board order, adding up to the count', async () => {
            stackLanes('none')
            const { wrapper, count, rows } = await openCard('.col-header')
            expect(count.get('button').text()).toBe('4')
            expect(rows('status')).toEqual(['WontDo2', 'Review1', 'Done1'])
            expect(rows('total')).toEqual(['Total4'])
            expect(rows('limit')).toEqual([])
            expect(rows('swimlane')).toEqual([])
            // Lanes with one status have a plain count.
            expect(wrapper.findAll('.lane-header .lane-count button')).toHaveLength(1)
            wrapper.unmount()
        })

        it('adds the count per swimlane when grouped', async () => {
            stackLanes('priority')
            const { wrapper, rows } = await openCard('.board-col-header')
            expect(rows('status')).toEqual(['WontDo2', 'Review1', 'Done1'])
            expect(rows('swimlane')).toEqual(['High2', 'Low2'])
            expect(rows('more')).toEqual([])
            expect(wrapper.text()).not.toContain('in several swimlanes')
            wrapper.unmount()
        })

        it("shows a swimlane's count per status without folding the lane (DEV-1609)", async () => {
            stackLanes('priority')
            const wrapper = mountBoard()
            await flushPromises()
            const lane = wrapper
                .findAll('.swimlane-header')
                .find((header) => header.find('.swimlane-count button').exists())!
            const total = lane.get('.swimlane-count').text()
            await lane.get('.swimlane-count button').trigger('click')
            await lane.get('.swimlane-count').trigger('mouseenter')
            await flushPromises()
            expect(lane.get('.swimlane-toggle').attributes('aria-expanded')).toBe('true')
            const values = wrapper.findAll('[data-part="status"] dd').map((cell) => Number(cell.text()))
            expect(values.length).toBeGreaterThan(1)
            expect(values.reduce((sum, value) => sum + value, 0)).toBe(Number(total))
            expect(wrapper.get('[data-part="total"]').text()).toBe(`Total${total}`)

            await lane.get('.swimlane-toggle').trigger('click')
            expect(lane.get('.swimlane-toggle').attributes('aria-expanded')).toBe('false')
            wrapper.unmount()
        })

        it('cuts a long swimlane list and explains counts that overlap', async () => {
            stackLanes('field:area')
            const tasks = [
                baseTask({
                    id: 'ACME-1',
                    status: 'Review',
                    custom_fields: { area: Array.from({ length: 12 }, (_, i) => `a${i + 10}`) },
                }),
            ]
            taskMap.value = new Map(tasks.map((t) => [t.id, t]))
            taskVersion.value++
            const { wrapper, rows } = await openCard('.board-col-header')
            expect(rows('total')).toEqual(['Total1'])
            expect(rows('swimlane')).toHaveLength(10)
            expect(rows('more')).toEqual(['+2 more swimlanes'])
            expect(wrapper.text()).toContain('Some tickets are in several swimlanes.')
            wrapper.unmount()
        })
    })
})
