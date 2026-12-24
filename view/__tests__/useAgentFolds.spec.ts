import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useAgentFolds } from '../features/agents/useAgentFolds'

beforeEach(() => localStorage.clear())
afterEach(() => vi.restoreAllMocks())

describe('useAgentFolds (DEV-1613)', () => {
    it('starts collapsed and keeps what the reader opens and closes', () => {
        const first = useAgentFolds()
        expect(Object.values(first.open).some(Boolean)).toBe(false)
        first.toggle('hosts')
        first.toggle('queue')
        first.toggle('queue')
        const next = useAgentFolds()
        expect(next.open.hosts).toBe(true)
        expect(next.open.queue).toBe(false)
    })

    it('opens a section for a link without changing what is kept', () => {
        const folds = useAgentFolds()
        folds.reveal('hosts')
        expect(folds.open.hosts).toBe(true)
        expect(useAgentFolds().open.hosts).toBe(false)
    })

    it('starts collapsed and still opens without browser storage', () => {
        const blocked = () => {
            throw new Error('storage is blocked')
        }
        vi.spyOn(Storage.prototype, 'getItem').mockImplementation(blocked)
        vi.spyOn(Storage.prototype, 'setItem').mockImplementation(blocked)
        const folds = useAgentFolds()
        expect(Object.values(folds.open).some(Boolean)).toBe(false)
        folds.toggle('history')
        expect(folds.open.history).toBe(true)
    })
})
