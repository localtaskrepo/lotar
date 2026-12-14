import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import type { TaskDTO } from '../api/types'
import {
    baseTask,
    boardHandleFor,
    boardQueryHandle,
    boardQueryHandles,
    configStore,
    policyConfig,
    route,
    setStatusMock,
    showConfigMock,
    taskMap,
    taskVersion,
    tasksStore,
} from './boardHarness'
// After the harness: its mocks must be registered before these load.
import Board from '../pages/Board.vue'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'

describe('Board overdue suppression for done tasks', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        // Configured statuses: Todo, Doing, Done — server-resolved terminal
        // policy: Done (inferred legacy default).
        configStore.statuses.value = ['Todo', 'Doing', 'Done']
        showConfigMock.mockReset()
        showConfigMock.mockImplementation(async () => policyConfig())
        invalidateCompletionPolicies()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('shows overdue for tasks not in the last status', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'Todo', due_date: '2025-12-01' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const card = wrapper.find('article.card.task')
        expect(card.text()).toContain('Overdue')
    })

    it('does not show overdue for tasks in the last configured status', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'Done', due_date: '2025-12-01' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const card = wrapper.find('article.card.task')
        expect(card.text()).toContain('Due')
        expect(card.text()).not.toContain('Overdue')
    })

    it('suppresses overdue for a custom terminal status in the middle of the list', async () => {
        // Explicit policy: Done + Closed are terminal (Closed sits mid-list).
        configStore.statuses.value = ['Todo', 'Closed', 'Doing', 'Done']
        showConfigMock.mockImplementation(async () =>
            policyConfig({
                issue_states: ['Todo', 'Closed', 'Doing', 'Done'],
                effective_done_states: ['Done', 'Closed'],
                done_states_mode: 'explicit',
            }),
        )

        const tasks = [
            baseTask({ id: 'ACME-1', status: 'Closed', due_date: '2025-12-01' }),
            baseTask({ id: 'ACME-2', status: 'Doing', due_date: '2025-12-01' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const cards = wrapper.findAll('article.card.task')
        const closed = cards.find((c) => c.text().includes('ACME-1'))!
        const doing = cards.find((c) => c.text().includes('ACME-2'))!
        expect(closed.text()).not.toContain('Overdue')
        expect(doing.text()).toContain('Overdue')
        wrapper.unmount()
    })

    it('marks Done overdue again when the explicit policy excludes it', async () => {
        // Explicit policy names only Shipped: Done is no longer terminal.
        configStore.statuses.value = ['Todo', 'Doing', 'Done', 'Shipped']
        showConfigMock.mockImplementation(async () =>
            policyConfig({
                issue_states: ['Todo', 'Doing', 'Done', 'Shipped'],
                effective_done_states: ['Shipped'],
                done_states_mode: 'explicit',
            }),
        )

        const tasks = [
            baseTask({ id: 'ACME-1', status: 'Done', due_date: '2025-12-01' }),
            baseTask({ id: 'ACME-2', status: 'Shipped', due_date: '2025-12-01' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const cards = wrapper.findAll('article.card.task')
        const done = cards.find((c) => c.text().includes('ACME-1'))!
        const shipped = cards.find((c) => c.text().includes('ACME-2'))!
        expect(done.text()).toContain('Overdue')
        expect(shipped.text()).not.toContain('Overdue')
        wrapper.unmount()
    })

    it('does not treat a stale is_done flag as done after an optimistic status change', async () => {
        // Reopened: status Doing, but the cached server metadata still says done.
        const tasks = [
            baseTask({
                id: 'ACME-1',
                status: 'Doing',
                due_date: '2025-12-01',
                task_state: { is_done: true, due_bucket: null, calendar_day: '2026-01-05' },
            }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const card = wrapper.find('article.card.task')
        expect(card.text()).toContain('Overdue')
        wrapper.unmount()
    })

    it('turns earlier Done-column rules into per-column card rules without writing new settings', async () => {
        window.localStorage.setItem('lotar.doneFilters::ACME', JSON.stringify({ statuses: ['Done'], maxVisible: 1 }))
        taskMap.value = new Map(
            [
                baseTask({ id: 'ACME-1', status: 'Done', modified: '2026-01-02T10:00:00Z' }),
                baseTask({ id: 'ACME-2', status: 'Done', modified: '2026-01-03T10:00:00Z' }),
                baseTask({ id: 'ACME-3', status: 'Doing' }),
            ].map((t) => [t.id, t]),
        )
        taskVersion.value++
        const wrapper = mount(Board)
        await flushPromises()
        const done = wrapper.find('.board.grid > .col.column[data-status="Done"]')
        expect(done.findAll('article.card.task').map((c) => c.find('.id').text())).toEqual(['ACME-2'])
        expect(
            wrapper.find('.board.grid > .col.column[data-status="Doing"]').findAll('article.card.task'),
        ).toHaveLength(1)
        // Reading earlier settings never freezes a new preference by itself.
        expect(window.localStorage.getItem('lotar.boardColumns::ACME')).toBeNull()
        wrapper.unmount()
    })

    it('shows a retry banner while retaining cards when a refresh fails with data', async () => {
        const tasks = [baseTask({ id: 'ACME-1', title: 'Alpha' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()
        expect(wrapper.findAll('article.card.task').length).toBeGreaterThan(0)

        boardHandleFor({ project: 'ACME', query: '-status=Done' }).error.value = 'flaky network'
        await flushPromises()
        expect(wrapper.find('.refresh-error').exists()).toBe(true)
        expect(wrapper.find('.refresh-error').text()).toContain('flaky network')
        expect(wrapper.findAll('article.card.task').length).toBeGreaterThan(0)
        wrapper.unmount()
    })

    it('shows the full error state (no banner) when a refresh fails without rows', async () => {
        taskMap.value = new Map()
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()
        boardHandleFor({ project: 'ACME', query: '-status=Done' }).error.value = 'hard failure'
        await flushPromises()
        expect(wrapper.find('.refresh-error').exists()).toBe(false)
        expect(wrapper.find('.empty').exists()).toBe(true)
        wrapper.unmount()
    })
    it('shows how many tickets the first load has received (DEV-1400)', async () => {
        const gammaHandle = boardHandleFor({ project: 'GAMMA', query: '-status=Done' })
        let finish!: () => void
        gammaHandle.refresh.mockImplementationOnce(() => {
            gammaHandle.status.value = 'loading'
            gammaHandle.progress.value = { loaded: 2000, total: 5950 }
            return new Promise<void>((resolve) => {
                finish = resolve
            })
        })
        route.state.query = { project: 'GAMMA' }
        const wrapper = mount(Board)
        await flushPromises()

        const progress = wrapper.get('[data-testid="board-load-progress"]')
        expect(progress.text()).toContain('2,000 of 5,950 tickets')
        expect(progress.get('progress').attributes()).toMatchObject({ value: '2000', max: '5950' })

        gammaHandle.progress.value = null
        gammaHandle.hasSnapshot.value = true
        gammaHandle.status.value = 'ready'
        finish()
        await flushPromises()
        expect(wrapper.find('[data-testid="board-load-progress"]').exists()).toBe(false)
        wrapper.unmount()
    })
    it('shows the first-load loader on a project switch until the new key publishes', async () => {
        const tasks = [baseTask({ id: 'ACME-1', title: 'Alpha' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()
        expect(wrapper.findAll('article.card.task').length).toBeGreaterThan(0)

        wrapper.unmount()

        // Switch projects (fresh mount on the new route): the new key's
        // first refresh is held open.
        const betaHandle = boardHandleFor({ project: 'BETA', query: '-status=Done' })
        let finishBeta!: () => void
        betaHandle.refresh.mockImplementationOnce(() => {
            betaHandle.status.value = 'loading'
            return new Promise<void>((resolve) => {
                finishBeta = resolve
            })
        })
        route.state.query = { project: 'BETA' }
        const wrapper2 = mount(Board)
        await flushPromises()
        await nextTick()

        // First load of the new key: loader shows, grid is not rendered.
        expect(wrapper2.find('.loader').exists()).toBe(true)
        expect(wrapper2.find('.board.grid').exists()).toBe(false)
        expect(wrapper2.findAll('article.card.task').length).toBe(0)

        const betaTasks = [baseTask({ id: 'BETA-1', title: 'Beta task' })]
        taskMap.value = new Map(betaTasks.map((t) => [t.id, t]))
        taskVersion.value++
        betaHandle.hasSnapshot.value = true
        betaHandle.status.value = 'ready'
        finishBeta()
        await flushPromises()
        await nextTick()

        expect(wrapper2.find('.loader').exists()).toBe(false)
        expect(wrapper2.find('.board.grid').exists()).toBe(true)
        expect(wrapper2.findAll('article.card.task').length).toBe(1)
        wrapper2.unmount()
    })
})

describe('Board unknown-status Other column (DEV-68)', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        boardQueryHandles.clear()
        tasksStore.getQuery.mockClear()
        boardQueryHandle.refresh.mockClear()
        configStore.statuses.value = ['Todo', 'Doing', 'Done']
        showConfigMock.mockReset()
        showConfigMock.mockImplementation(async () => ({}))
        setStatusMock.mockClear()
        invalidateCompletionPolicies()
        if (typeof localStorage !== 'undefined') {
            localStorage.clear()
        }
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('renders unknown-status tasks in a synthetic Other column, sorted like configured columns', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', status: 'Todo', modified: '2026-01-02T10:00:00Z' }),
            baseTask({ id: 'ACME-9', status: 'Blocked', modified: '2026-01-04T10:00:00Z' }),
            baseTask({ id: 'ACME-2', status: 'Blocked', modified: '2026-01-04T10:00:00Z' }),
            baseTask({ id: 'ACME-3', status: 'Blocked', modified: '2026-01-03T10:00:00Z' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        // Synthetic column is addressable by kind; its data-status keeps the
        // reserved sentinel.
        const otherCol = wrapper.find('.board.grid > .col.column[data-column-kind="other"]')
        expect(otherCol.exists()).toBe(true)
        expect(otherCol.attributes('data-status')).toBe('__other__')

        // Header count and title.
        expect(otherCol.find('.col-header strong').text()).toBe('Other')
        expect(otherCol.find('.col-header .muted').text()).toContain('3')

        // Same deterministic order as configured columns: modified desc with
        // id-asc tie-breaks.
        const ids = otherCol.findAll('article.card.task').map((c) => c.find('.id').text())
        expect(ids).toEqual(['ACME-2', 'ACME-9', 'ACME-3'])

        // Every project task renders; grid tracks equal rendered columns.
        expect(wrapper.findAll('article.card.task').length).toBe(4)
        expect(wrapper.findAll('.board.grid > .col.column').length).toBe(4)
        expect(wrapper.find('.board.grid').attributes('style')).toContain('repeat(4')
        wrapper.unmount()
    })

    it('includes the synthetic column in grouped swimlanes, group counts, and grid tracks', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', assignee: 'alice', status: 'Todo' }),
            baseTask({ id: 'ACME-2', assignee: 'bob', status: 'Blocked' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const select = wrapper.find('[data-testid="board-groupby"]')
        await select.setValue('assignee')
        await flushPromises()

        // A group whose only task has an unknown status counts and renders.
        const headers = wrapper.findAll('.swimlane-header')
        const bobHeader = headers.find((h) => h.text().includes('bob'))
        expect(bobHeader).toBeTruthy()
        expect(bobHeader!.find('.swimlane-count').text()).toBe('1')

        // Cells exist per group per column, including the synthetic one.
        expect(wrapper.findAll('.column-group-cell').length).toBe(8) // 2 groups x 4 columns
        expect(wrapper.findAll('.column-group-cell[data-column-kind="other"]').length).toBe(2)
        expect(wrapper.findAll('article.card.task').length).toBe(2)
        expect(wrapper.findAll('.board-col-header').length).toBe(4)
        expect(wrapper.find('.board.grid').attributes('style')).toContain('repeat(4')
        wrapper.unmount()
    })

    it('keeps a configured literal __other__ status writable and distinct from the synthetic column', async () => {
        configStore.statuses.value = ['Todo', 'Doing', 'Done', '__other__']
        const tasks = [baseTask({ id: 'ACME-1', status: '__other__' }), baseTask({ id: 'ACME-2', status: 'Mystery' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        // Configured literal __other__ stays a real status column; the
        // synthetic fallback is distinguished by kind, not by renaming.
        const configured = wrapper.find('.board.grid > .col.column[data-column-kind="status"][data-status="__other__"]')
        expect(configured.exists()).toBe(true)
        expect(configured.find('.col-header strong').text()).toBe('__other__')
        expect(configured.find('article.card.task').text()).toContain('ACME-1')

        const synthetic = wrapper.find('.board.grid > .col.column[data-column-kind="other"]')
        expect(synthetic.exists()).toBe(true)
        expect(synthetic.find('article.card.task').text()).toContain('ACME-2')

        // Five distinct columns: 4 configured + 1 synthetic.
        expect(wrapper.findAll('.board.grid > .col.column').length).toBe(5)

        // Dropping on the configured literal writes the real status value.
        const mysteryCard = wrapper.findAll('article.card.task').find((c) => c.text().includes('ACME-2'))!
        await mysteryCard.trigger('dragstart')
        await configured.trigger('drop')
        await flushPromises()
        expect(setStatusMock).toHaveBeenCalledWith('ACME-2', '__other__')
        wrapper.unmount()
    })

    it('never writes a status for drops on the synthetic Other column', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'Todo' }), baseTask({ id: 'ACME-2', status: 'Mystery' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const synthetic = wrapper.find('.board.grid > .col.column[data-column-kind="other"]')
        expect(synthetic.exists()).toBe(true)

        const card = wrapper.findAll('article.card.task').find((c) => c.text().includes('ACME-2'))!
        await card.trigger('dragstart')
        await synthetic.trigger('drop')
        await synthetic.trigger('keydown', { key: 'Enter' })
        await wrapper
            .find('.column[data-column-kind="status"][data-status="Todo"]')
            .trigger('keydown', { key: 'Enter' })
        await flushPromises()

        expect(setStatusMock).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('keeps a configured Other status configurable in the columns dialog while the synthetic column is not', async () => {
        configStore.statuses.value = ['Todo', 'Doing', 'Done', 'Other']
        showConfigMock.mockImplementation(async () =>
            policyConfig({
                issue_states: ['Todo', 'Doing', 'Done', 'Other'],
                effective_done_states: ['Done'],
            }),
        )
        const tasks = [baseTask({ id: 'ACME-1', status: 'Other' }), baseTask({ id: 'ACME-2', status: 'Blocked' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board, { global: { stubs: { teleport: true } } })
        await flushPromises()

        // Configured "Other" is a real column; the synthetic fallback coexists.
        const configuredOther = wrapper.find(
            '.board.grid > .col.column[data-column-kind="status"][data-status="Other"]',
        )
        expect(configuredOther.exists()).toBe(true)
        expect(configuredOther.find('article.card.task').text()).toContain('ACME-1')
        expect(wrapper.find('.board.grid > .col.column[data-column-kind="other"]').exists()).toBe(true)

        // The columns dialog lists configured statuses only — exactly once
        // each, never the synthetic fallback.
        await wrapper.find('[data-testid="board-columns-button"]').trigger('click')
        await flushPromises()
        const labels = wrapper
            .findAll('[data-testid="board-columns-dialog"] [data-layout-status]')
            .map((row) => row.attributes('data-layout-status'))
        expect(labels).toEqual(['Todo', 'Doing', 'Done', 'Other'])
        wrapper.unmount()
    })

    it('paginates the synthetic Other column like normal columns', async () => {
        const tasks: TaskDTO[] = []
        for (let i = 1; i <= 32; i++) {
            tasks.push(
                baseTask({
                    id: `ACME-${i}`,
                    status: 'Blocked',
                    modified: `2026-01-02T${String(i % 24).padStart(2, '0')}:00:00Z`,
                }),
            )
        }
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        const otherCol = wrapper.find('.board.grid > .col.column[data-column-kind="other"]')
        expect(otherCol.findAll('article.card.task').length).toBe(30)
        const showMoreBtn = otherCol.find('.show-more-btn')
        expect(showMoreBtn.exists()).toBe(true)
        expect(showMoreBtn.text()).toContain('Show 2 more')

        await showMoreBtn.trigger('click')
        await flushPromises()
        expect(
            wrapper.find('.board.grid > .col.column[data-column-kind="other"]').findAll('article.card.task').length,
        ).toBe(32)
        expect(
            wrapper.find('.board.grid > .col.column[data-column-kind="other"]').find('.show-more-btn').exists(),
        ).toBe(false)
        wrapper.unmount()
    })

    it('excludes foreign-project unknown-status tasks from the project-scoped board', async () => {
        const tasks = [
            baseTask({ id: 'ACME-1', status: 'Todo' }),
            baseTask({ id: 'ACME-2', status: 'Blocked' }),
            baseTask({ id: 'BETA-1', status: 'Blocked' }),
        ]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = mount(Board)
        await flushPromises()

        expect(wrapper.findAll('article.card.task').length).toBe(2)
        expect(wrapper.text()).not.toContain('BETA-1')
        const otherCol = wrapper.find('.board.grid > .col.column[data-column-kind="other"]')
        expect(otherCol.find('.col-header .muted').text()).toContain('1')
        wrapper.unmount()

        route.state.query = { project: 'BETA' }
        const wrapper2 = mount(Board)
        await flushPromises()
        const betaOther = wrapper2.find('.board.grid > .col.column[data-column-kind="other"]')
        expect(betaOther.exists()).toBe(true)
        expect(betaOther.find('article.card.task').text()).toContain('BETA-1')
        wrapper2.unmount()
        route.state.query = { project: 'ACME' }
    })

    it('renders only the active query membership, not every cached insertion', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'Todo' }), baseTask({ id: 'ACME-2', status: 'Todo' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        // Server-scoped query membership: the base ACME query contains only
        // ACME-1 even though the shared cache also holds ACME-2.
        boardHandleFor({ project: 'ACME' }, new Set(['ACME-1']))
        boardHandleFor({ project: 'ACME', due: 'overdue' }, new Set(['ACME-2']))

        const wrapper = mount(Board)
        await flushPromises()
        expect(wrapper.text()).toContain('ACME-1')
        expect(wrapper.text()).not.toContain('ACME-2')

        // Switching filters adopts the new query and its membership only.
        const filters = wrapper.findComponent({ name: 'FilterBar' })
        filters.vm.$emit('update:value', { due: 'overdue' })
        await vi.advanceTimersByTimeAsync(150)
        await flushPromises()

        expect(wrapper.text()).not.toContain('ACME-1')
        expect(wrapper.text()).toContain('ACME-2')
        wrapper.unmount()
    })
})
