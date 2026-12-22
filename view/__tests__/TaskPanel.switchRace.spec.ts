import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-995: a comment, answer or reference response that arrives after the
// panel switched to another ticket must not put the old ticket back into the
// panel, clear the new ticket's draft or block an answer on the new ticket.
// The store still takes the response, so lists stay correct.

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
    addComment: vi.fn(),
    updateComment: vi.fn(),
    deleteComment: vi.fn(),
    answerQuestion: vi.fn(),
    removeTaskLinkReference: vi.fn(),
    removeTaskFileReference: vi.fn(),
    addTaskLinkReference: vi.fn(),
    removeTaskAttachment: vi.fn(),
    reorderTaskAttachments: vi.fn(),
    attachmentInfo: vi.fn(),
}))
vi.mock('../api/client', () => ({ api }))
vi.mock('../components/toast', () => ({ showToast: vi.fn(), dismissToast: vi.fn() }))

import TaskPanel from '../components/TaskPanel.vue'
import TaskPanelReferencesTab from '../components/task-panel/TaskPanelReferencesTab.vue'
import { _resetTaskStore, useTaskStore } from '../composables/useTaskStore'

function deferred<T = any>() {
    let resolve!: (value: T) => void
    const promise = new Promise<T>((yes) => {
        resolve = yes
    })
    return { promise, resolve }
}

const QUESTION = {
    author: 'agent',
    date: '2026-12-01T10:00:00Z',
    text: 'Which one?',
    question: { options: [{ key: 'a', label: 'A' }] },
}

function task(id: string, extra: Record<string, unknown> = {}) {
    return {
        id,
        title: `${id} title`,
        status: 'Open',
        priority: 'Medium',
        task_type: 'Task',
        reporter: '',
        assignee: '',
        description: `${id} description`,
        tags: [],
        sprints: [],
        relationships: {},
        comments: [QUESTION],
        references: [{ link: 'https://example.com/a' }, { file: 'src/a.rs' }],
        history: [],
        custom_fields: {},
        ...extra,
    }
}

let wrappers: VueWrapper[] = []
async function openPanel(taskId = 'A-1') {
    const wrapper = mount(TaskPanel, {
        props: { open: true, taskId, initialProject: 'A' },
        global: { stubs: { Teleport: true } },
        attachTo: document.body,
    })
    wrappers.push(wrapper)
    await flushPromises()
    return wrapper
}

async function switchTo(wrapper: VueWrapper, taskId: string) {
    await wrapper.setProps({ taskId })
    await flushPromises()
    expect((wrapper.vm as any).task.id).toBe(taskId)
}

function expectShowsB(wrapper: VueWrapper) {
    const vm = wrapper.vm as any
    expect(vm.task.id).toBe('B-1')
    expect(vm.task.title).toBe('B-1 title')
    expect(vm.form.title).toBe('B-1 title')
    expect(wrapper.emitted('updated')).toBeUndefined()
}

beforeEach(() => {
    vi.resetAllMocks()
    _resetTaskStore()
    localStorage.clear()
    api.listProjects.mockResolvedValue({ projects: [{ prefix: 'A' }, { prefix: 'B' }], total: 2 })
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
    api.getTask.mockImplementation(async (id: string) => task(id))
    api.attachmentInfo.mockResolvedValue({ items: [] })
})

const PICTURES = [{ attachment: 'one.png' }, { attachment: 'two.png' }, { attachment: 'three.png' }]
const order = (vm: any) => (vm.task.references as Array<{ attachment?: string }>).map((r) => r.attachment)

afterEach(() => {
    wrappers.forEach((wrapper) => wrapper.unmount())
    wrappers = []
    _resetTaskStore()
    document.body.innerHTML = ''
})

describe('TaskPanel responses after switching tickets (DEV-995)', () => {
    it('keeps B when the answer sent on A finishes late, and lets B answer', async () => {
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slow = deferred()
        api.answerQuestion.mockReturnValueOnce(slow.promise)
        const pending = vm.answerQuestion(QUESTION, { choice: ['a'], note: '' })
        await flushPromises()

        await switchTo(wrapper, 'B-1')
        expect(vm.answeringQuestion).toBeNull()
        api.answerQuestion.mockResolvedValueOnce(task('B-1', { title: 'B-1 title' }))
        await vm.answerQuestion(QUESTION, { choice: ['a'], note: '' })
        expect(api.answerQuestion).toHaveBeenLastCalledWith('B-1', expect.objectContaining({ to: QUESTION.date }))

        slow.resolve(task('A-1', { title: 'A-1 answered' }))
        await pending
        await flushPromises()

        expect(vm.task.id).toBe('B-1')
        expect(vm.form.title).toBe('B-1 title')
        expect(vm.answeringQuestion).toBeNull()
        const updates = (wrapper.emitted('updated') ?? []).map(([t]) => (t as { id: string }).id)
        expect(updates).toEqual(['B-1'])
        expect(useTaskStore()._map.value.get('A-1')?.title).toBe('A-1 answered')
    })

    it("keeps B's comment draft and panel when A's comment finishes late", async () => {
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slow = deferred()
        api.addComment.mockReturnValueOnce(slow.promise)
        vm.updateNewComment('on A')
        const pending = vm.addComment()
        await flushPromises()

        await switchTo(wrapper, 'B-1')
        vm.updateNewComment('draft on B')
        expect(vm.submitting).toBe(false)

        slow.resolve(task('A-1', { title: 'A-1 commented' }))
        await pending
        await flushPromises()

        expectShowsB(wrapper)
        expect(vm.newComment).toBe('draft on B')
        expect(useTaskStore()._map.value.get('A-1')?.title).toBe('A-1 commented')
    })

    it("keeps B when A's comment edit or delete finishes late", async () => {
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slowEdit = deferred()
        const slowDelete = deferred()
        api.updateComment.mockReturnValueOnce(slowEdit.promise)
        api.deleteComment.mockReturnValueOnce(slowDelete.promise)
        vm.startEditComment(0)
        vm.updateEditingCommentText('edited on A')
        const pendingEdit = vm.saveCommentEdit()
        const pendingDelete = vm.deleteComment(0)
        await flushPromises()

        await switchTo(wrapper, 'B-1')
        vm.startEditComment(0)
        vm.updateEditingCommentText('editing on B')

        slowEdit.resolve(task('A-1', { title: 'A-1 edited' }))
        slowDelete.resolve(task('A-1', { title: 'A-1 deleted' }))
        await Promise.all([pendingEdit, pendingDelete])
        await flushPromises()

        expectShowsB(wrapper)
        expect(vm.editingCommentIndex).toBe(0)
        expect(vm.editingCommentText).toBe('editing on B')
    })

    it("keeps B when A's link removal finishes late", async () => {
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slow = deferred()
        api.removeTaskLinkReference.mockReturnValueOnce(slow.promise)
        const pending = vm.attachmentsState.removeLinkReference('https://example.com/a')
        await flushPromises()

        await switchTo(wrapper, 'B-1')
        slow.resolve({ removed: true, task: task('A-1', { title: 'A-1 unlinked', references: [] }) })
        await pending
        await flushPromises()

        expectShowsB(wrapper)
        expect(vm.task.references).toHaveLength(2)
        expect(vm.attachmentsState.removingLinkUrl.value).toBeNull()
        expect(useTaskStore()._map.value.get('A-1')?.title).toBe('A-1 unlinked')
    })

    it("keeps B when a reference removed in A's References tab finishes late", async () => {
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slow = deferred()
        api.removeTaskFileReference.mockReturnValueOnce(slow.promise)
        vm.activityTab = 'references'
        await flushPromises()
        const tab = wrapper.findComponent(TaskPanelReferencesTab)
        const pending = (tab.vm as any).removeReference({ file: 'src/a.rs' })
        await flushPromises()

        await switchTo(wrapper, 'B-1')
        slow.resolve({ removed: true, task: task('A-1', { title: 'A-1 file removed', references: [] }) })
        await pending
        await flushPromises()

        expectShowsB(wrapper)
        expect(vm.task.references).toHaveLength(2)
        expect(useTaskStore()._map.value.get('A-1')?.title).toBe('A-1 file removed')
    })

    it('sends every link of a batch dropped on A to A, also after switching to B', async () => {
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slow = deferred()
        api.addTaskLinkReference
            .mockReturnValueOnce(slow.promise)
            .mockResolvedValueOnce({ added: true, task: task('A-1', { title: 'A-1 two links' }) })
        const pending = vm.referenceMutations.addUrls(['https://example.com/one', 'https://example.com/two'])
        await flushPromises()

        await switchTo(wrapper, 'B-1')
        slow.resolve({ added: true, task: task('A-1', { title: 'A-1 one link' }) })
        await pending
        await flushPromises()

        expect(api.addTaskLinkReference.mock.calls.map(([body]) => body.id)).toEqual(['A-1', 'A-1'])
        expectShowsB(wrapper)
        expect(useTaskStore()._map.value.get('A-1')?.title).toBe('A-1 two links')
    })

    it('takes a removal queued on A into the store only once the panel switched, also A → B → A', async () => {
        api.getTask.mockImplementation(async (id: string) => task(id, { references: PICTURES }))
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slow = deferred()
        api.removeTaskAttachment.mockReturnValueOnce(slow.promise)
        vm.attachmentsState.deferredRemoval.remove('one.png')

        await switchTo(wrapper, 'B-1')
        expect(api.removeTaskAttachment).toHaveBeenCalledWith({ id: 'A-1', stored_path: 'one.png' })
        await switchTo(wrapper, 'A-1')
        slow.resolve({ deleted: true, task: task('A-1', { title: 'A-1 removed', references: [] }) })
        await flushPromises()

        expect(vm.task.title).toBe('A-1 title')
        expect(order(vm)).toEqual(['one.png', 'two.png', 'three.png'])
        expect(wrapper.emitted('updated')).toBeUndefined()
        expect(useTaskStore()._map.value.get('A-1')?.title).toBe('A-1 removed')
    })

    it('does not roll back a newer order when an older reorder fails after A → B → A', async () => {
        api.getTask.mockImplementation(async (id: string) => task(id, { references: PICTURES }))
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        let fail!: (error: Error) => void
        api.reorderTaskAttachments.mockReturnValueOnce(new Promise((_, no) => (fail = no)))
        vm.attachmentsState.useAsCover('two.png')
        await flushPromises()

        await switchTo(wrapper, 'B-1')
        await switchTo(wrapper, 'A-1')
        const newer = ['three.png', 'one.png', 'two.png']
        api.reorderTaskAttachments.mockResolvedValueOnce(
            task('A-1', { references: newer.map((attachment) => ({ attachment })) }),
        )
        vm.attachmentsState.useAsCover('three.png')
        await flushPromises()
        expect(api.reorderTaskAttachments).toHaveBeenLastCalledWith({ id: 'A-1', attachments: newer })
        expect(order(vm)).toEqual(newer)

        fail(new Error('server busy'))
        await flushPromises()
        expect(order(vm)).toEqual(newer)
    })

    // Review 2: real versions, so the store's version check and the panel's
    // store watcher take part.
    const T0 = '2026-12-01T10:00:00Z'
    const T1 = '2026-12-01T10:01:00Z'
    const T2 = '2026-12-01T10:02:00Z'

    it("keeps the store's newer A when an older answer response on A arrives after switching to B", async () => {
        api.getTask.mockImplementation(async (id: string) => task(id, { modified: T0 }))
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slow = deferred()
        api.answerQuestion.mockReturnValueOnce(slow.promise)
        const pending = vm.answerQuestion(QUESTION, { choice: ['a'], note: '' })
        await flushPromises()

        await switchTo(wrapper, 'B-1')
        useTaskStore().upsert(task('A-1', { title: 'Newer title', modified: T2 }) as any)
        slow.resolve(task('A-1', { title: 'Older title', modified: T1 }))
        await pending
        await flushPromises()

        expectShowsB(wrapper)
        expect(useTaskStore()._map.value.get('A-1')?.title).toBe('Newer title')
    })

    // A → B → A: the reopened form takes the first A's answer like an outside
    // change (SSE). It must not show the question still open, or the user
    // answers twice; an edit typed meanwhile is kept.
    it('merges a late answer from the first A into the reopened A, keeping unsaved edits', async () => {
        api.getTask.mockImplementation(async (id: string) => task(id, { modified: T0 }))
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slow = deferred()
        api.answerQuestion.mockReturnValueOnce(slow.promise)
        const pending = vm.answerQuestion(QUESTION, { choice: ['a'], note: '' })
        await flushPromises()

        await switchTo(wrapper, 'B-1')
        await switchTo(wrapper, 'A-1')
        vm.form.description = 'Typed on the reopened A'
        slow.resolve(task('A-1', { status: 'Done', modified: T1 }))
        await pending
        await flushPromises()

        expect(vm.form.status).toBe('Done')
        expect(vm.task.status).toBe('Done')
        expect(vm.form.description).toBe('Typed on the reopened A')
        expect(vm.answeringQuestion).toBeFalsy()
        expect(useTaskStore()._map.value.get('A-1')?.status).toBe('Done')
    })

    it('merges a late answer from the first A into the reopened A once its list row refreshes', async () => {
        api.getTask.mockImplementation(async (id: string) => task(id, { modified: T0 }))
        const query = useTaskStore().getQuery({ project: 'A' })
        query.retain()
        await query.refresh()
        try {
            const wrapper = await openPanel()
            const vm = wrapper.vm as any
            const slow = deferred()
            api.answerQuestion.mockReturnValueOnce(slow.promise)
            const pending = vm.answerQuestion(QUESTION, { choice: ['a'], note: '' })
            await switchTo(wrapper, 'B-1')
            await switchTo(wrapper, 'A-1')
            vm.form.description = 'Typed on the reopened A'
            const updated = task('A-1', { status: 'Done', modified: T1 })
            const { comments: _c, description: _d, history: _h, ...summary } = updated
            api.listTasks.mockImplementation(async (filter) => ({
                total: 1,
                tasks: filter.ids ? [{ ...summary, comment_count: 2 }] : [],
            }))
            api.getTask.mockResolvedValue(updated)
            slow.resolve(updated)
            await pending
            await vi.waitFor(() => {
                expect(api.listTasks).toHaveBeenCalledWith(expect.objectContaining({ ids: 'A-1' }))
            })
            await flushPromises()

            expect(vm.task.id).toBe('A-1')
            expect(vm.form.status).toBe('Done')
            expect(vm.form.description).toBe('Typed on the reopened A')
        } finally {
            query.release()
        }
    })

    it('releases the answer and comment edit locks when a delete/restore reload drops the requests', async () => {
        const wrapper = await openPanel()
        const vm = wrapper.vm as any
        const slowAnswer = deferred()
        api.answerQuestion.mockReturnValueOnce(slowAnswer.promise)
        const pendingAnswer = vm.answerQuestion(QUESTION, { choice: ['a'], note: '' })
        vm.startEditComment(0)
        vm.updateEditingCommentText('edited')
        const slowEdit = deferred()
        api.updateComment.mockReturnValueOnce(slowEdit.promise)
        const pendingEdit = vm.saveCommentEdit()
        await flushPromises()
        expect(vm.answeringQuestion).toBe(QUESTION.date)
        expect(vm.editingCommentSubmitting).toBe(true)

        await wrapper.setProps({ lifecycleReload: 1 })
        await flushPromises()
        expect(vm.answeringQuestion).toBeNull()
        expect(vm.editingCommentSubmitting).toBe(false)

        api.answerQuestion.mockResolvedValueOnce(task('A-1', { title: 'A-1 answered' }))
        await vm.answerQuestion(QUESTION, { choice: ['a'], note: '' })
        expect(api.answerQuestion).toHaveBeenCalledTimes(2)

        slowAnswer.resolve(task('A-1'))
        slowEdit.resolve(task('A-1'))
        await Promise.all([pendingAnswer, pendingEdit])
        await flushPromises()
        expect(vm.answeringQuestion).toBeNull()
    })
})
