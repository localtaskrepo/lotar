import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import { ref } from 'vue'

type Request = (key: string) => Promise<unknown>
const api = vi.hoisted(() => ({
    suggestTasks: vi.fn<Request>(),
    getTask: vi.fn<Request>(),
    simulateAutomation: vi.fn<(payload: unknown) => Promise<unknown>>(),
}))
vi.mock('../api/client', () => ({ api }))

import { useAutomationRuleTry } from '../composables/useAutomationRuleTry'

/** Answers a mocked request only when told to, by its first argument. */
function hold(mock: Mock<Request>) {
    const held = new Map<string, (value: unknown) => void>()
    mock.mockImplementation((key) => new Promise((resolve) => held.set(key, resolve)))
    return held
}

describe('useAutomationRuleTry (DEV-2103)', () => {
    beforeEach(() => {
        vi.useFakeTimers()
    })

    afterEach(() => {
        vi.useRealTimers()
    })

    function setup() {
        const state = useAutomationRuleTry({ project: () => '', rule: () => ({}) })
        const type = async (text: string) => {
            state.previewQuery.value = text
            state.searchPreviewTasks()
            await vi.advanceTimersByTimeAsync(300)
        }
        const ids = () => state.previewSuggestions.value.map((task) => task.id)
        return { state, type, ids }
    }

    it('keeps the suggestions for the current text when an earlier search answers late', async () => {
        const held = hold(api.suggestTasks)
        const { type, ids } = setup()
        await type('log')
        await type('login')
        held.get('login')!([{ id: 'A-2', title: 'Fix login' }])
        await flushPromises()
        held.get('log')!([{ id: 'A-1', title: 'Write log' }])
        await flushPromises()
        expect(ids()).toEqual(['A-2'])
    })

    it('empties the suggestions with the field, also when a search still runs', async () => {
        const held = hold(api.suggestTasks)
        const { type, ids } = setup()
        await type('log')
        held.get('log')!([{ id: 'A-1', title: 'Write log' }])
        await flushPromises()
        expect(ids()).toEqual(['A-1'])
        await type('login')
        await type('')
        expect(ids()).toEqual([])
        held.get('login')!([{ id: 'A-2', title: 'Fix login' }])
        await flushPromises()
        expect(ids()).toEqual([])
    })

    it('keeps the task picked last when an earlier one loads late', async () => {
        const held = hold(api.getTask)
        const { state } = setup()
        const pick = (id: string) => {
            state.previewQuery.value = id
            return state.loadPreviewTask()
        }
        const loads = [pick('A-1'), pick('A-2')]
        held.get('A-2')!({ id: 'A-2' })
        held.get('A-1')!({ id: 'A-1' })
        await Promise.all(loads)
        expect(state.previewTask.value?.id).toBe('A-2')

        const late = pick('A-3')
        await pick('')
        held.get('A-3')!({ id: 'A-3' })
        await late
        expect(state.previewTask.value).toBeNull()
    })
})

describe('useAutomationRuleTry: the result belongs to what was tried (DEV-2115)', () => {
    function setup() {
        api.getTask.mockResolvedValue({ id: 'A-1' })
        const held: Array<{ resolve: (value: unknown) => void; reject: (error: Error) => void }> = []
        api.simulateAutomation.mockReset()
        api.simulateAutomation.mockImplementation(
            () => new Promise((resolve, reject) => held.push({ resolve, reject })),
        )
        const rule = ref<Record<string, unknown>>({ name: 'First' })
        const state = useAutomationRuleTry({ project: () => '', rule: () => rule.value })
        state.resetTry('updated')
        state.previewQuery.value = 'A-1'
        const start = async () => {
            void state.tryRule()
            await flushPromises()
        }
        const shown = () => ({
            result: state.tryResult.value,
            error: state.tryError.value,
            trying: state.trying.value,
        })
        return { state, rule, held, start, shown }
    }

    type Setup = ReturnType<typeof setup>
    const nothing = { result: null, error: '', trying: false }
    const changes: Array<[string, (dialog: Setup) => void]> = [
        ['another loaded rule', ({ state }) => state.resetTry('updated')],
        ['a changed rule', ({ rule }) => (rule.value = { name: 'Second' })],
        ['a changed ticket', ({ state }) => (state.previewQuery.value = 'A-2')],
        ['a changed event', ({ state }) => (state.tryEvent.value = 'created')],
    ]

    it.each(changes)('removes a shown result and error after %s', async (_name, change) => {
        const dialog = setup()
        await dialog.start()
        dialog.held[0]!.resolve({ matched: true })
        await flushPromises()
        expect(dialog.shown()).toEqual({ result: { matched: true }, error: '', trying: false })
        change(dialog)
        expect(dialog.shown()).toEqual(nothing)

        const failing = setup()
        await failing.start()
        failing.held[0]!.reject(new Error('No such task'))
        await flushPromises()
        expect(failing.shown()).toEqual({ result: null, error: 'No such task', trying: false })
        change(failing)
        expect(failing.shown()).toEqual(nothing)
    })

    it.each(changes)('ignores the late answer and error of a try before %s', async (_name, change) => {
        for (const answer of ['resolve', 'reject'] as const) {
            const dialog = setup()
            await dialog.start()
            change(dialog)
            expect(dialog.shown()).toEqual(nothing)

            // A new try can start at once; the end of the earlier one neither shows nor unlocks the button.
            await dialog.start()
            expect(dialog.held).toHaveLength(2)
            if (answer === 'resolve') dialog.held[0]!.resolve({ matched: false })
            else dialog.held[0]!.reject(new Error('Too late'))
            await flushPromises()
            expect(dialog.shown()).toEqual({ ...nothing, trying: true })
            dialog.held[1]!.resolve({ matched: true })
            await flushPromises()
            expect(dialog.shown()).toEqual({ result: { matched: true }, error: '', trying: false })
        }
    })

    it('does not run the try when the ticket changes while the task still loads', async () => {
        const dialog = setup()
        const loads = hold(api.getTask)
        await dialog.start()
        dialog.state.previewQuery.value = 'A-2'
        loads.get('A-1')!({ id: 'A-1' })
        await flushPromises()
        expect(api.simulateAutomation).not.toHaveBeenCalled()
        expect(dialog.shown()).toEqual(nothing)
    })

    it('keeps the picked ticket and the result while nothing that was tried changes', async () => {
        const { state, rule, held, start, shown } = setup()
        await start()
        held[0]!.resolve({ matched: true })
        await flushPromises()
        rule.value = { name: 'First' }
        state.previewQuery.value = 'A-1 '
        expect(shown().result).toEqual({ matched: true })
        state.resetTry('updated')
        expect(state.previewQuery.value).toBe('A-1 ')
        expect(state.previewTask.value).toEqual({ id: 'A-1' })
    })
})
