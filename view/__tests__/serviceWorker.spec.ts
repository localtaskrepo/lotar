import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { runInNewContext } from 'node:vm'
import { describe, expect, it, vi } from 'vitest'

const SOURCE = readFileSync(resolve(__dirname, '../public/sw.js'), 'utf8')

interface Shown {
    title: string
    body: string
    tag: string
    data: { url: string }
    close: () => void
}

/** Runs public/sw.js as a browser would, with the notifications and windows it can reach. */
function startWorker(windows: object[] = []) {
    const handlers = new Map<string, (event: object) => void>()
    let shown: Shown[] = []
    const openWindow = vi.fn(async () => {})
    const scope = {
        addEventListener: (type: string, handler: (event: object) => void) => handlers.set(type, handler),
        registration: {
            getNotifications: async () => [...shown],
            showNotification: async (title: string, options: Omit<Shown, 'title' | 'close'>) => {
                const notification: Shown = {
                    title,
                    ...options,
                    close: () => (shown = shown.filter((entry) => entry !== notification)),
                }
                shown.push(notification)
            },
        },
        clients: { matchAll: async () => windows, openWindow },
    }
    runInNewContext(SOURCE, { self: scope })

    async function send(type: string, event: object) {
        let work: unknown
        handlers.get(type)!({ ...event, waitUntil: (promise: unknown) => (work = promise) })
        await work
    }
    return {
        openWindow,
        shown: () => shown,
        push: (message: object) => send('push', { data: { json: () => message } }),
        tap: (notification: Shown) => send('notificationclick', { notification }),
    }
}

const message = (id: string, body: string) => ({ title: id, body, url: `/task/${id}` })

describe('the service worker (DEV-2515)', () => {
    it('keeps one notification per ticket, the latest', async () => {
        const worker = startWorker()
        await worker.push(message('DEMO-1', 'First'))
        await worker.push(message('DEMO-2', 'Other'))
        await worker.push(message('DEMO-1', 'Second'))
        expect(worker.shown().map(({ title, body }) => [title, body])).toEqual([
            ['DEMO-2', 'Other'],
            ['DEMO-1', 'Second'],
        ])
    })

    it('opens the ticket in the focused window after a tap', async () => {
        const window = (focused: boolean) => {
            const client = { focused, focus: async () => client, postMessage: vi.fn() }
            return client
        }
        const [behind, inFront] = [window(false), window(true)]
        const worker = startWorker([behind, inFront])
        await worker.push(message('DEMO-1', 'First'))

        await worker.tap(worker.shown()[0]!)

        expect(worker.shown()).toEqual([])
        expect(inFront.postMessage).toHaveBeenCalledWith({ type: 'lotar:open', url: '/task/DEMO-1' })
        expect(behind.postMessage).not.toHaveBeenCalled()
        expect(worker.openWindow).not.toHaveBeenCalled()
    })

    it('opens a window when none is open', async () => {
        const worker = startWorker()
        await worker.push(message('DEMO-1', 'First'))
        await worker.tap(worker.shown()[0]!)
        expect(worker.openWindow).toHaveBeenCalledWith('/task/DEMO-1')
    })

    it('shows a message silently or keeps it on screen as the server says (DEV-2529)', async () => {
        const worker = startWorker()
        await worker.push({ ...message('DEMO-1', 'Quiet'), silent: true, keep: true })
        await worker.push(message('DEMO-2', 'Loud'))
        expect(worker.shown()).toMatchObject([
            { silent: true, requireInteraction: true },
            { silent: false, requireInteraction: false },
        ])
    })
})
