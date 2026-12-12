/**
 * DEV-1365: pages that hold their own task rows collect the IDs of SSE task
 * events and refresh just those tasks. A burst shares one flush, flushes start
 * at least `minIntervalMs` apart and never overlap, and an event without an
 * ID (or more than `maxIds` pending) asks for a full reload instead.
 */
export interface TaskEventBatch {
    /** The changed task IDs, empty when `full`. */
    ids: string[]
    /** Reload everything instead of asking for `ids`. */
    full: boolean
}

export interface TaskEventBatcher {
    /** A task changed; no ID reloads in full. */
    add(id?: string | null): void
    /** Reload in full at the next flush. */
    reloadAll(): void
    /** Drop what is pending and stop flushing. */
    stop(): void
}

export function createTaskEventBatch(
    flush: (batch: TaskEventBatch) => Promise<void> | void,
    options: { debounceMs?: number; minIntervalMs?: number; maxIds?: number } = {},
): TaskEventBatcher {
    const debounceMs = options.debounceMs ?? 250
    const minIntervalMs = options.minIntervalMs ?? 1000
    const maxIds = options.maxIds ?? 50
    let ids = new Set<string>()
    let full = false
    let timer: ReturnType<typeof setTimeout> | null = null
    let running = false
    let lastStart = Number.NEGATIVE_INFINITY
    let stopped = false

    // A function, so the check sees events added while a flush awaited.
    function hasPending(): boolean {
        return full || ids.size > 0
    }

    function schedule() {
        if (stopped || running || timer !== null) return
        timer = setTimeout(() => void run(), Math.max(debounceMs, lastStart + minIntervalMs - Date.now()))
    }

    async function run() {
        timer = null
        if (stopped) return
        const batch: TaskEventBatch =
            full || ids.size > maxIds ? { ids: [], full: true } : { ids: [...ids], full: false }
        ids = new Set()
        full = false
        if (!batch.full && !batch.ids.length) return
        running = true
        lastStart = Date.now()
        try {
            await flush(batch)
        } catch {
            // The flush reports its own errors; the next event tries again.
        } finally {
            running = false
            if (hasPending()) schedule()
        }
    }

    return {
        add(id) {
            if (id) ids.add(id)
            else full = true
            schedule()
        },
        reloadAll() {
            full = true
            schedule()
        },
        stop() {
            stopped = true
            if (timer !== null) clearTimeout(timer)
            timer = null
            ids.clear()
            full = false
        },
    }
}

/** The task ID an SSE task event names, or null (then reload in full). */
export function eventTaskId(event: { data?: unknown }): string | null {
    try {
        const payload = JSON.parse(String(event.data)) as { id?: unknown } | null
        return typeof payload?.id === 'string' ? payload.id : null
    } catch {
        return null
    }
}
