import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { reactive } from 'vue'
import type { AgentUsageTotals, TaskDTO } from '../api/types'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'
import { _resetTaskStore } from '../composables/useTaskStore'

const api = vi.hoisted(() => ({
    listTasks: vi.fn(),
    showConfig: vi.fn(),
    whoami: vi.fn(),
    projectStats: vi.fn(),
    activityFeed: vi.fn(),
    listSprints: vi.fn(),
    sprintList: vi.fn(),
    agentUsage: vi.fn(),
}))
vi.mock('../api/client', () => ({ api }))
vi.mock('../components/toast', () => ({ showToast: vi.fn() }))
vi.mock('../composables/useSse', () => ({
    useSse: vi.fn(() => ({ on: vi.fn(), off: vi.fn(), close: vi.fn() })),
}))
vi.mock('../composables/useSprints', async () => {
    const { ref } = await import('vue')
    return {
        useSprints: () => ({ sprints: ref([]), refresh: vi.fn(async () => {}) }),
        useSprintFilterOptions: () => ref([]),
    }
})
const openTaskPanel = vi.hoisted(() => vi.fn())
vi.mock('../composables/useTaskPanelController', () => ({
    useTaskPanelController: () => ({ openTaskPanel }),
}))

const routeState = reactive({ path: '/insights', query: {} })
const routerPush = vi.hoisted(() => vi.fn())
const routerReplace = vi.hoisted(() => vi.fn(async () => {}))
vi.mock('vue-router', () => ({
    onBeforeRouteLeave: vi.fn(),
    useRoute: () => routeState,
    useRouter: () => ({ push: routerPush, replace: routerReplace }),
    RouterLink: { name: 'RouterLink', props: ['to'], template: '<a><slot /></a>' },
}))

// Renders the actions slot (Period) without the real filter bar.
const FilterBarStub = { template: '<div class="filter-bar-stub"><slot name="actions" /></div>' }

const DAY = 86_400_000
const NOW = Date.parse('2026-01-05T12:00:00Z')
const iso = (offset: number) => new Date(NOW + offset * DAY).toISOString()

function task(id: string, overrides: Partial<TaskDTO> = {}): TaskDTO {
    return {
        id,
        title: `Task ${id}`,
        status: 'Todo',
        priority: 'Medium',
        task_type: 'Feature',
        created: iso(-20),
        modified: iso(-1),
        tags: [],
        relationships: {},
        comments: [],
        references: [],
        sprints: [],
        releases: [],
        history: [],
        custom_fields: {},
        ...overrides,
    }
}

function usage(overrides: Partial<AgentUsageTotals> = {}): AgentUsageTotals {
    return {
        jobs: 0,
        completed: 0,
        failed: 0,
        cancelled: 0,
        paused: 0,
        usage_limit_pauses: 0,
        stalled: 0,
        takeovers: 0,
        review_jobs: 0,
        fix_jobs: 0,
        merge_jobs: 0,
        rework_jobs: 0,
        tickets: 0,
        metered_jobs: 0,
        input_tokens: 0,
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        output_tokens: 0,
        turns: 0,
        cost_usd: 0,
        list_price_cost_usd: 0,
        priced_jobs: 0,
        queued_secs: 0,
        running_secs: 0,
        ...overrides,
    }
}

function deferred<T>() {
    let resolve!: (value: T) => void
    const promise = new Promise<T>((yes) => (resolve = yes))
    return { promise, resolve }
}

describe('ProjectInsights', () => {
    let wrapper: VueWrapper<any> | undefined

    async function mountInsights() {
        const { default: ProjectInsights } = await import('../pages/ProjectInsights.vue')
        wrapper = mount(ProjectInsights, { global: { stubs: { FilterBar: FilterBarStub, RouterLink: true } } })
        await flushPromises()
        return wrapper
    }

    function tile(label: string): string {
        const found = wrapper!.findAll('.stat-tile').find((el) => el.find('.stat-tile__label').text() === label)
        expect(found, `tile ${label}`).toBeTruthy()
        return found!.find('.stat-tile__value').text()
    }

    async function openLens(key: string) {
        await wrapper!.get(`[data-testid="insights-tab-${key}"]`).trigger('click')
        await flushPromises()
    }

    beforeEach(() => {
        vi.clearAllMocks()
        vi.useFakeTimers({ toFake: ['Date'] })
        vi.setSystemTime(NOW)
        _resetTaskStore()
        localStorage.clear()
        routeState.path = '/insights'
        routeState.query = {}
        api.listTasks.mockResolvedValue({ total: 0, tasks: [] })
        api.whoami.mockResolvedValue('ana')
        api.showConfig.mockImplementation(async (project?: string) => ({
            issue_states: ['Todo', 'Doing', 'Done', 'Closed'],
            issue_priorities: ['Low', 'Medium', 'High'],
            issue_types: ['Feature', 'Bug'],
            effective_done_states: project === 'B' ? ['Closed'] : ['Done'],
            done_states_mode: 'explicit',
            task_calendar_day: '2026-01-05',
        }))
        invalidateCompletionPolicies()
    })

    afterEach(() => {
        wrapper?.unmount()
        wrapper = undefined
        vi.useRealTimers()
    })

    it('loads only the task list, never per-project stats or the git activity feed', async () => {
        await mountInsights()
        expect(api.listTasks).toHaveBeenCalled()
        expect(api.projectStats).not.toHaveBeenCalled()
        expect(api.activityFeed).not.toHaveBeenCalled()
    })

    it('counts open and overdue work with each project policy, excluding due-today', async () => {
        api.listTasks.mockResolvedValue({
            total: 5,
            tasks: [
                task('A-1', { due_date: '2026-01-01' }),
                task('A-2', { status: 'Closed', due_date: '2026-01-01' }),
                task('B-1', { status: 'Closed', due_date: '2026-01-01' }),
                task('B-2', { due_date: '2026-01-05' }),
                task('A-3', { status: 'Done' }),
            ],
        })
        await mountInsights()
        // A uses Done and B uses Closed as terminal, so A-2 (Closed) is open.
        expect(tile('Open')).toBe('3')
        expect(tile('Overdue')).toBe('2')

        const overdueTile = wrapper!.findAll('.stat-tile').find((el) => el.text().includes('Overdue'))!
        await overdueTile.trigger('click')
        expect(routerPush).toHaveBeenCalledWith({ path: '/', query: { due: 'overdue' } })
    })

    it('derives cycle and lead time from status history', async () => {
        api.listTasks.mockResolvedValue({
            total: 1,
            tasks: [
                task('A-1', {
                    status: 'Done',
                    created: iso(-10),
                    history: [
                        { at: iso(-8), actor: 'ana', changes: [{ field: 'status', old: 'Todo', new: 'Doing' }] },
                        { at: iso(-4), actor: 'ana', changes: [{ field: 'status', old: 'Doing', new: 'Done' }] },
                    ],
                }),
            ],
        })
        await mountInsights()
        expect(tile('Completed')).toBe('1')
        await openLens('delivery')
        expect(tile('Cycle time (median)')).toBe('4d')
        expect(tile('Lead time (median)')).toBe('6d')
    })

    it('shows the signed-in person their own work', async () => {
        api.listTasks.mockResolvedValue({
            total: 3,
            tasks: [
                task('A-1', { assignee: 'ana', due_date: '2026-01-02' }),
                task('A-2', { assignee: 'ana' }),
                task('A-3', { assignee: 'ben' }),
            ],
        })
        await mountInsights()
        await openLens('mine')
        expect(tile('Assigned to me')).toBe('2')
        expect(tile('Overdue')).toBe('1')
        await wrapper!.findAll('.task-table__link')[0]!.trigger('click')
        expect(openTaskPanel).toHaveBeenCalledWith({ taskId: 'A-1' })
    })

    it('records the chosen view and period in the URL while on the page', async () => {
        await mountInsights()
        routerReplace.mockClear()
        await openLens('quality')
        expect(routerReplace).toHaveBeenLastCalledWith({
            path: '/insights',
            query: { view: 'quality', period: '30d' },
        })
        expect(localStorage.getItem('lotar.insights.view')).toBe('quality')
    })

    it('never navigates back to Insights after the user has left (DEV-187)', async () => {
        const slow = deferred<{ total: number; tasks: TaskDTO[] }>()
        api.listTasks.mockReturnValue(slow.promise)
        const { default: ProjectInsights } = await import('../pages/ProjectInsights.vue')
        wrapper = mount(ProjectInsights, { global: { stubs: { FilterBar: FilterBarStub, RouterLink: true } } })
        await flushPromises()
        // The user navigates elsewhere while the first load is still running.
        routeState.path = '/sprints'
        slow.resolve({ total: 1, tasks: [task('A-1')] })
        await flushPromises()
        expect(routerReplace).not.toHaveBeenCalled()
        expect(routerPush).not.toHaveBeenCalled()

        // Same after unmounting mid-load.
        wrapper.unmount()
        wrapper = undefined
        routeState.path = '/insights'
        const late = deferred<{ total: number; tasks: TaskDTO[] }>()
        api.listTasks.mockReturnValue(late.promise)
        _resetTaskStore()
        const second = mount(ProjectInsights, { global: { stubs: { FilterBar: FilterBarStub, RouterLink: true } } })
        await flushPromises()
        second.unmount()
        routerReplace.mockClear()
        late.resolve({ total: 0, tasks: [] })
        await flushPromises()
        expect(routerReplace).not.toHaveBeenCalled()
    })

    it('offers a retry when the first load fails', async () => {
        api.listTasks.mockRejectedValueOnce(new Error('boom'))
        await mountInsights()
        const retry = wrapper!.findAll('button').find((button) => button.text() === 'Retry')
        expect(retry).toBeTruthy()
        api.listTasks.mockResolvedValue({ total: 1, tasks: [task('A-1')] })
        await retry!.trigger('click')
        await flushPromises()
        expect(tile('Open')).toBe('1')
    })

    it('limits open-work drill-downs to open statuses so the list matches the count', async () => {
        api.listTasks.mockResolvedValue({
            total: 3,
            tasks: [task('A-1'), task('A-2', { status: 'Doing' }), task('A-3', { status: 'Done' })],
        })
        await mountInsights()
        expect(tile('Open')).toBe('2')
        const openTile = wrapper!.findAll('.stat-tile').find((el) => el.text().startsWith('Open'))!
        await openTile.trigger('click')
        const query = routerPush.mock.calls[routerPush.mock.calls.length - 1]![0].query
        expect(query.status.split(',').sort()).toEqual(['Doing', 'Todo'])
    })

    it('keeps a custom date range in the URL and uses it for the numbers', async () => {
        api.listTasks.mockResolvedValue({
            total: 2,
            tasks: [
                task('A-1', {
                    status: 'Done',
                    history: [{ at: iso(-40), actor: 'ana', changes: [{ field: 'status', old: 'Todo', new: 'Done' }] }],
                }),
                task('A-2', {
                    status: 'Done',
                    history: [{ at: iso(-2), actor: 'ana', changes: [{ field: 'status', old: 'Todo', new: 'Done' }] }],
                }),
            ],
        })
        await mountInsights()
        expect(tile('Completed')).toBe('1')
        await wrapper!.get('[data-testid="insights-period"]').setValue('custom')
        await flushPromises()
        await wrapper!.get('[data-testid="insights-from"]').setValue('2025-11-01')
        await wrapper!.get('[data-testid="insights-from"]').trigger('change')
        await wrapper!.get('[data-testid="insights-to"]').setValue('2025-12-31')
        await wrapper!.get('[data-testid="insights-to"]').trigger('change')
        await flushPromises()
        expect(routerReplace).toHaveBeenLastCalledWith({
            path: '/insights',
            query: { view: 'overview', period: 'custom', from: '2025-11-01', to: '2025-12-31' },
        })
        expect(tile('Completed')).toBe('1')
        expect(wrapper!.text()).toContain('Up 1 vs previous period')
    })

    it('splits throughput by type into stacked series with an Other group', async () => {
        const types = ['Feature', 'Bug', 'Chore', 'Spike', 'Docs']
        api.listTasks.mockResolvedValue({
            total: types.length,
            tasks: types.map((type, index) =>
                task(`A-${index + 1}`, {
                    task_type: type,
                    status: 'Done',
                    history: [{ at: iso(-3), actor: 'ana', changes: [{ field: 'status', old: 'Todo', new: 'Done' }] }],
                }),
            ),
        })
        await mountInsights()
        await openLens('delivery')
        await wrapper!.get('[data-testid="insights-throughput-split"]').setValue('type')
        await flushPromises()
        const legend = wrapper!.findAll('.column-chart__legend li').map((li) => li.text())
        expect(legend).toHaveLength(4)
        expect(legend[3]).toBe('Other')
    })

    it('shows agent cost, rates and review → fix rounds per done ticket in the Agents view (DEV-1293)', async () => {
        api.listTasks.mockResolvedValue({
            total: 2,
            tasks: ['A-1', 'A-2'].map((id) =>
                task(id, {
                    status: 'Done',
                    history: [{ at: iso(-2), actor: 'ana', changes: [{ field: 'status', old: 'Todo', new: 'Done' }] }],
                }),
            ),
        })
        const totals = usage({
            jobs: 4,
            failed: 1,
            completed: 3,
            tickets: 2,
            metered_jobs: 2,
            input_tokens: 1000,
            cached_input_tokens: 750,
            output_tokens: 100,
            list_price_cost_usd: 3,
            priced_jobs: 3,
        })
        api.agentUsage.mockImplementation(async ({ group }: { group: string }) =>
            group === 'ticket'
                ? {
                      group,
                      totals,
                      rows: [
                          {
                              key: 'A-1',
                              ...usage({
                                  jobs: 3,
                                  fix_jobs: 2,
                                  rework_jobs: 1,
                                  list_price_cost_usd: 3,
                                  priced_jobs: 3,
                              }),
                          },
                          { key: 'A-2', ...usage({ jobs: 1, fix_jobs: 1 }) },
                      ],
                  }
                : { group, totals, rows: [{ key: '2026-01-03', ...totals }] },
        )
        await mountInsights()
        await openLens('agents')
        expect(api.agentUsage).toHaveBeenCalledWith(
            expect.objectContaining({ group: 'day', since: expect.any(String), until: expect.any(String) }),
        )
        expect(tile('Cost')).toBe('$3.00')
        expect(tile('Jobs')).toBe('4')
        expect(tile('Failed')).toBe('25%')
        expect(tile('Cached input')).toBe('75%')

        const rounds = wrapper!
            .get('[aria-label="Done tickets by review to fix rounds"]')
            .findAll('.bar-list__row')
            .map((row) => row.text())
        expect(rounds[0]).toContain('None')
        expect(rounds[0]).toContain('1')
        expect(rounds[1]).toContain('1 round')
        expect(rounds[1]).toContain('1')
        // A ticket without priced jobs shows no cost rather than $0.00.
        expect(wrapper!.text()).toContain('—')
    })

    it("counts a moved ticket's jobs under its earlier ID in the Agents view's done tickets (DEV-1300)", async () => {
        routeState.query = { project: 'A' }
        api.listTasks.mockResolvedValue({
            total: 1,
            tasks: [
                task('A-5', {
                    status: 'Done',
                    moved_from: ['B-2'],
                    history: [{ at: iso(-2), actor: 'ana', changes: [{ field: 'status', old: 'Todo', new: 'Done' }] }],
                }),
            ],
        })
        // The server keys rows by current ID; a project scope would drop the jobs B-2 ran in project B.
        api.agentUsage.mockImplementation(async ({ group, project }: { group: string; project?: string }) => {
            const all = usage({ jobs: 3, review_jobs: 1, fix_jobs: 2, rework_jobs: 1, tickets: 1 })
            const own = usage({ jobs: 1, fix_jobs: 1, tickets: 1 })
            const row = project ? own : all
            return group === 'ticket'
                ? { group, totals: row, rows: [{ key: 'A-5', ...row }] }
                : { group, totals: own, rows: [{ key: '2026-01-03', ...own }] }
        })
        await mountInsights()
        await openLens('agents')
        expect(api.agentUsage).toHaveBeenCalledWith({ group: 'ticket' })

        const rounds = wrapper!
            .get('[aria-label="Done tickets by review to fix rounds"]')
            .findAll('.bar-list__row')
            .map((row) => row.text())
        expect(rounds[1]).toContain('1 round')
        expect(rounds[1]).toContain('1')
        const row = wrapper!.findAll('tr').find((tr) => tr.text().includes('A-5'))
        expect(row?.text()).toContain('3')
    })
})
