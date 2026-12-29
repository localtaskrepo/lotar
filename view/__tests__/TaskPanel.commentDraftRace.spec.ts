import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-2114: the answer to a comment request must not drop what the user typed
// on the same ticket since the request started.

const api = vi.hoisted(() => ({
    getTask: vi.fn(),
    showConfig: vi.fn(),
    updateTask: vi.fn(),
    listProjects: vi.fn(),
    listTasks: vi.fn(),
    sprintList: vi.fn(),
    taskHistory: vi.fn(),
    inspectConfig: vi.fn(),
    suggestTasks: vi.fn(),
    whoami: vi.fn(),
    addComment: vi.fn(),
    updateComment: vi.fn(),
    deleteComment: vi.fn(),
    attachmentInfo: vi.fn(),
}))
const showToast = vi.hoisted(() => vi.fn())
vi.mock('../api/client', () => ({ api }))
vi.mock('../components/toast', () => ({ showToast, dismissToast: vi.fn() }))

import TaskPanel from '../components/TaskPanel.vue'
import { _resetTaskStore } from '../composables/useTaskStore'

function deferred<T = any>() {
    let resolve!: (value: T) => void
    let reject!: (error: Error) => void
    const promise = new Promise<T>((yes, no) => {
        resolve = yes
        reject = no
    })
    return { promise, resolve, reject }
}

function task(texts = ['first', 'second'], extra: Record<string, unknown> = {}) {
    return {
        id: 'A-1',
        title: 'A-1 title',
        status: 'Open',
        priority: 'Medium',
        task_type: 'Task',
        reporter: '',
        assignee: '',
        description: '',
        tags: [],
        sprints: [],
        relationships: {},
        comments: texts.map((text, i) => ({ author: 'me', date: `2026-12-01T10:0${i}:00Z`, text })),
        references: [],
        history: [],
        custom_fields: {},
        ...extra,
    }
}

let wrapper: VueWrapper
const NEW = '.task-panel__comment-editor textarea'
const EDIT = '.task-panel__comment-edit'
const text = (selector: string) => (wrapper.get(selector).element as HTMLTextAreaElement).value
const button = (label: string) => wrapper.findAll('button').find((b) => b.text() === label)!
const comment = (nth: number) => wrapper.findAll('.task-panel__comment')[nth]!
const clickEdit = (nth: number) =>
    comment(nth)
        .findAll('button')
        .find((b) => b.text() === 'Edit')!
        .trigger('click')
const editorOn = (nth: number) => comment(nth).find(EDIT).exists()

beforeEach(async () => {
    vi.resetAllMocks()
    _resetTaskStore()
    localStorage.clear()
    api.listProjects.mockResolvedValue({ projects: [{ prefix: 'A' }], total: 1 })
    api.listTasks.mockResolvedValue({ tasks: [], total: 0 })
    api.sprintList.mockResolvedValue({ sprints: [], missing_sprints: [] })
    api.taskHistory.mockResolvedValue([])
    api.inspectConfig.mockResolvedValue({ effective: { remotes: {} } })
    api.suggestTasks.mockResolvedValue([])
    api.whoami.mockResolvedValue('')
    api.showConfig.mockResolvedValue({
        issue_states: ['Open', 'Done'],
        issue_priorities: ['Medium', 'High'],
        issue_types: ['Task'],
        default_project: 'A',
        tags: ['*'],
        custom_fields: ['*'],
    })
    api.getTask.mockResolvedValue(task())
    api.attachmentInfo.mockResolvedValue({ items: [] })
    wrapper = mount(TaskPanel, {
        props: { open: true, taskId: 'A-1', initialProject: 'A' },
        global: { stubs: { Teleport: true } },
        attachTo: document.body,
    })
    await flushPromises()
})

afterEach(() => {
    wrapper.unmount()
    _resetTaskStore()
    document.body.innerHTML = ''
})

describe('new comment while one is being sent', () => {
    let slow: ReturnType<typeof deferred>
    beforeEach(async () => {
        slow = deferred()
        api.addComment.mockReturnValueOnce(slow.promise)
        await wrapper.get(NEW).setValue(' third ')
        await wrapper.get('[aria-label="Add comment"]').trigger('click')
    })

    it('empties the unchanged field', async () => {
        expect(api.addComment).toHaveBeenCalledWith('A-1', 'third')
        slow.resolve(task(['first', 'second', 'third']))
        await flushPromises()
        expect(text(NEW)).toBe('')
        expect(wrapper.findAll('.task-panel__comment')).toHaveLength(3)
    })

    it('keeps text typed since', async () => {
        await wrapper.get(NEW).setValue('a fourth one')
        slow.resolve(task(['first', 'second', 'third']))
        await flushPromises()
        expect(text(NEW)).toBe('a fourth one')
        expect(wrapper.findAll('.task-panel__comment')).toHaveLength(3)
    })

    it('keeps the text of a failed send and shows the error', async () => {
        slow.reject(new Error('server busy'))
        await flushPromises()
        expect(text(NEW)).toBe(' third ')
        expect(showToast).toHaveBeenCalledWith('server busy')
    })

    it('keeps an open comment editor with its text', async () => {
        await clickEdit(1)
        await wrapper.get(EDIT).setValue('second, edited')
        slow.resolve(task(['first', 'second', 'third']))
        await flushPromises()
        expect(editorOn(1)).toBe(true)
        expect(text(EDIT)).toBe('second, edited')
    })
})

describe('comment editor while an edit is being saved', () => {
    let slow: ReturnType<typeof deferred>
    beforeEach(async () => {
        slow = deferred()
        api.updateComment.mockReturnValueOnce(slow.promise)
        await clickEdit(0)
        await wrapper.get(EDIT).setValue('first, edited')
        await button('Save').trigger('click')
    })

    it('closes the editor once saved', async () => {
        expect(api.updateComment).toHaveBeenCalledWith('A-1', 0, 'first, edited', 'first')
        slow.resolve(task(['first, edited', 'second']))
        await flushPromises()
        expect(wrapper.find(EDIT).exists()).toBe(false)
    })

    it('stays open with its text, unlocked, when the save fails', async () => {
        slow.reject(new Error('server busy'))
        await flushPromises()
        expect(editorOn(0)).toBe(true)
        expect(text(EDIT)).toBe('first, edited')
        expect(button('Save').attributes('disabled')).toBeUndefined()
        expect(showToast).toHaveBeenCalledWith('server busy')
    })

    it.each(['saved', 'failed'])("keeps another comment's editor when the first save has %s", async (outcome) => {
        await clickEdit(1)
        await wrapper.get(EDIT).setValue('second, edited')
        if (outcome === 'saved') slow.resolve(task(['first, edited', 'second']))
        else slow.reject(new Error('server busy'))
        await flushPromises()
        expect(editorOn(1)).toBe(true)
        expect(text(EDIT)).toBe('second, edited')
        expect(button('Save').attributes('disabled')).toBeUndefined()
        expect(showToast.mock.calls).toEqual(outcome === 'saved' ? [] : [['server busy']])
    })

    it.each(['saved', 'failed'])(
        "leaves another editor's save lock alone when the first save has %s",
        async (outcome) => {
            const second = deferred()
            api.updateComment.mockReturnValueOnce(second.promise)
            await clickEdit(1)
            await wrapper.get(EDIT).setValue('second, edited')
            await button('Save').trigger('click')
            if (outcome === 'saved') slow.resolve(task(['first, edited', 'second']))
            else slow.reject(new Error('server busy'))
            await flushPromises()
            expect(editorOn(1)).toBe(true)
            expect(button('Save').attributes('disabled')).toBeDefined()

            second.resolve(task(['first, edited', 'second, edited']))
            await flushPromises()
            expect(wrapper.find(EDIT).exists()).toBe(false)
        },
    )
})

it('keeps an open comment editor when another field is saved', async () => {
    api.updateTask.mockResolvedValue(task(undefined, { status: 'Done' }))
    await clickEdit(1)
    await wrapper.get(EDIT).setValue('second, edited')
    await (wrapper.vm as any).updateStatus('Done')
    await flushPromises()
    expect(api.updateTask).toHaveBeenCalled()
    expect(editorOn(1)).toBe(true)
    expect(text(EDIT)).toBe('second, edited')
})

it('closes an open comment editor when the task is reloaded', async () => {
    await clickEdit(1)
    await (wrapper.vm as any).reloadTask()
    await flushPromises()
    expect(wrapper.find(EDIT).exists()).toBe(false)
})
