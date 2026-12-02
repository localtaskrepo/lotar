import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-992: a chunk load that shows its own Retry keeps its failure out of the
// stale-chunk reload, and only its own: another chunk failing meanwhile reloads.
describe('stale chunk reload', () => {
    let chunkLoad: typeof import('../utils/chunkLoad')
    let reload: ReturnType<typeof vi.fn<() => void>>
    let listeners: EventListener[]

    beforeEach(async () => {
        vi.useFakeTimers()
        vi.resetModules()
        sessionStorage.clear()
        listeners = []
        const add = window.addEventListener.bind(window)
        vi.spyOn(window, 'addEventListener').mockImplementation((type, listener, options) => {
            if (type === 'vite:preloadError') listeners.push(listener as EventListener)
            add(type, listener, options)
        })
        chunkLoad = await import('../utils/chunkLoad')
        reload = vi.fn<() => void>()
        chunkLoad.installStaleChunkReload(reload)
    })

    afterEach(() => {
        for (const listener of listeners) window.removeEventListener('vite:preloadError', listener)
        vi.restoreAllMocks()
        vi.useRealTimers()
    })

    // As Vite's preload helper: the event first, then the import rejects with its payload.
    function failChunk(error: Error): Promise<never> {
        const event = Object.assign(new Event('vite:preloadError', { cancelable: true }), { payload: error })
        window.dispatchEvent(event)
        return Promise.reject(error)
    }

    it('reloads when a page chunk fails', async () => {
        failChunk(new Error('page')).catch(() => {})
        await vi.runAllTimersAsync()
        expect(reload).toHaveBeenCalledOnce()
    })

    it('leaves a failure that recovers in place to its caller', async () => {
        const load = chunkLoad.loadWithInPlaceRecovery(() => failChunk(new Error('panel')))
        await expect(load).rejects.toThrow('panel')
        await vi.runAllTimersAsync()
        expect(reload).not.toHaveBeenCalled()
    })

    it('still reloads for another chunk while an in-place load is pending', async () => {
        const pending = chunkLoad.loadWithInPlaceRecovery(() => new Promise<never>(() => {}))
        failChunk(new Error('preferences')).catch(() => {})
        await vi.runAllTimersAsync()
        expect(reload).toHaveBeenCalledOnce()
        void pending
    })

    it('does not reload again right after a reload', async () => {
        sessionStorage.setItem('lotar.chunkReloadAt', String(Date.now() - 1_000))
        failChunk(new Error('page')).catch(() => {})
        await vi.runAllTimersAsync()
        expect(reload).not.toHaveBeenCalled()
    })
})
