import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { computed, shallowRef } from 'vue'
import type { TaskDTO } from '../api/types'
import {
    baseTask,
    boardHandleFor,
    boardQueryHandles,
    configStore,
    createBoardHandle,
    policyConfig,
    route,
    showConfigMock,
    taskMap,
    taskVersion,
    tasksStore,
} from './boardHarness'
// After the harness: its mocks must be registered before these load.
import Board from '../pages/Board.vue'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'

/**
 * DEV-1355: the board loads open statuses in full and each done status only as
 * its most recently modified page plus the server's total.
 */
describe('Board done statuses load capped (DEV-1355)', () => {
    type Call = [Record<string, unknown>, { rowLimit?: number } | undefined]
    const calls = () => tasksStore.getQuery.mock.calls as unknown as Call[]
    const doneCalls = () => calls().filter(([, opts]) => opts?.rowLimit !== undefined)
    const lastDoneCall = () => doneCalls()[doneCalls().length - 1]
    const openTasks = [baseTask({ id: 'ACME-1', status: 'Todo' }), baseTask({ id: 'ACME-2', status: 'Doing' })]
    const doneTasks = Array.from({ length: 100 }, (_, index) =>
        baseTask({ id: `ACME-${100 + index}`, status: 'Done', modified: `2026-01-0${(index % 4) + 1}T10:00:00Z` }),
    )
    const DONE_TOTAL = 250

    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        boardQueryHandles.clear()
        taskMap.value = new Map([...openTasks, ...doneTasks].map((task) => [task.id, task]))
        taskVersion.value = 0
        configStore.statuses.value = ['Todo', 'Doing', 'Done']
        showConfigMock.mockReset()
        showConfigMock.mockImplementation(async () => policyConfig())
        invalidateCompletionPolicies()
        localStorage.clear()
        sessionStorage.clear()
        // Each query serves its own rows; the done query counts more than it loaded.
        tasksStore.getQuery.mockReset()
        tasksStore.getQuery.mockImplementation((filter: Record<string, unknown> = {}) => {
            const key = JSON.stringify(filter)
            let handle = boardQueryHandles.get(key)
            if (!handle) {
                const done = Array.isArray(filter.status)
                const members = new Set((done ? doneTasks : openTasks).map((task) => task.id))
                handle = createBoardHandle(key, undefined, undefined, undefined, members)
                if (done) {
                    Object.assign(handle, {
                        ids: computed(() => doneTasks.map((task) => task.id)),
                        total: shallowRef(DONE_TOTAL),
                    })
                }
                boardQueryHandles.set(key, handle)
            }
            return handle
        })
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('asks for open statuses in full and the done status capped, newest first', async () => {
        const wrapper = mount(Board)
        await flushPromises()
        const open = calls().find(([filter]) => !Array.isArray(filter.status))
        expect(open?.[0]).toMatchObject({ project: 'ACME', query: '-status=Done' })
        expect(open?.[1]).toBeUndefined()
        expect(lastDoneCall()).toEqual([
            expect.objectContaining({ project: 'ACME', status: ['Done'], sort_by: 'modified', order: 'desc' }),
            { rowLimit: 100 },
        ])
        wrapper.unmount()
    })

    it('asks each query once when the filter bar hands over its first value as the board opens (DEV-1396)', async () => {
        const wrapper = mount(Board)
        // The filter bar emits its restored value while the board loads with it.
        wrapper.findComponent({ name: 'FilterBar' }).vm.$emit('update:value', { project: 'ACME', order: 'desc' })
        await flushPromises()
        await vi.advanceTimersByTimeAsync(200)
        await flushPromises()
        const refreshed = [...boardQueryHandles.values()].filter((handle) => handle.refresh.mock.calls.length)
        expect(refreshed.length).toBeGreaterThan(0)
        expect(refreshed.map((handle) => [handle.key, handle.refresh.mock.calls.length])).toEqual(
            refreshed.map((handle) => [handle.key, 1]),
        )
        // A filter that changes the server filter still asks again.
        tasksStore.getQuery.mockClear()
        wrapper.findComponent({ name: 'FilterBar' }).vm.$emit('update:value', { project: 'ACME', q: 'bug' })
        await vi.advanceTimersByTimeAsync(200)
        await flushPromises()
        expect(calls().length).toBeGreaterThan(0)
        wrapper.unmount()
    })

    it('counts the done column by the server total and loads the next page on Show more', async () => {
        const wrapper = mount(Board)
        await flushPromises()
        const done = wrapper.find('.board.grid > .col.column[data-status="Done"]')
        expect(done.find('.col-header .muted').text()).toContain(String(DONE_TOTAL))
        expect(done.findAll('article.card.task')).toHaveLength(30)
        expect(done.find('.show-more-btn').text()).toContain(`Show ${DONE_TOTAL - 30} more`)

        // 30 → 90 visible stays within the 100 loaded; 120 asks for the next 100 rows only.
        const handle = boardQueryHandles.get(JSON.stringify(lastDoneCall()?.[0]))
        for (let i = 0; i < 2; i++) {
            await wrapper.find('.board.grid > .col.column[data-status="Done"] .show-more-btn').trigger('click')
        }
        expect(handle?.loadMore).not.toHaveBeenCalled()
        await wrapper.find('.board.grid > .col.column[data-status="Done"] .show-more-btn').trigger('click')
        expect(handle?.loadMore).toHaveBeenCalledWith(100)
        expect(handle?.refresh).toHaveBeenCalledTimes(1)
        wrapper.unmount()
    })

    it('offers the next page of a done column on a grouped board', async () => {
        localStorage.setItem('lotar.boardGroupBy::ACME', 'assignee')
        const wrapper = mount(Board)
        await flushPromises()
        const buttons = wrapper.findAll('[data-testid="board-load-more"]')
        expect(buttons).toHaveLength(1)
        expect(buttons[0]!.text()).toBe('Show 100 more Done…')
        await buttons[0]!.trigger('click')
        const handle = boardQueryHandles.get(JSON.stringify(lastDoneCall()?.[0]))
        expect(handle?.loadMore).toHaveBeenCalledWith(100)
        wrapper.unmount()
    })

    it('starts each load at one done page, whatever the saved column expansion', async () => {
        sessionStorage.setItem(
            'lotar.boardExpansion::ACME',
            JSON.stringify({ filter: '[]', columns: { Done: 150, done: 150 } }),
        )
        const wrapper = mount(Board)
        await flushPromises()
        expect(doneCalls().map(([, opts]) => opts)).toEqual([{ rowLimit: 100 }])
        wrapper.unmount()
    })

    it('counts a hidden done column by the server total', async () => {
        localStorage.setItem(
            'lotar.boardColumns::ACME',
            JSON.stringify({
                version: 2,
                columns: [{ statuses: ['todo'] }, { statuses: ['doing'] }],
                hidden: ['done'],
            }),
        )
        const wrapper = mount(Board)
        await flushPromises()
        expect(wrapper.find('[data-testid="board-hidden-columns"]').text()).toContain(`${DONE_TOTAL} tasks`)
        wrapper.unmount()
    })

    it('pages a done column with a card rule up to its maximum', async () => {
        localStorage.setItem('lotar.boardGroupBy::ACME', 'assignee')
        localStorage.setItem(
            'lotar.boardColumns::ACME',
            JSON.stringify({
                version: 2,
                columns: [{ statuses: ['todo'] }, { statuses: ['doing'] }, { statuses: ['done'], maxVisible: 150 }],
                hidden: [],
            }),
        )
        const wrapper = mount(Board)
        await flushPromises()
        expect(wrapper.find('.lane-header[data-status="Done"]').text()).toContain('150')
        const button = wrapper.find('[data-testid="board-load-more"]')
        expect(button.text()).toBe('Show 50 more Done…')
        await button.trigger('click')
        const handle = boardQueryHandles.get(JSON.stringify(lastDoneCall()?.[0]))
        expect(handle?.loadMore).toHaveBeenCalledWith(100)
        wrapper.unmount()
    })

    it("counts unloaded done tickets in a stacked lane's count card (DEV-1606)", async () => {
        localStorage.setItem('lotar.boardGroupBy::ACME', 'assignee')
        localStorage.setItem(
            'lotar.boardColumns::ACME',
            JSON.stringify({
                version: 2,
                columns: [{ statuses: ['todo'] }, { statuses: ['doing', 'done'] }],
                hidden: [],
            }),
        )
        const wrapper = mount(Board, { global: { stubs: { teleport: true } } })
        await flushPromises()
        const count = wrapper.get('.lane-header--stacked .lane-header__count')
        await count.trigger('mouseenter')
        await flushPromises()
        const numbers = (part: string) => wrapper.findAll(`[data-part="${part}"] dd`).map((dd) => Number(dd.text()))
        const total = Number(count.get('button').text())
        const sum = (values: number[]) => values.reduce((a, b) => a + b, 0)
        expect(numbers('status')[1]).toBe(DONE_TOTAL)
        expect(sum(numbers('status'))).toBe(total)
        expect(numbers('unloaded')[0]).toBeGreaterThan(0)
        expect(sum(numbers('swimlane')) + numbers('unloaded')[0]!).toBe(total)
        wrapper.unmount()
    })

    it('asks for no done status a status filter leaves out', async () => {
        const wrapper = mount(Board)
        await flushPromises()
        const filterBar = wrapper.findComponent({ name: 'FilterBar' })
        filterBar.vm.$emit('update:value', { status: 'Todo' })
        await vi.advanceTimersByTimeAsync(200)
        await flushPromises()
        tasksStore.getQuery.mockClear()
        await (wrapper.vm as unknown as { refreshBoardTasks: () => Promise<void> }).refreshBoardTasks()
        expect(calls()).toHaveLength(1)
        expect(doneCalls()).toHaveLength(0)
        wrapper.unmount()
    })

    it('loads everything in one query when the project has no known done statuses', async () => {
        showConfigMock.mockImplementation(async () => ({ issue_states: ['Todo', 'Doing', 'Done'] }))
        const wrapper = mount(Board)
        await flushPromises()
        expect(doneCalls()).toHaveLength(0)
        expect(calls().every(([filter]) => !filter.query)).toBe(true)
        wrapper.unmount()
    })
})

describe('All-projects board config requests (DEV-1355)', () => {
    type Call = [Record<string, unknown>, { rowLimit?: number } | undefined]
    const calls = () => tasksStore.getQuery.mock.calls as unknown as Call[]
    const filtersOf = (rows: Call[]) => rows.map(([filter]) => filter)

    beforeEach(() => {
        route.state.query = {}
        localStorage.clear()
        boardQueryHandles.clear()
        taskMap.value = new Map<string, TaskDTO>()
        configStore.statuses.value = ['Todo', 'Doing', 'Done']
        invalidateCompletionPolicies()
        showConfigMock.mockReset()
        showConfigMock.mockImplementation(async () => policyConfig())
        tasksStore.getQuery.mockReset()
        tasksStore.getQuery.mockImplementation((filter?: Record<string, unknown>) => boardHandleFor(filter))
    })

    it('asks each done status once across projects, even one only some projects define (DEV-1355 review)', async () => {
        showConfigMock.mockImplementation(async (prefix?: string) =>
            policyConfig(
                prefix === 'BETA' ? { issue_states: ['Todo', 'Closed'], effective_done_states: ['Closed'] } : {},
            ),
        )
        const wrapper = mount(Board)
        await flushPromises()
        const done = filtersOf(calls().filter(([, opts]) => opts?.rowLimit !== undefined))
        // One capped query per status and no project: the server pages the newest 100 across projects, and a
        // ticket that keeps Closed in a project that no longer configures it still shows.
        expect(done).toEqual([
            expect.objectContaining({ status: ['Done'] }),
            expect.objectContaining({ status: ['Closed'] }),
        ])
        for (const filter of done) expect(filter).not.toHaveProperty('project')
        wrapper.unmount()
    })

    it("loads a project in full when it uses another project's done status as an open one", async () => {
        showConfigMock.mockImplementation(async (prefix?: string) =>
            policyConfig(
                prefix === 'BETA'
                    ? { issue_states: ['Todo', 'Closed'], effective_done_states: ['Closed'] }
                    : { issue_states: ['Todo', 'Closed', 'Done'] },
            ),
        )
        const wrapper = mount(Board)
        await flushPromises()
        const uncapped = filtersOf(calls().filter(([, opts]) => opts?.rowLimit === undefined))
        expect(uncapped).toEqual(
            expect.arrayContaining([
                expect.objectContaining({ query: '-status=Done -status=Closed -project=ACME' }),
                expect.objectContaining({ project: 'ACME' }),
            ]),
        )
        const capped = filtersOf(calls().filter(([, opts]) => opts?.rowLimit !== undefined))
        for (const filter of capped) expect(filter.query).toBe('-project=ACME')
        wrapper.unmount()
    })

    it('asks a project whose config has no done states once per board load and loads it in full', async () => {
        showConfigMock.mockImplementation(async (prefix?: string) =>
            policyConfig(prefix === 'BETA' ? { effective_done_states: [] } : {}),
        )
        const wrapper = mount(Board)
        await flushPromises()
        expect(showConfigMock.mock.calls.filter(([prefix]) => prefix === 'BETA')).toHaveLength(1)
        const uncapped = filtersOf(calls().filter(([, opts]) => opts?.rowLimit === undefined))
        expect(uncapped).toEqual(expect.arrayContaining([expect.objectContaining({ project: 'BETA' })]))
        wrapper.unmount()
    })

    it("loads a project in full when its config fails, and keeps the others' done statuses capped", async () => {
        showConfigMock.mockImplementation(async (prefix?: string) => {
            if (prefix === 'BETA') throw new Error('500')
            return policyConfig()
        })
        const wrapper = mount(Board)
        await flushPromises()
        const uncapped = filtersOf(calls().filter(([, opts]) => opts?.rowLimit === undefined))
        expect(uncapped).toEqual(
            expect.arrayContaining([
                expect.objectContaining({ query: '-status=Done -project=BETA' }),
                expect.objectContaining({ project: 'BETA' }),
            ]),
        )
        expect(uncapped.find((filter) => filter.project === 'BETA')).not.toHaveProperty('query')
        // BETA's tickets load once, in its own query: the capped Done query leaves it out.
        const capped = filtersOf(calls().filter(([, opts]) => opts?.rowLimit !== undefined))
        expect(capped).toEqual([expect.objectContaining({ status: ['Done'], query: '-project=BETA' })])
        wrapper.unmount()
    })

    it('applies the URL filters: /boards?status=Doing&assignee=@me asks only for them (DEV-1448)', async () => {
        route.state.query = { status: 'Doing', assignee: '@me', taskPanel: 'ACME-1' }
        const wrapper = mount(Board)
        await flushPromises()
        expect((wrapper.vm as any).project).toBe('')
        expect((wrapper.vm as any).filter).toEqual({ status: 'Doing', assignee: '@me' })
        // One open query across every project, no done status asked: Doing isn't one.
        expect(filtersOf(calls())).toEqual([
            expect.objectContaining({ status: ['Doing'], assignee: '@me', query: '-status=Done' }),
        ])
        expect(filtersOf(calls())[0]).not.toHaveProperty('project')
        wrapper.unmount()
    })

    it("fetches each project's config once and excludes the union of done statuses", async () => {
        showConfigMock.mockImplementation(async (prefix?: string) =>
            policyConfig(
                prefix === 'BETA' ? { issue_states: ['Todo', 'Closed'], effective_done_states: ['Closed'] } : {},
            ),
        )
        const wrapper = mount(Board)
        await flushPromises()
        const prefixes = showConfigMock.mock.calls.map(([prefix]) => prefix).filter(Boolean)
        expect(prefixes.sort((a, b) => String(a).localeCompare(String(b)))).toEqual(['ACME', 'BETA'])
        const calls = tasksStore.getQuery.mock.calls as unknown as Array<[Record<string, unknown>]>
        const open = calls.find(([filter]) => !Array.isArray(filter.status))
        expect(open?.[0].query).toBe('-status=Done -status=Closed')
        wrapper.unmount()
    })

    it('drops a stale refreshBoardTasks result after unmount while configs are loading', async () => {
        let resolveConfig: ((value: ReturnType<typeof policyConfig>) => void) | undefined
        showConfigMock.mockImplementation(
            () =>
                new Promise<ReturnType<typeof policyConfig>>((resolve) => {
                    resolveConfig = resolve
                }),
        )
        const wrapper = mount(Board)
        await Promise.resolve()
        tasksStore.getQuery.mockClear()
        wrapper.unmount()
        resolveConfig?.(policyConfig())
        await flushPromises()
        expect(tasksStore.getQuery).not.toHaveBeenCalled()
    })
})
