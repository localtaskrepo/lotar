import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { computed, ref } from 'vue'

const routeState: { query: Record<string, any> } = { query: {} }
const routerPushMock = vi.fn(async () => {})
const routerReplaceMock = vi.fn(async () => {})

const projectsStore = {
    refresh: vi.fn(async () => {}),
}

const _tasksItems = ref<any[]>([])
const _orderIndex = ref<Map<string, number>>(new Map())
const _status = ref('idle' as string)
const _error = ref(null as string | null)
const _hasSnapshot = ref(false)

// DEV-1363: the page asks the store for one window of rows; the fake server
// answers it from the full list in its order.
const _window = ref<{ offset: number; limit: number } | null>(null)
const _windowRows = computed(() => {
    const ranks = _orderIndex.value
    const all = ranks.size
        ? [..._tasksItems.value].sort(
              (a: any, b: any) =>
                  (ranks.get(a.id) ?? Number.MAX_SAFE_INTEGER) - (ranks.get(b.id) ?? Number.MAX_SAFE_INTEGER),
          )
        : _tasksItems.value
    const window = _window.value
    return window ? all.slice(window.offset, window.offset + window.limit) : all
})

function windowSlice(window: { offset: number; limit: number }): any[] {
    return _tasksItems.value.slice(window.offset, window.offset + window.limit)
}
const _windowHandles = new Map<string, any>()

const tasksQueryHandle = {
    key: 'tasks-test',
    hasSnapshot: _hasSnapshot,
    ids: computed(() => _windowRows.value.map((t: any) => t.id)),
    ranks: _orderIndex,
    total: computed(() => _tasksItems.value.length),
    status: _status,
    error: _error,
    lastSyncAt: ref(1),
    tasks: computed(() => _windowRows.value),
    refresh: vi.fn(async () => {
        _hasSnapshot.value = true
    }),
    retain: vi.fn(),
    release: vi.fn(),
}

const tasksStore = {
    // Like the real store, each window is its own query with its own rows.
    getQuery: vi.fn((_filter?: unknown, opts?: { window?: { offset: number; limit: number } }) => {
        const window = opts?.window
        _window.value = window ?? null
        if (!window) return tasksQueryHandle
        const key = `tasks-test#${window.offset}+${window.limit}`
        let handle = _windowHandles.get(key)
        if (!handle) {
            const rows = computed(() => windowSlice(window))
            handle = { ...tasksQueryHandle, key, ids: computed(() => rows.value.map((t: any) => t.id)), tasks: rows }
            _windowHandles.set(key, handle)
        }
        return handle
    }),
    upsert: vi.fn(),
    remove: vi.fn(async () => ({ deleted: true, hard: false, warnings: new Array<string>() })),
}

const sprintsStore = {
    sprints: ref<any[]>([]),
    active: ref<any[]>([]),
    refresh: vi.fn(async () => {}),
    loading: ref(false),
}

const configStore = {
    statuses: ref<string[]>(['open', 'done']),
    priorities: ref<string[]>(['low', 'med', 'high']),
    types: ref<string[]>(['task']),
    customFields: ref<string[]>([]),
    offeredCustomFields: ref<string[]>([]),
    refresh: vi.fn(async () => {}),
}

vi.mock('vue-router', () => ({
    onBeforeRouteLeave: vi.fn(),
    useRoute: () => routeState,
    useRouter: () => ({
        currentRoute: ref({ path: '/' }),
        push: routerPushMock,
        replace: routerReplaceMock,
    }),
}))

vi.mock('../api/client', () => ({
    api: {
        updateTask: vi.fn(async () => ({})),
        setStatus: vi.fn(async () => ({})),
        deleteTask: vi.fn(async () => ({})),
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
        props: ['variant', 'iconOnly', 'disabled', 'type', 'title'],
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

vi.mock('../components/ReloadButton.vue', () => ({
    default: {
        props: ['disabled', 'loading', 'label', 'title'],
        emits: ['click'],
        template: '<button type="button" class="reload" @click="$emit(\'click\')">Reload</button>',
    },
}))

vi.mock('../components/SmartListChips.vue', () => ({
    default: {
        props: ['statuses', 'priorities', 'value'],
        emits: ['update:value', 'preset'],
        template: '<div class="chips" />',
    },
}))

vi.mock('../components/FilterBar.vue', () => ({
    default: {
        props: ['statuses', 'priorities', 'types', 'value', 'storageKey'],
        emits: ['update:value'],
        template: '<div class="filter-bar" />',
    },
}))

vi.mock('../components/TaskTable.vue', () => ({
    default: {
        props: ['tasks'],
        template: '<div class="task-table" :data-count="(tasks || []).length" />',
    },
}))

vi.mock('../composables/useProjects', () => ({
    useProjects: () => projectsStore,
}))

vi.mock('../composables/useTaskStore', () => ({
    useTaskStore: () => tasksStore,
}))

vi.mock('../composables/useSprints', () => ({
    useSprints: () => ({
        sprints: sprintsStore.sprints,
        active: sprintsStore.active,
        refresh: sprintsStore.refresh,
        loading: sprintsStore.loading,
    }),
    useSprintFilterOptions: (sprints: any) => ({
        value: (sprints?.value || []).map((s: any) => ({ id: s.id, label: s.display_name || `Sprint ${s.id}` })),
    }),
}))

vi.mock('../composables/useConfig', () => ({
    useConfig: () => ({
        versionFields: ref<string[]>([]),
        scope: ref(''),
        tags: ref<string[]>([]),
        members: ref<string[]>([]),
        statuses: configStore.statuses,
        priorities: configStore.priorities,
        types: configStore.types,
        customFields: configStore.customFields,
        offeredCustomFields: configStore.customFields,
        refresh: configStore.refresh,
    }),
}))

vi.mock('../composables/useActivity', () => ({
    useActivity: () => ({
        add: vi.fn(),
        markTaskTouch: vi.fn(),
        removeTaskTouch: vi.fn(),
        touches: ref({}),
    }),
}))

vi.mock('../composables/useSse', () => ({
    useSse: () => ({
        es: {} as any,
        on: vi.fn(),
        off: vi.fn(),
        close: vi.fn(),
    }),
}))

vi.mock('../composables/useTaskPanelController', () => ({
    useTaskPanelController: () => ({ openTaskPanel: vi.fn() }),
}))

import TasksList from '../pages/TasksList.vue'

function baseTask(overrides: Partial<any>) {
    return {
        id: 'PRJ-1',
        title: 'Task',
        status: 'open',
        priority: 'med',
        task_type: 'task',
        assignee: 'alice',
        reporter: null,
        effort: null,
        due_date: null,
        created: '2026-01-09T10:00:00Z',
        modified: '2026-01-09T11:00:00Z',
        tags: [],
        relationships: {},
        comments: [],
        custom_fields: {},
        sprints: [],
        references: [],
        history: [],
        ...overrides,
    }
}

describe('TasksList counts', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-09T12:00:00'))

        routeState.query = {}
        _tasksItems.value = []
        _status.value = 'idle'
        _hasSnapshot.value = false
        tasksQueryHandle.refresh.mockClear()
        tasksStore.getQuery.mockClear()
        _windowHandles.clear()

        routerPushMock.mockClear()
        routerReplaceMock.mockClear()
        projectsStore.refresh.mockClear()
        sprintsStore.refresh.mockClear()
        configStore.refresh.mockClear()
    })

    afterEach(() => {
        vi.useRealTimers()
    })

    it('shows total count for the current server-filtered result set', async () => {
        routeState.query = { due: 'today' }
        _tasksItems.value = [baseTask({ id: 'PRJ-1', due_date: '2026-01-09' })]

        const wrapper = mount(TasksList, {
            global: {
                stubs: {
                    Teleport: true,
                },
            },
        })

        await flushPromises()
        vi.runAllTimers()
        await flushPromises()

        expect(wrapper.find('h1').text()).toContain('(1)')
        wrapper.unmount()
    })

    it('preserves pagination selection but clears query changes and rejects old rows during loading', async () => {
        _tasksItems.value = [baseTask({ id: 'A-1' }), baseTask({ id: 'B-1' })]
        const wrapper = mount(TasksList, { global: { stubs: { Teleport: true } } })
        await flushPromises()
        await vi.runAllTimersAsync()
        const vm = wrapper.vm as any
        vm.setSelectedIds(['A-1'])
        expect(vm.selectedIds).toEqual(['A-1'])
        vm.pageOffset = 1
        await flushPromises()
        expect(vm.selectedIds).toEqual(['A-1'])
        vm.bulkActions.handleBulkAction('delete')
        expect(vm.deletion.deleteDialogIds.value).toEqual(['A-1'])
        vm.filter = { project: 'B' }
        expect(vm.selectedIds).toEqual([])
        expect(vm.deletion.deleteDialogOpen.value).toBe(false)
        vm.setSelectedIds(['A-1'])
        vm.bulkActions.handleBulkAction('delete')
        expect(vm.selectedIds).toEqual([])
        expect(vm.deletion.deleteDialogIds.value).toEqual([])
        await vi.runAllTimersAsync()
        await flushPromises()
        vm.setSelectedIds(['B-1'])
        vm.bulkActions.handleBulkAction('delete')
        expect(vm.deletion.deleteDialogIds.value).toEqual(['B-1'])
        vm.filter = { project: 'B', status: 'done' }
        expect(vm.selectedIds).toEqual([])
        expect(vm.deletion.deleteDialogOpen.value).toBe(false)
        wrapper.unmount()
    })

    it('serializes in-flight hydrations and never enables selection for an obsolete query', async () => {
        const wrapper = mount(TasksList, { global: { stubs: { Teleport: true } } })
        await flushPromises()
        await vi.runAllTimersAsync()
        const vm = wrapper.vm as any
        let finishA!: () => void
        let finishB!: () => void
        tasksQueryHandle.refresh.mockImplementationOnce(
            () =>
                new Promise<void>((resolve) => {
                    finishA = () => {
                        _tasksItems.value = [baseTask({ id: 'A-1' })]
                        _hasSnapshot.value = true
                        resolve()
                    }
                }),
        )
        tasksQueryHandle.refresh.mockImplementationOnce(
            () =>
                new Promise<void>((resolve) => {
                    finishB = () => {
                        _tasksItems.value = [baseTask({ id: 'B-1' })]
                        _hasSnapshot.value = true
                        resolve()
                    }
                }),
        )
        vm.filter = { project: 'A' }
        await vi.advanceTimersByTimeAsync(150)
        vm.filter = { project: 'B' }
        await vi.advanceTimersByTimeAsync(150)
        expect(finishB).toBeUndefined()
        finishA()
        await flushPromises()
        vm.setSelectedIds(['A-1'])
        expect(vm.selectedIds).toEqual([])
        expect(vm.selectionReady).toBe(false)
        finishB()
        await flushPromises()
        vm.setSelectedIds(['B-1'])
        expect(vm.selectedIds).toEqual(['B-1'])
        wrapper.unmount()
    })

    it('pages through the shared footer pager and syncs the URL offset', async () => {
        _tasksItems.value = Array.from({ length: 120 }, (_, idx) => baseTask({ id: `PRJ-${idx + 1}` }))
        const wrapper = mount(TasksList, {
            global: {
                stubs: {
                    Teleport: true,
                },
            },
        })

        await flushPromises()
        vi.runAllTimers()
        await flushPromises()

        const pager = wrapper.find('nav[aria-label="Task list pagination"]')
        expect(pager.exists()).toBe(true)
        expect(wrapper.find('h1').text()).toContain('(1–50 / 120)')

        const vm = wrapper.vm as any
        // DEV-1363: the page asks the server for its rows only.
        expect(tasksStore.getQuery).toHaveBeenLastCalledWith(expect.anything(), { window: { offset: 0, limit: 50 } })
        vm.setSelectedIds(['PRJ-1'])

        await pager.find('button[aria-label="Page 2"]').trigger('click')
        await flushPromises()

        expect(tasksStore.getQuery).toHaveBeenLastCalledWith(expect.anything(), { window: { offset: 50, limit: 50 } })
        // Bulk actions act on the shown page: page 1's selection stays behind.
        expect(vm.selectedIds).toEqual([])
        vm.setSelectedIds(['PRJ-1', 'PRJ-51'])
        expect(vm.selectedIds).toEqual(['PRJ-51'])
        expect(vm.scopedSelection).toEqual(['PRJ-51'])
        expect(vm.pageOffset).toBe(50)
        expect(vm.shownTasks).toHaveLength(50)
        expect(vm.shownTasks[0].id).toBe('PRJ-51')
        expect(wrapper.find('h1').text()).toContain('(51–100 / 120)')
        expect(routerPushMock).toHaveBeenLastCalledWith(
            expect.objectContaining({
                query: expect.objectContaining({ offset: '50' }),
            }),
        )

        // A single page renders no pager at all.
        _tasksItems.value = _tasksItems.value.slice(0, 50)
        await flushPromises()
        vi.runAllTimers()
        await flushPromises()
        expect(wrapper.find('nav[aria-label="Task list pagination"]').exists()).toBe(false)
        wrapper.unmount()
    })

    it('labels a new page only with its own rows while config still loads', async () => {
        _tasksItems.value = Array.from({ length: 51 }, (_, idx) => baseTask({ id: `PRJ-${idx + 1}` }))
        const wrapper = mount(TasksList, { global: { stubs: { Teleport: true } } })
        await flushPromises()
        await vi.runAllTimersAsync()
        const vm = wrapper.vm as any
        expect(vm.shownTasks[0].id).toBe('PRJ-1')

        let finishConfig!: () => void
        configStore.refresh.mockImplementationOnce(
            () =>
                new Promise<void>((resolve) => {
                    finishConfig = resolve
                }),
        )
        const pending = vm.goToPage(2)
        await flushPromises()
        // DEV-1363: page 1's rows never show under page 2's range.
        expect(vm.pageOffset).toBe(50)
        expect(vm.shownTasks.map((task: any) => task.id)).toEqual(['PRJ-51'])
        finishConfig()
        await pending
        expect(wrapper.find('h1').text()).toContain('(51–51 / 51)')
        wrapper.unmount()
    })

    it('moves to the last page when a live update empties the shown one', async () => {
        _tasksItems.value = Array.from({ length: 51 }, (_, idx) => baseTask({ id: `PRJ-${idx + 1}` }))
        routeState.query = { offset: '50' }
        const wrapper = mount(TasksList, { global: { stubs: { Teleport: true } } })
        await flushPromises()
        await vi.runAllTimersAsync()
        const vm = wrapper.vm as any
        expect(vm.pageOffset).toBe(50)
        routerReplaceMock.mockClear()

        // Another session deletes the only row on page 2.
        _tasksItems.value = _tasksItems.value.slice(0, 50)
        await flushPromises()
        await vi.runAllTimersAsync()
        expect(vm.pageOffset).toBe(0)
        expect(tasksStore.getQuery).toHaveBeenLastCalledWith(expect.anything(), { window: { offset: 0, limit: 50 } })
        expect(routerReplaceMock).toHaveBeenLastCalledWith(
            expect.objectContaining({ query: expect.not.objectContaining({ offset: expect.anything() }) }),
        )
        expect(wrapper.find('h1').text()).toContain('Tasks (50)')

        // No rows left at all: page 1, not an offset past an empty list.
        await vm.goToPage(1)
        _tasksItems.value = []
        await flushPromises()
        await vi.runAllTimersAsync()
        expect(vm.pageOffset).toBe(0)
        wrapper.unmount()
    })

    it('loads the last page for a URL offset too large for a plain number', async () => {
        _tasksItems.value = Array.from({ length: 51 }, (_, idx) => baseTask({ id: `PRJ-${idx + 1}` }))
        routeState.query = { offset: '999999999999999999999999' }
        const wrapper = mount(TasksList, { global: { stubs: { Teleport: true } } })
        await flushPromises()
        await vi.runAllTimersAsync()
        const vm = wrapper.vm as any
        // The request never carries `1e+24`; the clamp lands on the last page.
        expect(tasksStore.getQuery).toHaveBeenCalledWith(expect.anything(), {
            window: { offset: Number.MAX_SAFE_INTEGER, limit: 50 },
        })
        expect(vm.pageOffset).toBe(50)
        expect(tasksStore.getQuery).toHaveBeenLastCalledWith(expect.anything(), { window: { offset: 50, limit: 50 } })
        wrapper.unmount()
    })

    it('deletes only the captured selection even if the project changes during the request', async () => {
        _tasksItems.value = [baseTask({ id: 'A-1' }), baseTask({ id: 'A-2' }), baseTask({ id: 'B-1' })]
        const wrapper = mount(TasksList, { global: { stubs: { Teleport: true } } })
        await flushPromises()
        await vi.runAllTimersAsync()
        const vm = wrapper.vm as any
        vm.setSelectedIds(['A-1', 'A-2'])
        vm.bulkActions.handleBulkAction('delete')
        let finish!: () => void
        tasksStore.remove.mockClear()
        tasksStore.remove.mockImplementationOnce(
            () =>
                new Promise((resolve) => {
                    finish = () => resolve({ deleted: true, hard: false, warnings: [] })
                }),
        )
        const pending = vm.deletion.submitDeleteDialog()
        vm.filter = { project: 'B' }
        finish()
        await pending
        // DEV-92: soft delete with the deletion-scope project captured per id.
        expect(tasksStore.remove.mock.calls).toEqual([
            ['A-1', { project: 'A', hard: false }],
            ['A-2', { project: 'A', hard: false }],
        ])
        expect(vm.selectedIds).toEqual([])
        wrapper.unmount()
    })
})
