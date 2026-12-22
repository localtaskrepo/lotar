import { afterEach, describe, expect, it, vi } from 'vitest'
import { onJson } from '../utils/sseJson'

function fakeStream() {
    const handlers = new Map<string, Set<(event: MessageEvent) => void>>()
    return {
        on: (kind: string, handler: (event: MessageEvent) => void) => {
            handlers.set(kind, (handlers.get(kind) ?? new Set()).add(handler))
        },
        off: (kind: string, handler: (event: MessageEvent) => void) => {
            handlers.get(kind)?.delete(handler)
        },
        send: (kind: string, data: unknown) => {
            for (const handler of handlers.get(kind) ?? []) handler(new MessageEvent(kind, { data }))
        },
    }
}

afterEach(() => vi.restoreAllMocks())

describe('onJson', () => {
    it('passes the parsed object of its own event kind until it is stopped', () => {
        const stream = fakeStream()
        const seen: unknown[] = []
        const stop = onJson<{ id: string }>(stream, 'task_updated', (payload) => seen.push(payload.id))
        stream.send('task_updated', '{"id":"DEV-1"}')
        stream.send('task_deleted', '{"id":"DEV-2"}')
        stop()
        stream.send('task_updated', '{"id":"DEV-3"}')
        expect(seen).toEqual(['DEV-1'])
    })

    it('skips events without data, with malformed JSON or without an object', () => {
        const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
        const stream = fakeStream()
        const handler = vi.fn()
        onJson(stream, 'task_updated', handler)
        for (const data of ['', '{"id":', 'null', '7']) stream.send('task_updated', data)
        expect(handler).not.toHaveBeenCalled()
        expect(warn).toHaveBeenCalledOnce()
    })
})
