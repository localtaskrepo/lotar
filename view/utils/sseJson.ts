/** The part of a `useSse` stream that `onJson` needs. */
interface EventStream {
    on(event: string, handler: (event: MessageEvent) => void): void
    off(event: string, handler: (event: MessageEvent) => void): void
}

/** The object an event carries, or null for no data, malformed JSON and other values. */
export function eventJson<T extends object>(event: { type?: string; data?: unknown }): Partial<T> | null {
    if (typeof event.data !== 'string' || !event.data) return null
    try {
        const payload = JSON.parse(event.data) as Partial<T> | null
        return payload && typeof payload === 'object' ? payload : null
    } catch (error) {
        console.warn(`Ignored a malformed ${event.type ?? 'server'} event`, error)
        return null
    }
}

/**
 * Runs `handler` with the parsed payload of each `kind` event; an event without
 * a usable payload is skipped. Its fields are unchecked, so all are optional.
 * Returns a function that stops listening.
 */
export function onJson<T extends object>(
    stream: EventStream,
    kind: string,
    handler: (payload: Partial<T>) => void,
): () => void {
    const listener = (event: MessageEvent) => {
        const payload = eventJson<T>(event)
        if (payload) handler(payload)
    }
    stream.on(kind, listener)
    return () => stream.off(kind, listener)
}
