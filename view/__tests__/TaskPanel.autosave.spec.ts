import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { computed, ref } from 'vue'
import TaskPanel from '../components/TaskPanel.vue'
import { useTaskPanelCustomFields } from '../composables/task-panel/useTaskPanelCustomFields'

// DEV-54 UI regression coverage: atomic create status, per-task serialized and
// coalesced autosaves, failed-save reconciliation, nullable clears, and custom
// field JSON preservation.

const api = vi.hoisted(() => ({
    getTask: vi.fn(),
    showConfig: vi.fn(),
    updateTask: vi.fn(),
    setStatus: vi.fn(),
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

function deferred<T = any>() {
    let resolve!: (value: T) => void
    let reject!: (error: Error) => void
    const promise = new Promise<T>((yes, no) => {
        resolve = yes
        reject = no
    })
    return { promise, resolve, reject }
}

function task(id: string, title = id, extra: Record<string, unknown> = {}) {
    return {
        id,
        title,
        status: 'Open',
        priority: 'Medium',
        task_type: 'Task',
        reporter: '',
        assignee: '',
        description: `${title} description`,
        tags: [],
        sprints: [],
        relationships: {},
        comments: [],
        references: [],
        history: [],
        custom_fields: {},
        ...extra,
    }
}

function config(project: string) {
    return {
        issue_states: ['Open', 'Queued', 'Done'],
        issue_priorities: ['Medium', 'High'],
        issue_types: ['Task'],
        default_project: project,
        default_status: 'Open',
        default_priority: 'Medium',
        default_reporter: '',
        default_assignee: '',
        default_tags: [],
        tags: ['*'],
        custom_fields: ['product', 'points', 'meta', 'active'],
    }
}

let wrappers: VueWrapper[] = []
let currentTask: Record<string, any> = {}
function panel(taskId = 'new') {
    const wrapper = mount(TaskPanel, {
        props: { open: true, taskId, initialProject: 'A' },
        global: { stubs: { Teleport: true } },
        attachTo: document.body,
    })
    wrappers.push(wrapper)
    return wrapper
}

beforeEach(() => {
    vi.resetAllMocks()
    localStorage.clear()
    api.listProjects.mockResolvedValue({ projects: [{ prefix: 'A' }], total: 1 })
    api.listTasks.mockResolvedValue({ tasks: [], total: 0 })
    api.sprintList.mockResolvedValue({ sprints: [], missing_sprints: [] })
    api.taskHistory.mockResolvedValue([])
    api.inspectConfig.mockResolvedValue({ effective: { remotes: {} } })
    api.suggestTasks.mockResolvedValue([])
    api.whoami.mockResolvedValue('')
    api.showConfig.mockImplementation(async () => config('A'))
    api.getTask.mockImplementation(async () => JSON.parse(JSON.stringify(currentTask)))
    api.updateTask.mockImplementation(async (_id: string, patch: any) => {
        currentTask = { ...JSON.parse(JSON.stringify(currentTask)), ...JSON.parse(JSON.stringify(patch)) }
        return JSON.parse(JSON.stringify(currentTask))
    })
    api.setStatus.mockImplementation(async (_id: string, status: string) => ({ ...task('A-1'), status }))
    api.addTask.mockImplementation(async (payload: any) => ({ ...task(`${payload.project}-2`), ...payload }))
})

afterEach(() => {
    wrappers.forEach((wrapper) => wrapper.unmount())
    wrappers = []
    document.body.innerHTML = ''
})

describe('TaskPanel atomic create status', () => {
    it('sends the project-scoped custom status in the single addTask call', async () => {
        const wrapper = panel()
        await flushPromises()
        const vm = wrapper.vm as any
        vm.form.title = 'Atomic status task'
        vm.form.status = 'Queued'
        await vm.handleSubmit()
        await flushPromises()
        expect(api.addTask).toHaveBeenCalledTimes(1)
        expect(api.addTask.mock.calls[0]![0]).toMatchObject({
            project: 'A',
            title: 'Atomic status task',
            status: 'Queued',
        })
        expect(api.setStatus).not.toHaveBeenCalled()
    })
})

describe('TaskPanel autosave queue', () => {
    it('a late pre-delete save response cannot clear the deletion marker (DEV-92)', async () => {
        currentTask = task('A-1')
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        const pending = deferred()
        api.updateTask.mockReturnValueOnce(pending.promise)
        vm.form.title = 'Edited during flight'
        void vm.onFieldBlurBase('title')
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledExactlyOnceWith('A-1', { title: 'Edited during flight' })

        // External soft deletion lands while the save is in flight: the
        // authoritative panel reload applies the tombstone marker.
        currentTask = { ...task('A-1', 'Edited during flight'), deleted_at: '2026-10-05T10:00:00Z' }
        await vm.reloadTask()
        await flushPromises()
        expect(wrapper.find('[data-testid="task-deleted-banner"]').exists()).toBe(true)

        // The pre-delete save response resolves AFTER the deletion: it must not
        // clear the marker or the read-only state.
        pending.resolve({ ...task('A-1', 'Edited during flight') })
        await flushPromises()

        expect(wrapper.find('[data-testid="task-deleted-banner"]').exists()).toBe(true)
        expect(wrapper.find('fieldset[disabled]').exists()).toBe(true)
        expect((vm.task as Record<string, unknown>).deleted_at).toBe('2026-10-05T10:00:00Z')
    })

    it.each([
        ['one failed reload', 1],
        ['two overlapping failed reloads', 2],
    ])('saves an edit made after %s (DEV-2476)', async (_name, reloads) => {
        currentTask = task('A-1')
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.getTask.mockClear()
        for (let i = 0; i < reloads; i += 1) api.getTask.mockRejectedValueOnce(new Error('offline'))

        await Promise.all(Array.from({ length: reloads }, () => vm.reloadTask()))
        await flushPromises()
        expect(api.getTask).toHaveBeenCalledTimes(reloads)
        expect(toast.mock.calls).toEqual([['offline']])

        const title = wrapper.find('input[placeholder="Title"]')
        await title.setValue('Edited after the reload')
        await title.trigger('blur')
        await flushPromises()

        expect(api.updateTask.mock.calls).toEqual([['A-1', { title: 'Edited after the reload' }]])
    })

    it.each([
        ['a first load that fails', new Error('offline'), false],
        ['a reload that finds no ticket', Object.assign(new Error('not found'), { status: 404 }), true],
        ['a switch to a ticket that fails to load', new Error('offline'), 'switch'],
    ])('saves nothing after %s (DEV-2476)', async (_name, error, shownFirst) => {
        currentTask = task('A-1')
        if (!shownFirst) api.getTask.mockRejectedValue(error)
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.getTask.mockRejectedValue(error)
        if (shownFirst === 'switch') await wrapper.setProps({ taskId: 'A-2' })
        else if (shownFirst) await vm.reloadTask()
        await flushPromises()

        vm.form.title = 'Not saved'
        await vm.onFieldBlurBase('title')
        await flushPromises()

        expect(vm.ready).toBe(false)
        expect(api.updateTask).not.toHaveBeenCalled()
    })

    it('serializes autosaves and coalesces fields queued while a request is in flight', async () => {
        currentTask = task('A-1')
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        const first = deferred()
        api.updateTask.mockReturnValueOnce(first.promise)

        vm.form.title = 'A edited'
        void vm.onFieldBlurBase('title')
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledTimes(1)
        expect(api.updateTask.mock.calls[0]![1]).toEqual({ title: 'A edited' })

        // While the first response is pending, queue more edits: same field twice
        // (last write wins) plus a new field. Nothing may be sent yet.
        vm.form.description = 'Queued description'
        void vm.onFieldBlurBase('description')
        vm.form.title = 'A edited more'
        void vm.onFieldBlurBase('title')
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledTimes(1)

        first.resolve({ ...task('A-1', 'A edited') })
        await flushPromises()

        expect(api.updateTask).toHaveBeenCalledTimes(2)
        expect(api.updateTask.mock.calls[1]![0]).toBe('A-1')
        expect(api.updateTask.mock.calls[1]![1]).toEqual({
            title: 'A edited more',
            description: 'Queued description',
        })
        expect(vm.form.title).toBe('A edited more')
        expect(vm.form.description).toBe('Queued description')
    })

    it('resolves repeated same-field status saves with their own request outcomes', async () => {
        currentTask = task('A-1')
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        const first = deferred()
        const second = deferred()
        api.updateTask.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)

        let firstSettled = false
        let secondSettled = false
        const p1 = vm.updateStatus('Done').then(() => {
            firstSettled = true
        })
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledExactlyOnceWith('A-1', { status: 'Done' })
        expect(firstSettled).toBe(false)

        // Same field queued while the first request is in flight: must not be
        // sent yet and must not inherit the first request's outcome.
        const p2 = vm.updateStatus('Blocked').then(() => {
            secondSettled = true
        })
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledTimes(1)
        expect(secondSettled).toBe(false)

        first.resolve({ ...task('A-1'), status: 'Done' })
        await p1
        await flushPromises()
        expect(firstSettled).toBe(true)
        // The queued save fires only after the first response lands…
        expect(api.updateTask).toHaveBeenCalledTimes(2)
        expect(api.updateTask.mock.calls[1]![1]).toEqual({ status: 'Blocked' })
        // …so exactly one success toast exists and the second waiter is pending.
        expect(secondSettled).toBe(false)
        expect(toast).toHaveBeenCalledTimes(1)
        expect(toast).toHaveBeenCalledWith('Status updated')

        // The second request fails: its waiter resolves with its own failure.
        api.getTask.mockResolvedValueOnce({ ...task('A-1'), status: 'Done' })
        second.reject(new Error('second status failed'))
        await p2
        await flushPromises()
        expect(secondSettled).toBe(true)
        expect(toast).toHaveBeenCalledTimes(2)
        expect(toast).toHaveBeenLastCalledWith('second status failed')
        // Reconciliation shows the persisted server status, not the failed one.
        expect(vm.form.status).toBe('Done')
        expect(vm.task.status).toBe('Done')
    })

    it('reconciles a failed save to server state but keeps newer pending intent', async () => {
        currentTask = task('A-1')
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        const failing = deferred()
        api.updateTask.mockReturnValueOnce(failing.promise)

        vm.form.title = 'doomed edit'
        void vm.onFieldBlurBase('title')
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledTimes(1)

        // Newer intent queued while the doomed request is in flight.
        vm.form.description = 'newer intent'
        void vm.onFieldBlurBase('description')

        api.getTask.mockClear()
        failing.reject(new Error('save failed'))
        await flushPromises()

        expect(toast).toHaveBeenCalledWith('save failed')
        expect(api.getTask).toHaveBeenCalledWith('A-1', undefined, { includeDeleted: true })
        // Failed field with no newer intent is reverted to the server value.
        expect(vm.form.title).toBe('A-1')
        expect(vm.task.title).toBe('A-1')
        // Newer pending intent survives reconciliation and is then saved.
        expect(vm.form.description).toBe('newer intent')
        expect(api.updateTask).toHaveBeenCalledTimes(2)
        expect(api.updateTask.mock.calls[1]![1]).toEqual({ description: 'newer intent' })
        expect(currentTask.description).toBe('newer intent')
    })

    it('does not overwrite uncommitted edits when reconciling a failed save', async () => {
        currentTask = task('A-1')
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        const failing = deferred()
        api.updateTask.mockReturnValueOnce(failing.promise)
        vm.form.title = 'doomed edit'
        void vm.onFieldBlurBase('title')
        await flushPromises()

        // User re-types the field before the failure arrives (not yet committed).
        vm.form.title = 'retyped newer intent'
        failing.reject(new Error('save failed'))
        await flushPromises()

        expect(vm.form.title).toBe('retyped newer intent')
        expect(vm.task.title).toBe('A-1')
    })

    it('keeps queued edits per task after switching tasks without cross-task bleed', async () => {
        currentTask = task('A-1')
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        const first = deferred()
        api.updateTask.mockReturnValueOnce(first.promise)
        vm.form.title = 'A edited'
        void vm.onFieldBlurBase('title')
        await flushPromises()

        currentTask = task('B-1')
        await wrapper.setProps({ taskId: 'B-1' })
        await flushPromises()

        first.resolve({ ...task('A-1', 'A edited') })
        await flushPromises()
        expect(wrapper.emitted('updated')).toBeUndefined()
        expect(toast).not.toHaveBeenCalled()
        expect(vm.form.id).toBe('B-1')
        expect(vm.form.title).toBe('B-1')

        // Editing B must go to B's own queue only.
        api.updateTask.mockClear()
        vm.form.title = 'B edited'
        void vm.onFieldBlurBase('title')
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledExactlyOnceWith('B-1', { title: 'B edited' })
    })
})

describe('TaskPanel field put back while its save runs (DEV-2194)', () => {
    const title = 'input[placeholder="Title"]'
    const due = 'input[aria-label="Due date"]'

    async function open(extra: Record<string, unknown>) {
        currentTask = task('A-1', 'A-1', extra)
        const wrapper = panel('A-1')
        await flushPromises()
        api.updateTask.mockClear()
        return wrapper
    }

    async function edit(wrapper: VueWrapper, selector: string, value?: string) {
        const input = wrapper.get(selector)
        if (value !== undefined) await input.setValue(value)
        await input.trigger('blur')
        await flushPromises()
    }

    const shown = (wrapper: VueWrapper, selector: string) => (wrapper.get(selector).element as HTMLInputElement).value
    const sent = () => api.updateTask.mock.calls.map((call) => call[1])

    /** Holds the next save; the returned function answers it as the server would. */
    function holdSave() {
        const held = deferred()
        api.updateTask.mockImplementationOnce(() => held.promise)
        return async (patch: Record<string, unknown>) => {
            currentTask = { ...currentTask, ...patch }
            held.resolve(JSON.parse(JSON.stringify(currentTask)))
            await flushPromises()
        }
    }

    it.each([
        ['title', title, { title: 'Plain' }, 'Changed', 'Plain'],
        ['title with outer spaces', title, { title: '  Plain  ' }, 'Changed', '  Plain  '],
        ['due date', due, { due_date: '2026-12-30' }, '2026-12-31', '2026-12-30'],
        ['due date with a time', due, { due_date: '2026-12-30T15:04:05+00:00' }, '2026-12-31', '2026-12-30'],
        ['empty due date', due, {}, '2026-12-31', ''],
    ])('saves the old %s again', async (_name, selector, stored, changed, old) => {
        const field = selector === title ? 'title' : 'due_date'
        const wrapper = await open(stored)
        const answer = holdSave()
        const answerSecond = holdSave()
        await edit(wrapper, selector, changed)
        await edit(wrapper, selector, old)
        // Leaving it once more is no further edit.
        await edit(wrapper, selector)
        expect(sent()).toEqual([{ [field]: changed }])

        await answer({ [field]: changed })
        const restored = { [field]: (stored as Record<string, unknown>)[field] ?? null }
        expect(sent()).toEqual([{ [field]: changed }, restored])
        // The first answer doesn't show the first edit again.
        expect(shown(wrapper, selector)).toBe(old)
        await edit(wrapper, selector)

        await answerSecond(restored)
        expect(api.updateTask).toHaveBeenCalledTimes(2)
        expect(shown(wrapper, selector)).toBe(old)
    })

    it('saves the old value of a field put back while its save is queued', async () => {
        const wrapper = await open({ title: 'Plain', due_date: '2026-12-30' })
        const answer = holdSave()
        await edit(wrapper, title, 'Changed')
        await edit(wrapper, due, '2026-12-31')
        await edit(wrapper, due, '2026-12-30')
        await answer({ title: 'Changed' })
        expect(sent()).toEqual([{ title: 'Changed' }, { due_date: '2026-12-30' }])
        expect(shown(wrapper, due)).toBe('2026-12-30')
    })

    it.each([
        ['title', 'Plain', 'Changed'],
        ['task_type', 'Task', 'Bug'],
        ['priority', 'Medium', 'High'],
        ['reporter', 'ann', 'bob'],
        ['assignee', 'ann', 'bob'],
        ['effort', '2h', '3h'],
        ['description', 'Old', 'New'],
        ['sprints', [1], [1, 2]],
        ['releases', [1], []],
    ])('saves %s put back', async (field, old, changed) => {
        const wrapper = await open({ [field]: old })
        const vm = wrapper.vm as any
        const answer = holdSave()
        vm.form[field] = changed
        void vm.onFieldBlurBase(field)
        await flushPromises()
        vm.form[field] = old
        void vm.onFieldBlurBase(field)
        await flushPromises()
        await answer({ [field]: changed })
        expect(sent()).toEqual([{ [field]: changed }, { [field]: old }])
        expect(vm.form[field]).toEqual(old)
    })

    it('saves the old status picked again', async () => {
        const wrapper = await open({})
        const vm = wrapper.vm as any
        const answer = holdSave()
        void vm.updateStatus('Done')
        void vm.updateStatus('Open')
        await answer({ status: 'Done' })
        expect(sent()).toEqual([{ status: 'Done' }, { status: 'Open' }])
        expect(vm.form.status).toBe('Open')
    })

    it('sends nothing more for a field left as it is while its save runs', async () => {
        const wrapper = await open({ title: 'Plain' })
        const answer = holdSave()
        await edit(wrapper, title, 'Changed')
        await edit(wrapper, title)
        await answer({ title: 'Changed' })
        await edit(wrapper, title)
        expect(sent()).toEqual([{ title: 'Changed' }])
    })

    it('keeps text typed into the field when its save is answered', async () => {
        const wrapper = await open({ title: 'Plain' })
        const answer = holdSave()
        await edit(wrapper, title, 'Changed')
        await wrapper.get(title).setValue('Plain')
        await answer({ title: 'Changed' })
        expect(shown(wrapper, title)).toBe('Plain')
        await edit(wrapper, title)
        expect(sent()).toEqual([{ title: 'Changed' }, { title: 'Plain' }])
    })

    it('goes back to the value being saved when the title is emptied', async () => {
        const wrapper = await open({ title: 'Plain' })
        const answer = holdSave()
        await edit(wrapper, title, 'Changed')
        await edit(wrapper, title, ' ')
        expect(shown(wrapper, title)).toBe('Changed')
        await answer({ title: 'Changed' })
        expect(sent()).toEqual([{ title: 'Changed' }])
    })

    it('saves the old value after the first save fails', async () => {
        const wrapper = await open({ title: 'Plain' })
        const failing = deferred()
        api.updateTask.mockImplementationOnce(() => failing.promise)
        await edit(wrapper, title, 'Changed')
        await edit(wrapper, title, 'Plain')
        failing.reject(new Error('save failed'))
        await flushPromises()
        expect(sent()).toEqual([{ title: 'Changed' }, { title: 'Plain' }])
        expect(shown(wrapper, title)).toBe('Plain')
    })
})

describe('TaskPanel nullable clears', () => {
    it('clears due_date, effort, description, reporter, and assignee with explicit null', async () => {
        currentTask = task('A-1', 'A-1', {
            due_date: '2026-01-02',
            effort: '3h',
            description: 'has description',
            reporter: 'alice',
            assignee: 'bob',
        })
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        vm.form.due_date = ''
        void vm.onFieldBlurBase('due_date')
        await flushPromises()
        vm.form.effort = ''
        void vm.onFieldBlurBase('effort')
        await flushPromises()
        vm.form.description = ''
        void vm.onFieldBlurBase('description')
        await flushPromises()
        vm.form.reporter = ''
        void vm.onFieldBlurBase('reporter')
        await flushPromises()
        vm.form.assignee = ''
        void vm.onFieldBlurBase('assignee')
        await flushPromises()

        const merged: Record<string, unknown> = {}
        for (const call of api.updateTask.mock.calls) Object.assign(merged, call[1])
        expect(merged).toEqual({
            due_date: null,
            effort: null,
            description: null,
            reporter: null,
            assignee: null,
        })
        // Durable wire form: null must survive JSON serialization (never dropped
        // like undefined).
        expect(JSON.stringify(api.updateTask.mock.calls.map((call) => call[1]))).toContain('"due_date":null')
    })
})

describe('TaskPanel custom field JSON preservation', () => {
    it('skips unchanged commits, resends untouched non-string values verbatim, and edits as strings', async () => {
        currentTask = task('A-1', 'A-1', {
            custom_fields: { product: 'Core', points: 42, meta: { a: 1 }, active: true },
        })
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        // DEV-102: an unchanged replace-all map equals the task's persisted
        // values structurally (raw numbers/booleans/objects included), so the
        // blur commit must not patch at all.
        await vm.commitCustomFields()
        expect(api.updateTask).not.toHaveBeenCalled()

        vm.updateCustomFieldValue('product', 'Edited')
        await vm.commitCustomFields()
        expect(api.updateTask).toHaveBeenCalledTimes(1)
        const patch = api.updateTask.mock.calls[0]![1]
        expect(patch.custom_fields.product).toBe('Edited')
        expect(patch.custom_fields.points).toBe(42)
        expect(patch.custom_fields.meta).toEqual({ a: 1 })
        expect(patch.custom_fields.active).toBe(true)
    })

    it('treats a string edit of a numeric-looking value as a real change', async () => {
        // Empty values the task already stores stay when another field changes.
        currentTask = task('A-1', 'A-1', {
            custom_fields: { product: '', points: 42, meta: '', active: '' },
        })
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        // Retyping the same digits keeps the raw number: still a no-op.
        await vm.commitCustomFields()
        expect(api.updateTask).not.toHaveBeenCalled()

        vm.updateCustomFieldValue('points', '43')
        await vm.commitCustomFields()
        expect(api.updateTask).toHaveBeenCalledTimes(1)
        expect(api.updateTask.mock.calls[0]![1]!.custom_fields).toEqual({
            product: '',
            points: '43',
            meta: '',
            active: '',
        })
    })
})

describe('TaskPanel empty custom fields (DEV-1997)', () => {
    async function openTask(custom_fields: Record<string, unknown>) {
        currentTask = task('A-1', 'A-1', { custom_fields })
        const wrapper = panel('A-1')
        await flushPromises()
        api.updateTask.mockClear()
        return wrapper
    }

    function rowFor(wrapper: VueWrapper, name: string) {
        const row = wrapper
            .findAll('.task-panel__custom-row')
            .find((candidate) => (candidate.find('input').element as HTMLInputElement).value === name)
        expect(row, `row for ${name}`).toBeDefined()
        return row!.findAll('input')[1]!
    }

    async function edit(wrapper: VueWrapper, name: string, value: string) {
        const input = rowFor(wrapper, name)
        await input.setValue(value)
        await input.trigger('blur')
        await flushPromises()
    }

    const sentFields = () => api.updateTask.mock.calls.map((call) => call[1].custom_fields)

    it('sends nothing when a field is left untouched and the task lacks configured fields', async () => {
        const wrapper = await openTask({ product: 'Core' })
        for (const name of ['product', 'points', 'meta', 'active']) await rowFor(wrapper, name).trigger('blur')
        await flushPromises()
        expect(api.updateTask).not.toHaveBeenCalled()
    })

    it('saves only the edited field and keeps a row for each configured one', async () => {
        const wrapper = await openTask({})
        await edit(wrapper, 'product', 'us')
        expect(sentFields()).toEqual([{ product: 'us' }])
        for (const name of ['points', 'meta', 'active']) {
            expect((rowFor(wrapper, name).element as HTMLInputElement).value).toBe('')
        }
    })

    it.each(['', '  '])('removes a field cleared to %j and keeps the others as stored', async (blank) => {
        const wrapper = await openTask({ product: 'eu', points: 42, meta: '', active: [true, 1] })
        await edit(wrapper, 'product', blank)
        expect(sentFields()).toEqual([{ points: 42, meta: '', active: [true, 1] }])
        expect((rowFor(wrapper, 'product').element as HTMLInputElement).value).toBe('')
    })

    it('still clears a new value while its first save is running', async () => {
        const wrapper = await openTask({})
        const first = deferred()
        api.updateTask.mockImplementationOnce(() => first.promise)
        await edit(wrapper, 'product', 'us')
        await edit(wrapper, 'product', '')
        first.resolve(task('A-1', 'A-1', { custom_fields: { product: 'us' } }))
        await flushPromises()
        expect(sentFields()).toEqual([{ product: 'us' }, {}])
        expect((rowFor(wrapper, 'product').element as HTMLInputElement).value).toBe('')
    })

    it.each([
        ['none without a value', {}, {}],
        ['the filled one', { points: '3' }, { points: '3' }],
    ])('creates a task with %s', async (_name, values, saved) => {
        const wrapper = panel()
        await flushPromises()
        const vm = wrapper.vm as any
        vm.form.title = 'New'
        for (const [name, value] of Object.entries(values)) await rowFor(wrapper, name).setValue(value)
        await vm.handleSubmit()
        await flushPromises()
        expect(api.addTask).toHaveBeenCalledTimes(1)
        expect(api.addTask.mock.calls[0]![0].custom_fields).toEqual(saved)
    })

    it('saves default values of configured and other fields on create', () => {
        const fields = useTaskPanelCustomFields({
            mode: computed(() => 'create' as const),
            ready: ref(true),
            suppressWatch: ref(false),
            configCustomFields: ref(['zone', 'area']),
            applyPatch: vi.fn(),
        })
        fields.ensureConfiguredCustomFields()
        fields.applyDefaultsFromConfig({ zone: 'eu', team: 'core' })
        expect(fields.buildCustomFields()).toEqual({ zone: 'eu', team: 'core' })
        expect(Object.keys(fields.customFields)).toEqual(['zone', 'area', 'team'])
    })
})

describe('TaskPanel no-op mutation guards (DEV-102)', () => {
    it('custom-field input blur without edits sends no patch', async () => {
        currentTask = task('A-1', 'A-1', {
            custom_fields: { product: 'Core', points: 5, active: true, meta: { a: 1, nested: [1, 2] } },
        })
        const wrapper = panel('A-1')
        await flushPromises()
        api.updateTask.mockClear()

        // Blur both the name and value inputs of the first row through the real
        // section wiring (UiInput passes @blur through to the native input).
        const rowInputs = wrapper.findAll('.task-panel__custom-row input')
        expect(rowInputs.length).toBeGreaterThan(1)
        await rowInputs[0]!.trigger('blur')
        await rowInputs[1]!.trigger('blur')
        await flushPromises()

        expect(api.updateTask).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('custom-field edit blur sends exactly one patch and later unchanged blurs none', async () => {
        currentTask = task('A-1', 'A-1', {
            custom_fields: { product: 'Core', points: 5, active: true, meta: { a: 1, nested: [1, 2] } },
        })
        const wrapper = panel('A-1')
        await flushPromises()
        api.updateTask.mockClear()

        const rowInputs = wrapper.findAll('.task-panel__custom-row input')
        await rowInputs[1]!.setValue('Edited')
        await rowInputs[1]!.trigger('blur')
        await flushPromises()

        expect(api.updateTask).toHaveBeenCalledTimes(1)
        expect(api.updateTask.mock.calls[0]![1]!.custom_fields).toEqual({
            product: 'Edited',
            points: 5,
            active: true,
            meta: { a: 1, nested: [1, 2] },
        })
        // Raw types ride along untouched: boolean stays boolean, object stays a
        // structural value (not a string).
        expect(typeof api.updateTask.mock.calls[0]![1]!.custom_fields.active).toBe('boolean')

        api.updateTask.mockClear()
        await rowInputs[1]!.trigger('blur')
        await flushPromises()
        expect(api.updateTask).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('re-selecting the current status in the dropdown sends no request and shows no toast', async () => {
        currentTask = task('A-1')
        const wrapper = panel('A-1')
        await flushPromises()
        api.updateTask.mockClear()
        toast.mockClear()

        // Summary selects: project, type, status, priority — the status select
        // re-set to its current value fires the real change -> updateStatus path.
        const selects = wrapper.findAll('.task-panel__form select')
        const statusSelect = selects[2]!
        expect((statusSelect.element as HTMLSelectElement).value).toBe('Open')
        await statusSelect.setValue('Open')
        await flushPromises()

        expect(api.updateTask).not.toHaveBeenCalled()
        expect(api.setStatus).not.toHaveBeenCalled()
        expect(toast).not.toHaveBeenCalledWith('Status updated')
        wrapper.unmount()
    })

    it('treats a case-variant of the current status as the same effective status', async () => {
        currentTask = task('A-1')
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        await vm.updateStatus('open')
        await flushPromises()
        expect(api.updateTask).not.toHaveBeenCalled()

        // A genuinely different status still saves with its success toast.
        await vm.updateStatus('Queued')
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledExactlyOnceWith('A-1', { status: 'Queued' })
        expect(toast).toHaveBeenCalledWith('Status updated')
        wrapper.unmount()
    })

    it('keeps distinct raw statuses like Other vs __other__ a real save', async () => {
        currentTask = task('A-1', 'A-1', { status: '__other__' })
        const wrapper = panel('A-1')
        await flushPromises()
        const vm = wrapper.vm as any
        api.updateTask.mockClear()

        await vm.updateStatus('Other')
        await flushPromises()
        expect(api.updateTask).toHaveBeenCalledExactlyOnceWith('A-1', { status: 'Other' })
        wrapper.unmount()
    })
})

describe('TaskPanel due date and title left without an edit (DEV-2191)', () => {
    async function open(extra: Record<string, unknown>) {
        currentTask = task('A-1', 'A-1', extra)
        const wrapper = panel('A-1')
        await flushPromises()
        api.updateTask.mockClear()
        return wrapper
    }

    async function visit(wrapper: VueWrapper, selector: string, value?: string) {
        const input = wrapper.get(selector)
        await input.trigger('focus')
        if (value !== undefined) await input.setValue(value)
        await input.trigger('blur')
        await flushPromises()
        return input.element as HTMLInputElement
    }

    const due = 'input[aria-label="Due date"]'
    const title = 'input[placeholder="Title"]'

    // The UI tests run in America/Los_Angeles (view/vitest.config.ts).
    it.each([
        ['UTC', '2026-12-30T15:04:05+00:00', '2026-12-30'],
        ['UTC, a day later than the local day', '2026-12-30T03:00:00Z', '2026-12-29'],
        ['an offset', '2026-12-30T15:04:05+02:00', '2026-12-30'],
        ['an offset, a day later than the local day', '2026-12-30T08:00:00+09:00', '2026-12-29'],
        ['no time', '2026-12-30', '2026-12-30'],
    ])('sends nothing for a due date with %s', async (_name, stored, shown) => {
        const wrapper = await open({ due_date: stored })
        const input = await visit(wrapper, due)
        expect(input.value).toBe(shown)
        expect(api.updateTask).not.toHaveBeenCalled()
    })

    it.each([
        ['another day', '2026-12-31', '2026-12-31'],
        ['no day', '', null],
    ])('saves %s picked over a due date with a time', async (_name, picked, saved) => {
        const wrapper = await open({ due_date: '2026-12-30T15:04:05+00:00' })
        await visit(wrapper, due, picked)
        expect(api.updateTask).toHaveBeenCalledExactlyOnceWith('A-1', { due_date: saved })
    })

    it('sends nothing for a stored title with outer spaces', async () => {
        const wrapper = await open({ title: '  Spaced  ' })
        await visit(wrapper, title)
        expect(api.updateTask).not.toHaveBeenCalled()
    })

    it.each([
        ['  Edited  ', 'Edited'],
        ['Spaced', 'Spaced'],
    ])('saves the title edited to "%s" trimmed', async (typed, saved) => {
        const wrapper = await open({ title: '  Spaced  ' })
        await visit(wrapper, title, typed)
        expect(api.updateTask).toHaveBeenCalledExactlyOnceWith('A-1', { title: saved })
    })

    it('puts the stored title back when it is emptied', async () => {
        const wrapper = await open({ title: '  Spaced  ' })
        const input = await visit(wrapper, title, '   ')
        expect(input.value).toBe('  Spaced  ')
        expect(api.updateTask).not.toHaveBeenCalled()
    })
})
