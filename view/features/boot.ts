import type { Router } from 'vue-router'
import { api } from '../api/client'
import type { ServerCapabilities } from '../api/types'
import { registerFeature } from './registry'

/** How long the app waits for the server's capabilities before it shows the core pages without them. */
const START_WAIT_MS = 1000
const RETRY_MS = 5000

/** Loads and registers the features the server has: the only place core code reaches one, and only as a chunk. */
async function registerServerFeatures(router: Router, capabilities: ServerCapabilities) {
    if (!capabilities.agents.enabled) return
    const { agentsFeature } = await import('./agents')
    const feature = agentsFeature(capabilities.agents)
    for (const route of feature.routes) router.addRoute(route)
    registerFeature(feature)
    // A page opened before its feature was known showed as missing.
    const { matched, path, query, hash } = router.currentRoute.value
    if (matched.some((record) => record.name === NOT_FOUND_ROUTE))
        await router.replace({ path, query, hash, force: true })
}

export const NOT_FOUND_ROUTE = 'not-found'

/**
 * Registers the server's features before the first page shows, so tabs and
 * routes don't change under the user. A server that doesn't answer in time
 * doesn't hold the core pages back: its features join once it does.
 */
export async function startFeatures(router: Router): Promise<void> {
    const load = async (): Promise<void> => {
        try {
            await registerServerFeatures(router, await api.capabilities())
        } catch (error) {
            console.warn('Could not load the server capabilities; trying again', error)
            setTimeout(() => void load(), RETRY_MS)
        }
    }
    await Promise.race([load(), new Promise((resolve) => setTimeout(resolve, START_WAIT_MS))])
}
