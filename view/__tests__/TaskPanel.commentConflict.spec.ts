import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-2310: saving a comment edit must not overwrite a version of the comment
// written elsewhere while the editor was open.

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
    restoreComment: vi.fn(),
    answerQuestion: vi.fn(),
    attachmentInfo: vi.fn(),
}))
vi.mock('../api/client', () => ({ api }))
vi.mock('../components/toast', () => ({ showToast: vi.fn(), dismissToast: vi.fn() }))

import type { TaskDTO } from '../api/types'
import TaskPanel from '../components/TaskPanel.vue'
import { showToast } from '../components/toast'
import { _resetTaskStore, useTaskStore } from '../composables/useTaskStore'

const EDIT = '.task-panel__comment-edit'
const CONFLICT = '[data-testid="comment-conflict"]'
const DELETED = 'Comment #1 is deleted; restore it first'

interface Stored {
    author: string
    date: string
    text: string
    deleted_at?: string
}

function task(...texts: string[]) {
    return {
        id: 'A-1',
        title: 'Title',
        status: 'Open',
        priority: 'Medium',
        task_type: 'Task',
        reporter: '',
        assignee: '',
        description: 'Text',
        tags: [],
        sprints: [],
        releases: [],
        relationships: {},
        comments: texts.map((text, index): Stored => ({ author: 'ann', date: `2026-12-01T10:0${index}:00Z`, text })),
        references: [],
        history: [],
        custom_fields: {},
        modified: '2026-12-01T10:00:00Z',
    }
}

let server: ReturnType<typeof task>
let wrapper: VueWrapper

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
    server = task('old text')
    api.getTask.mockImplementation(async () => structuredClone(server))
    // The server's precondition: another stored text than expected is a 409.
    api.updateComment.mockImplementation(async (_id: string, index: number, text: string, expected: string) => {
        const comment = server.comments[index]!
        if (comment.deleted_at) throw new Error(DELETED)
        if (comment.text !== expected) throw Object.assign(new Error('Comment #1 changed'), { status: 409 })
        comment.text = text
        return structuredClone(server)
    })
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

const typed = () => (wrapper.get(EDIT).element as HTMLTextAreaElement).value
const comments = () => wrapper.get('.task-panel__comments').text()

async function click(name: string) {
    await wrapper
        .findAll('button')
        .find((button) => button.text() === name)!
        .trigger('click')
    await flushPromises()
}

async function openEditor(text?: string) {
    await click('Edit')
    if (text !== undefined) await wrapper.get(EDIT).setValue(text)
}

/** An outside change reaches the open panel through the store. */
async function panelHearsOfIt() {
    server.modified = '2026-12-01T11:00:00Z'
    useTaskStore().upsert(structuredClone(server) as unknown as TaskDTO)
    await flushPromises()
}

/** Opens the editor, types, and saves over a comment edited elsewhere meanwhile. */
async function saveOverNewer() {
    await openEditor('old text plus mine')
    server.comments[0]!.text = 'newer text'
    await click('Save')
}

describe('saving a comment edited elsewhere meanwhile (DEV-2310)', () => {
    it('sends nothing when nothing was typed, and shows the newer text', async () => {
        await openEditor()
        server.comments[0]!.text = 'newer text'
        await panelHearsOfIt()
        await click('Save')
        expect(api.updateComment).not.toHaveBeenCalled()
        expect(wrapper.find(EDIT).exists()).toBe(false)
        expect(comments()).toContain('newer text')
    })

    it('writes nothing at first, keeps the typed text and shows the newer one', async () => {
        await saveOverNewer()
        expect(server.comments[0]!.text).toBe('newer text')
        expect(typed()).toBe('old text plus mine')
        expect(wrapper.get(CONFLICT).text()).toContain('newer text')
        expect(showToast).not.toHaveBeenCalled()

        // Saving again is no way around the choice.
        await wrapper.get(EDIT).trigger('keydown', { key: 'Enter', metaKey: true })
        await flushPromises()
        expect(api.updateComment).toHaveBeenCalledTimes(1)
    })

    it('"Keep mine" saves the typed text', async () => {
        await saveOverNewer()
        await click('Keep mine')
        expect(server.comments[0]!.text).toBe('old text plus mine')
        expect(wrapper.find(EDIT).exists()).toBe(false)
        expect(wrapper.find(CONFLICT).exists()).toBe(false)
    })

    it('"Keep mine" also saves the text the editor opened with', async () => {
        await saveOverNewer()
        await wrapper.get(EDIT).setValue('old text')
        await click('Keep mine')
        expect(server.comments[0]!.text).toBe('old text')
    })

    it('"Reload theirs" drops the typed text', async () => {
        await saveOverNewer()
        await click('Reload theirs')
        expect(api.updateComment).toHaveBeenCalledTimes(1)
        expect(wrapper.find(EDIT).exists()).toBe(false)
        expect(comments()).toContain('newer text')
        await openEditor()
        expect(typed()).toBe('newer text')
        expect(wrapper.find(CONFLICT).exists()).toBe(false)
    })

    it('asks again with the newest text when it changed before "Keep mine"', async () => {
        await saveOverNewer()
        server.comments[0]!.text = 'newest text'
        await click('Keep mine')
        expect(server.comments[0]!.text).toBe('newest text')
        expect(typed()).toBe('old text plus mine')
        expect(wrapper.get(CONFLICT).text()).toContain('newest text')
        await click('Keep mine')
        expect(server.comments[0]!.text).toBe('old text plus mine')
    })

    it('closes when the other edit wrote the same text', async () => {
        await openEditor('same words')
        server.comments[0]!.text = 'same words'
        await click('Save')
        expect(wrapper.find(EDIT).exists()).toBe(false)
        expect(comments()).toContain('same words')
    })

    it.each(['Save', 'Keep mine'])('keeps the typed text when the comment was deleted before "%s"', async (button) => {
        if (button === 'Keep mine') await saveOverNewer()
        else await openEditor('old text plus mine')
        server.comments[0]!.deleted_at = '2026-12-01T11:00:00Z'
        await panelHearsOfIt()
        expect(typed()).toBe('old text plus mine')
        await click(button)
        expect(showToast).toHaveBeenCalledWith(DELETED)
        expect(typed()).toBe('old text plus mine')
    })

    it('says so and keeps the typed text when the newer one cannot be loaded', async () => {
        await openEditor('old text plus mine')
        server.comments[0]!.text = 'newer text'
        api.getTask.mockRejectedValueOnce(new Error('offline'))
        await click('Save')
        expect(showToast).toHaveBeenCalledWith('Comment #1 changed')
        expect(typed()).toBe('old text plus mine')
        await click('Save')
        expect(wrapper.get(CONFLICT).text()).toContain('newer text')
    })

    it('saves when only another part of the ticket changed', async () => {
        await openEditor('old text plus mine')
        server.status = 'Done'
        server.comments.push({ author: 'bob', date: '2026-12-01T11:00:00Z', text: 'another comment' })
        await panelHearsOfIt()
        await click('Save')
        expect(server.comments.map((comment) => comment.text)).toEqual(['old text plus mine', 'another comment'])
        expect(wrapper.find(EDIT).exists()).toBe(false)
    })
})
