import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter } from 'vue-router'
import { api } from '../api/client'
import type { ServerCapabilities } from '../api/types'
import { NOT_FOUND_ROUTE, startFeatures } from '../features/boot'
import { features, resetFeatures } from '../features/registry'
import { agentCapabilitiesFixture } from './agentsFeature'

const Page = { template: '<div />' }

function capabilities(enabled: boolean): ServerCapabilities {
    return { agents: { ...agentCapabilitiesFixture, enabled } }
}

function testRouter() {
    return createRouter({
        history: createMemoryHistory(),
        routes: [
            { path: '/', component: Page },
            { path: '/:pathMatch(.*)*', name: NOT_FOUND_ROUTE, component: Page },
        ],
    })
}

describe('startFeatures (DEV-1215)', () => {
    beforeEach(() => {
        resetFeatures()
        vi.useFakeTimers()
    })
    afterEach(() => {
        vi.useRealTimers()
        vi.restoreAllMocks()
        resetFeatures()
    })

    it('adds the agents page when the server has agents on', async () => {
        vi.spyOn(api, 'capabilities').mockResolvedValue(capabilities(true))
        const router = testRouter()
        await startFeatures(router)
        expect(features.value.map((feature) => feature.id)).toEqual(['agents'])
        expect(router.resolve('/agents').name).not.toBe(NOT_FOUND_ROUTE)
    })

    it('adds nothing when the server has agents off', async () => {
        vi.spyOn(api, 'capabilities').mockResolvedValue(capabilities(false))
        const router = testRouter()
        await startFeatures(router)
        expect(features.value).toEqual([])
        expect(router.resolve('/agents').name).toBe(NOT_FOUND_ROUTE)
    })

    it('shows the core pages without a late server and opens the agents page once it answers', async () => {
        vi.spyOn(console, 'warn').mockImplementation(() => {})
        const load = vi
            .spyOn(api, 'capabilities')
            .mockRejectedValueOnce(new Error('offline'))
            .mockResolvedValue(capabilities(true))
        const router = testRouter()
        const started = startFeatures(router)
        await vi.advanceTimersByTimeAsync(1000)
        await started
        await router.push('/agents?job=1')
        expect(router.currentRoute.value.name).toBe(NOT_FOUND_ROUTE)

        await vi.advanceTimersByTimeAsync(5000)
        await vi.waitFor(() => expect(router.currentRoute.value.name).not.toBe(NOT_FOUND_ROUTE))
        expect(router.currentRoute.value.fullPath).toBe('/agents?job=1')
        expect(load).toHaveBeenCalledTimes(2)
    })
})
