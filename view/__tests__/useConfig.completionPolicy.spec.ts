import { describe, expect, it, vi } from 'vitest'
import { useConfig } from '../composables/useConfig'
import {
    ensureCompletionPolicy,
    invalidateCompletionPolicies,
    projectStatusesFor,
    projectWaitingStatesFor,
    useCompletionPolicy,
} from '../composables/useCompletionPolicy'

const showConfigMock = vi.hoisted(() => vi.fn(async (_project?: string): Promise<Record<string, unknown>> => ({})))
vi.mock('../api/client', () => ({
    api: {
        showConfig: showConfigMock,
    },
}))

describe('useConfig and the completion policy share a config (DEV-1355)', () => {
    it('a project config loaded for the page also answers the completion policy', async () => {
        invalidateCompletionPolicies()
        showConfigMock.mockResolvedValue({ issue_states: ['Todo', 'Done'], effective_done_states: ['Done'] })

        await useConfig().refresh('ACME')
        await ensureCompletionPolicy('ACME')

        expect(showConfigMock).toHaveBeenCalledTimes(1)
        expect(useCompletionPolicy().policyFor('ACME')?.doneLabels).toEqual(['Done'])
        expect(projectStatusesFor('ACME')).toEqual(['Todo', 'Done'])
    })

    it("the panel's project config also answers its waiting and blocked statuses (DEV-1520)", async () => {
        invalidateCompletionPolicies()
        showConfigMock.mockResolvedValue({
            issue_states: ['Todo', 'NeedsAnswer', 'Parked', 'Done'],
            issue_waiting_states: ['NeedsAnswer'],
            issue_blocked_states: ['Parked'],
            effective_done_states: ['Done'],
        })

        expect(projectWaitingStatesFor('ACME')).toEqual([])
        await useConfig().refresh('ACME')

        expect(projectWaitingStatesFor('ACME')).toEqual(['NeedsAnswer', 'Parked'])
        showConfigMock.mockResolvedValue({ issue_states: ['Todo', 'Done'], effective_done_states: ['Done'] })
        await useConfig().refresh('BETA')
        expect(projectWaitingStatesFor('BETA')).toEqual([])
    })

    it('a project config that failed for the page is not asked again by the policy', async () => {
        invalidateCompletionPolicies()
        showConfigMock.mockClear()
        showConfigMock.mockRejectedValueOnce(new Error('500'))

        await useConfig().refresh('BETA')
        await ensureCompletionPolicy('BETA')

        expect(showConfigMock).toHaveBeenCalledTimes(1)
        expect(useCompletionPolicy().policyFor('BETA')).toBeNull()
    })
})
