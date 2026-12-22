import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createGapRetry, createTaskEventBatch, type TaskEventBatch } from '../utils/taskEventBatch'

describe('createTaskEventBatch (DEV-1365)', () => {
    beforeEach(() => {
        vi.useFakeTimers()
    })
    afterEach(() => {
        vi.useRealTimers()
    })

    it('hands a burst over as one batch of IDs', async () => {
        const batches: TaskEventBatch[] = []
        const batch = createTaskEventBatch((change) => {
            batches.push(change)
        })
        batch.add('A-1')
        batch.add('A-2')
        batch.add('A-1')
        await vi.advanceTimersByTimeAsync(300)
        expect(batches).toEqual([{ ids: ['A-1', 'A-2'], full: false }])
    })

    it('flushes at most once a second while events keep coming', async () => {
        const batches: TaskEventBatch[] = []
        const batch = createTaskEventBatch((change) => {
            batches.push(change)
        })
        for (let tick = 0; tick < 30; tick += 1) {
            batch.add('B-1')
            await vi.advanceTimersByTimeAsync(100)
        }
        // 3 s of events: the first flush at 250 ms, then one a second.
        expect(batches.length).toBeGreaterThanOrEqual(3)
        expect(batches.length).toBeLessThanOrEqual(4)
    })

    it('waits for a running flush instead of overlapping it', async () => {
        let release: () => void = () => {}
        const started: string[][] = []
        const batch = createTaskEventBatch(
            (change) =>
                new Promise<void>((resolve) => {
                    started.push(change.ids)
                    release = resolve
                }),
        )
        batch.add('C-1')
        await vi.advanceTimersByTimeAsync(300)
        batch.add('C-2')
        await vi.advanceTimersByTimeAsync(3000)
        expect(started).toEqual([['C-1']])
        release()
        await vi.advanceTimersByTimeAsync(1000)
        expect(started).toEqual([['C-1'], ['C-2']])
    })

    it('reloads in full for an event without an ID or too many IDs', async () => {
        const batches: TaskEventBatch[] = []
        const batch = createTaskEventBatch(
            (change) => {
                batches.push(change)
            },
            { maxIds: 2 },
        )
        batch.add(null)
        batch.add('D-1')
        await vi.advanceTimersByTimeAsync(300)
        for (const id of ['D-1', 'D-2', 'D-3']) batch.add(id)
        await vi.advanceTimersByTimeAsync(1000)
        expect(batches).toEqual([
            { ids: [], full: true },
            { ids: [], full: true },
        ])
    })

    it('stop drops what is pending', async () => {
        const flush = vi.fn()
        const batch = createTaskEventBatch(flush)
        batch.add('E-1')
        batch.stop()
        batch.add('E-2')
        await vi.advanceTimersByTimeAsync(2000)
        expect(flush).not.toHaveBeenCalled()
    })
})

describe('createGapRetry (DEV-1548)', () => {
    it('asks again only while there are more tasks to ask for', () => {
        const retry = createGapRetry()
        expect(retry.again(1)).toBe(true)
        expect(retry.again(3)).toBe(true)
        expect(retry.again(3)).toBe(false)
        retry.reset()
        expect(retry.again(1)).toBe(true)
    })

    it('gives up after five misses although new tasks keep coming', () => {
        const retry = createGapRetry()
        const answers = [1, 2, 3, 4, 5].map((asked) => retry.again(asked))
        expect(answers).toEqual([true, true, true, true, false])
    })
})
