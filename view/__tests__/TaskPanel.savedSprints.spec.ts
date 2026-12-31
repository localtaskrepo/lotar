import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'

const api = vi.hoisted(() => ({
    getTask: vi.fn(),
    sprintAdd: vi.fn(),
    sprintRemove: vi.fn(),
    whoami: vi.fn(async () => 'tester'),
    listTasks: vi.fn(async () => ({ status: 'ok', count: 0, total: 0, limit: 200, offset: 0, tasks: [] })),
    showConfig: vi.fn(async () => ({})),
}))

vi.mock('../api/client', () => ({ api }))

vi.mock('../components/toast', () => ({ showToast: vi.fn() }))

vi.mock('../composables/useProjects', () => ({
    useProjects: () => ({
        projects: ref([{ prefix: 'DEMO', name: 'Demo Project' }]),
        status: ref('ready'),
        refresh: vi.fn(async () => {}),
    }),
}))

vi.mock('../composables/useConfig', () => ({
    useConfig: () => ({
        statuses: ref(['Open', 'Closed']),
        priorities: ref(['Low', 'Medium', 'High']),
        types: ref(['bug', 'feature']),
        tags: ref([]),
        customFields: ref([]),
        offeredCustomFields: ref([]),
        members: ref([]),
        defaults: {
            value: {
                project: 'DEMO',
                status: 'Open',
                priority: 'Medium',
                type: 'bug',
                reporter: '',
                assignee: '',
                tags: [],
            },
        },
        refresh: vi.fn(async () => {}),
    }),
}))

const sprintsStore = {
    sprints: ref<any[]>([]),
    loading: ref(false),
    missingSprints: ref<number[]>([]),
    active: ref<any[]>([]),
    refresh: vi.fn(async (_force?: boolean) => {}),
}

vi.mock('../composables/useSprints', () => ({ useSprints: () => sprintsStore }))

import TaskPanel from '../components/TaskPanel.vue'
import { showToast } from '../components/toast'

const STALE_LIST = 'Updated sprint list may be stale; refresh later.'
const STALE_TASK = 'Task view may be out of date; refresh to confirm changes.'

function savedTask(sprints: number[], id = 'DEMO-200') {
    return {
        id,
        title: 'Sprint task',
        status: 'Open',
        priority: 'Medium',
        task_type: 'bug',
        reporter: '',
        assignee: '',
        due_date: '',
        effort: '',
        description: '',
        tags: [],
        sprints,
        relationships: {},
        comments: [],
        references: [],
        history: [],
        custom_fields: {},
    }
}

function answer(action: 'add' | 'remove', sprintId: number, modified: string[]) {
    return {
        status: 'ok',
        action,
        sprint_id: sprintId,
        sprint_label: `Sprint ${sprintId}`,
        modified,
        unchanged: modified.length ? [] : ['DEMO-200'],
    }
}

function deferred<T>() {
    let resolve!: (value: T) => void
    let reject!: (error: Error) => void
    const promise = new Promise<T>((onResolve, onReject) => {
        resolve = onResolve
        reject = onReject
    })
    return { promise, resolve, reject }
}

let wrapper: VueWrapper

const dialog = () => wrapper.find('[data-testid="sprint-assign-dialog"]')
const submitButton = () => dialog().find('button[type="submit"]')
const removeButton = (id: number) => wrapper.find(`button[aria-label="Remove #${id} Sprint ${id}"]`)
const toasts = () => vi.mocked(showToast).mock.calls.map(([message]) => message)

/** The two ways to change a saved ticket's sprint: DEMO-200 is in sprint 101; the dialog adds 103, the chip removes 101. */
const surfaces = [
    {
        name: 'dialog',
        request: api.sprintAdd,
        payload: { tasks: ['DEMO-200'], sprint: 103, cleanup_missing: true },
        changed: answer('add', 103, ['DEMO-200']),
        unchanged: answer('add', 103, []),
        sprintsAfter: [101, 103],
        done: 'Assigned 1 task to Sprint 103',
        noop: 'No changes applied',
        failed: 'Failed to assign sprint',
        control: submitButton,
        async start() {
            await wrapper.find('button[aria-label="Assign sprint"]').trigger('click')
            await dialog().find('select').setValue('103')
            await dialog().trigger('submit')
        },
        retry: () => dialog().trigger('submit'),
    },
    {
        name: 'chip remove button',
        request: api.sprintRemove,
        payload: { tasks: ['DEMO-200'], sprint: 101, cleanup_missing: true },
        changed: answer('remove', 101, ['DEMO-200']),
        unchanged: answer('remove', 101, []),
        sprintsAfter: [],
        done: 'Removed 1 task from Sprint 101',
        noop: 'No sprints removed',
        failed: 'Failed to remove sprint',
        control: () => removeButton(101),
        start: () => removeButton(101).trigger('click'),
        retry: () => removeButton(101).trigger('click'),
    },
]

describe('TaskPanel sprint changes on a saved ticket (DEV-2470)', () => {
    beforeEach(async () => {
        const sprints = [101, 103].map((id) => ({
            id,
            label: `Sprint ${id}`,
            display_name: `Sprint ${id}`,
            state: 'active',
        }))
        sprintsStore.sprints.value = sprints
        sprintsStore.active.value = sprints
        sprintsStore.refresh.mockReset().mockResolvedValue(undefined)
        api.getTask.mockReset().mockResolvedValue(savedTask([101]))
        api.sprintAdd.mockReset()
        api.sprintRemove.mockReset()
        vi.spyOn(console, 'warn').mockImplementation(() => {})
        wrapper = mount(TaskPanel, {
            props: { open: true, taskId: 'DEMO-200' },
            global: { stubs: { Teleport: true } },
            attachTo: document.body,
        })
        await flushPromises()
        // What opening the panel loaded and said doesn't count.
        sprintsStore.refresh.mockClear()
        api.getTask.mockClear()
        vi.mocked(showToast).mockClear()
    })

    afterEach(() => {
        wrapper.unmount()
        vi.restoreAllMocks()
    })

    describe.each(surfaces)('$name', (surface) => {
        it('shows the change and refreshes the sprint list and the ticket', async () => {
            const request = deferred<typeof surface.changed>()
            surface.request.mockReturnValue(request.promise)
            api.getTask.mockResolvedValue(savedTask(surface.sprintsAfter))

            await surface.start()
            expect(surface.control().attributes('disabled')).toBeDefined()
            request.resolve(surface.changed)
            await flushPromises()

            expect(surface.request.mock.calls).toEqual([[surface.payload]])
            expect(toasts()).toEqual([surface.done])
            expect(sprintsStore.refresh.mock.calls).toEqual([[true]])
            expect(api.getTask.mock.calls.map(([id]) => id)).toEqual(['DEMO-200'])
            expect([101, 103].filter((id) => removeButton(id).exists())).toEqual(surface.sprintsAfter)
            expect(dialog().exists()).toBe(false)
        })

        it('says that nothing changed and sends no refresh', async () => {
            surface.request.mockResolvedValue(surface.unchanged)

            await surface.start()
            await flushPromises()

            expect(toasts()).toEqual([surface.noop])
            expect(sprintsStore.refresh).not.toHaveBeenCalled()
            expect(api.getTask).not.toHaveBeenCalled()
            expect(dialog().exists()).toBe(false)
            expect(removeButton(101).attributes('disabled')).toBeUndefined()
        })

        it.each([
            { error: new Error('Sprint file is locked'), shown: 'Sprint file is locked' },
            { error: new Error(''), shown: surface.failed },
        ])('shows a failed request as "$shown" and lets the user try again', async ({ error, shown }) => {
            surface.request.mockRejectedValueOnce(error).mockResolvedValueOnce(surface.changed)

            await surface.start()
            await flushPromises()

            expect(toasts()).toEqual([shown])
            expect(sprintsStore.refresh).not.toHaveBeenCalled()
            expect(api.getTask).not.toHaveBeenCalled()
            expect(surface.control().attributes('disabled')).toBeUndefined()

            await surface.retry()
            await flushPromises()

            expect(surface.request.mock.calls).toEqual([[surface.payload], [surface.payload]])
            expect(toasts()).toEqual([shown, surface.done])
            expect(dialog().exists()).toBe(false)
        })

        it('says the sprint list may be stale when its refresh fails, and still reloads the ticket', async () => {
            surface.request.mockResolvedValue(surface.changed)
            sprintsStore.refresh.mockRejectedValue(new Error('offline'))

            await surface.start()
            await flushPromises()

            expect(toasts()).toEqual([surface.done, STALE_LIST])
            expect(api.getTask).toHaveBeenCalledTimes(1)
            expect(dialog().exists()).toBe(false)
        })

        it('says the ticket may be out of date when its reload fails', async () => {
            surface.request.mockResolvedValue(surface.changed)
            api.getTask.mockRejectedValue(new Error('offline'))

            await surface.start()
            await flushPromises()

            expect(toasts()).toEqual([surface.done, 'offline', STALE_TASK])
            expect(dialog().exists()).toBe(false)
            expect(removeButton(101).attributes('disabled')).toBeUndefined()
        })
    })

    it('does not call the ticket out of date when it is gone: the panel says so itself', async () => {
        api.sprintRemove.mockResolvedValue(answer('remove', 101, ['DEMO-200']))
        api.getTask.mockRejectedValue(Object.assign(new Error('not found'), { status: 404 }))

        await removeButton(101).trigger('click')
        await flushPromises()

        expect(toasts()).toEqual(['Removed 1 task from Sprint 101'])
        expect(wrapper.find('[data-testid="task-panel-missing"]').exists()).toBe(true)
    })

    it('does not call the ticket out of date when the panel shows another one before the reload fails', async () => {
        const reload = deferred<ReturnType<typeof savedTask>>()
        api.sprintRemove.mockResolvedValue(answer('remove', 101, ['DEMO-200']))
        api.getTask.mockImplementation((id: string) =>
            id === 'DEMO-200' ? reload.promise : Promise.reject(new Error('other ticket failed')),
        )

        await removeButton(101).trigger('click')
        await flushPromises()
        await wrapper.setProps({ taskId: 'DEMO-201' })
        await flushPromises()
        reload.reject(new Error('offline'))
        await flushPromises()

        expect(toasts()).not.toContain(STALE_TASK)
        expect(toasts()).not.toContain('offline')
    })

    it('does not call the ticket out of date while a newer reload of it still runs', async () => {
        const older = deferred<ReturnType<typeof savedTask>>()
        const newer = deferred<ReturnType<typeof savedTask>>()
        api.sprintRemove.mockResolvedValue(answer('remove', 101, ['DEMO-200']))
        api.getTask.mockReturnValueOnce(older.promise).mockReturnValueOnce(newer.promise)

        await removeButton(101).trigger('click')
        await flushPromises()
        void (wrapper.vm as any).reloadTask()
        older.reject(new Error('offline'))
        await flushPromises()
        newer.resolve(savedTask([]))
        await flushPromises()

        expect(api.getTask).toHaveBeenCalledTimes(2)
        expect(toasts()).toEqual(['Removed 1 task from Sprint 101'])
        expect(removeButton(101).exists()).toBe(false)
    })
})
