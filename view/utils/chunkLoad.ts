// Errors of chunk loads whose caller shows and retries the failure itself (DEV-992).
const recoveredInPlace = new WeakSet()

/**
 * Loads a chunk whose failure the caller shows and retries itself, so the
 * stale-chunk reload below leaves this load's error alone, also when a library
 * wrapped it as the `cause` of its own (Mermaid). Only this load's error:
 * another chunk failing meanwhile still reloads the page.
 */
export async function loadWithInPlaceRecovery<T>(load: () => Promise<T>): Promise<T> {
    try {
        return await load()
    } catch (error) {
        for (let claimed = error; typeof claimed === 'object' && claimed !== null;) {
            if (recoveredInPlace.has(claimed)) break
            recoveredInPlace.add(claimed)
            claimed = 'cause' in claimed ? claimed.cause : null
        }
        throw error
    }
}

const RELOAD_STAMP_KEY = 'lotar.chunkReloadAt'

/**
 * After an upgrade, an open tab still names the old content-hashed chunks,
 * which the server no longer has. Reload once to pick up the new build instead
 * of leaving the navigation dead.
 *
 * Vite dispatches `vite:preloadError` before the failing import rejects, so the
 * decision waits a task: by then a load that recovers in place has claimed its
 * error.
 */
export function installStaleChunkReload(reload: () => void = () => window.location.reload()): void {
    window.addEventListener('vite:preloadError', (event) => {
        const error: unknown = (event as Event & { payload?: unknown }).payload
        setTimeout(() => {
            if (typeof error === 'object' && error !== null && recoveredInPlace.has(error)) return
            let last: number
            try {
                last = Number(sessionStorage.getItem(RELOAD_STAMP_KEY)) || 0
                sessionStorage.setItem(RELOAD_STAMP_KEY, String(Date.now()))
            } catch {
                // Without session storage a retry loop cannot be ruled out: keep the error.
                return
            }
            // A second failure right after the reload is a real error, not a stale tab.
            if (Date.now() - last < 10_000) return
            reload()
        })
    })
}
