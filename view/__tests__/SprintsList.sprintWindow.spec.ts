import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'

const routeState = vi.hoisted(() => ({ query: {} as Record<string, any>, hash: '' }))
const sprintsState = vi.hoisted(() => ({
    sprintsRef: null as null | { value: any[] },
}))

vi.mock('vue-router', () => ({
    onBeforeRouteLeave: vi.fn(),
    useRoute: () => routeState,
    useRouter: () => ({
        push: vi.fn(),
        replace: vi.fn(),
    }),
}))

vi.mock('../composables/useSse', () => ({
    useSse: () => ({ on: vi.fn(), off: vi.fn(), close: vi.fn() }),
}))

vi.mock('../api/client', () => ({
    api: {
        getBacklogOrder: vi.fn(async (): Promise<import('../api/types').TaskOrderResponse> => ({
            status: 'ok',
            tasks: [],
            changed: false,
        })),
        reorderTasks: vi.fn(async (): Promise<import('../api/types').TaskOrderResponse> => ({
            status: 'ok',
            tasks: [],
            changed: false,
        })),
        listTasks: vi.fn(),
        showConfig: vi.fn(async () => ({})),
    },
}))

vi.mock('../components/toast', () => ({
    showToast: vi.fn(),
}))

vi.mock('../components/IconGlyph.vue', () => ({
    default: { template: '<span class="icon" />' },
}))

vi.mock('../components/UiButton.vue', () => ({
    default: {
        emits: ['click'],
        template: '<button type="button" class="btn" @click="$emit(\'click\', $event)"><slot /></button>',
    },
}))

vi.mock('../components/UiCard.vue', () => ({
    default: { template: '<div class="card"><slot /></div>' },
}))

vi.mock('../components/UiLoader.vue', () => ({
    default: { template: '<div class="loader" />' },
}))

vi.mock('../components/UiEmptyState.vue', () => ({
    default: { template: '<div class="empty" />' },
}))

vi.mock('../components/UiSelect.vue', () => ({
    default: {
        props: ['modelValue'],
        emits: ['update:modelValue'],
        template:
            '<select class="select" @change="$emit(\'update:modelValue\', $event.target && $event.target.value)"><slot /></select>',
    },
}))

vi.mock('../components/UiInput.vue', () => ({
    default: {
        props: ['modelValue'],
        emits: ['update:modelValue'],
        template:
            '<input class="input" :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />',
    },
}))

vi.mock('../components/ReloadButton.vue', () => ({
    default: { template: '<button type="button" class="reload"><slot /></button>' },
}))

vi.mock('../components/SmartListChips.vue', () => ({
    default: { template: '<div class="chips" />' },
}))

vi.mock('../components/FilterBar.vue', () => ({
    default: {
        emits: ['update:value'],
        template: '<div class="filter-bar" />',
    },
}))

vi.mock('../components/ColumnsMenu.vue', () => ({
    default: {
        props: ['open', 'options', 'isVisible', 'setVisible', 'label'],
        emits: ['update:open', 'reset'],
        template:
            '<div class="columns-menu"><slot name="trigger" :open="open" :toggle="() => $emit(\'update:open\', !open)" /></div>',
    },
}))

vi.mock('../components/analytics/SprintAnalyticsDialog.vue', () => ({
    default: { template: '<div class="analytics" />' },
}))

vi.mock('../composables/useSprints', async () => {
    const vue = await import('vue')
    sprintsState.sprintsRef ??= vue.ref<any[]>([])
    return {
        useSprintFilterOptions: () => vue.ref([]),
        useSprints: () => ({
            sprints: sprintsState.sprintsRef!,
            loading: vue.ref(false),
            refresh: vi.fn(async () => {}),
            missingSprints: vue.ref<any[]>([]),
            hasMissing: vue.ref(false),
        }),
    }
})

const openTaskPanel = vi.fn()
vi.mock('../composables/useTaskPanelController', () => ({
    useTaskPanelController: () => ({
        state: { open: false },
        openTaskPanel,
    }),
}))

vi.mock('../composables/useConfig', () => ({
    useConfig: () => ({
        scope: ref(''),
        tags: ref<string[]>([]),
        members: ref<string[]>([]),
        sprintDefaults: ref<any>({}),
        statuses: ref<string[]>(['open', 'done']),
        priorities: ref<string[]>(['low', 'med', 'high']),
        types: ref<string[]>(['task']),
        customFields: ref<string[]>([]),
        offeredCustomFields: ref<string[]>([]),
        versionFields: ref<string[]>([]),
        refresh: vi.fn(async () => {}),
    }),
}))

vi.mock('../composables/useSprintAnalytics', () => ({
    DEFAULT_VELOCITY_PARAMS: { limit: 4, metric: 'tasks' },
    useSprintAnalytics: () => ({
        getSummary: vi.fn(() => undefined),
        getBurndown: vi.fn(() => undefined),
        getVelocity: vi.fn(() => undefined),
        getSummaryError: vi.fn(() => null),
        getBurndownError: vi.fn(() => null),
        getVelocityError: vi.fn(() => null),
        isSummaryLoading: vi.fn(() => false),
        isBurndownLoading: vi.fn(() => false),
        isVelocityLoading: vi.fn(() => false),
        loadSummary: vi.fn(async () => {}),
        loadBurndown: vi.fn(async () => {}),
        loadVelocity: vi.fn(async () => {}),
        fetchSprintAnalytics: vi.fn(async () => {}),
    }),
}))

vi.mock('../composables/useCopyModifier', () => ({
    useCopyModifier: () => ({
        copyModifierActive: ref(false),
        resolveCopyModifier: vi.fn(() => false),
        resetCopyModifier: vi.fn(),
        bindCopyModifierListeners: vi.fn(),
        unbindCopyModifierListeners: vi.fn(),
    }),
}))

import SprintsList from '../pages/SprintsList.vue'

function makeTask(idNum: number, overrides: Record<string, any> = {}) {
    const padded = String(idNum).padStart(3, '0')
    return {
        id: `PRJ-${padded}`,
        title: `Task ${padded}`,
        status: 'open',
        priority: 'med',
        task_type: 'task',
        reporter: null,
        assignee: null,
        effort: null,
        due_date: null,
        created: '2026-01-01T00:00:00Z',
        modified: '2026-01-01T00:00:00Z',
        tags: [],
        relationships: {},
        comments: [],
        custom_fields: {},
        sprints: [] as number[],
        references: [],
        history: [],
        ...overrides,
    }
}

function makeSprint(id: number, overrides: Record<string, any> = {}) {
    return {
        id,
        label: `Sprint ${id}`,
        display_name: `Sprint ${id}`,
        state: 'active',
        created: '2026-01-01T00:00:00Z',
        modified: '2026-01-01T00:00:00Z',
        tasks: [],
        ...overrides,
    }
}

import { api } from '../api/client'

function setSprintTasks(tasks: any[]) {
    ;(api.listTasks as any).mockResolvedValue({
        status: 'ok',
        count: tasks.length,
        total: tasks.length,
        limit: 1000,
        offset: 0,
        tasks,
    })
}

describe('SprintsList sprint window', () => {
    beforeEach(async () => {
        routeState.query = {}
        routeState.hash = ''
        localStorage.clear()
        localStorage.setItem('lotar.sprints.sort', JSON.stringify({ key: 'id', dir: 'asc' }))
        sprintsState.sprintsRef!.value = []

        const { api } = await import('../api/client')
        ;(api.listTasks as any).mockReset()
        setSprintTasks([])
    })

    it('renders one section per sprint with its assigned tasks', async () => {
        sprintsState.sprintsRef!.value = [makeSprint(1), makeSprint(2)]
        setSprintTasks([makeTask(1, { sprints: [1] }), makeTask(2, { sprints: [1] }), makeTask(3, { sprints: [2] })])

        const wrapper = mount(SprintsList)
        await flushPromises()

        const groups = wrapper.findAll('.sprint-group:not(.backlog-group)')
        expect(groups).toHaveLength(2)
        expect(groups[0]!.text()).toContain('Sprint 1')
        expect(groups[0]!.findAll('tbody tr.task-row')).toHaveLength(2)
        expect(groups[1]!.findAll('tbody tr.task-row')).toHaveLength(1)

        wrapper.unmount()
    })

    it('breaks the sprint and backlog counts and the capacity down on hover (DEV-1609)', async () => {
        sprintsState.sprintsRef!.value = [makeSprint(1, { capacity_points: 4, capacity_hours: 10 })]
        setSprintTasks([
            makeTask(1, { sprints: [1], effort: '3pts' }),
            makeTask(2, { sprints: [1], effort: '2pts', status: 'review' }),
            makeTask(3, { sprints: [1] }),
            makeTask(4),
            makeTask(5),
            makeTask(6, { status: 'review' }),
        ])
        const wrapper = mount(SprintsList)
        await flushPromises()
        vi.mocked(api.listTasks).mockClear()
        const cardParts = () =>
            [...document.querySelectorAll('.ui-hover-card [data-part]')].map((row) => row.textContent)
        const rows = async (button: string) => {
            const count = wrapper.get(button)
            await count.get('.ui-hover').trigger('mouseenter')
            await flushPromises()
            const parts = cardParts()
            document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
            await flushPromises()
            return parts
        }
        expect(wrapper.get('[data-sprint-id="1"] .group-count').text()).toBe('3 tasks')
        expect(await rows('[data-sprint-id="1"] .group-count')).toEqual(['open2', 'review1', 'Total3'])
        expect(await rows('#backlog .group-count')).toEqual(['open2', 'review1', 'Total3'])
        const capacity = wrapper.findAll('.meta-item').find((item) => item.text().startsWith('Capacity'))!
        await capacity.get('.ui-hover').trigger('focusin')
        await flushPromises()
        expect(cardParts()).toEqual(['Estimated5 of 4 pts', 'Estimated0 of 10 h', 'Tasks3', 'Without an estimate1'])
        expect(api.listTasks).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('shows a capped number, not Infinity, for an estimate past the largest number (DEV-1664)', async () => {
        sprintsState.sprintsRef!.value = [makeSprint(1, { capacity_points: 4 })]
        setSprintTasks([
            makeTask(1, { sprints: [1], effort: '1e308pt' }),
            makeTask(2, { sprints: [1], effort: '1e308pt' }),
        ])
        const wrapper = mount(SprintsList)
        await flushPromises()
        const capacity = wrapper.findAll('.meta-item').find((item) => item.text().startsWith('Capacity'))!
        await capacity.get('.ui-hover').trigger('focusin')
        await flushPromises()
        expect(document.querySelector('.ui-hover-card [data-part="effort"]')?.textContent).toBe(
            `Estimated${Number.MAX_VALUE} of 4 pts`,
        )
        wrapper.unmount()
    })

    it('badges tasks that belong to multiple sprints when the preference is enabled', async () => {
        localStorage.setItem('lotar.sprints.highlightMultiSprint', 'true')
        sprintsState.sprintsRef!.value = [makeSprint(1), makeSprint(2)]
        setSprintTasks([makeTask(1, { sprints: [1, 2] }), makeTask(2, { sprints: [1] })])

        const wrapper = mount(SprintsList)
        await flushPromises()

        const badges = wrapper.findAll('.task-title__badge')
        // The multi-sprint task appears in both sprint sections, each row badged.
        expect(badges).toHaveLength(2)
        expect(badges[0]!.text()).toContain('Multi')
        // DEV-115: each sprint table names the OTHER memberships for its row.
        const badgeIn = (sprintId: number) => wrapper.find(`[data-sprint-id="${sprintId}"] .task-title__badge`)
        expect(badgeIn(1).attributes('title')).toBe('Also assigned to Sprint 2')
        expect(badgeIn(2).attributes('title')).toBe('Also assigned to Sprint 1')
        expect(badgeIn(1).attributes('aria-label')).toBe('Also assigned to Sprint 2')

        wrapper.unmount()
    })

    it('gives each row one named button that opens its ticket once (DEV-2080)', async () => {
        const tasks = [
            makeTask(1, { title: 'Alone', sprints: [1] }),
            makeTask(2, { title: 'Twin', sprints: [1] }),
            makeTask(3, { title: 'Twin' }),
            makeTask(4, { title: '' }),
        ]
        const names = ['Alone', 'Twin (PRJ-002)', 'Twin (PRJ-003)', 'Untitled task']
        for (const [columns, opener] of [
            [['id', 'title', 'status'], 'title'],
            [['status', 'id'], 'id'],
            [['tags', 'sprints'], 'tags'],
        ] as const) {
            localStorage.setItem('lotar.sprints.columns', JSON.stringify(columns))
            sprintsState.sprintsRef!.value = [makeSprint(1)]
            setSprintTasks(tasks)
            const wrapper = mount(SprintsList)
            await flushPromises()

            const buttons = wrapper.findAll('tr.task-row button')
            expect(buttons.map((button) => button.attributes('aria-label') ?? button.text())).toEqual(names)
            for (const [index, button] of buttons.entries()) {
                expect(button.element.closest('td')!.className).toContain(`task-cell--${opener}`)
                openTaskPanel.mockClear()
                await button.trigger('click')
                expect(openTaskPanel).toHaveBeenCalledTimes(1)
                expect(openTaskPanel.mock.calls[0]![0]).toMatchObject({ taskId: tasks[index]!.id })
            }
            wrapper.unmount()
        }
    })

    it('renders sprint chips in sprint tables and a placeholder in the backlog (DEV-115)', async () => {
        localStorage.setItem('lotar.sprints.columns', JSON.stringify(['id', 'title', 'sprints']))
        sprintsState.sprintsRef!.value = [makeSprint(1), makeSprint(2)]
        setSprintTasks([makeTask(1, { sprints: [1, 2] }), makeTask(2, { sprints: [] })])

        const wrapper = mount(SprintsList)
        await flushPromises()

        const sprintCell = wrapper.find('[data-sprint-id="1"] tr[data-task-id="PRJ-001"] td.task-cell--sprints')
        expect(sprintCell.findAll('.chip').map((chip) => chip.text())).toEqual(['Sprint 1', 'Sprint 2'])
        const backlogCell = wrapper.find('#backlog tr[data-task-id="PRJ-002"] td.task-cell--sprints')
        expect(backlogCell.find('.chip').exists()).toBe(false)
        expect(backlogCell.text()).toBe('—')
        // Both tables render the same column order through the shared cell.
        const order = (selector: string) =>
            wrapper
                .find(selector)
                .findAll('td')
                .map((td) => td.classes().find((c) => c.startsWith('task-cell--')))
        expect(order('[data-sprint-id="1"] tr.task-row')).toEqual([
            'task-cell--id',
            'task-cell--title',
            'task-cell--sprints',
        ])
        expect(order('#backlog tr.task-row')).toEqual(['task-cell--id', 'task-cell--title', 'task-cell--sprints'])

        wrapper.unmount()
    })

    it('hides complete sprints older than the selected window and reports the hidden count', async () => {
        localStorage.setItem('lotar.sprints.window.v2', '30')
        const old = new Date(Date.now() - 90 * 24 * 60 * 60 * 1000).toISOString()
        sprintsState.sprintsRef!.value = [
            makeSprint(1, { state: 'complete', actual_end: old }),
            makeSprint(2, { state: 'active' }),
        ]
        setSprintTasks([makeTask(1, { sprints: [1] }), makeTask(2, { sprints: [2] })])

        const wrapper = mount(SprintsList)
        await flushPromises()

        const groups = wrapper.findAll('.sprint-group:not(.backlog-group)')
        expect(groups).toHaveLength(1)
        expect(groups[0]!.text()).toContain('Sprint 2')

        const hint = wrapper.find('.hint')
        expect(hint.exists()).toBe(true)
        expect(hint.text()).toContain('1 completed sprint')

        wrapper.unmount()
    })

    it('shows all sprints in the all-time window', async () => {
        localStorage.setItem('lotar.sprints.window.v2', 'all')
        const old = new Date(Date.now() - 400 * 24 * 60 * 60 * 1000).toISOString()
        sprintsState.sprintsRef!.value = [
            makeSprint(1, { state: 'complete', actual_end: old }),
            makeSprint(2, { state: 'active' }),
        ]
        setSprintTasks([makeTask(1, { sprints: [1] }), makeTask(2, { sprints: [2] })])

        const wrapper = mount(SprintsList)
        await flushPromises()

        const groups = wrapper.findAll('.sprint-group:not(.backlog-group)')
        expect(groups).toHaveLength(2)

        wrapper.unmount()
    })

    it('renders unassigned tasks in the backlog group', async () => {
        sprintsState.sprintsRef!.value = [makeSprint(1)]
        setSprintTasks([makeTask(1, { sprints: [1] }), makeTask(2, { sprints: [] })])

        const wrapper = mount(SprintsList)
        await flushPromises()

        const backlog = wrapper.find('.sprint-group.backlog-group')
        expect(backlog.exists()).toBe(true)
        expect(backlog.findAll('tbody tr.task-row')).toHaveLength(1)

        wrapper.unmount()
    })

    it("names every sprint's header buttons after the sprint (DEV-2064)", async () => {
        localStorage.setItem('lotar.sprints.window.v2', 'all')
        sprintsState.sprintsRef!.value = [
            makeSprint(1, { display_name: 'Alpha', actual_start: '2026-01-01T00:00:00Z' }),
            makeSprint(2, { display_name: 'Beta', state: 'pending' }),
            makeSprint(3, { display_name: 'Gamma', state: 'complete', actual_end: new Date().toISOString() }),
        ]
        setSprintTasks([makeTask(1, { sprints: [1] }), makeTask(2, { sprints: [1], status: 'done' })])

        const wrapper = mount(SprintsList)
        await flushPromises()

        const names = (id: number) =>
            wrapper
                .findAll(`[data-sprint-id="${id}"] .group-header button`)
                .map((button) => button.attributes('aria-label') ?? button.text())
        const shared = (name: string) => [
            `Insights for ${name}`,
            `Edit ${name}`,
            `Delete ${name}`,
            `Manual order for ${name}`,
            `Add task to ${name}`,
            `Collapse ${name}`,
        ]
        expect(names(1)).toHaveLength(8)
        expect(new Set(names(1))).toEqual(
            new Set([...shared('Alpha'), 'Complete Alpha', '2 tasks in Alpha, count per status']),
        )
        expect(names(2)).toHaveLength(7)
        expect(new Set(names(2))).toEqual(new Set([...shared('Beta'), 'Start Beta']))
        expect(names(3)).toHaveLength(7)
        expect(new Set(names(3))).toEqual(new Set([...shared('Gamma'), 'Reopen Gamma']))
        for (const button of wrapper.findAll('.sprint-group:not(.backlog-group) .group-actions button')) {
            const label = button.attributes('aria-label')
            if (label) expect(label.startsWith(button.text())).toBe(true)
        }

        wrapper.unmount()
    })
})
