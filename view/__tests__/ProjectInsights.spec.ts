import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { reactive } from 'vue'
import type { AgentUsageTotals } from '../api/agentTypes'
import type { InsightsCompletedTask, InsightsOpenTask, InsightsPeriodStats, InsightsResponse } from '../api/types'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'
// Loaded up front, so the lazy component shows within a flush.
import '../features/agents/AgentsLens.vue'
import { registerAgentsFeature } from './agentsFeature'

registerAgentsFeature()

const api = vi.hoisted(() => ({
    insights: vi.fn(),
    listTasks: vi.fn(),
    taskValues: vi.fn(),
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
// The page's event stream: handlers by event name, and the reconnect hook.
const sse = vi.hoisted(() => ({ handlers: new Map<string, () => void>(), onReconnect: null as null | (() => void) }))
vi.mock('../composables/useSse', () => ({
    useSse: vi.fn((_path: string, _params: object, opts: { onReconnect?: () => void } = {}) => {
        sse.onReconnect = opts.onReconnect ?? null
        return {
            on: vi.fn((event: string, handler: () => void) => sse.handlers.set(event, handler)),
            off: vi.fn(),
            close: vi.fn(),
        }
    }),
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

// Renders the actions slot (Period) without the real filter bar. On mount it publishes `hydration` (a restored
// filter, a lone project), then says it is ready, as the real one does.
const filterBar = vi.hoisted(() => ({ hydration: [] as Record<string, string>[] }))
const FilterBarStub = {
    name: 'FilterBar',
    props: ['tagOptions', 'assigneeOptions', 'customFieldValues'],
    emits: ['update:value', 'ready'],
    mounted(this: { $emit: (event: string, value?: unknown) => void }) {
        for (const value of filterBar.hydration) this.$emit('update:value', value)
        this.$emit('ready')
    },
    template: '<div class="filter-bar-stub"><slot name="actions" /></div>',
}

const DAY = 86_400_000
const NOW = Date.parse('2026-01-05T12:00:00Z')
const iso = (offset: number) => new Date(NOW + offset * DAY).toISOString()

function stats(overrides: Partial<InsightsPeriodStats> = {}): InsightsPeriodStats {
    return {
        created: 0,
        completed: 0,
        wont_do: 0,
        lead_p50: null,
        cycle_p50: null,
        cycle_p85: null,
        with_due: 0,
        on_time: 0,
        bugs_reported: 0,
        bugs_fixed: 0,
        bug_fix_p50: null,
        reopened: 0,
        flow_efficiency: null,
        ...overrides,
    }
}

/** An open task row; `due` sets the server's due bucket. */
function open(
    id: string,
    overrides: Partial<InsightsOpenTask> = {},
    due?: InsightsOpenTask['due_bucket'],
): InsightsOpenTask {
    return {
        id,
        title: `Task ${id}`,
        status: 'Todo',
        priority: 'Medium',
        task_type: 'Feature',
        created: Date.parse(iso(-20)),
        ...(due ? { due_bucket: due } : {}),
        ...overrides,
    }
}

function done(id: string, overrides: Partial<InsightsCompletedTask> = {}): InsightsCompletedTask {
    return { id, title: `Task ${id}`, done_at: Date.parse(iso(-2)), ...overrides }
}

/** A server answer for the last 30 days in two weekly buckets. */
function answer(overrides: Partial<InsightsResponse> = {}): InsightsResponse {
    const zeros = [0, 0]
    return {
        total: 0,
        day_end: NOW + DAY / 2,
        range: { start: NOW - 30 * DAY, end: NOW },
        previous: { start: NOW - 60 * DAY, end: NOW - 30 * DAY },
        unit: 'week',
        buckets: [
            { start: NOW - 30 * DAY, end: NOW - 15 * DAY, partial: true },
            { start: NOW - 15 * DAY, end: NOW, partial: true },
        ],
        open: [],
        stale_open: 0,
        completed: [],
        bug_types: [],
        current: stats(),
        previous_stats: stats(),
        series: {
            created: zeros,
            completed: zeros,
            bugs_reported: zeros,
            bugs_fixed: zeros,
            open: zeros,
            open_bugs: zeros,
        },
        cycle_histogram: [0, 0, 0, 0, 0, 0, 0],
        completed_by: { task_type: [], priority: [], assignee: [], project: [], closer: [] },
        time_in_status: [],
        activity: [],
        actor_kinds: {},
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
        agent_jobs: 0,
        metered_jobs: 0,
        input_tokens: 0,
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        output_tokens: 0,
        turns: 0,
        cost_usd: 0,
        reported_cost_jobs: 0,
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

    function caption(label: string): string {
        const found = wrapper!.findAll('.stat-tile').find((el) => el.find('.stat-tile__label').text() === label)
        expect(found, `tile ${label}`).toBeTruthy()
        return found!.find('.stat-tile__caption').text()
    }

    /** The rows of the task table in the card titled `title`: each row's cells as text. */
    function cardRows(title: string): string[][] {
        const card = wrapper!.findAll('.chart-card').find((el) => el.find('.chart-card__title').text() === title)
        expect(card, `card ${title}`).toBeTruthy()
        return card!.findAll('tbody tr').map((row) => row.findAll('td').map((td) => td.text()))
    }

    async function openLens(key: string) {
        await wrapper!.get(`[data-testid="insights-tab-${key}"]`).trigger('click')
        await flushPromises()
    }

    beforeEach(() => {
        vi.clearAllMocks()
        vi.useFakeTimers({ toFake: ['Date'] })
        vi.setSystemTime(NOW)
        localStorage.clear()
        sse.handlers.clear()
        sse.onReconnect = null
        filterBar.hydration = []
        routeState.path = '/insights'
        routeState.query = {}
        api.insights.mockResolvedValue(answer())
        api.taskValues.mockResolvedValue({ people: [], tags: [], custom_fields: {} })
        api.whoami.mockResolvedValue('ana')
        api.showConfig.mockImplementation(async () => ({
            issue_states: ['Todo', 'Doing', 'Done', 'Closed'],
            issue_priorities: ['Low', 'Medium', 'High'],
            issue_types: ['Feature', 'Bug'],
            effective_done_states: ['Done'],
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

    it('asks the insights endpoint once, never the task list with history, stats or the activity feed', async () => {
        await mountInsights()
        expect(api.insights).toHaveBeenCalledTimes(1)
        expect(api.insights).toHaveBeenCalledWith(
            expect.objectContaining({ period: '30d', tz: Intl.DateTimeFormat().resolvedOptions().timeZone }),
        )
        expect(api.listTasks).not.toHaveBeenCalled()
        expect(api.projectStats).not.toHaveBeenCalled()
        expect(api.activityFeed).not.toHaveBeenCalled()
    })

    it('asks once when the filter bar restores a project and a saved filter before it is ready', async () => {
        routeState.query = { project: 'ATLS' }
        filterBar.hydration = [{ project: 'ATLS', status: 'Todo' }]
        await mountInsights()
        expect(api.insights).toHaveBeenCalledTimes(1)
        expect(api.insights).toHaveBeenCalledWith(expect.objectContaining({ project: 'ATLS', status: ['Todo'] }))
    })

    it('asks once when the filter bar settles a lone project on a plain visit', async () => {
        filterBar.hydration = [{ project: 'SOLO' }]
        await mountInsights()
        expect(api.insights).toHaveBeenCalledTimes(1)
        expect(api.insights).toHaveBeenCalledWith(expect.objectContaining({ project: 'SOLO' }))
    })

    it('asks once for a project and filter change arriving together', async () => {
        vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] })
        vi.setSystemTime(NOW)
        await mountInsights()
        const bar = wrapper!.findComponent({ name: 'FilterBar' })
        bar.vm.$emit('update:value', { project: 'B' })
        bar.vm.$emit('update:value', { project: 'B', status: 'Todo' })
        await vi.advanceTimersByTimeAsync(150)
        await flushPromises()
        expect(api.insights).toHaveBeenCalledTimes(2)
        expect(api.insights).toHaveBeenLastCalledWith(expect.objectContaining({ project: 'B', status: ['Todo'] }))
        // The same query again asks nothing.
        bar.vm.$emit('update:value', { project: 'B', status: 'Todo' })
        await vi.advanceTimersByTimeAsync(150)
        expect(api.insights).toHaveBeenCalledTimes(2)
    })

    it('keeps the labels of the numbers on screen when a period change fails, and retries the new period', async () => {
        routeState.query = { period: '90d' }
        api.insights.mockResolvedValue(answer({ total: 2, current: stats({ completed: 2 }), previous_stats: stats() }))
        await mountInsights()
        expect(wrapper!.text()).toContain('last 90 days')
        api.insights.mockRejectedValueOnce(new Error('offline'))
        await wrapper!.get('[data-testid="insights-period"]').setValue('365d')
        await flushPromises()
        expect(api.insights).toHaveBeenLastCalledWith(expect.objectContaining({ period: '365d' }))
        expect(wrapper!.get('[role="alert"]').text()).toContain('offline')
        expect(wrapper!.text()).toContain('last 90 days')
        expect(wrapper!.text()).not.toContain('last 12 months')
        expect(wrapper!.text()).toContain('vs previous 90 days')

        api.insights.mockResolvedValue(answer({ total: 3 }))
        await wrapper!
            .findAll('button')
            .find((button) => button.text() === 'Retry')!
            .trigger('click')
        await flushPromises()
        expect(api.insights).toHaveBeenLastCalledWith(expect.objectContaining({ period: '365d' }))
        expect(wrapper!.text()).toContain('last 12 months')
    })

    it('reloads after a config change and when the day ends', async () => {
        vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] })
        vi.setSystemTime(NOW)
        await mountInsights()
        expect(api.insights).toHaveBeenCalledTimes(1)
        sse.handlers.get('config_updated')?.()
        await vi.advanceTimersByTimeAsync(2_000)
        await flushPromises()
        expect(api.insights).toHaveBeenCalledTimes(2)
        // The answer says the day ends in 12 h: the minute clock notices and reloads once.
        api.insights.mockResolvedValue(answer({ day_end: NOW + DAY * 1.5 }))
        await vi.advanceTimersByTimeAsync(DAY / 2 + 60_000)
        await flushPromises()
        expect(api.insights).toHaveBeenCalledTimes(3)
    })

    it('counts open and overdue work from the server due buckets, excluding due-today', async () => {
        api.insights.mockResolvedValue(
            answer({
                total: 5,
                open: [open('A-1', {}, 'overdue'), open('A-2', {}, 'overdue'), open('B-2', {}, 'today')],
            }),
        )
        await mountInsights()
        expect(tile('Open')).toBe('3')
        expect(tile('Overdue')).toBe('2')

        const openTile = wrapper!.findAll('.stat-tile').find((el) => el.text().startsWith('Open'))!
        await openTile.trigger('click')
        expect(routerPush).toHaveBeenLastCalledWith({ path: '/', query: { has: 'open' } })
        const overdueTile = wrapper!.findAll('.stat-tile').find((el) => el.text().includes('Overdue'))!
        await overdueTile.trigger('click')
        expect(routerPush).toHaveBeenCalledWith({ path: '/', query: { due: 'overdue' } })
    })

    it('breaks tiles and bars down on hover, without another request (DEV-1609)', async () => {
        api.insights.mockResolvedValue(
            answer({
                open: [
                    open('A-1', { priority: 'High' }, 'overdue'),
                    open('A-2', { status: 'Doing', effort: '3pts' }, 'overdue'),
                    open('A-3', { effort: '2pts', tags: ['web'] }, 'today'),
                ],
                current: stats({ completed: 6, with_due: 4, on_time: 3 }),
                completed_by: {
                    task_type: [
                        { key: 'Feature', count: 4, series: [], cycle_p50: null },
                        { key: 'Bug', count: 2, series: [], cycle_p50: null },
                    ],
                    priority: [],
                    assignee: [],
                    project: [],
                    closer: [],
                },
            }),
        )
        await mountInsights()
        const parts = async (selector: string, label: string) => {
            const found = wrapper!.findAll(selector).find((el) => el.text().startsWith(label))
            expect(found, label).toBeTruthy()
            const host = found!.element.closest('.ui-hover')!
            host.dispatchEvent(new MouseEvent('mouseenter'))
            await flushPromises()
            const rows = [...document.querySelectorAll('.ui-hover-card [data-part]')].map((row) => row.textContent)
            document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
            await flushPromises()
            expect(document.querySelector('.ui-hover-card')).toBeNull()
            return rows
        }
        expect(await parts('.stat-tile', 'Open')).toEqual(['Todo2', 'Doing1', 'Total3'])
        expect(await parts('.stat-tile', 'Overdue')).toEqual(['Todo1', 'Doing1', 'Total2'])
        expect(await parts('.stat-tile', 'Completed')).toEqual(['Feature4', 'Bug2', 'Total6'])
        expect(await parts('.stat-tile', 'On time')).toEqual(['On time3', 'Late1', 'No due date2', 'Total6'])
        expect(await parts('.bar-list__item', 'Todo')).toEqual(['High1', 'Medium1', 'Total2'])
        await openLens('planning')
        expect(await parts('.stat-tile', 'Open effort')).toEqual(['Todo2pt', 'Doing3pt', 'Total5pt'])
        // One status, or a number without parts: a plain tile.
        const dueSoon = wrapper!.findAll('.stat-tile').find((el) => el.text().startsWith('Due in'))!
        expect(dueSoon.element.closest('.ui-hover')!.querySelector('[aria-describedby]')).toBeNull()
        expect(api.insights).toHaveBeenCalledTimes(1)
    })

    it('shows the cycle and lead times the server measured', async () => {
        api.insights.mockResolvedValue(
            answer({ total: 1, completed: [done('A-1')], current: stats({ completed: 1, cycle_p50: 4, lead_p50: 6 }) }),
        )
        await mountInsights()
        expect(tile('Completed')).toBe('1')
        await openLens('delivery')
        expect(tile('Cycle time (median)')).toBe('4d')
        expect(tile('Lead time (median)')).toBe('6d')
    })

    it('keeps waiting work out of In progress and counts it apart (DEV-1466)', async () => {
        api.insights.mockResolvedValue(
            answer({
                total: 3,
                open: [
                    open('A-1', { status: 'Doing', started_at: Date.parse(iso(-3)) }),
                    open('A-2', { status: 'Blocked', waiting: true }),
                    open('A-3', { status: 'HelpNeeded', waiting: true }),
                ],
            }),
        )
        await mountInsights()
        await openLens('delivery')
        expect(tile('In progress')).toBe('1')
        expect(tile('Waiting')).toBe('2')
        const waitingTile = wrapper!.findAll('.stat-tile').find((el) => el.text().includes('Waiting'))!
        await waitingTile.trigger('click')
        expect(routerPush).toHaveBeenCalledWith({ path: '/', query: { has: 'on_hold,open' } })
    })

    it("shows won't-do closures apart from completed work (DEV-1466)", async () => {
        api.insights.mockResolvedValue(answer({ current: stats({ completed: 2, wont_do: 3 }) }))
        await mountInsights()
        expect(tile('Completed')).toBe('2')
        expect(tile("Won't do")).toBe('3')
    })

    it('credits completions to who made the done move and keeps agents out of people counts (DEV-1466)', async () => {
        api.insights.mockResolvedValue(
            answer({
                total: 5,
                open: [open('A-1', { assignee: 'ana' }), open('A-2', { assignee: '@triage' })],
                completed: [
                    done('A-3', { assignee: 'ben', closed_by: 'ana' }),
                    done('A-4', { assignee: 'ana', closed_by: 'claude' }),
                    done('A-5', { assignee: 'ana' }),
                ],
                activity: [
                    { key: 'ana', count: 4 },
                    { key: 'claude', count: 9 },
                ],
                actor_kinds: { ana: 'human', ben: 'human', claude: 'agent', '@triage': 'queue' },
            }),
        )
        await mountInsights()
        await openLens('team')
        expect(tile('People with open work')).toBe('1')
        expect(tile('Active contributors')).toBe('1')
        const rows = wrapper!.findAll('.people-table tbody tr').map((row) => row.findAll('td').map((td) => td.text()))
        // Person, Open, In progress, Waiting, Overdue, Completed, ...: people first, then the agent and the queue;
        // ben is assigned A-3 but ana closed it, and nobody gets A-5, whose closer is unknown.
        expect(rows[0]![0]).toBe('ana')
        const others = rows.slice(1).map((row) => row[0] ?? '')
        expect(others.sort((a, b) => a.localeCompare(b))).toEqual(['@triageQueue', 'claudeAgent'])
        expect(rows[0]!.slice(1, 6)).toEqual(['1', '0', '0', '0', '1'])
        expect(rows.find((row) => row[0] === 'claudeAgent')!.slice(1, 6)).toEqual(['0', '0', '0', '0', '1'])
    })

    it('shows the signed-in person their own work', async () => {
        api.insights.mockResolvedValue(
            answer({
                total: 4,
                open: [
                    open('A-1', { assignee: 'ana', due_date: '2026-01-02' }, 'overdue'),
                    open('A-2', { assignee: 'ana' }),
                    open('A-3', { assignee: 'ben' }),
                ],
                completed: [done('A-4', { assignee: 'ana', cycle_days: 2 })],
            }),
        )
        await mountInsights()
        await openLens('mine')
        expect(tile('Assigned to me')).toBe('2')
        expect(tile('Overdue')).toBe('1')
        expect(wrapper!.text()).toContain('A-4')
        await wrapper!.findAll('.task-table__link')[0]!.trigger('click')
        expect(openTaskPanel).toHaveBeenCalledWith({ taskId: 'A-1' })
    })

    it('counts work assigned to the signed-in person in another letter case as theirs (DEV-2158)', async () => {
        api.insights.mockResolvedValue(
            answer({
                open: [
                    open('A-1', { assignee: 'ANA' }),
                    open('A-2', { assignee: 'ana' }),
                    open('A-3', { assignee: '@ana' }),
                ],
                completed: [done('A-4', { assignee: 'Ana' })],
            }),
        )
        await mountInsights()
        await openLens('mine')
        expect(tile('Assigned to me')).toBe('2')
        expect(tile('Completed')).toBe('1')
    })

    it('counts my work due today among the next 7 days (DEV-1467)', async () => {
        api.insights.mockResolvedValue(
            answer({
                open: [
                    open('A-1', { assignee: 'ana' }, 'today'),
                    open('A-2', { assignee: 'ana' }, 'soon'),
                    open('A-3', { assignee: 'ana' }, 'overdue'),
                    open('A-4', { assignee: 'ana' }, 'later'),
                ],
            }),
        )
        await mountInsights()
        await openLens('mine')
        expect(tile('Due in the next 7 days')).toBe('2')
        expect(caption('Due in the next 7 days')).toBe('From today')
        expect(tile('Overdue')).toBe('1')
    })

    it("counts today in Planning's next 7 days, as My Work does, and drills down to due_within=7 (DEV-1474)", async () => {
        api.insights.mockResolvedValue(
            answer({
                open: [
                    open('A-1', {}, 'today'),
                    open('A-2', {}, 'soon'),
                    open('A-3', {}, 'overdue'),
                    open('A-4', {}, 'later'),
                ],
            }),
        )
        await mountInsights()
        await openLens('planning')
        expect(tile('Due in the next 7 days')).toBe('2')
        expect(caption('Due in the next 7 days')).toBe('From today, open work')
        const dueTile = wrapper!
            .findAll('.stat-tile')
            .find((el) => el.find('.stat-tile__label').text() === 'Due in the next 7 days')!
        await dueTile.trigger('click')
        const query = routerPush.mock.calls[routerPush.mock.calls.length - 1]![0].query
        expect(query.due_within).toBe('7')
        expect(query.due).toBeUndefined()
    })

    it('shows no age for an open bug whose creation time is unknown, and lists it last (DEV-1467)', async () => {
        api.insights.mockResolvedValue(
            answer({
                bug_types: ['Bug'],
                open: [
                    open('A-1', { task_type: 'Bug', bug: true, created: null }),
                    open('A-2', { task_type: 'Bug', bug: true, created: Date.parse(iso(-3)) }),
                ],
            }),
        )
        await mountInsights()
        await openLens('quality')
        const rows = cardRows('Oldest open bugs')
        expect(rows.map((row) => row[0]?.slice(0, 3))).toEqual(['A-2', 'A-1'])
        expect(rows[0]![3]).toBe('3d')
        expect(rows[1]![3]).toBe('—')
    })

    it("counts the open bugs the server marks, whatever their type's name (DEV-1875)", async () => {
        api.insights.mockResolvedValue(
            answer({
                bug_types: ['Fehler'],
                open: [
                    open('A-1', { task_type: 'Fehler', bug: true }),
                    open('B-1', { task_type: 'Fehler' }),
                    open('B-2', { task_type: 'Bug' }),
                ],
            }),
        )
        await mountInsights()
        await openLens('quality')
        expect(tile('Open bugs')).toBe('1')
        expect(cardRows('Oldest open bugs')).toHaveLength(1)
        expect(wrapper!.find('.insights-callout').exists()).toBe(false)
    })

    it("opens the open bugs by each project's own bug types, not by type name (DEV-1891)", async () => {
        filterBar.hydration = [{ type: 'Fehler,Bug', has: 'tag' }]
        api.insights.mockResolvedValue(
            answer({
                bug_types: ['Fehler'],
                open: [
                    open('A-1', { task_type: 'Fehler', bug: true, priority: 'High' }),
                    open('B-1', { task_type: 'Fehler' }),
                ],
            }),
        )
        await mountInsights()
        await openLens('quality')
        // The page's own filters stay, since the counts cover only what they match.
        const query = { type: 'Fehler,Bug', has: 'tag,bug,open' }
        const bugTile = wrapper!.findAll('.stat-tile').find((el) => el.text().includes('Open bugs'))!
        await bugTile.trigger('click')
        expect(routerPush).toHaveBeenLastCalledWith({ path: '/', query })

        const card = wrapper!
            .findAll('.chart-card')
            .find((el) => el.find('.chart-card__title').text() === 'Open bugs by priority')!
        await card.get('button').trigger('click')
        expect(routerPush).toHaveBeenLastCalledWith({ path: '/', query: { ...query, priority: 'High' } })
    })

    it('keeps the tag filter of the page when a tag row is clicked (DEV-2197)', async () => {
        filterBar.hydration = [{ tags: 'guide', q: 'login' }]
        api.insights.mockResolvedValue(answer({ open: [open('A-1', { tags: ['guide', "it's c++"] })] }))
        await mountInsights()
        await openLens('planning')
        const clickTag = async (tag: string) => {
            const row = wrapper!
                .findAll('[aria-label="Open tasks per tag"] button')
                .find((el) => el.text().startsWith(tag))
            await row!.trigger('click')
        }
        await clickTag('guide')
        expect(routerPush).toHaveBeenLastCalledWith({
            path: '/',
            query: { tags: 'guide', q: 'login tag:/^guide$/', has: 'open' },
        })
        await clickTag("it's")
        expect(routerPush).toHaveBeenLastCalledWith({
            path: '/',
            query: { tags: 'guide', q: 'login tag:/^it\\x{27}s\\x{20}c\\x{2b}\\x{2b}$/', has: 'open' },
        })
    })

    it("opens open work by each project's own done states, not by status name (DEV-1894)", async () => {
        filterBar.hydration = [{ status: 'Todo,Shipped', has: 'tag', needs: 'effort' }]
        api.insights.mockResolvedValue(
            answer({ open: [open('A-1', { status: 'Shipped' }), open('A-2', { status: 'Todo', assignee: 'ann' })] }),
        )
        await mountInsights()
        const page = { status: 'Todo,Shipped', has: 'tag,open', needs: 'effort' }
        const clickTile = async (label: string) => {
            const found = wrapper!.findAll('.stat-tile').find((el) => el.text().startsWith(label))!
            await found.trigger('click')
        }

        // The page's own status, has and needs stay beside has:open.
        await clickTile('Open')
        expect(routerPush).toHaveBeenLastCalledWith({ path: '/', query: page })

        // A clicked status bar wins over the page's statuses.
        const bar = wrapper!.findAll('.bar-list__item').find((el) => el.text().startsWith('Shipped'))!
        await (bar.element.matches('button') ? bar : bar.get('button')).trigger('click')
        expect(routerPush).toHaveBeenLastCalledWith({ path: '/', query: { ...page, status: 'Shipped' } })

        await openLens('planning')
        await clickTile('No due date')
        expect(routerPush).toHaveBeenLastCalledWith({ path: '/', query: { ...page, needs: 'effort,due' } })

        await openLens('delivery')
        await clickTile('Waiting')
        expect(routerPush).toHaveBeenLastCalledWith({ path: '/', query: { ...page, has: 'tag,on_hold,open' } })
    })

    it('opens the whole tag of a row, not tags that contain it (DEV-2190)', async () => {
        api.insights.mockResolvedValue(answer({ open: [open('A-1', { tags: ['ui'] })] }))
        await mountInsights()
        const query = { tags: '=ui', has: 'open' }
        await wrapper!.get('[data-testid="insights-open-dimension"]').setValue('tag')
        await wrapper!.get('[aria-label="Open tasks by tag"] button').trigger('click')
        expect(routerPush).toHaveBeenLastCalledWith({ path: '/', query })
        routerPush.mockClear()
        await openLens('planning')
        await wrapper!.get('[aria-label="Open tasks per tag"] button').trigger('click')
        expect(routerPush).toHaveBeenLastCalledWith({ path: '/', query })
    })

    it('names the setting when no task is a bug (DEV-1875)', async () => {
        api.insights.mockResolvedValue(answer({ open: [open('A-1', { task_type: 'Bug' })] }))
        await mountInsights()
        await openLens('quality')
        expect(tile('Open bugs')).toBe('0')
        expect(wrapper!.find('.insights-callout').text()).toContain('issue.bug_types')
    })

    it('leaves waiting work out of the time to clear open work (DEV-1467)', async () => {
        // 4 completed in 30 days: about 0.93 per week; 2 open tasks that aren't waiting take ~2 weeks.
        api.insights.mockResolvedValue(
            answer({
                open: [
                    open('A-1'),
                    open('A-2'),
                    ...['A-3', 'A-4', 'A-5', 'A-6'].map((id) => open(id, { status: 'Blocked', waiting: true })),
                ],
                current: stats({ completed: 4 }),
            }),
        )
        await mountInsights()
        await openLens('planning')
        expect(tile('Time to clear open work')).toBe('~2 weeks')
        expect(caption('Time to clear open work')).toContain('4 waiting left out')
    })

    it('shows how long waiting work waits, and flow efficiency (DEV-1467)', async () => {
        api.insights.mockResolvedValue(
            answer({
                open: [
                    open('A-1', { status: 'Blocked', waiting: true, waiting_since: Date.parse(iso(-2)) }),
                    open('A-2', {
                        status: 'HelpNeeded',
                        waiting: true,
                        waiting_since: Date.parse(iso(-6)),
                        assignee: 'mallox',
                    }),
                    open('A-3', { status: 'Blocked', waiting: true, waiting_since: Date.parse(iso(-4)) }),
                ],
                current: stats({ completed: 2, flow_efficiency: 0.25 }),
                previous_stats: stats({ flow_efficiency: 0.2 }),
            }),
        )
        await mountInsights()
        await openLens('delivery')
        expect(tile('Waiting')).toBe('3')
        expect(caption('Waiting')).toBe('Median wait 4d')
        expect(cardRows('Longest waiting').map((row) => row.slice(1))).toEqual([
            ['HelpNeeded', 'mallox', '6d'],
            ['Blocked', '—', '4d'],
            ['Blocked', '—', '2d'],
        ])
        expect(tile('Flow efficiency')).toBe('25%')
        const flowTile = wrapper!.findAll('.stat-tile').find((el) => el.text().startsWith('Flow efficiency'))!
        expect(flowTile.find('.stat-tile__delta').text()).toContain('Up 5 points from 20%')
    })

    it("shows net flow, and the reopen and won't-do rates of closed work (DEV-1467)", async () => {
        api.insights.mockResolvedValue(
            answer({
                current: stats({ created: 7, completed: 4, wont_do: 1, reopened: 1 }),
                series: {
                    created: [5, 2],
                    completed: [1, 3],
                    bugs_reported: [0, 0],
                    bugs_fixed: [0, 0],
                    open: [0, 0],
                    open_bugs: [0, 0],
                },
            }),
        )
        await mountInsights()
        expect(tile('Net flow')).toBe('+3')
        expect(caption('Net flow')).toBe('Open work grows')
        expect(caption("Won't do")).toBe('20% of closed tasks')
        const card = wrapper!.findAll('.chart-card').find((el) => el.text().includes('Created vs completed'))!
        await card
            .findAll('.chart-card__view')
            .find((button) => button.text() === 'Table')!
            .trigger('click')
        expect(card.findAll('thead th').map((th) => th.text())).toEqual(['', 'Created', 'Completed', 'Net flow'])
        expect(card.findAll('tbody tr').map((row) => row.findAll('td').map((td) => td.text()))).toEqual([
            ['5', '1', '4'],
            ['2', '3', '-1'],
        ])
        await openLens('quality')
        expect(tile('Reopen rate')).toBe('20%')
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
        const slow = deferred<InsightsResponse>()
        api.insights.mockReturnValue(slow.promise)
        const { default: ProjectInsights } = await import('../pages/ProjectInsights.vue')
        wrapper = mount(ProjectInsights, { global: { stubs: { FilterBar: FilterBarStub, RouterLink: true } } })
        await flushPromises()
        // The URL got the view on mount; the user navigates elsewhere while the first load is still running.
        routerReplace.mockClear()
        routeState.path = '/sprints'
        slow.resolve(answer({ total: 1, open: [open('A-1')] }))
        await flushPromises()
        expect(routerReplace).not.toHaveBeenCalled()
        expect(routerPush).not.toHaveBeenCalled()

        // Same after unmounting mid-load.
        wrapper.unmount()
        wrapper = undefined
        routeState.path = '/insights'
        const late = deferred<InsightsResponse>()
        api.insights.mockReturnValue(late.promise)
        const second = mount(ProjectInsights, { global: { stubs: { FilterBar: FilterBarStub, RouterLink: true } } })
        await flushPromises()
        second.unmount()
        routerReplace.mockClear()
        late.resolve(answer())
        await flushPromises()
        expect(routerReplace).not.toHaveBeenCalled()
    })

    it('offers a retry when the first load fails', async () => {
        api.insights.mockRejectedValueOnce(new Error('boom'))
        await mountInsights()
        const retry = wrapper!.findAll('button').find((button) => button.text() === 'Retry')
        expect(retry).toBeTruthy()
        api.insights.mockResolvedValue(answer({ total: 1, open: [open('A-1')] }))
        await retry!.trigger('click')
        await flushPromises()
        expect(tile('Open')).toBe('1')
        expect(wrapper!.find('[role="alert"]').exists()).toBe(false)
    })

    it('keeps the last numbers and shows the error with Retry when a reload fails', async () => {
        api.insights.mockResolvedValue(answer({ total: 2, open: [open('A-1'), open('A-2')] }))
        await mountInsights()
        api.insights.mockRejectedValueOnce(new Error('offline'))
        await wrapper!.get('[title="Refresh insights"]').trigger('click')
        await flushPromises()
        expect(api.insights).toHaveBeenCalledTimes(2)
        expect(wrapper!.get('[role="alert"]').text()).toContain('offline')
        expect(tile('Open')).toBe('2')
    })

    it('reloads on task events at most once every 2 s, and on a reconnect', async () => {
        vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] })
        vi.setSystemTime(NOW)
        await mountInsights()
        expect(api.insights).toHaveBeenCalledTimes(1)
        sse.handlers.get('task_updated')?.()
        sse.handlers.get('task_created')?.()
        sse.handlers.get('task_deleted')?.()
        await vi.advanceTimersByTimeAsync(1_999)
        expect(api.insights).toHaveBeenCalledTimes(1)
        await vi.advanceTimersByTimeAsync(1)
        await flushPromises()
        expect(api.insights).toHaveBeenCalledTimes(2)
        sse.handlers.get('task_updated')?.()
        await vi.advanceTimersByTimeAsync(2_000)
        await flushPromises()
        expect(api.insights).toHaveBeenCalledTimes(3)
        // A reconnect may have missed events: reload, still throttled.
        sse.onReconnect?.()
        await vi.advanceTimersByTimeAsync(2_000)
        await flushPromises()
        expect(api.insights).toHaveBeenCalledTimes(4)
    })

    it('offers every tag, person and field value the tasks use as filter choices, not only the open ones', async () => {
        api.taskValues.mockResolvedValue({
            people: ['ben', 'ana'],
            tags: ['ui'],
            custom_fields: { area: ['web', 'api'] },
        })
        await mountInsights()
        const bar = wrapper!.findComponent({ name: 'FilterBar' })
        expect(bar.props('tagOptions')).toEqual(['ui'])
        expect(bar.props('assigneeOptions')).toEqual(['ana', 'ben'])
        expect(bar.props('customFieldValues')).toEqual({ area: ['api', 'web'] })
    })

    it('keeps a custom date range in the URL and asks the server for it', async () => {
        await mountInsights()
        await wrapper!.get('[data-testid="insights-period"]').setValue('custom')
        await flushPromises()
        api.insights.mockResolvedValue(
            answer({ total: 2, current: stats({ completed: 1 }), previous_stats: stats({ completed: 0 }) }),
        )
        await wrapper!.get('[data-testid="insights-from"]').setValue('2025-11-01')
        await wrapper!.get('[data-testid="insights-from"]').trigger('change')
        await wrapper!.get('[data-testid="insights-to"]').setValue('2025-12-31')
        await wrapper!.get('[data-testid="insights-to"]').trigger('change')
        await flushPromises()
        expect(routerReplace).toHaveBeenLastCalledWith({
            path: '/insights',
            query: { view: 'overview', period: 'custom', from: '2025-11-01', to: '2025-12-31' },
        })
        expect(api.insights).toHaveBeenLastCalledWith(expect.objectContaining({ from: '2025-11-01', to: '2025-12-31' }))
        expect(api.insights.mock.lastCall![0].period).toBeUndefined()
        expect(tile('Completed')).toBe('1')
        expect(wrapper!.text()).toContain('Up 1 vs previous period')
    })

    it('splits throughput by type into stacked series with an Other group', async () => {
        const types = ['Feature', 'Bug', 'Chore', 'Spike', 'Docs']
        api.insights.mockResolvedValue(
            answer({
                total: types.length,
                current: stats({ completed: types.length }),
                completed_by: {
                    task_type: types.map((key) => ({ key, count: 1, series: [0, 1], cycle_p50: null })),
                    priority: [],
                    assignee: [],
                    project: [],
                    closer: [],
                },
            }),
        )
        await mountInsights()
        await openLens('delivery')
        await wrapper!.get('[data-testid="insights-throughput-split"]').setValue('type')
        await flushPromises()
        const legend = wrapper!.findAll('.column-chart__legend li').map((li) => li.text())
        expect(legend).toHaveLength(4)
        expect(legend[3]).toBe('Other')
    })

    it('shows agent cost, rates and review → fix rounds per done ticket in the Agents view (DEV-1293)', async () => {
        api.insights.mockResolvedValue(answer({ total: 2, completed: [done('A-1'), done('A-2')] }))
        const totals = usage({
            jobs: 4,
            failed: 1,
            completed: 3,
            tickets: 2,
            agent_jobs: 4,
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
        api.insights.mockResolvedValue(answer({ total: 1, completed: [done('A-5')] }))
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

    it('shows coverage, reported cost and cost by model and round in the Agents view (DEV-1465)', async () => {
        api.insights.mockResolvedValue(answer({ total: 0 }))
        // Five jobs: one merge ran no agent; of the four that ran, one reported tokens and a cost, none had a price.
        const totals = usage({
            jobs: 5,
            merge_jobs: 1,
            agent_jobs: 4,
            metered_jobs: 1,
            reported_cost_jobs: 1,
            cost_usd: 0.4,
        })
        const opus = usage({ jobs: 2, agent_jobs: 2, list_price_cost_usd: 1.5, priced_jobs: 2, metered_jobs: 2 })
        const sol = usage({ jobs: 1, agent_jobs: 1, reported_cost_jobs: 1, cost_usd: 0.4 })
        api.agentUsage.mockImplementation(async ({ group }: { group: string }) => {
            if (group === 'provider') {
                return {
                    group,
                    split: 'model',
                    totals,
                    rows: [
                        { key: 'codex', split: 'gpt-6.2-sol', ...sol },
                        { key: 'claude', split: 'opus', ...opus },
                    ],
                }
            }
            if (group === 'kind')
                return {
                    group,
                    totals,
                    rows: [
                        { key: 'review', ...sol },
                        { key: 'fix', ...opus },
                    ],
                }
            return { group, totals, rows: group === 'day' ? [{ key: '2026-01-03', ...totals }] : [] }
        })
        await mountInsights()
        await openLens('agents')
        expect(api.agentUsage).toHaveBeenCalledWith(expect.objectContaining({ group: 'provider', split: 'model' }))
        expect(api.agentUsage).toHaveBeenCalledWith(expect.objectContaining({ group: 'kind' }))
        expect(tile('Cost')).toBe('—')
        expect(tile('Reported cost')).toBe('$0.40')
        const stats = wrapper!.get('[data-testid="insights-agents-stats"]').text()
        expect(stats).toContain('0 of 4 agent jobs (0%) priced')
        expect(stats).toContain('1 of 4 agent jobs (25%) reported tokens')
        expect(stats).toContain('1 job ran no agent')

        const models = wrapper!
            .get('[data-testid="insights-agents-cost-by-model"]')
            .findAll('tbody tr')
            .map((tr) => tr.text())
        expect(models[0]).toContain('opus')
        expect(models[0]).toContain('claude')
        expect(models[0]).toContain('$1.50')
        expect(models[1]).toContain('gpt-6.2-sol')
        expect(models[1]).toContain('$0.40')
        const rounds = wrapper!
            .get('[data-testid="insights-agents-cost-by-round"]')
            .findAll('tbody tr')
            .map((tr) => tr.text())
        expect(rounds[0]).toContain('Fix')
        expect(rounds[1]).toContain('Review')
    })
})
