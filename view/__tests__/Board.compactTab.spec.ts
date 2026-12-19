import { flushPromises, mount } from '@vue/test-utils'
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { baseTask, configStore, policyConfig, route, showConfigMock, taskMap, taskVersion } from './boardHarness'
// After the harness: its mocks must be registered before these load.
import Board from '../pages/Board.vue'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'

// The phone board (DEV-419) shows one lane at a time; a link filtered to one
// status opens on that status's tab (DEV-1449).
describe('Board on a phone', () => {
    beforeAll(() => {
        vi.stubGlobal('matchMedia', (query: string) => ({
            matches: true,
            media: query,
            addEventListener: () => {},
            removeEventListener: () => {},
        }))
    })
    afterAll(() => {
        vi.unstubAllGlobals()
    })
    beforeEach(() => {
        configStore.statuses.value = ['Todo', 'HelpNeeded', 'Done']
        showConfigMock.mockReset()
        showConfigMock.mockImplementation(async () =>
            policyConfig({ issue_states: ['Todo', 'HelpNeeded', 'Done'], effective_done_states: ['Done'] }),
        )
        invalidateCompletionPolicies()
        localStorage.clear()
        const tasks = [baseTask({ id: 'ACME-1', title: 'Asks the owner', status: 'HelpNeeded' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++
    })

    function activeTab(wrapper: ReturnType<typeof mount>): string {
        return wrapper.get('.board-tab--active').attributes('data-lane') ?? ''
    }

    it('opens on the tab of the one status the URL filters to', async () => {
        route.state.query = { project: 'ACME', status: 'HelpNeeded', assignee: '@me' }
        const wrapper = mount(Board)
        await flushPromises()

        expect(wrapper.find('[data-testid="board-compact"]').exists()).toBe(true)
        expect(activeTab(wrapper)).toBe('helpneeded')
        expect(wrapper.get('.board-compact__lane').text()).toContain('Asks the owner')
        wrapper.unmount()
    })

    it('opens on the stored tab when the URL filters to several statuses', async () => {
        localStorage.setItem('lotar.boards.compactLane::ACME', 'done')
        route.state.query = { project: 'ACME', status: 'HelpNeeded,Todo' }
        const wrapper = mount(Board)
        await flushPromises()

        expect(activeTab(wrapper)).toBe('done')
        wrapper.unmount()
    })

    it('keeps a tab the user picks over the filtered one', async () => {
        route.state.query = { project: 'ACME', status: 'HelpNeeded' }
        const wrapper = mount(Board)
        await flushPromises()

        await wrapper.get('.board-tab[data-lane="todo"]').trigger('click')
        await flushPromises()
        expect(activeTab(wrapper)).toBe('todo')
        wrapper.unmount()
    })
})
