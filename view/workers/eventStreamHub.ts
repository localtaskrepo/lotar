/** What a tab asks of the hub, on a port of its own per stream. */
export type TabMessage = { type: 'open'; url: string } | { type: 'listen'; kind: string } | { type: 'close' }

/** What the hub tells a tab: it holds the tab's stream, the stream's state changed, or an event arrived. */
export type HubMessage =
    | { type: 'joined' }
    | { type: 'state'; event: 'open' | 'error'; readyState: number }
    | { type: 'event'; kind: string; data: string }

interface Stream {
    es: EventSource
    /** The kinds each tab listens for. */
    tabs: Map<MessagePort, Set<string>>
    kinds: Set<string>
    /** The last event of each kind in `ONCE_PER_CONNECTION`. */
    kept: Map<string, string>
}

/** The server sends these when a stream opens: a tab that joins an open stream gets the last one. */
const ONCE_PER_CONNECTION = ['ready', 'waiting_for_you']

/** Shares one EventSource per URL between the ports it is given; returns the function that adds a port. */
export function createEventStreamHub(): (port: MessagePort) => void {
    const streams = new Map<string, Stream>()

    function send(port: MessagePort, message: HubMessage) {
        port.postMessage(message)
    }

    function follow(stream: Stream, kind: string) {
        if (stream.kinds.has(kind)) return
        stream.kinds.add(kind)
        stream.es.addEventListener(kind, (event: MessageEvent<string>) => {
            if (ONCE_PER_CONNECTION.includes(kind)) stream.kept.set(kind, event.data)
            for (const [port, kinds] of stream.tabs) {
                if (kinds.has(kind)) send(port, { type: 'event', kind, data: event.data })
            }
        })
    }

    function openStream(url: string): Stream {
        const es = new EventSource(url)
        const stream: Stream = { es, tabs: new Map(), kinds: new Set(), kept: new Map() }
        streams.set(url, stream)
        const sendState = (event: 'open' | 'error') => {
            for (const port of stream.tabs.keys()) send(port, { type: 'state', event, readyState: es.readyState })
        }
        es.addEventListener('open', () => {
            stream.kept.clear()
            sendState('open')
        })
        es.addEventListener('error', () => {
            // The browser gave up on it (an HTTP error): the next tab that asks starts a new one.
            if (es.readyState === EventSource.CLOSED && streams.get(url) === stream) streams.delete(url)
            sendState('error')
        })
        for (const kind of ONCE_PER_CONNECTION) follow(stream, kind)
        return stream
    }

    return (port) => {
        let url = ''
        let stream: Stream | undefined

        function leave() {
            if (!stream) return
            stream.tabs.delete(port)
            if (stream.tabs.size === 0) {
                stream.es.close()
                if (streams.get(url) === stream) streams.delete(url)
            }
            stream = undefined
        }

        port.onmessage = ({ data: message }: MessageEvent<TabMessage>) => {
            if (message.type === 'close') {
                leave()
            } else if (message.type === 'open') {
                leave()
                url = message.url
                stream = streams.get(url) ?? openStream(url)
                stream.tabs.set(port, new Set())
                send(port, { type: 'joined' })
                const { readyState } = stream.es
                if (readyState === EventSource.OPEN) send(port, { type: 'state', event: 'open', readyState })
            } else if (stream) {
                follow(stream, message.kind)
                stream.tabs.get(port)?.add(message.kind)
                const kept = stream.kept.get(message.kind)
                if (kept !== undefined) send(port, { type: 'event', kind: message.kind, data: kept })
            }
        }
    }
}
