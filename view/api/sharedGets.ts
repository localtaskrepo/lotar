/** A GET's answer, read once and parsed by each caller, so none sees another's objects. */
export interface RawResponse {
    ok: boolean
    status: number
    raw: string
}

// GETs for the same URL while one is in flight share its response (DEV-1359): the app shell, the page and its
// composables each ask for the projects, the active jobs or a config when a page opens.
const inflight = new Map<string, Promise<RawResponse>>()

/** The answer to a GET of `url`: one already in flight, else a new one `start` sends. */
export function sharedGet(url: string, start: () => Promise<RawResponse>): Promise<RawResponse> {
    const shared = inflight.get(url)
    if (shared) return shared
    const request = start()
    inflight.set(url, request)
    const release = () => {
        if (inflight.get(url) === request) inflight.delete(url)
    }
    request.then(release, release)
    return request
}

/**
 * Something changed (a POST answered, an SSE event came, a list was invalidated): a GET sent before it may hold the
 * old state, so the next caller sends its own (DEV-1359 review).
 */
export function forgetSharedGets() {
    inflight.clear()
}
