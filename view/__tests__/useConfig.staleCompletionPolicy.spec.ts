import { afterEach, describe, expect, it, vi } from 'vitest'
import { api } from '../api/client'
import { useConfig } from '../composables/useConfig'
import {
    invalidateCompletionPolicies,
    refreshCompletionPolicy,
    useCompletionPolicy,
} from '../composables/useCompletionPolicy'

function configBody(done: string) {
    return JSON.stringify({ data: { issue_states: ['Todo', done], effective_done_states: [done] } })
}

afterEach(() => {
    vi.restoreAllMocks()
    invalidateCompletionPolicies()
})

describe('a page config answered after a save (DEV-1359 review)', () => {
    it('does not replace the completion policy the save refreshed', async () => {
        let answerPage: (body: string) => void = () => {}
        let configGets = 0
        vi.spyOn(globalThis, 'fetch').mockImplementation((input) => {
            const url = input instanceof Request ? input.url : input.toString()
            if (url.startsWith('/api/config/show') && ++configGets === 1) {
                // The page's config GET stays open until the test answers it.
                return new Promise<Response>((resolve) => {
                    answerPage = (body) => resolve(new Response(body))
                })
            }
            if (url.startsWith('/api/config/show')) return Promise.resolve(new Response(configBody('Closed')))
            return Promise.resolve(new Response(JSON.stringify({ data: {} })))
        })

        const config = useConfig()
        const pageLoad = config.refresh('ACME')
        await Promise.resolve()

        await api.setConfig({ values: { done_states: 'Closed' }, project: 'ACME' })
        await refreshCompletionPolicy('ACME')
        expect(useCompletionPolicy().policyFor('ACME')?.doneLabels).toEqual(['Closed'])

        answerPage(configBody('Done'))
        await pageLoad

        expect(useCompletionPolicy().policyFor('ACME')?.doneLabels).toEqual(['Closed'])
    })
})
