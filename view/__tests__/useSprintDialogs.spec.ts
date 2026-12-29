import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, h, ref } from 'vue'
import type { SprintListItem } from '../api/types'

const api = vi.hoisted(() => ({ sprintCreate: vi.fn(), sprintUpdate: vi.fn(), sprintDelete: vi.fn() }))
vi.mock('../api/client', () => ({ api }))

const showToast = vi.hoisted(() => vi.fn())
vi.mock('../components/toast', () => ({ showToast }))

import SprintDeleteDialog from '../components/sprints/SprintDeleteDialog.vue'
import SprintFormDialog from '../components/sprints/SprintFormDialog.vue'
import { useSprintDialogs } from '../composables/sprints/useSprintDialogs'

function sprint(id: number, label: string): SprintListItem {
    return { id, label, display_name: label, state: 'pending' }
}

/** A request the test answers. */
function held() {
    let resolve!: (value: unknown) => void
    let reject!: (error: Error) => void
    const promise = new Promise((done, fail) => {
        resolve = done
        reject = fail
    })
    return { promise, resolve, reject }
}

const refreshAll = vi.fn(async (_force: boolean) => {})
const tasks = [
    { id: 'T-1', sprints: [1] },
    { id: 'T-2', sprints: [1, 2] },
]
let wrapper: VueWrapper
let dialogs: ReturnType<typeof useSprintDialogs>

function dialog(name: string) {
    return document.querySelector<HTMLElement>(`[role="dialog"][aria-label="${name}"]`)
}

function labelInput() {
    return document.querySelector<HTMLInputElement>('input[placeholder="Sprint name"]')!
}

async function typeLabel(value: string) {
    labelInput().value = value
    labelInput().dispatchEvent(new Event('input'))
    await flushPromises()
}

async function submit() {
    document.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }))
    await flushPromises()
}

const closings: Array<[string, () => void]> = [
    [
        'Escape',
        () =>
            (document.activeElement ?? document.body).dispatchEvent(
                new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }),
            ),
    ],
    ['a click beside it', () => document.querySelector<HTMLElement>('.ui-modal__overlay')!.click()],
    ['the Close button', () => document.querySelector<HTMLElement>('[aria-label="Close dialog"]')!.click()],
]

beforeEach(() => {
    vi.resetAllMocks()
    wrapper = mount(
        defineComponent({
            setup() {
                dialogs = useSprintDialogs({
                    getTasksForSprint: () => tasks as never,
                    project: ref(''),
                    refreshAll,
                })
                return () => [
                    h(SprintFormDialog, { state: dialogs, busy: false }),
                    h(SprintDeleteDialog, { state: dialogs }),
                ]
            },
        }),
        { attachTo: document.body },
    )
})

afterEach(() => wrapper.unmount())

describe('sprint form (DEV-2111)', () => {
    const modes = [
        {
            name: 'Create sprint',
            open: () => dialogs.openCreate(),
            request: api.sprintCreate,
            sent: [{ label: 'Typed' }, undefined],
            done: 'Created Typed',
            failed: 'Failed to create sprint',
        },
        {
            name: 'Edit sprint',
            open: () => dialogs.openEdit(sprint(1, 'One')),
            request: api.sprintUpdate,
            sent: [{ sprint: 1, label: 'Typed' }],
            done: 'Updated Typed',
            failed: 'Failed to update sprint',
        },
    ]

    describe.each(modes)('$name', ({ name, open, request, sent, done, failed }) => {
        it.each(closings)('stays open on %s while it saves, and closes on it otherwise', async (_how, close) => {
            const save = held()
            request.mockReturnValue(save.promise)
            open()
            await flushPromises()
            await typeLabel('Typed')
            await submit()

            close()
            await flushPromises()
            expect(dialog(name)).not.toBeNull()
            expect(labelInput().value).toBe('Typed')

            save.reject(new Error('Disk full'))
            await flushPromises()
            close()
            await flushPromises()
            expect(dialog(name)).toBeNull()
        })

        it('saves once, closes and refreshes the list', async () => {
            const save = held()
            request.mockReturnValue(save.promise)
            open()
            await flushPromises()
            await typeLabel('Typed')
            await submit()
            await submit()
            expect(request).toHaveBeenCalledTimes(1)
            expect(request.mock.calls[0]).toEqual(sent)
            expect(refreshAll).not.toHaveBeenCalled()

            save.resolve({
                sprint: { display_name: 'Typed' },
                applied_defaults: ['capacity_points'],
                warnings: ['Short sprint'],
            })
            await flushPromises()
            expect(dialog(name)).toBeNull()
            expect(refreshAll).toHaveBeenCalledExactlyOnceWith(true)
            expect(showToast).toHaveBeenCalledWith(done)
            expect(showToast).toHaveBeenCalledWith('Warning: Short sprint')
        })

        it('keeps the typed values after a failed save, and saves again', async () => {
            request.mockRejectedValueOnce(new Error('Disk full')).mockRejectedValueOnce(new Error(''))
            request.mockResolvedValueOnce({ sprint: { display_name: 'Typed' } })
            open()
            await flushPromises()
            await typeLabel('Typed')

            await submit()
            expect(showToast).toHaveBeenLastCalledWith('Disk full')
            await submit()
            expect(showToast).toHaveBeenLastCalledWith(failed)
            expect(dialog(name)).not.toBeNull()
            expect(labelInput().value).toBe('Typed')
            expect(refreshAll).not.toHaveBeenCalled()

            await submit()
            expect(request.mock.calls[2]).toEqual(sent)
            expect(dialog(name)).toBeNull()
        })
    })

    it('leaves a form opened during the refresh after a save alone', async () => {
        const refresh = held()
        refreshAll.mockReturnValueOnce(refresh.promise as Promise<void>)
        api.sprintUpdate.mockResolvedValueOnce({ sprint: { display_name: 'One' } })
        dialogs.openEdit(sprint(1, 'One'))
        await flushPromises()
        await typeLabel('Renamed')
        await submit()

        const save = held()
        api.sprintUpdate.mockReturnValueOnce(save.promise)
        dialogs.openEdit(sprint(2, 'Two'))
        await flushPromises()
        await typeLabel('Typed')
        await submit()
        refresh.resolve(undefined)
        await flushPromises()
        dialogs.closeModal()
        await flushPromises()
        expect(labelInput().value).toBe('Typed')
        expect(dialogs.submitting.value).toBe(true)

        save.resolve({ sprint: { display_name: 'Typed' } })
        await flushPromises()
        expect(dialog('Edit sprint')).toBeNull()
    })

    it('closes without a request when nothing was changed (DEV-2283)', async () => {
        dialogs.openEdit(sprint(1, 'One'))
        await flushPromises()
        await submit()
        expect(dialog('Edit sprint')).toBeNull()
        expect(api.sprintUpdate).not.toHaveBeenCalled()
        expect(refreshAll).not.toHaveBeenCalled()
        expect(showToast).not.toHaveBeenCalled()
    })

    it('asks for a label before it saves', async () => {
        dialogs.openCreate()
        await flushPromises()
        await typeLabel('  ')
        await submit()
        expect(showToast).toHaveBeenCalledWith('Label is required')
        expect(api.sprintCreate).not.toHaveBeenCalled()
        expect(dialog('Create sprint')).not.toBeNull()
    })
})

describe('sprint delete dialog (DEV-2111)', () => {
    async function openDelete() {
        dialogs.openDelete(sprint(1, 'One'))
        await flushPromises()
    }

    async function confirm() {
        const button = Array.from(dialog('Delete One')!.querySelectorAll('button')).find(
            (candidate) => candidate.textContent.trim() === 'Delete sprint',
        )
        button!.click()
        await flushPromises()
    }

    it.each(closings)('stays open on %s while it deletes, and closes on it otherwise', async (_how, close) => {
        const removal = held()
        api.sprintDelete.mockReturnValue(removal.promise)
        await openDelete()
        await confirm()
        close()
        await flushPromises()
        expect(dialog('Delete One')).not.toBeNull()

        removal.reject(new Error('Disk full'))
        await flushPromises()
        expect(showToast).toHaveBeenLastCalledWith('Disk full')
        expect(dialog('Delete One')).not.toBeNull()
        close()
        await flushPromises()
        expect(dialogs.deleteDialog.open).toBe(false)
    })

    it('counts the tickets that return to the backlog, deletes and refreshes', async () => {
        api.sprintDelete.mockResolvedValue({ removed_references: 2, updated_tasks: 2 })
        await openDelete()
        expect(dialog('Delete One')!.textContent).toContain('1 task will return')
        await confirm()
        expect(api.sprintDelete).toHaveBeenCalledExactlyOnceWith({ sprint: 1, cleanup_missing: true })
        expect(showToast).toHaveBeenCalledWith('Deleted One')
        expect(showToast).toHaveBeenCalledWith('Removed 2 sprint references across 2 tasks.')
        expect(dialogs.deleteDialog.open).toBe(false)
        expect(refreshAll).toHaveBeenCalledExactlyOnceWith(true)
    })
})
