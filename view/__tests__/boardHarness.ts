/**
 * Shared mocks and fixtures of the Board specs (Board.*.spec.ts), split from one
 * 2111-line spec (DEV-1089). Specs import this module before Board.vue (and the
 * mocked modules), so the mocks and their state exist when Board.vue loads.
 */
import { vi } from 'vitest'
import { computed, h, ref, shallowRef } from 'vue'
import type { SprintListItem, TaskDTO } from '../api/types'
import { track } from '../utils/reactivity'

// Board.vue reads the route at mount; tests swap `route.state` for a reactive one.
export const route: { state: { query: Record<string, any> } } = { state: { query: { project: 'ACME' } } }
export const routerPushMock = vi.fn()

export const projectsStore = {
    projects: ref([
        { prefix: 'ACME', name: 'Acme Co' },
        { prefix: 'BETA', name: 'Beta Co' },
    ]),
    status: ref('ready'),
    refresh: vi.fn(async () => {}),
}

export const taskMap = shallowRef(new Map<string, TaskDTO>())
export const taskVersion = shallowRef(0)
export function createBoardHandle(
    key: string,
    status = shallowRef('idle' as string),
    error = shallowRef(null as string | null),
    hasSnapshot = shallowRef(false),
    memberIds: Set<string> | null = null,
) {
    return {
        key,
        hasSnapshot,
        ids: computed(() => Array.from(taskMap.value.keys())),
        ranks: shallowRef(new Map<string, number>()),
        total: computed(() => taskMap.value.size),
        status,
        error,
        lastSyncAt: shallowRef(0),
        tasks: computed(() => {
            track(taskVersion.value)
            const all = Array.from(taskMap.value.values())
            // Optional per-query membership: when set, the handle serves only
            // its member rows, mirroring the server-scoped query contract.
            return memberIds ? all.filter((t) => memberIds.has(t.id)) : all
        }),
        refresh: vi.fn(async () => {
            status.value = 'ready'
            hasSnapshot.value = true
        }),
        retain: vi.fn(),
        release: vi.fn(),
    }
}

export function boardKeyOf(filter: Record<string, unknown> = {}): string {
    const source: Record<string, unknown> = { order: 'desc', ...filter }
    return JSON.stringify(
        Object.entries(source)
            .filter(([k, v]) => !['limit', 'offset', 'page'].includes(k) && v !== undefined && v !== null && v !== '')
            .sort(([a], [b]) => a.localeCompare(b)),
    )
}

export const boardQueryHandles = new Map<string, ReturnType<typeof createBoardHandle>>()
export function boardHandleFor(filter: Record<string, unknown> = {}, memberIds?: Set<string>) {
    const key = boardKeyOf(filter)
    let handle = boardQueryHandles.get(key)
    if (!handle) {
        handle = createBoardHandle(key, undefined, undefined, undefined, memberIds ?? null)
        boardQueryHandles.set(key, handle)
    }
    return handle
}
export const boardQueryHandle = boardHandleFor({ project: 'ACME' })

export const tasksStore = {
    _map: taskMap,
    version: taskVersion,
    items: computed(() => {
        track(taskVersion.value)
        return Array.from(taskMap.value.values())
    }),
    count: computed(() => taskMap.value.size),
    serverTotal: shallowRef(0),
    status: shallowRef('ready' as const),
    error: shallowRef(null as string | null),
    lastSyncAt: shallowRef(0),
    hasData: computed(() => taskMap.value.size > 0),
    getQuery: vi.fn((filter?: Record<string, unknown>) => boardHandleFor(filter)),
    hydrateAll: vi.fn(async () => {}),
    hydratePage: vi.fn(async () => ({ total: 0 })),
    fetchOne: vi.fn(async () => null),
    forceRefresh: vi.fn(async () => {}),
    add: vi.fn(async (p: any) => p),
    update: vi.fn(async (_id: string, p: any) => p),
    remove: vi.fn(async () => {}),
    upsert: vi.fn((task: TaskDTO) => {
        taskMap.value.set(task.id, task)
        taskVersion.value++
    }),
    evict: vi.fn((id: string) => {
        taskMap.value.delete(id)
        taskVersion.value++
    }),
    connectSse: vi.fn(),
    disconnectSse: vi.fn(),
    sseConnected: shallowRef(false),
}

export const sprintsStore = {
    sprints: ref<SprintListItem[]>([]),
    refresh: vi.fn(async () => {}),
    loading: ref(false),
}

export const configStore = {
    statuses: ref<string[]>(['Todo', 'Doing', 'Done']),
    priorities: ref<string[]>(['low', 'med', 'high']),
    types: ref<string[]>(['task']),
    customFields: ref<string[]>([]),
    offeredCustomFields: ref<string[]>([]),
    refresh: vi.fn(async () => {}),
    loading: ref(false),
}

export const openTaskPanelMock = vi.fn()

vi.mock('vue-router', () => ({
    onBeforeRouteLeave: vi.fn(),
    useRoute: () => route.state,
    useRouter: () => ({ push: routerPushMock }),
}))

export const showConfigMock = vi.fn(async (_project?: string) => ({}))
export const setStatusMock = vi.fn(async (_id: string, _status: string) => {})

vi.mock('../api/client', () => ({
    api: {
        setStatus: (id: string, status: string) => setStatusMock(id, status),
        showConfig: (project?: string) => showConfigMock(project),
    },
}))

vi.mock('../components/toast', () => ({
    showToast: vi.fn(),
}))

vi.mock('../components/UiButton.vue', () => ({
    default: {
        props: ['variant', 'iconOnly', 'disabled', 'type', 'ariaLabel', 'title'],
        emits: ['click'],
        template:
            '<button type="button" class="btn" :aria-label="ariaLabel" :title="title" :disabled="disabled" @click="$emit(\'click\', $event)"><slot /></button>',
    },
}))

vi.mock('../components/UiLoader.vue', () => ({
    default: { template: '<div class="loader"><slot /></div>' },
}))

vi.mock('../components/UiEmptyState.vue', () => ({
    default: {
        props: ['title', 'description'],
        template: '<div class="empty"><h3>{{ title }}</h3><p>{{ description }}</p><slot name="actions" /></div>',
    },
}))

vi.mock('../components/IconGlyph.vue', () => ({
    default: { template: '<span class="icon" />' },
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
        name: 'FilterBar',
        props: [
            'statuses',
            'priorities',
            'types',
            'value',
            'showStatus',
            'emitProjectKey',
            'storageKey',
            'enableDueSoon',
            'enableRecent',
        ],
        emits: ['update:value'],
        setup(_props: any, { expose, slots }: { expose: (api: any) => void; slots: any }) {
            expose({ appendCustomFilter: () => {}, clear: () => {} })
            return () => h('div', { class: 'filter-bar' }, slots.actions?.())
        },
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
        refresh: sprintsStore.refresh,
        loading: sprintsStore.loading,
    }),
    useSprintFilterOptions: (sprints: any) =>
        computed(() =>
            (sprints?.value || []).map((s: any) => ({ id: s.id, label: s.display_name || `Sprint ${s.id}` })),
        ),
}))

vi.mock('../composables/useConfig', () => ({
    useConfig: () => ({
        scope: ref(''),
        tags: ref<string[]>([]),
        members: ref<string[]>([]),
        statuses: configStore.statuses,
        priorities: configStore.priorities,
        types: configStore.types,
        customFields: configStore.customFields,
        offeredCustomFields: configStore.customFields,
        versionFields: ref<string[]>([]),
        refresh: configStore.refresh,
        loading: configStore.loading,
    }),
}))

vi.mock('../composables/useTaskPanelController', () => ({
    useTaskPanelController: () => ({ openTaskPanel: openTaskPanelMock }),
}))

export function policyConfig(overrides: Record<string, unknown> = {}) {
    return {
        issue_states: ['Todo', 'Doing', 'Done'],
        effective_done_states: ['Done'],
        done_states_mode: 'inferred',
        task_calendar_day: '2026-01-05',
        ...overrides,
    }
}

export function baseTask(overrides: Partial<TaskDTO>): TaskDTO {
    return {
        id: 'ACME-1',
        title: 'Alpha',
        status: 'Todo',
        priority: 'high',
        task_type: 'task',
        assignee: 'alice',
        created: '2026-01-01T10:00:00Z',
        modified: '2026-01-02T10:00:00Z',
        tags: ['one', 'two'],
        relationships: {},
        comments: [],
        custom_fields: {},
        sprints: [1],
        releases: [],
        references: [],
        history: [],
        reporter: null,
        effort: null,
        due_date: '2026-01-10',
        ...overrides,
    }
}
