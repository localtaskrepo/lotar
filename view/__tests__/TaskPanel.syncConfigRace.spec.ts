import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-2107: the panel's sync remotes and reference links come from the shown
// ticket's project, also when another project's settings answer late or fail.

const api = vi.hoisted(() => ({
    getTask: vi.fn(),
    showConfig: vi.fn(),
    listProjects: vi.fn(),
    listTasks: vi.fn(),
    sprintList: vi.fn(),
    taskHistory: vi.fn(),
    inspectConfig: vi.fn(),
    suggestTasks: vi.fn(),
    whoami: vi.fn(),
    attachmentInfo: vi.fn(),
    syncPull: vi.fn(),
}))
vi.mock('../api/client', () => ({ api }))
vi.mock('../components/toast', () => ({ showToast: vi.fn(), dismissToast: vi.fn() }))

import TaskPanel from '../components/TaskPanel.vue'
import { _resetTaskStore } from '../composables/useTaskStore'

function deferred<T>() {
    let resolve!: (value: T) => void
    let reject!: (error: Error) => void
    const promise = new Promise<T>((yes, no) => {
        resolve = yes
        reject = no
    })
    return { promise, resolve, reject }
}

const config = (remote?: string) => ({
    effective: { remotes: remote ? { [remote]: { provider: 'github', repo: `acme/${remote}` } } : {} },
})

const task = (id: string) => ({
    id,
    title: `${id} title`,
    status: 'Open',
    priority: 'Medium',
    task_type: 'Task',
    tags: [],
    sprints: [],
    relationships: {},
    comments: [],
    references: [{ github: '#7' }],
    history: [],
    custom_fields: {},
})

let wrappers: VueWrapper[] = []

async function openPanel(taskId: string) {
    const wrapper = mount(TaskPanel, {
        props: { open: true, taskId, initialProject: 'A' },
        global: { stubs: { Teleport: true } },
        attachTo: document.body,
    })
    wrappers.push(wrapper)
    await flushPromises()
    return wrapper
}

async function switchPanel(wrapper: VueWrapper, taskId: string) {
    await wrapper.setProps({ taskId })
    await flushPromises()
    expect((wrapper.vm as unknown as { task: { id: string } }).task.id).toBe(taskId)
}

const syncButton = (wrapper: VueWrapper) => wrapper.find('.task-panel__header-sync')

async function showReferences(wrapper: VueWrapper) {
    ;(wrapper.vm as unknown as { activityTab: string }).activityTab = 'references'
    await flushPromises()
}

const issueLink = (wrapper: VueWrapper) => wrapper.find('a[href*="/issues/7"]')

beforeEach(() => {
    vi.resetAllMocks()
    _resetTaskStore()
    localStorage.clear()
    api.listProjects.mockResolvedValue({ projects: [{ prefix: 'A' }, { prefix: 'B' }], total: 2 })
    api.listTasks.mockResolvedValue({ tasks: [], total: 0 })
    api.sprintList.mockResolvedValue({ sprints: [], missing_sprints: [] })
    api.taskHistory.mockResolvedValue([])
    api.suggestTasks.mockResolvedValue([])
    api.whoami.mockResolvedValue('')
    api.attachmentInfo.mockResolvedValue({ items: [] })
    api.showConfig.mockResolvedValue({
        issue_states: ['Open', 'Done'],
        issue_priorities: ['Medium'],
        issue_types: ['Task'],
        default_project: 'A',
        tags: ['*'],
        custom_fields: ['*'],
    })
    api.getTask.mockImplementation(async (id: string) => task(id))
})

afterEach(() => {
    wrappers.forEach((wrapper) => wrapper.unmount())
    wrappers = []
    _resetTaskStore()
    document.body.innerHTML = ''
})

describe('TaskPanel sync remotes after switching projects (DEV-2107)', () => {
    it("ignores project A's late answer on a ticket of B", async () => {
        const slowA = deferred<unknown>()
        api.inspectConfig.mockImplementation((p: string) => (p === 'A' ? slowA.promise : Promise.resolve(config())))
        const wrapper = await openPanel('A-1')
        await switchPanel(wrapper, 'B-1')
        slowA.resolve(config('a-remote'))
        await flushPromises()
        expect(syncButton(wrapper).exists()).toBe(false)
    })

    it("keeps B's remotes when project A fails late", async () => {
        const slowA = deferred<unknown>()
        api.inspectConfig.mockImplementation((p: string) =>
            p === 'A' ? slowA.promise : Promise.resolve(config('b-remote')),
        )
        const wrapper = await openPanel('A-1')
        await switchPanel(wrapper, 'B-1')
        slowA.reject(new Error('server busy'))
        await flushPromises()
        await syncButton(wrapper).trigger('click')
        expect(wrapper.findAll('.task-panel__sync-dialog option').map((o) => o.attributes('value'))).toEqual([
            'b-remote',
            'pull',
            'push',
        ])
    })

    it("offers none of A's remotes while B's settings load, and closes A's open dialog", async () => {
        const slowB = deferred<unknown>()
        api.inspectConfig.mockImplementation((p: string) =>
            p === 'B' ? slowB.promise : Promise.resolve(config('a-remote')),
        )
        const wrapper = await openPanel('A-1')
        await syncButton(wrapper).trigger('click')
        expect(wrapper.find('.task-panel__sync-dialog').exists()).toBe(true)

        await switchPanel(wrapper, 'B-1')
        expect(syncButton(wrapper).exists()).toBe(false)
        expect(wrapper.find('.task-panel__sync-dialog').exists()).toBe(false)

        slowB.resolve(config('b-remote'))
        await flushPromises()
        expect(syncButton(wrapper).exists()).toBe(true)
        expect(wrapper.find('.task-panel__sync-dialog').exists()).toBe(false)
    })

    it('asks again on the next ticket of a project whose settings failed to load', async () => {
        api.inspectConfig.mockRejectedValueOnce(new Error('server busy')).mockResolvedValue(config('a-remote'))
        const wrapper = await openPanel('A-1')
        expect(syncButton(wrapper).exists()).toBe(false)
        await switchPanel(wrapper, 'A-2')
        expect(syncButton(wrapper).exists()).toBe(true)
    })

    it('asks once for several tickets of a project', async () => {
        api.inspectConfig.mockResolvedValue(config('a-remote'))
        const wrapper = await openPanel('A-1')
        await switchPanel(wrapper, 'A-2')
        expect(syncButton(wrapper).exists()).toBe(true)
        expect(api.inspectConfig.mock.calls).toEqual([['A']])
    })

    it('reads the settings again when the panel is reopened', async () => {
        api.inspectConfig.mockResolvedValueOnce(config()).mockResolvedValue(config('a-remote'))
        const wrapper = await openPanel('A-1')
        expect(syncButton(wrapper).exists()).toBe(false)
        await wrapper.setProps({ open: false })
        await flushPromises()
        await wrapper.setProps({ open: true })
        await flushPromises()
        expect(syncButton(wrapper).exists()).toBe(true)
    })
})

describe('TaskPanel reference links after switching projects (DEV-2107)', () => {
    it("ignores project A's late answer and shows no link of A while B loads", async () => {
        const slowA = deferred<unknown>()
        const slowB = deferred<unknown>()
        api.inspectConfig.mockImplementation((p: string) => (p === 'A' ? slowA.promise : slowB.promise))
        const wrapper = await openPanel('A-1')
        await showReferences(wrapper)
        await switchPanel(wrapper, 'B-1')
        await showReferences(wrapper)
        slowA.resolve(config('a-remote'))
        await flushPromises()
        expect(issueLink(wrapper).exists()).toBe(false)
        slowB.resolve(config('b-remote'))
        await flushPromises()
        expect(issueLink(wrapper).attributes('href')).toBe('https://github.com/acme/b-remote/issues/7')
    })

    it("keeps B's link when project A fails late", async () => {
        const slowA = deferred<unknown>()
        api.inspectConfig.mockImplementation((p: string) =>
            p === 'A' ? slowA.promise : Promise.resolve(config('b-remote')),
        )
        const wrapper = await openPanel('A-1')
        await showReferences(wrapper)
        await switchPanel(wrapper, 'B-1')
        await showReferences(wrapper)
        slowA.reject(new Error('server busy'))
        await flushPromises()
        expect(issueLink(wrapper).attributes('href')).toBe('https://github.com/acme/b-remote/issues/7')
    })

    it('asks again after a failed load, then once for the panel, its tab and further tickets', async () => {
        api.inspectConfig.mockRejectedValueOnce(new Error('server busy')).mockResolvedValue(config('a-remote'))
        const wrapper = await openPanel('A-1')
        await showReferences(wrapper)
        expect(issueLink(wrapper).exists()).toBe(false)
        for (const id of ['A-2', 'A-3']) {
            await switchPanel(wrapper, id)
            await showReferences(wrapper)
            expect(issueLink(wrapper).attributes('href')).toBe('https://github.com/acme/a-remote/issues/7')
        }
        expect(api.inspectConfig).toHaveBeenCalledTimes(2)
    })
})
