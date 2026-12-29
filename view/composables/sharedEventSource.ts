import { createEventStreamHub, type HubMessage, type TabMessage } from '../workers/eventStreamHub'

/** The parts of an EventSource that `useSse` and its callers use. */
export type EventStream = EventTarget & Pick<EventSource, 'readyState' | 'close'>

/** The worker answers a tab at once; one that says nothing for this long did not start. */
const WORKER_ANSWER_MS = 5_000

/** An event stream that all tabs of the browser share: a shared worker holds the connection. */
class SharedEventSource extends EventTarget implements EventStream {
    readyState: number = EventSource.CONNECTING
    private port: MessagePort
    private heard = false
    private answerTimer: ReturnType<typeof setTimeout> | undefined
    private readonly kinds = new Set<string>()

    constructor(private readonly url: string) {
        super()
        const worker = new SharedWorker(new URL('../workers/eventStreams.ts', import.meta.url), {
            type: 'module',
            name: 'lotar-events',
        })
        this.port = worker.port
        worker.addEventListener('error', () => this.holdHere())
        window.addEventListener('pagehide', this.leave)
        window.addEventListener('pageshow', this.comeBack)
        this.join()
    }

    override addEventListener(
        kind: string,
        listener: EventListenerOrEventListenerObject | null,
        options?: AddEventListenerOptions | boolean,
    ) {
        super.addEventListener(kind, listener, options)
        if (kind === 'open' || kind === 'error' || this.kinds.has(kind)) return
        this.kinds.add(kind)
        this.send({ type: 'listen', kind })
    }

    close() {
        if (this.readyState === EventSource.CLOSED) return
        this.readyState = EventSource.CLOSED
        window.removeEventListener('pagehide', this.leave)
        window.removeEventListener('pageshow', this.comeBack)
        this.leave()
        this.port.onmessage = null
    }

    private send(message: TabMessage) {
        this.port.postMessage(message)
    }

    private join() {
        this.port.onmessage = ({ data }: MessageEvent<HubMessage>) => this.receive(data)
        // Chromium sometimes drops the worker's error event, so silence counts as one (DEV-2301).
        if (!this.heard) this.answerTimer = setTimeout(() => this.holdHere(), WORKER_ANSWER_MS)
        this.send({ type: 'open', url: this.url })
        for (const kind of this.kinds) this.send({ type: 'listen', kind })
    }

    /** The worker can't see a tab close, so the tab says so. */
    private readonly leave = () => {
        clearTimeout(this.answerTimer)
        this.send({ type: 'close' })
    }

    /** Back from the browser's page cache: join again; the `open` that follows makes the page refresh. */
    private readonly comeBack = (event: PageTransitionEvent) => {
        if (!event.persisted) return
        this.readyState = EventSource.CONNECTING
        this.join()
    }

    /** The worker didn't start: this tab holds a stream of its own. */
    private holdHere() {
        if (this.heard || this.readyState === EventSource.CLOSED) return
        this.heard = true
        this.leave()
        this.port.onmessage = null
        const { port1, port2 } = new MessageChannel()
        createEventStreamHub()(port2)
        this.port = port1
        this.join()
    }

    private receive(message: HubMessage) {
        this.heard = true
        clearTimeout(this.answerTimer)
        if (message.type === 'joined') return
        if (message.type === 'event') {
            this.dispatchEvent(new MessageEvent(message.kind, { data: message.data }))
            return
        }
        if (message.readyState === EventSource.CLOSED) this.close()
        this.readyState = message.readyState
        this.dispatchEvent(new Event(message.event))
    }
}

/** Opens `url` on the stream all tabs share; without shared workers this tab gets a stream of its own. */
export function openEventStream(url: string): EventStream {
    if (typeof SharedWorker !== 'undefined') {
        try {
            return new SharedEventSource(url)
        } catch (error) {
            // Blocked, for example by the browser's site data settings.
            console.warn('No shared event stream; this tab opens its own', error)
        }
    }
    return new EventSource(url)
}
