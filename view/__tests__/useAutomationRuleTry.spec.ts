import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest'

type Request = (key: string) => Promise<unknown>
const api = vi.hoisted(() => ({ suggestTasks: vi.fn<Request>(), getTask: vi.fn<Request>() }))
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
