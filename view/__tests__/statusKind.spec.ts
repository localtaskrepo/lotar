import { describe, expect, it } from 'vitest'
import { statusKind } from '../utils/statusKind'

describe('statusKind (DEV-1059)', () => {
    it('uses the server done flag first, whatever the name', () => {
        expect(statusKind('Shipped', true)).toBe('done')
        expect(statusKind('Blocked', true)).toBe('done')
    })

    it('reads the usual workflow names', () => {
        expect(statusKind('Todo')).toBe('open')
        expect(statusKind('InProgress')).toBe('active')
        expect(statusKind('in_progress')).toBe('active')
        expect(statusKind('NeedsReview')).toBe('review')
        expect(statusKind('Blocked')).toBe('blocked')
        expect(statusKind('HelpNeeded')).toBe('blocked')
        expect(statusKind('Done')).toBe('done')
        expect(statusKind('WontDo')).toBe('done')
    })

    it('falls back to open for unknown or empty names', () => {
        expect(statusKind('Backlog')).toBe('open')
        expect(statusKind('')).toBe('open')
        expect(statusKind(undefined)).toBe('open')
    })
})
