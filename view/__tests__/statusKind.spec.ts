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

    it('matches whole words, not letters inside a word (DEV-1118)', () => {
        expect(statusKind('Inactive')).toBe('open')
        expect(statusKind('Aqua')).not.toBe('review')
        expect(statusKind('Aqua')).toBe('open')
        expect(statusKind('Unblocked')).toBe('open')
        expect(statusKind('Prewait')).toBe('open')
    })

    it('splits CamelCase, acronyms, spaces, _ and - into words (DEV-1118)', () => {
        expect(statusKind('QA')).toBe('review')
        expect(statusKind('QAReview')).toBe('review')
        expect(statusKind('in-qa')).toBe('review')
        expect(statusKind('Verified')).toBe('review')
        expect(statusKind('Doing')).toBe('active')
        expect(statusKind('Active')).toBe('active')
        expect(statusKind('Started')).toBe('active')
        expect(statusKind('in progress')).toBe('active')
        expect(statusKind('Waiting')).toBe('blocked')
        expect(statusKind('Wont Do')).toBe('done')
        expect(statusKind("Won't Do")).toBe('done')
        expect(statusKind('Closed')).toBe('done')
    })
})
