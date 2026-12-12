import { describe, expect, it, vi } from 'vitest'
import { useConfig } from '../composables/useConfig'
import {
    ensureCompletionPolicy,
    invalidateCompletionPolicies,
    projectStatusesFor,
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
