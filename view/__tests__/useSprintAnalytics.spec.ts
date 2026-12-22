import { beforeEach, describe, expect, it, vi } from 'vitest'

const apiMock = vi.hoisted(() => ({ sprintSummary: vi.fn(), sprintBurndown: vi.fn(), sprintVelocity: vi.fn() }))
vi.mock('../api/client', () => ({ api: apiMock }))

import { useSprintAnalytics } from '../composables/useSprintAnalytics'

function deferred() {
    let resolve!: (value: unknown) => void
    let reject!: (error: unknown) => void
    const promise = new Promise((res, rej) => {
        resolve = res
        reject = rej
    })
    return { promise, resolve, reject }
}

type Analytics = ReturnType<typeof useSprintAnalytics>

const loaders = [
    {
        name: 'summary',
        request: apiMock.sprintSummary,
        load: (a: Analytics, force = false) => a.fetchSummary(1, { force }),
        data: (a: Analytics) => a.getSummary(1),
        loading: (a: Analytics) => a.isSummaryLoading(1),
        error: (a: Analytics) => a.getSummaryError(1),
    },
    {
        name: 'burndown',
        request: apiMock.sprintBurndown,
        load: (a: Analytics, force = false) => a.fetchBurndown(1, { force }),
        data: (a: Analytics) => a.getBurndown(1),
        loading: (a: Analytics) => a.isBurndownLoading(1),
        error: (a: Analytics) => a.getBurndownError(1),
    },
    {
        name: 'velocity',
        request: apiMock.sprintVelocity,
        load: (a: Analytics, force = false) => a.loadVelocity({}, { force }),
        data: (a: Analytics) => a.getVelocity(),
        loading: (a: Analytics) => a.isVelocityLoading(),
        error: (a: Analytics) => a.getVelocityError(),
    },
]

beforeEach(() => {
    vi.resetAllMocks()
})

describe.each(loaders)('useSprintAnalytics $name', ({ name, request, load, data, loading, error }) => {
    function startTwo() {
        const older = deferred()
        const newer = deferred()
        request.mockReturnValueOnce(older.promise).mockReturnValueOnce(newer.promise)
        const analytics = useSprintAnalytics()
        const first = load(analytics)
        const second = load(analytics, true)
        return { analytics, older, newer, first, second }
    }

    it('keeps the newer reply when the older one arrives last', async () => {
        const { analytics, older, newer, first, second } = startTwo()
        newer.resolve({ reply: 'newer' })
        await second
        older.resolve({ reply: 'older' })
        await first
        expect(data(analytics)).toEqual({ reply: 'newer' })
    })

    it('ignores an older reply while the newer request runs', async () => {
        const { analytics, older, newer, first, second } = startTwo()
        older.resolve({ reply: 'older' })
        await first
        expect(data(analytics)).toBeUndefined()
        expect(loading(analytics)).toBe(true)

        const third = load(analytics)
        expect(request).toHaveBeenCalledTimes(2)
        newer.resolve({ reply: 'newer' })
        await expect(third).resolves.toEqual({ reply: 'newer' })
        await second
        expect(data(analytics)).toEqual({ reply: 'newer' })
        expect(loading(analytics)).toBe(false)
    })

    it('ignores an older error while the newer request runs and after it', async () => {
        const running = startTwo()
        running.older.reject(new Error('older failed'))
        await expect(running.first).rejects.toThrow('older failed')
        expect(error(running.analytics)).toBeNull()
        expect(loading(running.analytics)).toBe(true)
        const third = load(running.analytics)
        expect(request).toHaveBeenCalledTimes(2)
        running.newer.resolve({ reply: 'newer' })
        await Promise.all([running.second, third])

        const finished = startTwo()
        finished.newer.resolve({ reply: 'newer' })
        await finished.second
        finished.older.reject(new Error('older failed'))
        await expect(finished.first).rejects.toThrow('older failed')
        expect(error(finished.analytics)).toBeNull()
        expect(data(finished.analytics)).toEqual({ reply: 'newer' })
    })

    it('keeps the newer error when an older reply arrives last', async () => {
        const { analytics, older, newer, first, second } = startTwo()
        newer.reject(new Error('newer failed'))
        await expect(second).rejects.toThrow('newer failed')
        older.resolve({ reply: 'older' })
        await first
        expect(error(analytics)).toBe('newer failed')
        expect(data(analytics)).toBeUndefined()
        expect(loading(analytics)).toBe(false)
    })

    it('sends no request for a cached value, and force sends a new one', async () => {
        request.mockResolvedValueOnce({ reply: 1 }).mockResolvedValueOnce({ reply: 2 })
        const analytics = useSprintAnalytics()
        await load(analytics)
        await expect(load(analytics)).resolves.toEqual({ reply: 1 })
        expect(request).toHaveBeenCalledTimes(1)
        await load(analytics, true)
        expect(request).toHaveBeenCalledTimes(2)
        expect(data(analytics)).toEqual({ reply: 2 })
    })

    it('shares one request between two calls at once', async () => {
        const reply = deferred()
        request.mockReturnValue(reply.promise)
        const analytics = useSprintAnalytics()
        const calls = [load(analytics), load(analytics)]
        expect(loading(analytics)).toBe(true)
        reply.resolve({ reply: 1 })
        await expect(Promise.all(calls)).resolves.toEqual([{ reply: 1 }, { reply: 1 }])
        expect(request).toHaveBeenCalledTimes(1)
    })

    it('sets the error when a load fails and clears it on the next load', async () => {
        const retry = deferred()
        request
            .mockRejectedValueOnce(new Error('offline'))
            .mockRejectedValueOnce(new Error(''))
            .mockReturnValueOnce(retry.promise)
        const analytics = useSprintAnalytics()
        await expect(load(analytics)).rejects.toThrow('offline')
        expect(error(analytics)).toBe('offline')
        expect(loading(analytics)).toBe(false)
        await expect(load(analytics)).rejects.toThrow()
        expect(error(analytics)).toBe(`Failed to load sprint ${name}`)

        const next = load(analytics)
        expect(error(analytics)).toBeNull()
        retry.resolve({ reply: 1 })
        await next
        expect(error(analytics)).toBeNull()
        expect(data(analytics)).toEqual({ reply: 1 })
    })
})

describe('useSprintAnalytics keys', () => {
    it.each([0, -1])('refuses sprint ID %i without a request', async (id) => {
        const analytics = useSprintAnalytics()
        await expect(analytics.fetchSummary(id)).rejects.toThrow('sprintId must be greater than zero')
        await expect(analytics.fetchBurndown(id)).rejects.toThrow('sprintId must be greater than zero')
        expect(apiMock.sprintSummary).not.toHaveBeenCalled()
        expect(apiMock.sprintBurndown).not.toHaveBeenCalled()
    })

    it('keeps sprints and velocity parameters apart', async () => {
        apiMock.sprintSummary.mockImplementation((id: number) => Promise.resolve({ id }))
        apiMock.sprintBurndown.mockImplementation((id: number) => Promise.resolve({ id }))
        apiMock.sprintVelocity.mockImplementation((params: unknown) => Promise.resolve({ params }))
        const analytics = useSprintAnalytics()
        await Promise.all([analytics.fetchSprintAnalytics(1), analytics.fetchSprintAnalytics(2)])
        await Promise.all([analytics.loadVelocity(), analytics.loadVelocity({ metric: 'tasks', limit: 3.7 })])
        expect(analytics.getSummary(1)).toEqual({ id: 1 })
        expect(analytics.getBurndown(2)).toEqual({ id: 2 })
        expect(analytics.getVelocity()).toEqual({ params: { limit: 8, include_active: true, metric: 'points' } })
        expect(analytics.getVelocity({ metric: 'tasks', limit: 3 })).toEqual({
            params: { limit: 3, include_active: true, metric: 'tasks' },
        })
    })
})
