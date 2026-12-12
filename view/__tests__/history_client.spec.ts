import { describe, expect, it, vi } from 'vitest'
import { api } from '../api/client'

describe('api client history endpoints', () => {
    it('calls /api/tasks/history with id and limit and unwraps the envelope', async () => {
        const entries = [
            {
                commit: 'abc123',
                author: 'Alice',
                email: 'alice@example.com',
                date: '2026-01-02T03:04:05Z',
                message: 'do a thing',
            },
            {
                commit: 'def456',
                author: 'Bob',
                email: 'bob@example.com',
                date: '2026-01-03T03:04:05Z',
                message: 'do another thing',
            },
        ]
        const mockRes = new Response(JSON.stringify({ data: entries }), {
            headers: { 'Content-Type': 'application/json' },
        })
        const spy = vi.spyOn(globalThis, 'fetch' as any).mockResolvedValue(mockRes as any)

        const items = await api.taskHistory('ABC-1', 10)

        expect(spy).toHaveBeenCalledTimes(1)
        const url = spy.mock.calls[0]![0] as string
        expect(url).toBe('/api/tasks/history?id=ABC-1&limit=10')
        const init = spy.mock.calls[0]![1] as RequestInit
        expect(init.method).toBeUndefined()
        expect((init.headers as Record<string, string>)['Accept']).toBe('application/json')
        expect(items).toEqual(entries)
        spy.mockRestore()
    })
})

describe('api client GETs (DEV-1359)', () => {
    it('shares one request between callers asking for the same URL while it is in flight', async () => {
        const body = JSON.stringify({
            data: { total: 1, limit: 500, offset: 0, projects: [{ name: 'A', prefix: 'A' }] },
        })
        const spy = vi
            .spyOn(globalThis, 'fetch' as any)
            .mockResolvedValueOnce(new Response(body) as any)
            .mockResolvedValueOnce(new Response(body) as any)

        const [first, second] = await Promise.all([
            api.listProjects({ limit: 500, offset: 0 }),
            api.listProjects({ limit: 500, offset: 0 }),
        ])
        expect(spy).toHaveBeenCalledTimes(1)
        expect(first).toEqual(second)
        expect(first).not.toBe(second)

        await api.listProjects({ limit: 500, offset: 0 })
        expect(spy).toHaveBeenCalledTimes(2)
        spy.mockRestore()
    })

    it('gives each sharing caller the error of a failed request', async () => {
        const spy = vi
            .spyOn(globalThis, 'fetch' as any)
            .mockResolvedValue(new Response(JSON.stringify({ error: { message: 'nope' } }), { status: 500 }) as any)

        const results = await Promise.allSettled([api.showConfig('A'), api.showConfig('A')])
        expect(spy).toHaveBeenCalledTimes(1)
        expect(results.map((result) => result.status)).toEqual(['rejected', 'rejected'])
        expect(String((results[0] as PromiseRejectedResult).reason)).toContain('nope')
        spy.mockRestore()
    })
})

describe('api client GETs after a change (DEV-1359 review)', () => {
    it('does not share a GET sent before a POST answered', async () => {
        let answerOld: (response: Response) => void = () => {}
        const spy = vi
            .spyOn(globalThis, 'fetch')
            .mockImplementationOnce(
                () =>
                    new Promise<Response>((resolve) => {
                        answerOld = resolve
                    }),
            )
            .mockImplementation(() => Promise.resolve(new Response(JSON.stringify({ data: { ok: true } }))))

        const old = api.showConfig('A')
        await api.setConfig({ values: {}, project: 'A' }).catch(() => undefined)
        const fresh = api.showConfig('A')
        answerOld(new Response(JSON.stringify({ data: { ok: false } })))
        await Promise.all([old, fresh])
        expect(spy).toHaveBeenCalledTimes(3)
        spy.mockRestore()
    })
})
