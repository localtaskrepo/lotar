import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useSse } from '../composables/useSse'
import { createEventStreamHub } from '../workers/eventStreamHub'

class FakeEventSource extends EventTarget {
    static instances: FakeEventSource[] = []
    static CONNECTING = 0
    static OPEN = 1
    static CLOSED = 2
    readyState = 0
    close = vi.fn(() => {
        this.readyState = 2
    })

    constructor(public url: string) {
        super()
        FakeEventSource.instances.push(this)
    }

    open() {
        this.readyState = 1
        this.dispatchEvent(new Event('open'))
    }

    fail(readyState: number) {
        this.readyState = readyState
        this.dispatchEvent(new Event('error'))
    }

    emit(kind: string, data: string) {
        this.dispatchEvent(new MessageEvent(kind, { data }))
    }
}

/** A MessageChannel that delivers at once. */
class FakeChannel {
    port1 = new FakePort()
    port2 = new FakePort()
    constructor() {
        this.port1.other = this.port2
        this.port2.other = this.port1
    }
}
class FakePort {
    other: FakePort | null = null
    onmessage: ((event: { data: unknown }) => void) | null = null
    postMessage(data: unknown) {
        this.other?.onmessage?.({ data: structuredClone(data) })
    }
}

type Tab = typeof useSse

/** Each import is a tab of its own: its module state is separate, the worker is shared. */
async function openTab(): Promise<Tab> {
    vi.resetModules()
    return (await import('../composables/useSse')).useSse
}

describe('event stream shared between tabs (DEV-2024)', () => {
    const handles: ReturnType<Tab>[] = []
    let workers: EventTarget[] = []
    let workerLoads = true

    function subscribe(tab: Tab, ...args: Parameters<Tab>) {
        const handle = tab(...args)
        handles.push(handle)
        return handle
    }
    const source = (index = 0) => FakeEventSource.instances[index]!

    beforeEach(() => {
        FakeEventSource.instances = []
        workers = []
        workerLoads = true
        const connect = createEventStreamHub()
        vi.stubGlobal('EventSource', FakeEventSource)
        vi.stubGlobal('MessageChannel', FakeChannel)
        vi.stubGlobal(
            'SharedWorker',
            class extends EventTarget {
                port: FakePort
                constructor() {
                    super()
                    const channel = new FakeChannel()
                    this.port = channel.port1
                    if (workerLoads) connect(channel.port2 as unknown as MessagePort)
                    workers.push(this)
                }
            },
        )
    })

    afterEach(() => {
        handles.splice(0).forEach((handle) => handle.close())
        vi.useRealTimers()
        vi.unstubAllGlobals()
    })

    it('holds one stream for all tabs and gives each tab the kinds it listens for', async () => {
        const first = subscribe(await openTab())
        const second = subscribe(await openTab())
        const updated = vi.fn()
        const created = vi.fn()
        first.on('task_updated', updated)
        second.on('task_created', created)
        expect(FakeEventSource.instances).toHaveLength(1)
        source().emit('task_updated', '{"id":"DEV-1"}')
        expect(updated).toHaveBeenCalledOnce()
        expect(updated.mock.calls[0]![0].data).toBe('{"id":"DEV-1"}')
        expect(created).not.toHaveBeenCalled()
    })

    it('keeps the stream while a tab uses it, whichever tab closes first', async () => {
        const first = subscribe(await openTab())
        const second = subscribe(await openTab())
        const updated = vi.fn()
        second.on('task_updated', updated)
        first.close()
        expect(source().close).not.toHaveBeenCalled()
        source().emit('task_updated', '{}')
        expect(updated).toHaveBeenCalledOnce()
        second.close()
        expect(source().close).toHaveBeenCalledOnce()
        subscribe(await openTab())
        expect(FakeEventSource.instances).toHaveLength(2)
    })

    it('tells a tab that joins an open stream it is open, with the events sent once per connection', async () => {
        subscribe(await openTab())
        source().open()
        source().emit('waiting_for_you', '{"count":1}')
        source().emit('waiting_for_you', '{"count":2}')
        const onReconnect = vi.fn()
        const late = subscribe(await openTab(), '/api/events', {}, { onReconnect })
        expect(late.es.readyState).toBe(FakeEventSource.OPEN)
        const waiting = vi.fn()
        late.on('waiting_for_you', waiting)
        expect(waiting).toHaveBeenCalledOnce()
        expect(waiting.mock.calls[0]![0].data).toBe('{"count":2}')
        expect(onReconnect).not.toHaveBeenCalled()
    })

    it('refreshes every tab when the stream reconnects', async () => {
        const reconnects = [vi.fn(), vi.fn()]
        for (const onReconnect of reconnects) subscribe(await openTab(), '/api/events', {}, { onReconnect })
        source().open()
        source().fail(FakeEventSource.CONNECTING)
        expect(handles.map(({ es }) => es.readyState)).toEqual([0, 0])
        source().open()
        for (const onReconnect of reconnects) expect(onReconnect).toHaveBeenCalledOnce()
    })

    it('starts a new stream after the browser gave up on the old one', async () => {
        const tab = await openTab()
        const old = subscribe(tab)
        const failed = vi.fn()
        old.on('error', failed)
        source().fail(FakeEventSource.CLOSED)
        expect(failed).toHaveBeenCalledOnce()
        expect(old.es.readyState).toBe(FakeEventSource.CLOSED)
        const fresh = subscribe(tab)
        expect(FakeEventSource.instances).toHaveLength(2)
        source(1).open()
        expect(fresh.es.readyState).toBe(FakeEventSource.OPEN)
    })

    it('leaves the stream when the page goes away and refreshes when it comes back from the page cache', async () => {
        const onReconnect = vi.fn()
        const tab = subscribe(await openTab(), '/api/events', {}, { onReconnect })
        const updated = vi.fn()
        tab.on('task_updated', updated)
        source().open()
        window.dispatchEvent(new Event('pagehide'))
        expect(source().close).toHaveBeenCalledOnce()
        window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }))
        source(1).open()
        expect(onReconnect).toHaveBeenCalledOnce()
        source(1).emit('task_updated', '{}')
        expect(updated).toHaveBeenCalledOnce()
    })

    it('opens a stream of its own when the worker script does not load', async () => {
        workerLoads = false
        const tab = subscribe(await openTab())
        const updated = vi.fn()
        tab.on('task_updated', updated)
        expect(FakeEventSource.instances).toHaveLength(0)
        workers[0]!.dispatchEvent(new Event('error'))
        source().open()
        source().emit('task_updated', '{}')
        expect(tab.es.readyState).toBe(FakeEventSource.OPEN)
        expect(updated).toHaveBeenCalledOnce()
    })

    it('opens a stream of its own when the worker never answers and the browser reports no error (DEV-2301)', async () => {
        vi.useFakeTimers()
        workerLoads = false
        const tab = subscribe(await openTab())
        const updated = vi.fn()
        tab.on('task_updated', updated)
        vi.advanceTimersByTime(5_000)
        expect(FakeEventSource.instances).toHaveLength(1)
        source().open()
        source().emit('task_updated', '{}')
        expect(updated).toHaveBeenCalledOnce()
        workers[0]!.dispatchEvent(new Event('error'))
        expect(FakeEventSource.instances).toHaveLength(1)
    })

    it('stays on the shared stream when the worker answers but the server is slow', async () => {
        vi.useFakeTimers()
        subscribe(await openTab())
        vi.advanceTimersByTime(60_000)
        subscribe(await openTab())
        expect(FakeEventSource.instances).toHaveLength(1)
        expect(source().close).not.toHaveBeenCalled()
    })

    it('opens a stream of its own when the browser blocks shared workers', async () => {
        const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
        vi.stubGlobal('SharedWorker', function () {
            throw new DOMException('denied', 'SecurityError')
        })
        const tab = subscribe(await openTab())
        expect(tab.es).toBe(source())
        expect(warn).toHaveBeenCalledOnce()
    })
})
