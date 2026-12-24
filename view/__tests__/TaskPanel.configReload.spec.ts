import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-1745: an open panel follows config changes, so the tag dialog offers what the project allows now.

const api = vi.hoisted(() => ({
    getTask: vi.fn(),
    showConfig: vi.fn(),
    updateTask: vi.fn(),
    addTask: vi.fn(),
    listProjects: vi.fn(),
    listTasks: vi.fn(),
    sprintList: vi.fn(),
    taskHistory: vi.fn(),
    inspectConfig: vi.fn(),
    suggestTasks: vi.fn(),
    whoami: vi.fn(),
}))
const toast = vi.hoisted(() => vi.fn())
vi.mock('../api/client', () => ({ api }))
vi.mock('../components/toast', () => ({ showToast: toast }))

import TaskPanel from '../components/TaskPanel.vue'

// Never cleared: useSse shares one stream, which can outlive a test.
const streams: FakeEventSource[] = []
class FakeEventSource extends EventTarget {
    static CONNECTING = 0
    static OPEN = 1
    static CLOSED = 2
    readyState = 1
    constructor() {
        super()
        streams.push(this)
    }
    close() {
        this.readyState = 2
    }
}

const task = {
    id: 'A-1',
    title: 'Original title',
    status: 'Open',
    priority: 'Medium',
    task_type: 'Task',
    tags: ['legacy'],
    sprints: [],
    relationships: {},
    comments: [],
    references: [],
    history: [],
    custom_fields: {},
    modified: '2026-10-01T10:00:00Z',
}
const configWith = (tags: string[]) => ({
    issue_states: ['Open', 'Done'],
    issue_priorities: ['Medium', 'High'],
    issue_types: ['Task'],
    default_project: 'A',
    tags,
    custom_fields: ['*'],
})

let wrapper: VueWrapper
const vm = () => wrapper.vm as any

function openPanel() {
    wrapper = mount(TaskPanel, {
        props: { open: true, taskId: 'A-1', initialProject: 'A' },
        global: { stubs: { Teleport: true } },
        attachTo: document.body,
    })
}

async function openTagDialog(typed: string) {
    await wrapper.get('[data-testid="tags-add"]').trigger('click')
    await wrapper.get('#task-panel-tags-input').setValue(typed)
}

async function streamEvent(event: Event) {
    streams.filter((stream) => stream.readyState === 1).forEach((stream) => stream.dispatchEvent(event))
    await flushPromises()
}
const configUpdated = () => streamEvent(new MessageEvent('config_updated', { data: '{}' }))

const suggestions = () => wrapper.findAll('.task-panel__tag-suggestion-label').map((label) => label.text())

beforeEach(() => {
    vi.stubGlobal('EventSource', FakeEventSource)
    vi.resetAllMocks()
    localStorage.clear()
    api.listProjects.mockResolvedValue({ projects: [{ prefix: 'A' }], total: 1 })
    api.listTasks.mockResolvedValue({ tasks: [], total: 0 })
    api.sprintList.mockResolvedValue({ sprints: [], missing_sprints: [] })
    api.taskHistory.mockResolvedValue([])
    api.inspectConfig.mockResolvedValue({ effective: { remotes: {} } })
    api.suggestTasks.mockResolvedValue([])
    api.whoami.mockResolvedValue('')
    api.showConfig.mockResolvedValue(configWith(['backend', 'bakery']))
    api.getTask.mockImplementation(async () => structuredClone(task))
})

afterEach(() => {
    wrapper.unmount()
    vi.unstubAllGlobals()
    document.body.innerHTML = ''
})

describe('TaskPanel config changes (DEV-1745)', () => {
    it('offers the tags of the changed list and keeps the rest of the panel', async () => {
        openPanel()
        await flushPromises()
        await openTagDialog('ba')
        expect(suggestions()).toEqual(['backend', 'bakery'])
        vm().form.title = 'Unsaved title'

        let answer!: (config: unknown) => void
        api.showConfig.mockReturnValue(new Promise((resolve) => (answer = resolve)))
        await configUpdated()
        expect(vm().statusOptions).toEqual(['Open', 'Done'])
        answer(configWith(['backend', 'bar']))
        await flushPromises()

        expect(suggestions()).toEqual(['backend', 'bar'])
        expect(vm().form.tags).toEqual(['legacy'])
        expect(vm().form.title).toBe('Unsaved title')
        expect((wrapper.get('#task-panel-tags-input').element as HTMLInputElement).value).toBe('ba')
        expect(api.updateTask).not.toHaveBeenCalled()
    })

    it('tells about the typed tag when the list closes or opens', async () => {
        api.showConfig.mockResolvedValue(configWith(['*']))
        openPanel()
        await flushPromises()
        await openTagDialog('other')
        expect(wrapper.find('.task-panel__tag-hint').exists()).toBe(false)

        api.showConfig.mockResolvedValue(configWith(['backend']))
        await configUpdated()
        expect(wrapper.get('.task-panel__tag-hint').text()).toContain('isn’t configured')

        api.showConfig.mockResolvedValue(configWith(['*']))
        await configUpdated()
        expect(wrapper.find('.task-panel__tag-hint').exists()).toBe(false)
    })

    it('loads the config again when it changed during the first load', async () => {
        let answer!: (config: unknown) => void
        api.showConfig.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)))
        api.showConfig.mockResolvedValue(configWith(['bar']))
        openPanel()
        await flushPromises()
        await configUpdated()
        answer(configWith(['backend']))
        await flushPromises()
        await openTagDialog('ba')
        expect(suggestions()).toEqual(['bar'])
    })

    it('catches up after a reconnect', async () => {
        openPanel()
        await flushPromises()
        await openTagDialog('ba')
        api.showConfig.mockResolvedValue(configWith(['bar']))
        await streamEvent(new Event('open'))
        expect(suggestions()).toEqual(['bar'])
    })

    it('keeps the last list when the reload fails, and reloads at the next change', async () => {
        openPanel()
        await flushPromises()
        await openTagDialog('ba')
        api.showConfig.mockRejectedValue(new Error('offline'))
        await configUpdated()
        expect(suggestions()).toEqual(['backend', 'bakery'])
        expect(toast).not.toHaveBeenCalled()

        api.showConfig.mockResolvedValue(configWith(['bar']))
        await configUpdated()
        expect(suggestions()).toEqual(['bar'])
    })
})
