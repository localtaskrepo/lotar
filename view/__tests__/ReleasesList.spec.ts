import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ReleaseListItem, TaskDTO } from '../api/types'

enableAutoUnmount(afterEach)

const events = vi.hoisted(() => ({ handlers: new Map<string, (event?: { data: string }) => void>() }))
vi.mock('../composables/useSse', () => ({
    useSse: () => ({
        on: (kind: string, handler: (event?: { data: string }) => void) => events.handlers.set(kind, handler),
        off: vi.fn(),
        close: vi.fn(),
    }),
}))

vi.mock('../api/client', () => ({
    api: {
        listTasks: vi.fn(),
        releaseList: vi.fn(),
        releaseGet: vi.fn(),
        releaseBacklog: vi.fn(),
        releaseCreate: vi.fn(),
        releaseUpdate: vi.fn(),
        releaseMarkReleased: vi.fn(),
        releaseReopen: vi.fn(),
        releaseDelete: vi.fn(),
        releaseAdd: vi.fn(),
        releaseMove: vi.fn(),
        releaseRemove: vi.fn(),
    },
}))

vi.mock('../components/toast', () => ({ showToast: vi.fn() }))
vi.mock('../components/IconGlyph.vue', () => ({ default: { template: '<span class="icon" />' } }))
vi.mock('../components/ReloadButton.vue', () => ({
    default: { emits: ['click'], template: '<button type="button" class="reload" @click="$emit(\'click\')" />' },
}))

const router = vi.hoisted(() => {
    const route: { query: Record<string, string> } = { query: {} }
    return { route, replace: vi.fn() }
})
vi.mock('vue-router', async () => {
    const { reactive } = await import('vue')
    router.route = reactive({ query: {} })
    router.replace.mockImplementation(async ({ query }: { query: Record<string, string> }) => {
        router.route.query = query
    })
    return { useRoute: () => router.route, useRouter: () => ({ replace: router.replace }) }
})

vi.mock('../composables/useProjects', async () => {
    const { ref } = await import('vue')
    const projects = ref([
        { name: 'Alpha', prefix: 'A' },
        { name: 'Beta', prefix: 'B' },
    ])
    return { useProjects: () => ({ projects, status: ref('ready'), refresh: vi.fn() }) }
})

const openTaskPanel = vi.fn()
vi.mock('../composables/useTaskPanelController', () => ({
    useTaskPanelController: () => ({ state: { open: false }, openTaskPanel }),
}))

import { api } from '../api/client'
import ReleasesList from '../pages/ReleasesList.vue'

function release(id: number, version: string, overrides: Partial<ReleaseListItem> = {}): ReleaseListItem {
    return {
        id,
        version,
        display_name: version,
        state: 'planned',
        overdue: false,
        task_count: 0,
        done_count: 0,
        open_count: 0,
        ...overrides,
    }
}

function task(id: string, releases: number[] = [], done = false): TaskDTO {
    return {
        task_state: { is_done: done, due_bucket: null, calendar_day: '2026-01-01' },
        id,
        title: `Task ${id}`,
        status: done ? 'Done' : 'Todo',
        priority: 'Medium',
        task_type: 'Feature',
        created: '2026-01-01T00:00:00Z',
        modified: '2026-01-01T00:00:00Z',
        tags: [],
        relationships: {},
        comments: [],
        references: [],
        sprints: [],
        releases,
        history: [],
        custom_fields: {},
    }
}

// Server order is version order: 0.9.0 before 0.10.0 although its id is higher.
const RELEASES = [
    release(3, '0.9.0', { state: 'released', released_at: '2026-10-01T12:00:00Z', task_count: 1, done_count: 1 }),
    release(1, '0.10.0', {
        label: 'Autumn',
        display_name: '0.10.0 (Autumn)',
        planned_date: '2026-11-01',
        overdue: true,
        task_count: 4,
        done_count: 1,
        open_count: 3,
    }),
    release(2, '0.11.0'),
]

const TASKS: Record<number, TaskDTO[]> = {
    3: [task('A-1', [3], true)],
    1: [task('A-2', [1]), task('A-3', [1]), task('B-1', [1], true), task('B-2', [1])],
    2: [],
}

/** The tickets the fake server holds per release. */
let serverTickets: Record<number, TaskDTO[]> = TASKS

const isDone = (entry: TaskDTO) => Boolean(entry.task_state?.is_done)

/** Applies the search terms the page sends: `project:`, `name:"…"` and `has:open`. */
function matching(tasks: TaskDTO[], query = ''): TaskDTO[] {
    const project = /project:(\S+)/.exec(query)?.[1]
    const name = /name:"([^"]*)"/.exec(query)?.[1]?.toLowerCase()
    return tasks.filter(
        (entry) =>
            (!project || entry.id.startsWith(`${project}-`)) &&
            (!name || entry.id.toLowerCase().includes(name) || entry.title.toLowerCase().includes(name)) &&
            (!query.includes('has:open') || isDone(entry) === query.includes('-has:open')),
    )
}

async function answerGet(
    id: Parameters<typeof api.releaseGet>[0],
    { query, limit = 50, offset = 0 }: Parameters<typeof api.releaseGet>[1] = {},
) {
    const tasks = matching(serverTickets[Number(id)] ?? [], query)
    return {
        status: 'ok',
        release: RELEASES.find((entry) => entry.id === id)!,
        tasks: tasks.slice(offset, offset + limit),
        total: tasks.length,
        history: [],
    }
}

async function answerList({ query }: Parameters<typeof api.releaseList>[0] = {}) {
    const releases = RELEASES.map((entry) => {
        if (!query) return entry
        const tasks = matching(serverTickets[entry.id] ?? [], query)
        const done = tasks.filter(isDone).length
        return { ...entry, task_count: tasks.length, done_count: done, open_count: tasks.length - done }
    })
    return { status: 'ok', total: releases.length, releases }
}

function assignment(action: 'add' | 'move' | 'remove', id: number, modified: string[]) {
    return { status: 'ok', action, release_id: id, release_version: '0.11.0', modified, unchanged: [] }
}

async function mountPage() {
    const wrapper = mount(ReleasesList, { attachTo: document.body })
    await flushPromises()
    return wrapper
}

function groupOf(wrapper: Awaited<ReturnType<typeof mountPage>>, id: number | 'backlog') {
    return wrapper.get(`[data-release-id="${id}"]`)
}

function titlesOf(wrapper: Awaited<ReturnType<typeof mountPage>>) {
    return wrapper.findAll('[data-testid="release-group"] :is(h2, h3)').map((node) => node.text())
}

function rowsOf(wrapper: Awaited<ReturnType<typeof mountPage>>, id: number | 'backlog') {
    return groupOf(wrapper, id)
        .findAll('tbody tr')
        .map((row) => row.attributes('data-task-id'))
}

/** Opens a collapsed release, or the done tickets of a planned one. */
async function open(wrapper: Awaited<ReturnType<typeof mountPage>>, id: number, part: 'release' | 'done') {
    const selector = part === 'done' ? '[data-testid="release-done-toggle"]' : '.collapse-btn'
    await groupOf(wrapper, id).get(selector).trigger('click')
    await flushPromises()
}

/** Types a search and waits until the page asked for it. */
async function searchFor(wrapper: Awaited<ReturnType<typeof mountPage>>, text: string) {
    // Only the timeouts: with a faked clock Vue takes later clicks for older than their buttons.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    try {
        await wrapper.get('[data-testid="release-search"]').setValue(text)
        await vi.advanceTimersByTimeAsync(250)
        await flushPromises()
    } finally {
        vi.useRealTimers()
    }
}

function dataTransfer(): DataTransfer {
    const data = new Map<string, string>()
    return {
        setData: (type: string, value: string) => data.set(type, value),
        getData: (type: string) => data.get(type) ?? '',
        dropEffect: 'none',
        effectAllowed: 'all',
    } as unknown as DataTransfer
}

async function drag(
    wrapper: Awaited<ReturnType<typeof mountPage>>,
    taskId: string,
    from: number | 'backlog',
    to: number | 'backlog',
) {
    const transfer = dataTransfer()
    await groupOf(wrapper, from).get(`tr[data-task-id="${taskId}"]`).trigger('dragstart', { dataTransfer: transfer })
    await groupOf(wrapper, to).trigger('dragover', { dataTransfer: transfer })
    await groupOf(wrapper, to).trigger('drop', { dataTransfer: transfer })
    await flushPromises()
}

describe('ReleasesList', () => {
    beforeEach(() => {
        events.handlers.clear()
        openTaskPanel.mockReset()
        router.replace.mockClear()
        router.route.query = {}
        vi.mocked(api.releaseList).mockReset().mockImplementation(answerList)
        vi.mocked(api.releaseGet).mockReset().mockImplementation(answerGet)
        serverTickets = TASKS
        vi.mocked(api.releaseBacklog)
            .mockReset()
            .mockResolvedValue({ status: 'ok', total: 1, count: 1, limit: 50, offset: 0, tasks: [task('A-9')] })
        for (const method of ['releaseAdd', 'releaseMove', 'releaseRemove'] as const) vi.mocked(api[method]).mockReset()
        vi.mocked(api.releaseMarkReleased).mockReset()
        vi.mocked(api.releaseCreate).mockReset()
        vi.mocked(api.releaseUpdate).mockReset()
        vi.mocked(api.releaseDelete).mockReset()
    })

    it('lists releases newest first, planned before released, with states, dates, counts and tickets', async () => {
        const wrapper = await mountPage()
        expect(titlesOf(wrapper)).toEqual(['0.11.0', '0.10.0 (Autumn)', '0.9.0'])

        const autumn = groupOf(wrapper, 1)
        expect(autumn.get('[data-testid="release-state"]').text()).toBe('planned')
        expect(autumn.find('[data-testid="release-overdue"]').exists()).toBe(true)
        expect(autumn.text()).toContain('Planned')
        expect(autumn.get('[data-testid="release-counts"]').text()).toBe('3 open · 1 done')
        expect(rowsOf(wrapper, 1)).toEqual(['A-2', 'A-3', 'B-2'])
        // The status breakdown needs every ticket: it comes with the done ones.
        expect(autumn.find('[data-testid="release-counts"] .ui-hover').exists()).toBe(false)
        await open(wrapper, 1, 'done')
        await autumn.get('[data-testid="release-counts"] .ui-hover').trigger('mouseenter')
        await flushPromises()
        const parts = [...document.querySelectorAll('.ui-hover-card [data-part]')].map((row) => row.textContent)
        expect(parts).toEqual(['Todo3', 'Done1', 'Total4'])
        expect(autumn.get('[role="progressbar"]').attributes('aria-valuenow')).toBe('1')
        expect(rowsOf(wrapper, 1)).toEqual(['A-2', 'A-3', 'B-2', 'B-1'])

        const shipped = groupOf(wrapper, 3)
        expect(wrapper.get('[data-testid="release-released"]').element.contains(shipped.element)).toBe(true)
        expect(shipped.get('[data-testid="release-counts"]').text()).toBe('1 done')
        // Released releases start collapsed.
        expect(shipped.get('button.collapse-btn').attributes('aria-expanded')).toBe('false')
        expect(shipped.find('[data-testid="release-reopen"]').exists()).toBe(false)
        await open(wrapper, 3, 'release')
        expect(shipped.find('[data-testid="release-reopen"]').exists()).toBe(true)
        expect(rowsOf(wrapper, 3)).toEqual(['A-1'])

        expect(groupOf(wrapper, 'backlog').findAll('tbody tr')).toHaveLength(1)
        expect(api.releaseBacklog).toHaveBeenCalledWith(expect.objectContaining({ offset: 0 }))
    })

    it('names each lifecycle button after its release (DEV-2076)', async () => {
        const older = { ...RELEASES.find((entry) => entry.id === 3)!, id: 5, display_name: '0.8.0' }
        vi.mocked(api.releaseList).mockResolvedValue({ status: 'ok', total: 4, releases: [...RELEASES, older] })
        const wrapper = await mountPage()
        const names = (testId: string) =>
            wrapper.findAll(`[data-testid="${testId}"]`).map((button) => button.attributes('aria-label'))
        expect(names('release-mark-released')).toEqual(['Mark released: 0.11.0', 'Mark released: 0.10.0 (Autumn)'])
        for (const id of [5, 3]) await open(wrapper, id, 'release')
        expect(names('release-reopen')).toEqual(['Reopen 0.8.0', 'Reopen 0.9.0'])
    })

    it('shows an empty state without releases', async () => {
        vi.mocked(api.releaseList).mockResolvedValue({ status: 'ok', total: 0, releases: [] })
        vi.mocked(api.releaseBacklog).mockResolvedValue({
            status: 'ok',
            total: 0,
            count: 0,
            limit: 50,
            offset: 0,
            tasks: [],
        })
        const wrapper = await mountPage()
        expect(wrapper.text()).toContain('No releases yet')
    })

    it('adds from the backlog, moves between releases and removes to the backlog by drag and drop', async () => {
        vi.mocked(api.releaseAdd).mockResolvedValue(assignment('add', 2, ['A-9']))
        vi.mocked(api.releaseMove).mockResolvedValue(assignment('move', 2, ['A-2']))
        vi.mocked(api.releaseRemove).mockResolvedValue(assignment('remove', 1, ['A-3']))
        const wrapper = await mountPage()

        await drag(wrapper, 'A-9', 'backlog', 2)
        expect(api.releaseAdd).toHaveBeenCalledWith({ release: 2, tasks: ['A-9'] })

        await drag(wrapper, 'A-2', 1, 2)
        expect(api.releaseMove).toHaveBeenCalledWith({ release: 2, from: 1, tasks: ['A-2'] })

        await drag(wrapper, 'A-3', 1, 'backlog')
        expect(api.releaseRemove).toHaveBeenCalledWith({ release: 1, tasks: ['A-3'] })

        // A drop on the release a ticket came from does nothing.
        await drag(wrapper, 'A-2', 1, 1)
        expect(api.releaseMove).toHaveBeenCalledTimes(1)
        // Each change reloads the page data.
        expect(vi.mocked(api.releaseList).mock.calls.length).toBeGreaterThanOrEqual(4)
    })

    it('adds, moves and removes selected tickets in bulk', async () => {
        vi.mocked(api.releaseAdd).mockResolvedValue(assignment('add', 2, ['A-2', 'A-9']))
        vi.mocked(api.releaseRemove).mockResolvedValue(assignment('remove', 1, ['A-2']))
        vi.mocked(api.releaseMove).mockResolvedValue(assignment('move', 2, ['A-3']))
        const wrapper = await mountPage()

        await groupOf(wrapper, 1).get('input[aria-label="Select A-2"]').setValue(true)
        await groupOf(wrapper, 'backlog').get('input[aria-label="Select A-9"]').setValue(true)
        expect(wrapper.get('.releases-bulk').text()).toContain('2 selected')
        // The first planned release is the default target.
        expect((wrapper.get('[data-testid="release-bulk-target"]').element as HTMLSelectElement).value).toBe('1')
        await wrapper.get('[data-testid="release-bulk-target"]').setValue('2')
        await wrapper.get('[data-testid="release-bulk-add"]').trigger('click')
        await flushPromises()
        expect(api.releaseAdd).toHaveBeenCalledWith({ release: 2, tasks: ['A-2', 'A-9'] })
        expect(wrapper.find('.releases-bulk').exists()).toBe(false)

        await groupOf(wrapper, 1).get('input[aria-label="Select A-2"]').setValue(true)
        await wrapper.get('[data-testid="release-bulk-remove"]').trigger('click')
        await flushPromises()
        expect(api.releaseRemove).toHaveBeenCalledWith({ release: 1, tasks: ['A-2'] })

        await groupOf(wrapper, 1).get('input[aria-label="Select A-3"]').setValue(true)
        await wrapper.get('[data-testid="release-bulk-target"]').setValue('2')
        await wrapper.get('[data-testid="release-bulk-move"]').trigger('click')
        await flushPromises()
        expect(api.releaseMove).toHaveBeenCalledWith({ release: 2, from: 1, tasks: ['A-3'] })
    })

    it('takes tickets moved in bulk out of only the releases they were selected in (DEV-2200)', async () => {
        const shared = task('A-2', [1, 3])
        serverTickets = { 1: [shared, task('A-3', [1])], 3: [shared] }
        router.route.query = { project: 'A' }
        vi.mocked(api.releaseAdd).mockResolvedValue(assignment('add', 2, ['A-9']))
        vi.mocked(api.releaseMove).mockImplementation(async ({ tasks }) => assignment('move', 2, tasks))
        const wrapper = await mountPage()

        await groupOf(wrapper, 1).get('input[aria-label="Select A-2"]').setValue(true)
        await groupOf(wrapper, 1).get('input[aria-label="Select A-3"]').setValue(true)
        await open(wrapper, 3, 'release')
        await groupOf(wrapper, 3).get('input[aria-label="Select A-2"]').setValue(true)
        await groupOf(wrapper, 'backlog').get('input[aria-label="Select A-9"]').setValue(true)
        await wrapper.get('[data-testid="release-bulk-target"]').setValue('2')
        await wrapper.get('[data-testid="release-bulk-move"]').trigger('click')
        await flushPromises()
        expect(vi.mocked(api.releaseMove).mock.calls).toEqual([
            [{ release: 2, from: 1, tasks: ['A-2', 'A-3'] }],
            [{ release: 2, from: 3, tasks: ['A-2'] }],
        ])
        expect(vi.mocked(api.releaseAdd).mock.calls).toEqual([[{ release: 2, tasks: ['A-9'] }]])
    })

    it('shows archived tickets, counted and marked, but not to drag or select (DEV-1902)', async () => {
        const archived = { ...task('B-3', [1], true), archived: true }
        serverTickets = { 1: [...TASKS[1]!, archived] }
        const wrapper = await mountPage()
        await open(wrapper, 1, 'done')
        const row = groupOf(wrapper, 1).get('tr[data-task-id="B-3"]')
        expect(row.get('[data-testid="task-archived"]').text()).toBe('Archived')
        expect(row.attributes('draggable')).toBe('false')
        expect(row.get('input').attributes('disabled')).toBeDefined()
        const active = groupOf(wrapper, 1).get('tr[data-task-id="B-1"]')
        expect(active.find('[data-testid="task-archived"]').exists()).toBe(false)
        expect(active.attributes('draggable')).toBe('true')

        // "Select all" takes the tickets that can change, and is checked then.
        const all = groupOf(wrapper, 1).get('input[aria-label="Select all: Done tickets in 0.10.0 (Autumn)"]')
        await all.setValue(true)
        expect(wrapper.get('.releases-bulk').text()).toContain('1 selected')
        expect((all.element as HTMLInputElement).checked).toBe(true)
        expect((row.get('input').element as HTMLInputElement).checked).toBe(false)

        await wrapper.get('[data-testid="release-project"]').setValue('B')
        await flushPromises()
        expect(rowsOf(wrapper, 1)).toEqual(['B-2', 'B-1', 'B-3'])
        expect(groupOf(wrapper, 1).get('[data-testid="release-counts"]').text()).toBe('1 open · 2 done')
        await searchFor(wrapper, 'B-3')
        expect(rowsOf(wrapper, 1)).toEqual(['B-3'])
        expect(groupOf(wrapper, 1).get('[data-testid="release-counts"]').text()).toBe('1 open · 2 done')
    })

    it('drops a selected ticket from the selection once it is archived (DEV-1902)', async () => {
        const wrapper = await mountPage()
        await groupOf(wrapper, 1).get('input[aria-label="Select A-2"]').setValue(true)
        expect(wrapper.find('.releases-bulk').exists()).toBe(true)
        serverTickets = { 1: TASKS[1]!.map((entry) => ({ ...entry, archived: entry.id === 'A-2' })) }
        await wrapper.get('.reload').trigger('click')
        await flushPromises()
        expect(wrapper.find('.releases-bulk').exists()).toBe(false)
    })

    it('marks a release released and creates a release', async () => {
        vi.mocked(api.releaseMarkReleased).mockResolvedValue({ status: 'ok', release: RELEASES[1]!, changed: true })
        vi.mocked(api.releaseCreate).mockResolvedValue({ status: 'ok', release: release(4, '0.12.0'), changed: true })
        const wrapper = await mountPage()

        await groupOf(wrapper, 1).get('[data-testid="release-mark-released"]').trigger('click')
        await flushPromises()
        expect(api.releaseMarkReleased).toHaveBeenCalledWith({ release: 1 })

        await wrapper.get('[data-testid="release-create"]').trigger('click')
        await flushPromises()
        const form = document.querySelector<HTMLFormElement>('[data-testid="release-form"]')!
        const version = form.querySelector<HTMLInputElement>('[data-testid="release-form-version"]')!
        version.value = 'v0.12.0'
        version.dispatchEvent(new Event('input'))
        const planned = form.querySelector<HTMLInputElement>('[data-testid="release-form-planned"]')!
        planned.value = '2026-12-01'
        planned.dispatchEvent(new Event('input'))
        form.dispatchEvent(new Event('submit'))
        await flushPromises()
        expect(api.releaseCreate).toHaveBeenCalledWith({ version: 'v0.12.0', planned_date: '2026-12-01' }, undefined)
    })

    describe('while a form saves and an earlier refresh still runs (DEV-2113)', () => {
        const formVersion = () => document.querySelector<HTMLInputElement>('[data-testid="release-form-version"]')
        const button = (id: string) => document.querySelector<HTMLButtonElement>(`[data-testid="${id}"]`)
        const saved = (id: number, version: string) => ({
            status: 'ok' as const,
            release: release(id, version),
            changed: true,
        })

        function held<T>() {
            let resolve!: (value: T) => void
            let reject!: (error: Error) => void
            const promise = new Promise<T>((done, fail) => {
                resolve = done
                reject = fail
            })
            return { promise, resolve, reject }
        }

        async function fillAndSubmit(version: string) {
            const input = formVersion()!
            input.value = version
            input.dispatchEvent(new Event('input'))
            document.querySelector('[data-testid="release-form"]')!.dispatchEvent(new Event('submit'))
            await flushPromises()
        }

        async function tryToClose() {
            document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
            document.querySelector<HTMLElement>('.ui-modal__overlay')?.click()
            document.querySelector<HTMLElement>('[aria-label="Close dialog"]')?.click()
            await flushPromises()
        }

        /** Saves a first release and holds back the refresh that follows. */
        async function saveWithRefreshHeld() {
            const wrapper = await mountPage()
            const list = held<Awaited<ReturnType<typeof api.releaseList>>>()
            vi.mocked(api.releaseList).mockReturnValueOnce(list.promise)
            vi.mocked(api.releaseCreate).mockResolvedValueOnce(saved(4, '0.12.0'))
            await wrapper.get('[data-testid="release-create"]').trigger('click')
            await flushPromises()
            await fillAndSubmit('0.12.0')
            expect(formVersion()).toBeNull()
            const endRefresh = async () => {
                list.resolve({ status: 'ok', total: 3, releases: RELEASES })
                await flushPromises()
            }
            return { wrapper, endRefresh }
        }

        it('keeps the second form locked until its own save is answered, then closes it and refreshes', async () => {
            const { wrapper, endRefresh } = await saveWithRefreshHeld()
            const update = held<Awaited<ReturnType<typeof api.releaseUpdate>>>()
            vi.mocked(api.releaseUpdate).mockReturnValue(update.promise)
            await groupOf(wrapper, 2).get('[aria-label="Edit 0.11.0"]').trigger('click')
            await flushPromises()
            await fillAndSubmit('0.11.1')

            await endRefresh()
            expect(button('release-form-submit')!.disabled).toBe(true)
            await tryToClose()
            expect(formVersion()?.value).toBe('0.11.1')
            await fillAndSubmit('0.11.1')
            expect(api.releaseUpdate).toHaveBeenCalledTimes(1)

            vi.mocked(api.releaseList).mockClear()
            update.resolve(saved(2, '0.11.1'))
            await flushPromises()
            expect(formVersion()).toBeNull()
            expect(api.releaseList).toHaveBeenCalled()
        })

        it('keeps the form, its values and the error after a failed save, and can then be closed', async () => {
            const { wrapper, endRefresh } = await saveWithRefreshHeld()
            const update = held<Awaited<ReturnType<typeof api.releaseUpdate>>>()
            vi.mocked(api.releaseUpdate).mockReturnValue(update.promise)
            await groupOf(wrapper, 2).get('[aria-label="Edit 0.11.0"]').trigger('click')
            await flushPromises()
            await fillAndSubmit('0.11.1')
            update.reject(new Error('Disk full'))
            await flushPromises()
            await endRefresh()

            expect(formVersion()?.value).toBe('0.11.1')
            expect(document.querySelector('.release-form__error')?.textContent).toBe('Disk full')
            expect(button('release-form-submit')!.disabled).toBe(false)
            await tryToClose()
            expect(formVersion()).toBeNull()
        })

        it('keeps the delete dialog locked until its own request is answered', async () => {
            const wrapper = await mountPage()
            const list = held<Awaited<ReturnType<typeof api.releaseList>>>()
            const second = held<Awaited<ReturnType<typeof api.releaseDelete>>>()
            vi.mocked(api.releaseList).mockReturnValueOnce(list.promise)
            vi.mocked(api.releaseDelete)
                .mockResolvedValueOnce({} as Awaited<ReturnType<typeof api.releaseDelete>>)
                .mockReturnValueOnce(second.promise)
            const confirm = () => button('release-delete-confirm')
            for (const id of [2, 1]) {
                await groupOf(wrapper, id).get('[data-testid="release-delete"]').trigger('click')
                await flushPromises()
                confirm()!.click()
                await flushPromises()
            }
            list.resolve({ status: 'ok', total: 3, releases: RELEASES })
            await flushPromises()

            expect(confirm()?.disabled).toBe(true)
            await tryToClose()
            expect(confirm()).not.toBeNull()
            second.resolve({} as Awaited<ReturnType<typeof api.releaseDelete>>)
            await flushPromises()
            expect(confirm()).toBeNull()
        })
    })

    it('narrows the tickets and counts to the project picked (DEV-464)', async () => {
        const wrapper = await mountPage()
        await wrapper.get('[data-testid="release-project"]').setValue('B')
        await flushPromises()
        expect(router.replace).toHaveBeenCalledWith({ query: { project: 'B' } })
        expect(wrapper.get('h1, .app-page-header').text()).toContain('Beta')

        const autumn = groupOf(wrapper, 1)
        expect(rowsOf(wrapper, 1)).toEqual(['B-2'])
        await open(wrapper, 1, 'done')
        expect(rowsOf(wrapper, 1)).toEqual(['B-2', 'B-1'])
        expect(autumn.get('[data-testid="release-counts"]').text()).toBe('1 open · 1 done')
        expect(autumn.get('[role="progressbar"]').attributes('aria-valuemax')).toBe('2')
        expect(groupOf(wrapper, 2).text()).toContain('No Beta tickets in this release.')
        expect(api.releaseBacklog).toHaveBeenLastCalledWith(expect.objectContaining({ project: 'B', offset: 0 }))

        await wrapper.get('[data-testid="release-project"]').setValue('')
        await flushPromises()
        expect(groupOf(wrapper, 1).findAll('tbody tr')).toHaveLength(4)
        expect(vi.mocked(api.releaseBacklog).mock.lastCall?.[0]).not.toHaveProperty('project')
    })

    describe('when the tickets of a release fail to load (DEV-2384)', () => {
        const failing = new Set<number>()
        beforeEach(() => {
            failing.clear()
            vi.mocked(api.releaseGet).mockImplementation(async (id, tasks) => {
                if (failing.has(Number(id))) throw new Error('Service Unavailable')
                return answerGet(id, tasks)
            })
        })
        const countsIn = (wrapper: Awaited<ReturnType<typeof mountPage>>, id: number) =>
            groupOf(wrapper, id).get('[data-testid="release-counts"]').text()
        const errorIn = (wrapper: Awaited<ReturnType<typeof mountPage>>, id: number) =>
            groupOf(wrapper, id).find('[data-testid="release-tasks-error"]')

        it('names the release, keeps its counts, and restores the tickets on retry, with a project selected', async () => {
            router.route.query = { project: 'B' }
            failing.add(1)
            const wrapper = await mountPage()

            const autumn = groupOf(wrapper, 1)
            expect(autumn.text()).not.toContain('No Beta tickets')
            expect(countsIn(wrapper, 1)).toBe('1 open · 1 done')
            expect(errorIn(wrapper, 1).attributes('role')).toBe('alert')
            expect(errorIn(wrapper, 1).text()).toContain(
                'Could not load the tickets of 0.10.0 (Autumn): Service Unavailable',
            )
            // The others and the backlog are unaffected; an empty release still says so.
            expect(errorIn(wrapper, 2).exists()).toBe(false)
            expect(countsIn(wrapper, 2)).toBe('0 open · 0 done')
            expect(groupOf(wrapper, 2).text()).toContain('No Beta tickets in this release.')
            expect(rowsOf(wrapper, 'backlog')).toEqual(['A-9'])

            const retry = () => wrapper.get('button[aria-label="Retry loading 0.10.0 (Autumn)"]')
            await retry().trigger('click')
            await flushPromises()
            expect(errorIn(wrapper, 1).exists()).toBe(true)
            expect(retry().attributes('disabled')).toBeUndefined()

            failing.clear()
            vi.mocked(api.releaseGet).mockClear()
            await retry().trigger('click')
            await flushPromises()
            expect(vi.mocked(api.releaseGet).mock.calls).toEqual([
                [1, { query: 'project:B has:open', limit: 50, offset: 0 }],
            ])
            expect(errorIn(wrapper, 1).exists()).toBe(false)
            await open(wrapper, 1, 'done')
            expect(rowsOf(wrapper, 1)).toEqual(['B-2', 'B-1'])
            await groupOf(wrapper, 1).get('[data-testid="release-counts"] .ui-hover').trigger('mouseenter')
            await flushPromises()
            const parts = [...document.querySelectorAll('.ui-hover-card [data-part]')].map((row) => row.textContent)
            expect(parts).toEqual(['Todo1', 'Done1', 'Total2'])
        })

        it('keeps earlier tickets marked as maybe out of date after a failed refresh', async () => {
            router.route.query = { project: 'B' }
            const wrapper = await mountPage()
            expect(countsIn(wrapper, 1)).toBe('1 open · 1 done')
            failing.add(1)
            await wrapper.get('.reload').trigger('click')
            await flushPromises()
            expect(rowsOf(wrapper, 1)).toEqual(['B-2'])
            expect(errorIn(wrapper, 1).text()).toContain('may be out of date')
            expect(countsIn(wrapper, 1)).toBe('1 open · 1 done')
        })

        it('says the counts of the project are unknown when only they fail, and lists the tickets', async () => {
            router.route.query = { project: 'B' }
            vi.mocked(api.releaseList).mockImplementation(async (params) => {
                if (params?.query) throw new Error('Too Many Requests')
                return answerList()
            })
            const wrapper = await mountPage()
            expect(countsIn(wrapper, 1)).toBe('Count unknown')
            expect(groupOf(wrapper, 1).find('[role="progressbar"]').exists()).toBe(false)
            expect(rowsOf(wrapper, 1)).toEqual(['B-2'])
            expect(wrapper.get('.releases-error').text()).toContain('Too Many Requests')

            vi.mocked(api.releaseList).mockImplementation(answerList)
            await wrapper.get('.releases-error button').trigger('click')
            await flushPromises()
            expect(countsIn(wrapper, 1)).toBe('1 open · 1 done')
            expect(wrapper.find('.releases-error').exists()).toBe(false)
        })

        it('keeps the counts of the release list without a project, and no breakdown', async () => {
            failing.add(1)
            const wrapper = await mountPage()
            expect(countsIn(wrapper, 1)).toBe('3 open · 1 done')
            expect(groupOf(wrapper, 1).find('.ui-hover').exists()).toBe(false)
            expect(groupOf(wrapper, 1).text()).not.toContain('No tickets in this release')
        })

        it('shows the error on a release collapsed again and during a search', async () => {
            failing.add(3)
            const wrapper = await mountPage()
            expect(errorIn(wrapper, 3).exists()).toBe(false)
            await open(wrapper, 3, 'release')
            expect(errorIn(wrapper, 3).element.closest('.group-body')).toBeNull()
            await open(wrapper, 3, 'release')
            expect(groupOf(wrapper, 3).get('.collapse-btn').attributes('aria-expanded')).toBe('false')
            expect(errorIn(wrapper, 3).exists()).toBe(true)
            await open(wrapper, 3, 'release')
            await searchFor(wrapper, 'A-1')
            expect(titlesOf(wrapper)).toEqual(['0.9.0'])
            expect(errorIn(wrapper, 3).exists()).toBe(true)
        })

        it('forgets the tickets of a deleted release, so a change of one of them does not reload the page', async () => {
            vi.useFakeTimers()
            try {
                const wrapper = await mountPage()
                vi.mocked(api.releaseList).mockResolvedValue({
                    status: 'ok',
                    total: 2,
                    releases: RELEASES.filter((entry) => entry.id !== 1),
                })
                await wrapper.get('.reload').trigger('click')
                await flushPromises()
                const lists = vi.mocked(api.releaseList).mock.calls.length
                vi.mocked(api.releaseBacklog).mockResolvedValue({
                    status: 'ok',
                    total: 1,
                    count: 0,
                    limit: 50,
                    offset: 0,
                    tasks: [],
                    named: [task('B-1', [], true), task('A-9')],
                    positions: { 'A-9': 0 },
                })
                events.handlers.get('task_updated')?.({ data: JSON.stringify({ id: 'B-1' }) })
                await vi.advanceTimersByTimeAsync(1100)
                await flushPromises()
                expect(api.releaseBacklog).toHaveBeenLastCalledWith(
                    expect.objectContaining({ ids: expect.stringContaining('B-1') }),
                )
                expect(vi.mocked(api.releaseList).mock.calls.length).toBe(lists)
            } finally {
                vi.useRealTimers()
            }
        })

        it('shows the loaded releases when only the backlog fails', async () => {
            router.route.query = { project: 'B' }
            vi.mocked(api.releaseBacklog).mockRejectedValue(new Error('Too Many Requests'))
            const wrapper = await mountPage()
            expect(wrapper.get('.releases-error').text()).toContain('Too Many Requests')
            expect(countsIn(wrapper, 1)).toBe('1 open · 1 done')
            const backlog = groupOf(wrapper, 'backlog')
            expect(backlog.text()).not.toContain('Every open ticket is in a release')
            expect(backlog.get('[data-testid="release-backlog-count"]').text()).toBe('Count unknown')
        })

        it('drops a selected ticket that left its release when the backlog fails, and keeps the others', async () => {
            const wrapper = await mountPage()
            for (const id of ['A-2', 'A-3']) {
                await groupOf(wrapper, 1).get(`input[aria-label="Select ${id}"]`).setValue(true)
            }
            await groupOf(wrapper, 'backlog').get('input[aria-label="Select A-9"]').setValue(true)
            serverTickets = { 1: TASKS[1]!.filter((entry) => entry.id !== 'A-2') }
            vi.mocked(api.releaseBacklog).mockRejectedValue(new Error('Service Unavailable'))
            await wrapper.get('.reload').trigger('click')
            await flushPromises()
            expect(wrapper.get('.releases-bulk__count').text()).toBe('2 selected')

            vi.mocked(api.releaseAdd).mockResolvedValue(assignment('add', 2, ['A-3', 'A-9']))
            await wrapper.get('[data-testid="release-bulk-target"]').setValue('2')
            await wrapper.get('[data-testid="release-bulk-add"]').trigger('click')
            await flushPromises()
            expect(api.releaseAdd).toHaveBeenCalledWith({ release: 2, tasks: ['A-3', 'A-9'] })
        })
    })

    describe('when the backlog fails to load after a project switch (DEV-2385)', () => {
        const backlogOf = (...tasks: TaskDTO[]) => ({
            status: 'ok',
            total: tasks.length,
            count: tasks.length,
            limit: 50,
            offset: 0,
            tasks,
        })
        const countIn = (wrapper: Awaited<ReturnType<typeof mountPage>>) =>
            groupOf(wrapper, 'backlog').get('[data-testid="release-backlog-count"]').text()

        it('shows nothing of the previous project, and loads the picked one on retry', async () => {
            router.route.query = { project: 'A' }
            const wrapper = await mountPage()
            expect(rowsOf(wrapper, 'backlog')).toEqual(['A-9'])
            await groupOf(wrapper, 'backlog').get('input[aria-label="Select A-9"]').setValue(true)

            let fail = (_error: Error) => {}
            vi.mocked(api.releaseBacklog).mockReturnValueOnce(new Promise((_resolve, reject) => (fail = reject)))
            router.route.query = { project: 'B' }
            await flushPromises()
            expect(rowsOf(wrapper, 'backlog')).toEqual([])
            expect(countIn(wrapper)).toBe('Loading…')
            expect(groupOf(wrapper, 'backlog').text()).toContain('Loading tickets…')

            fail(new Error('Service Unavailable'))
            await flushPromises()
            expect(wrapper.get('.releases-error').text()).toContain('Service Unavailable')
            expect(rowsOf(wrapper, 'backlog')).toEqual([])
            expect(countIn(wrapper)).toBe('Count unknown')
            expect(groupOf(wrapper, 'backlog').text()).toContain('Tickets not loaded.')
            expect(groupOf(wrapper, 'backlog').find('input[type="checkbox"]').exists()).toBe(false)
            expect(wrapper.find('.releases-bulk').exists()).toBe(false)

            vi.mocked(api.releaseBacklog).mockResolvedValue(backlogOf(task('B-7'), task('B-8')))
            await wrapper.get('.releases-error button').trigger('click')
            await flushPromises()
            expect(vi.mocked(api.releaseBacklog).mock.lastCall?.[0]).toMatchObject({ project: 'B', offset: 0 })
            expect(wrapper.find('.releases-error').exists()).toBe(false)
            expect(rowsOf(wrapper, 'backlog')).toEqual(['B-7', 'B-8'])
            expect(countIn(wrapper)).toBe('2 tickets')
        })

        it('loads the whole backlog on a task event once the outage is over', async () => {
            vi.useFakeTimers()
            try {
                router.route.query = { project: 'A' }
                const wrapper = await mountPage()
                vi.mocked(api.releaseBacklog).mockRejectedValueOnce(new Error('Service Unavailable'))
                router.route.query = { project: 'B' }
                await flushPromises()
                expect(countIn(wrapper)).toBe('Count unknown')

                vi.mocked(api.releaseBacklog).mockResolvedValue({
                    ...backlogOf(task('B-7')),
                    named: [task('B-7')],
                    positions: { 'B-7': 0 },
                })
                events.handlers.get('task_updated')?.({ data: JSON.stringify({ id: 'B-7' }) })
                await vi.advanceTimersByTimeAsync(1100)
                await flushPromises()
                expect(rowsOf(wrapper, 'backlog')).toEqual(['B-7'])
                expect(countIn(wrapper)).toBe('1 ticket')
                expect(wrapper.find('.releases-error').exists()).toBe(false)
            } finally {
                vi.useRealTimers()
            }
        })

        it('keeps the rows and the selection when a refresh of the same project fails', async () => {
            router.route.query = { project: 'A' }
            const wrapper = await mountPage()
            await groupOf(wrapper, 'backlog').get('input[aria-label="Select A-9"]').setValue(true)
            vi.mocked(api.releaseBacklog).mockRejectedValue(new Error('Service Unavailable'))
            await wrapper.get('.reload').trigger('click')
            await flushPromises()
            expect(wrapper.get('.releases-error').text()).toContain('Service Unavailable')
            expect(rowsOf(wrapper, 'backlog')).toEqual(['A-9'])
            expect(countIn(wrapper)).toBe('1 ticket')
            expect(wrapper.get('.releases-bulk__count').text()).toBe('1 selected')
        })
    })

    describe('loads only the tickets it shows (DEV-2512)', () => {
        const gets = () => vi.mocked(api.releaseGet).mock.calls

        it('asks for unfinished tickets first, and for done tickets and past releases when they are opened', async () => {
            const wrapper = await mountPage()
            expect(gets().map(([id, params]) => [id, params?.query])).toEqual([[1, 'has:open']])

            const toggle = groupOf(wrapper, 1).get('[data-testid="release-done-toggle"]')
            expect(toggle.text()).toContain('1 done ticket')
            expect(toggle.attributes('aria-expanded')).toBe('false')
            await open(wrapper, 1, 'done')
            expect(toggle.attributes('aria-expanded')).toBe('true')
            expect(api.releaseGet).toHaveBeenLastCalledWith(1, { query: '-has:open', limit: 50, offset: 0 })

            await open(wrapper, 3, 'release')
            expect(api.releaseGet).toHaveBeenLastCalledWith(3, { query: '-has:open', limit: 50, offset: 0 })
            const count = gets().length
            // Opened again, it shows what it has.
            await open(wrapper, 3, 'release')
            await open(wrapper, 3, 'release')
            expect(gets().length).toBe(count)
            expect(rowsOf(wrapper, 3)).toEqual(['A-1'])
        })

        it('pages through the tickets of a large release', async () => {
            serverTickets = { 1: Array.from({ length: 120 }, (_, index) => task(`A-${index + 100}`, [1])) }
            router.route.query = { project: 'A' }
            const wrapper = await mountPage()
            expect(rowsOf(wrapper, 1)).toHaveLength(50)
            await groupOf(wrapper, 1).get('button[aria-label="Page 3"]').trigger('click')
            await flushPromises()
            expect(api.releaseGet).toHaveBeenLastCalledWith(1, { query: 'project:A has:open', limit: 50, offset: 100 })
            expect(rowsOf(wrapper, 1)).toHaveLength(20)
            expect(rowsOf(wrapper, 1)[0]).toBe('A-200')
        })

        it('finds a done ticket of a past release, and says when the search fails', async () => {
            const wrapper = await mountPage()
            await searchFor(wrapper, 'A-1')
            expect(titlesOf(wrapper)).toEqual(['0.9.0'])
            expect(rowsOf(wrapper, 3)).toEqual(['A-1'])

            vi.mocked(api.releaseList).mockRejectedValue(new Error('Service Unavailable'))
            await searchFor(wrapper, 'B-1')
            const error = wrapper.get('[data-testid="release-search-error"]')
            expect(error.text()).toContain('Service Unavailable')
            expect(wrapper.text()).not.toContain('No releases match')

            vi.mocked(api.releaseList).mockImplementation(answerList)
            await error.get('button').trigger('click')
            await flushPromises()
            expect(wrapper.find('[data-testid="release-search-error"]').exists()).toBe(false)
            expect(titlesOf(wrapper)).toEqual(['0.10.0 (Autumn)'])
            expect(rowsOf(wrapper, 1)).toEqual(['B-1'])
        })
    })

    it('searches releases by version, label and notes, and tickets by ID and title (DEV-1320)', async () => {
        const wrapper = await mountPage()

        // A release that matches shows all its tickets.
        await searchFor(wrapper, 'autumn')
        expect(router.replace).toHaveBeenLastCalledWith({ query: { q: 'autumn' } })
        expect(titlesOf(wrapper)).toEqual(['0.10.0 (Autumn)'])
        expect(rowsOf(wrapper, 1)).toEqual(['A-2', 'A-3', 'B-2'])

        await searchFor(wrapper, '0.9')
        expect(titlesOf(wrapper)).toEqual(['0.9.0'])

        // Ticket hits show only the matching tickets, and open a collapsed released release.
        await searchFor(wrapper, 'b-2')
        expect(titlesOf(wrapper)).toEqual(['0.10.0 (Autumn)'])
        expect(rowsOf(wrapper, 1)).toEqual(['B-2'])
        // Counts stay the release's own.
        expect(groupOf(wrapper, 1).get('[data-testid="release-counts"]').text()).toBe('3 open · 1 done')

        await searchFor(wrapper, 'Task A-1')
        expect(titlesOf(wrapper)).toEqual(['0.9.0'])
        expect(groupOf(wrapper, 3).get('button.collapse-btn').attributes('aria-expanded')).toBe('true')
        expect(groupOf(wrapper, 3).get('.group-body').isVisible()).toBe(true)
        expect(rowsOf(wrapper, 3)).toEqual(['A-1'])
        // The backlog is not searched: it stays, folded.
        expect(groupOf(wrapper, 'backlog').get('.collapse-btn').attributes('aria-expanded')).toBe('false')
        expect(groupOf(wrapper, 'backlog').get('[data-testid="release-backlog-count"]').text()).toBe('1 ticket')

        await searchFor(wrapper, 'nothing like this')
        expect(titlesOf(wrapper)).toEqual([])
        expect(wrapper.text()).toContain('No releases match.')
        await wrapper.get('[data-testid="release-clear-filters"]').trigger('click')
        await flushPromises()
        expect(router.replace).toHaveBeenLastCalledWith({ query: {} })
        expect(titlesOf(wrapper)).toEqual(['0.11.0', '0.10.0 (Autumn)', '0.9.0'])
    })

    it('filters by status, together with the search, from the URL (DEV-1320)', async () => {
        router.route.query = { state: 'planned', q: 'task' }
        const wrapper = await mountPage()
        expect((wrapper.get('[data-testid="release-search"]').element as HTMLInputElement).value).toBe('task')
        // 0.11.0 is planned but has no ticket matching "task".
        expect(titlesOf(wrapper)).toEqual(['0.10.0 (Autumn)'])

        const filter = wrapper.get('[data-testid="release-state-filter"]')
        await filter.setValue('released')
        await flushPromises()
        expect(router.replace).toHaveBeenLastCalledWith({ query: { q: 'task', state: 'released' } })
        expect(titlesOf(wrapper)).toEqual(['0.9.0'])

        await searchFor(wrapper, '')
        await filter.setValue('overdue')
        await flushPromises()
        expect(titlesOf(wrapper)).toEqual(['0.10.0 (Autumn)'])

        await filter.setValue('')
        await flushPromises()
        expect(router.replace).toHaveBeenLastCalledWith({ query: {} })
        expect(titlesOf(wrapper)).toHaveLength(3)
    })

    it('moves a found ticket to a release the filter hides (DEV-1320)', async () => {
        vi.mocked(api.releaseMove).mockResolvedValue(assignment('move', 3, ['B-2']))
        const wrapper = await mountPage()
        await searchFor(wrapper, 'B-2')
        expect(titlesOf(wrapper)).toEqual(['0.10.0 (Autumn)'])

        await groupOf(wrapper, 1).get('input[aria-label="Select B-2"]').setValue(true)
        const target = wrapper.get('[data-testid="release-bulk-target"]')
        expect(target.findAll('option').map((option) => option.text())).toEqual(['0.11.0', '0.10.0 (Autumn)', '0.9.0'])
        await target.setValue('3')
        await wrapper.get('[data-testid="release-bulk-move"]').trigger('click')
        await flushPromises()
        expect(api.releaseMove).toHaveBeenCalledWith({ release: 3, from: 1, tasks: ['B-2'] })
    })

    it('reloads on a release_changed event', async () => {
        vi.useFakeTimers()
        try {
            await mountPage()
            const before = vi.mocked(api.releaseList).mock.calls.length
            events.handlers.get('release_changed')?.()
            await vi.advanceTimersByTimeAsync(300)
            expect(vi.mocked(api.releaseList).mock.calls.length).toBe(before + 1)
        } finally {
            vi.useRealTimers()
        }
    })

    function requestCounts(): [number, number, number, number] {
        const count = (method: (...args: never[]) => unknown) => vi.mocked(method).mock.calls.length
        return [count(api.listTasks), count(api.releaseList), count(api.releaseGet), count(api.releaseBacklog)]
    }

    /** `releases/backlog?ids=` answers: rows of the named tickets, their backlog positions and the total. */
    function whereAnswer(rows: TaskDTO[], positions: Record<string, number>, total: number) {
        return { status: 'ok', total, count: 0, limit: 0, offset: 0, tasks: [], named: rows, positions }
    }

    function backlogIdsCalls() {
        return vi.mocked(api.releaseBacklog).mock.calls.filter(([params]) => params?.ids)
    }

    it('patches a changed ticket in place with one small request (DEV-1365)', async () => {
        vi.useFakeTimers()
        try {
            const wrapper = await mountPage()
            vi.mocked(api.releaseBacklog).mockResolvedValue(
                whereAnswer([{ ...task('A-2', [1]), title: 'Renamed', status: 'InProgress' }], { 'A-9': 0 }, 1),
            )
            const [tasks, lists, gets, backlogs] = requestCounts()
            for (let index = 0; index < 5; index += 1) events.handlers.get('task_updated')?.({ data: '{"id":"A-2"}' })
            await vi.advanceTimersByTimeAsync(300)
            await flushPromises()
            expect(requestCounts()).toEqual([tasks, lists, gets, backlogs + 1])
            expect(api.releaseBacklog).toHaveBeenLastCalledWith({ ids: 'A-2,A-9' })
            expect(groupOf(wrapper, 1).text()).toContain('Renamed')
        } finally {
            vi.useRealTimers()
        }
    })

    it('reloads when a ticket joins a release or turns done (DEV-1365)', async () => {
        vi.useFakeTimers()
        try {
            await mountPage()
            const lists = vi.mocked(api.releaseList).mock.calls.length
            vi.mocked(api.releaseBacklog)
                .mockResolvedValueOnce(whereAnswer([task('A-7', [2])], { 'A-9': 0 }, 1))
                .mockResolvedValueOnce(whereAnswer([task('A-3', [1], true)], { 'A-9': 0 }, 1))
            events.handlers.get('task_updated')?.({ data: '{"id":"A-7"}' })
            // A ticket that was not on the page: the counts are asked for again, once the changes settle.
            await vi.advanceTimersByTimeAsync(300)
            await flushPromises()
            expect(vi.mocked(api.releaseList).mock.calls.length).toBe(lists)
            await vi.advanceTimersByTimeAsync(1000)
            await flushPromises()
            expect(vi.mocked(api.releaseList).mock.calls.length).toBe(lists + 1)
            events.handlers.get('task_updated')?.({ data: '{"id":"A-3"}' })
            await vi.advanceTimersByTimeAsync(1100)
            await flushPromises()
            expect(vi.mocked(api.releaseList).mock.calls.length).toBe(lists + 2)
        } finally {
            vi.useRealTimers()
        }
    })

    describe('on a backlog of several pages (DEV-1365)', () => {
        const rows = (from: number, to: number) =>
            Array.from({ length: to - from + 1 }, (_, index) => task(`P-${from + index}`))
        let where = whereAnswer([], {}, 120)

        beforeEach(() => {
            vi.useFakeTimers()
            vi.mocked(api.releaseBacklog).mockImplementation(async (params = {}) => {
                if (params.ids) return where
                const offset = params.offset ?? 0
                return { status: 'ok', total: 120, count: 50, limit: 50, offset, tasks: rows(offset + 1, offset + 50) }
            })
        })
        afterEach(() => vi.useRealTimers())

        async function changed(ids: string[]) {
            for (const id of ids) events.handlers.get('task_updated')?.({ data: JSON.stringify({ id }) })
            await vi.advanceTimersByTimeAsync(1100)
            await flushPromises()
        }

        it('answers an edit of a ticket on another page with one request and updates the page count', async () => {
            const wrapper = await mountPage()
            const before = requestCounts()
            where = whereAnswer(
                [{ ...task('P-80'), title: 'Renamed' }, task('P-1'), task('P-50')],
                { 'P-80': 79, 'P-1': 0, 'P-50': 49 },
                121,
            )
            await changed(['P-80'])
            expect(requestCounts()).toEqual([before[0], before[1], before[2], before[3] + 1])
            expect(backlogIdsCalls().pop()?.[0]).toEqual({ ids: 'P-80,P-1,P-50' })
            expect(wrapper.text()).toContain('of 3')
        })

        it('places a ticket entering the shown page as another leaves the backlog, the total unchanged', async () => {
            const wrapper = await mountPage()
            const before = requestCounts()
            // Q-1 reopened onto page 1, Q-2 turned done: still 120 tickets, P-50 moves to page 2.
            where = whereAnswer(
                [task('Q-1'), task('Q-2', [], true), task('P-1'), task('P-50')],
                { 'Q-1': 29, 'P-1': 0, 'P-50': 50 },
                120,
            )
            await changed(['Q-1', 'Q-2'])
            expect(requestCounts()).toEqual([before[0], before[1], before[2], before[3] + 1])
            const shown = rowsOf(wrapper, 'backlog')
            expect(shown).toHaveLength(50)
            expect(shown[29]).toBe('Q-1')
            expect(shown[shown.length - 1]).toBe('P-49')
        })

        it('moves an edited row to where the backlog now sorts it', async () => {
            const wrapper = await mountPage()
            const before = requestCounts()
            // The backlog sorts recently changed tickets first.
            where = whereAnswer(
                [{ ...task('P-30'), title: 'Renamed' }, task('P-1'), task('P-50')],
                { 'P-30': 0, 'P-1': 1, 'P-50': 49 },
                120,
            )
            await changed(['P-30'])
            expect(requestCounts()).toEqual([before[0], before[1], before[2], before[3] + 1])
            expect(backlogIdsCalls().pop()?.[0]).toEqual({ ids: 'P-30,P-1,P-50' })
            const shown = rowsOf(wrapper, 'backlog')
            expect(shown.slice(0, 3)).toEqual(['P-30', 'P-1', 'P-2'])
            expect(shown).toHaveLength(50)
            expect(groupOf(wrapper, 'backlog').text()).toContain('Renamed')
        })

        it('keeps asking while a burst brings new tickets, without a reload (DEV-1548)', async () => {
            const wrapper = await mountPage()
            const lists = vi.mocked(api.releaseList).mock.calls.length
            const asked = backlogIdsCalls().length
            // Each answer already counts the next written ticket, whose event comes after it.
            const anchors = [task('P-1'), task('P-50')]
            where = whereAnswer([task('P-30'), ...anchors], { 'P-30': 1, 'P-1': 2, 'P-50': 50 }, 120)
            await changed(['P-30'])
            where = whereAnswer(
                [task('P-80'), task('P-30'), ...anchors],
                { 'P-80': 1, 'P-30': 2, 'P-1': 3, 'P-50': 51 },
                120,
            )
            await changed(['P-80'])
            where = whereAnswer(
                [task('P-81'), task('P-80'), task('P-30'), ...anchors],
                { 'P-81': 0, 'P-80': 1, 'P-30': 2, 'P-1': 3, 'P-50': 51 },
                120,
            )
            await changed(['P-81'])
            expect(backlogIdsCalls()).toHaveLength(asked + 3)
            expect(vi.mocked(api.releaseList).mock.calls.length).toBe(lists)
            expect(rowsOf(wrapper, 'backlog').slice(0, 4)).toEqual(['P-81', 'P-80', 'P-30', 'P-1'])
        })

        it('reloads a later page, after asking once more, when a ticket leaves an earlier one as another joins after it', async () => {
            const wrapper = await mountPage()
            await groupOf(wrapper, 'backlog').get('button[aria-label="Page 2"]').trigger('click')
            await flushPromises()
            expect(rowsOf(wrapper, 'backlog')[0]).toBe('P-51')
            const lists = vi.mocked(api.releaseList).mock.calls.length
            // P-3 turned done on page 1, Q-9 joined at the end: page 2 starts one ticket later.
            where = whereAnswer(
                [task('P-3', [], true), task('Q-9'), task('P-51'), task('P-100')],
                { 'Q-9': 119, 'P-51': 49, 'P-100': 98 },
                120,
            )
            const asked = backlogIdsCalls().length
            await changed(['P-3', 'Q-9'])
            // First asked once more, in case an event was still on its way.
            expect(vi.mocked(api.releaseList).mock.calls.length).toBe(lists)
            expect(backlogIdsCalls()).toHaveLength(asked + 1)
            await vi.advanceTimersByTimeAsync(1100)
            await flushPromises()
            expect(backlogIdsCalls()).toHaveLength(asked + 2)
            expect(vi.mocked(api.releaseList).mock.calls.length).toBe(lists + 1)
            expect(rowsOf(wrapper, 'backlog')[0]).toBe('P-51')
        })
    })
})
