import { computed, onMounted, onUnmounted, ref, type Ref } from 'vue'
import { api } from '../api/client'
import type { ReleaseListItem } from '../api/types'
import { errorMessage } from '../utils/errors'
import { useSse } from './useSse'

// One release list shared by every page and the task panel (DEV-393).
const releases = ref<ReleaseListItem[]>([])
const loading = ref(false)
const error = ref<string | null>(null)
const loaded = ref(false)
let pending: Promise<void> | null = null
/** The newest load's number: an older one that ends after it changes nothing. */
let generation = 0
// Whether the pending load still waits for the event stream to open: a forced load can join it, since it will
// read the list after anything a caller just changed.
let pendingWaits = false

async function load(force = false): Promise<void> {
    if (pending && (!force || pendingWaits)) return pending
    const request = ++generation
    pending = (async () => {
        loading.value = true
        error.value = null
        try {
            pendingWaits = true
            await streamOpened()
            pendingWaits = false
            const response = await api.releaseList()
            // A newer load's list counts, also for who waits for this one.
            if (request !== generation) {
                if (pending) await pending
                return
            }
            releases.value = Array.isArray(response.releases) ? response.releases : []
        } catch (err: unknown) {
            if (request === generation) error.value = errorMessage(err) || 'Failed to load releases'
            if (force) throw err
            if (request !== generation && pending) await pending
        } finally {
            if (request === generation) {
                pendingWaits = false
                loading.value = false
                loaded.value = true
                pending = null
            }
        }
    })()
    return pending
}

// While any page shows the list, a release_changed event (a release file was
// created, edited or deleted) reloads it (DEV-464). A release created before the
// stream subscribed sent no event (DEV-799): the first load waits until the stream
// opened (DEV-1359: before, it loaded at once and again on the open), and every
// reopen of the stream and its ready event (tests only) reloads.
let stream: ReturnType<typeof useSse> | null = null
let consumers = 0
let eventTimer: ReturnType<typeof setTimeout> | null = null
let opened: Promise<void> | null = null
/** A stream that doesn't open (no server push) doesn't hold the list back longer than this. */
const OPEN_WAIT_MS = 1_000

function streamOpened(): Promise<void> {
    const es = stream?.es
    if (!es || es.readyState !== EventSource.CONNECTING) return Promise.resolve()
    if (!opened) {
        const waiting = new Promise<void>((resolve) => {
            const done = () => {
                clearTimeout(timer)
                es.removeEventListener('open', done)
                es.removeEventListener('error', done)
                resolve()
            }
            const timer = setTimeout(done, OPEN_WAIT_MS)
            es.addEventListener('open', done)
            es.addEventListener('error', done)
        })
        opened = waiting
        void waiting.then(() => {
            if (opened === waiting) opened = null
        })
    }
    return opened
}

function scheduleReload() {
    if (eventTimer !== null) clearTimeout(eventTimer)
    eventTimer = setTimeout(() => {
        eventTimer = null
        load(true).catch(() => {})
    }, 150)
}

/** Returns whether it opened the stream: no page listened before, so the list may be stale. */
function subscribe(): boolean {
    consumers += 1
    if (stream) return false
    stream = useSse('/api/events', { kinds: 'release_changed' }, { onReconnect: scheduleReload })
    for (const kind of ['ready', 'release_changed']) stream.on(kind, scheduleReload)
    return true
}

function unsubscribe() {
    consumers = Math.max(0, consumers - 1)
    if (consumers || !stream) return
    stream.close()
    stream = null
    if (eventTimer !== null) clearTimeout(eventTimer)
    eventTimer = null
}

export function useReleases() {
    onMounted(() => {
        if (subscribe() || (!loaded.value && !pending)) load(loaded.value).catch(() => {})
    })
    onUnmounted(unsubscribe)
    return {
        releases,
        loading,
        error,
        loaded,
        refresh: (force = false) => load(force),
    }
}

/** A release's name for chips and menus: `0.15.0` or `0.15.0 (Spring)`. */
export function releaseLabel(release: Pick<ReleaseListItem, 'version' | 'label' | 'display_name'>): string {
    return release.display_name || (release.label ? `${release.version} (${release.label})` : release.version)
}

/** Value-source entries for the search grammar (`release:0.15.0`). */
export function useReleaseFilterOptions(list: Ref<ReleaseListItem[]>) {
    return computed(() => {
        // Several of a hub's folders can have the same version.
        const names = new Map<string, Set<string>>()
        for (const release of list.value) {
            names.set(release.version, (names.get(release.version) ?? new Set()).add(releaseLabel(release)))
        }
        return [...names].map(([version, labels]) => ({ version, label: [...labels].join(' / ') }))
    })
}
