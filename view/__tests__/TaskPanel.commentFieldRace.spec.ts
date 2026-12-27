import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-2120: the answer to a comment request must not overwrite a field the
// user changed on the same ticket and has not saved yet.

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

import TaskPanel from '../components/TaskPanel.vue'
import { _resetTaskStore } from '../composables/useTaskStore'

const QUESTION = {
    author: 'agent',
    date: '2026-12-01T10:00:00Z',
    text: 'Which one?',
    question: { options: [{ key: 'a', label: 'A' }] },
}
const ADDED = { author: 'me', date: '2026-12-01T10:05:00Z', text: 'new comment' }

function task(extra: Record<string, unknown> = {}) {
    return {
        id: 'A-1',
        title: 'Title',
        status: 'Open',
        priority: 'Medium',
        task_type: 'Task',
        reporter: '',
        assignee: 'ann',
        description: 'Text',
        tags: [],
        sprints: [],
        releases: [],
        relationships: { related: ['A-2'] },
        comments: [QUESTION],
        references: [],
        history: [],
        custom_fields: { product: 'web' },
        modified: '2026-12-01T10:00:00Z',
        ...extra,
    }
}
const answered = (extra: Record<string, unknown> = {}) =>
    task({ comments: [QUESTION, ADDED], modified: '2026-12-01T10:05:00Z', ...extra })

let wrapper: VueWrapper
let vm: any
const conflict = () => wrapper.find('[data-testid="task-panel-conflict"]')

/** Starts a request and holds its answer back until `resolve`. */
function hold(method: 'addComment' | 'updateComment' | 'deleteComment' | 'restoreComment' | 'answerQuestion') {
    let resolve!: (value: unknown) => void
    api[method].mockReturnValueOnce(new Promise((yes) => (resolve = yes)))
    return async (value: unknown) => {
        expect(api[method]).toHaveBeenCalledTimes(1)
        resolve(value)
        await flushPromises()
    }
}

function sendComment() {
    const answer = hold('addComment')
    vm.updateNewComment('new comment')
    void vm.addComment()
    return answer
}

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
    vm = wrapper.vm
    await flushPromises()
})

afterEach(() => {
    wrapper.unmount()
    _resetTaskStore()
    document.body.innerHTML = ''
})

describe('fields changed while a comment request runs', () => {
    it.each([
        ['addComment', () => (vm.updateNewComment('new comment'), vm.addComment())],
        [
            'updateComment',
            () => (vm.startEditComment(0), vm.updateEditingCommentText('Which two?'), vm.saveCommentEdit()),
        ],
        ['deleteComment', () => vm.deleteComment(0)],
        ['restoreComment', () => vm.restoreComment(0)],
        ['answerQuestion', () => vm.answerQuestion(QUESTION, { choice: ['a'], note: '' })],
    ] as const)('stay after %s, and the comments update', async (method, start) => {
        const answer = hold(method)
        void start()
        vm.form.title = 'My title'
        vm.form.description = 'My text'
        vm.customFields.product = 'api'

        await answer(answered())
        expect(vm.form.title).toBe('My title')
        expect(vm.form.description).toBe('My text')
        expect(vm.customFields.product).toBe('api')
        expect(vm.task.comments).toHaveLength(2)
        expect(wrapper.text()).toContain('new comment')
        expect(conflict().exists()).toBe(false)
    })

    it('are saved on blur after the answer, on top of its version', async () => {
        const answer = sendComment()
        vm.form.title = 'My title'
        await answer(answered())
        api.updateTask.mockResolvedValue(answered({ title: 'My title' }))
        await vm.onFieldBlur('title')
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledWith('A-1', {
            title: 'My title',
            expected_modified: '2026-12-01T10:05:00Z',
        })
    })

    it('ask which value to keep when the answer changed them too', async () => {
        const answer = sendComment()
        vm.form.title = 'My title'
        await answer(answered({ title: 'Their title' }))
        expect(vm.form.title).toBe('My title')
        expect(conflict().text()).toContain('Title')
        await wrapper.get('[data-testid="task-panel-conflict-reload"]').trigger('click')
        expect(vm.form.title).toBe('Their title')
    })
})

describe('unchanged fields', () => {
    it("take the answer's values, relationships too", async () => {
        const answer = sendComment()
        await answer(
            answered({
                title: 'Their title',
                status: 'Done',
                relationships: { related: ['A-3'] },
                custom_fields: { product: 'app' },
            }),
        )
        expect(vm.form.title).toBe('Their title')
        expect(vm.form.status).toBe('Done')
        expect(vm.relationships.related).toBe('A-3')
        expect(vm.customFields.product).toBe('app')
        expect(conflict().exists()).toBe(false)
    })

    it('take a later answer after one that cleared them', async () => {
        // The server omits an empty assignee.
        const { assignee: _a, ...cleared } = answered()
        await sendComment()(cleared)
        expect(vm.form.assignee).toBe('')
        api.addComment.mockClear()
        await sendComment()(answered({ assignee: 'bob', modified: '2026-12-01T10:06:00Z' }))
        expect(vm.form.assignee).toBe('bob')
        expect(conflict().exists()).toBe(false)
    })
})
