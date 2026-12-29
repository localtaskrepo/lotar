import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-2252: the panel's Sync issue dialog says why a pull or push failed.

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
    syncPush: vi.fn(),
}))
const showToast = vi.hoisted(() => vi.fn())
vi.mock('../api/client', () => ({ api }))
vi.mock('../components/toast', () => ({ showToast, dismissToast: vi.fn() }))

import TaskPanel from '../components/TaskPanel.vue'
import { _resetTaskStore } from '../composables/useTaskStore'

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
    references: [],
    history: [],
    custom_fields: {},
})

const answer = (failed: number, extra: Record<string, unknown> = {}) => ({
    status: failed ? 'partial' : 'ok',
    summary: { created: 0, updated: failed ? 0 : 1, skipped: 0, failed },
    ...extra,
})

let wrapper: VueWrapper

async function openDialog(action: 'pull' | 'push') {
    await wrapper.find('.task-panel__header-sync').trigger('click')
    await wrapper.findAll('.task-panel__sync-dialog select')[1]!.setValue(action)
}

async function run() {
    await wrapper.find('.task-panel__sync-dialog form').trigger('submit')
    await flushPromises()
}

const dialog = () => wrapper.find('.task-panel__sync-dialog')
const failure = () => wrapper.find('[data-testid="sync-dialog-failure"]')
const toastTexts = () => showToast.mock.calls.map(([message]) => message as string)

beforeEach(async () => {
    vi.resetAllMocks()
    _resetTaskStore()
    localStorage.clear()
    api.listProjects.mockResolvedValue({ projects: [{ prefix: 'A' }], total: 1 })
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
    api.inspectConfig.mockResolvedValue({
        effective: { remotes: { origin: { provider: 'github', repo: 'acme/app' } } },
    })
    api.getTask.mockImplementation(async (id: string) => task(id))
    wrapper = mount(TaskPanel, {
        props: { open: true, taskId: 'A-1', initialProject: 'A' },
        global: { stubs: { Teleport: true } },
        attachTo: document.body,
    })
    await flushPromises()
    api.getTask.mockClear()
})

afterEach(() => {
    wrapper.unmount()
    _resetTaskStore()
    document.body.innerHTML = ''
})

describe.each([
    { action: 'pull' as const, call: api.syncPull, title: 'Pull from origin failed' },
    { action: 'push' as const, call: api.syncPush, title: 'Push to origin failed' },
])('Sync issue dialog after a $action (DEV-2252)', ({ action, call, title }) => {
    it('stays open with the warnings when the ticket failed, and reloads it', async () => {
        call.mockResolvedValue(
            answer(1, {
                warnings: ['A-1: label rejected', 'Second warning'],
                report_entries: [{ status: 'failed', at: '', message: 'entry message' }],
            }),
        )
        await openDialog(action)
        await run()
        expect(failure().attributes('role')).toBe('alert')
        expect(failure().find('p').text()).toBe(`${title}: 0 created, 0 updated, 0 skipped, 1 failed`)
        expect(
            failure()
                .findAll('li')
                .map((item) => item.text()),
        ).toEqual(['A-1: label rejected', 'Second warning'])
        expect(toastTexts()).toEqual([])
        expect(api.getTask.mock.calls.map(([id]) => id as string)).toEqual(['A-1'])
    })

    it('shows the messages of the failed entries when there are no warnings', async () => {
        call.mockResolvedValue(
            answer(1, {
                report_entries: [
                    { status: 'skipped', at: '', message: 'not this' },
                    { status: 'failed', at: '', message: 'Validation failed' },
                ],
            }),
        )
        await openDialog(action)
        await run()
        expect(
            failure()
                .findAll('li')
                .map((item) => item.text()),
        ).toEqual(['Validation failed'])
    })

    it('shows a plain failed line with the counts when nothing gives a reason', async () => {
        call.mockResolvedValue(answer(1, { warnings: [], report_entries: [{ status: 'failed', at: '' }] }))
        await openDialog(action)
        await run()
        expect(failure().text()).toBe(`${title}: 0 created, 0 updated, 0 skipped, 1 failed`)
    })

    it('closes with counts, warnings and info as toasts when nothing failed', async () => {
        call.mockResolvedValue(answer(0, { warnings: ['a warning'], info: ['a note'] }))
        await openDialog(action)
        await run()
        expect(dialog().exists()).toBe(false)
        expect(toastTexts()).toEqual([
            `Sync ${action} complete: 0 created, 1 updated, 0 skipped, 0 failed`,
            'a warning',
            'a note',
        ])
        expect(api.getTask.mock.calls.map(([id]) => id as string)).toEqual(['A-1'])
    })

    it('stays open and shows the message when the request itself fails', async () => {
        call.mockRejectedValue(new Error('server down'))
        await openDialog(action)
        await run()
        expect(toastTexts()).toEqual(['server down'])
        expect(dialog().exists()).toBe(true)
        expect(failure().exists()).toBe(false)
        expect(api.getTask).not.toHaveBeenCalled()
    })

    it('drops the message when a new run starts and when the dialog closes', async () => {
        call.mockResolvedValueOnce(answer(1, { warnings: ['old reason'] }))
        await openDialog(action)
        await run()
        let finish!: (value: unknown) => void
        call.mockReturnValueOnce(new Promise((resolve) => (finish = resolve)))
        await run()
        expect(failure().exists()).toBe(false)
        finish(answer(1, { warnings: ['new reason'] }))
        await flushPromises()
        expect(failure().find('li').text()).toBe('new reason')

        await wrapper.find('.task-panel__sync-dialog [aria-label="Close dialog"]').trigger('click')
        await openDialog(action)
        expect(failure().exists()).toBe(false)
    })

    it('never shows the message on another ticket, also when the answer comes late', async () => {
        call.mockResolvedValueOnce(answer(1, { warnings: ['reason of A-1'] }))
        await openDialog(action)
        await run()
        let finish!: (value: unknown) => void
        call.mockReturnValueOnce(new Promise((resolve) => (finish = resolve)))
        await run()
        await wrapper.setProps({ taskId: 'A-2' })
        await flushPromises()
        api.getTask.mockClear()
        finish(answer(1, { warnings: ['late reason'] }))
        await flushPromises()
        expect(dialog().exists()).toBe(false)
        // The toast is named after the ticket it is about.
        expect(showToast.mock.calls).toEqual([
            [`${title}: 0 created, 0 updated, 0 skipped, 1 failed. late reason`, 'A-1', 10_000],
        ])
        expect(api.getTask).not.toHaveBeenCalled()
        await openDialog(action)
        expect(failure().exists()).toBe(false)
    })
})
