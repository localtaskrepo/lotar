import { describe, expect, it } from 'vitest'
import { statusKind } from '../utils/statusKind'

/** Sample config: the project's `issue.waiting_states` and `issue.blocked_states`. */
const WAITING = ['NeedsAnswer', 'On Hold']

describe('statusKind (DEV-1059)', () => {
    it('uses the server done flag first, whatever the name', () => {
        expect(statusKind('Shipped', true)).toBe('done')
        expect(statusKind('NeedsAnswer', true, WAITING)).toBe('done')
    })

    it('marks only the configured waiting statuses blocked, never by name (DEV-1520)', () => {
        expect(statusKind('NeedsAnswer', false, WAITING)).toBe('blocked')
        expect(statusKind('needs_answer', false, WAITING)).toBe('blocked')
        expect(statusKind('on-hold', false, WAITING)).toBe('blocked')
        for (const name of ['Blocked', 'HelpNeeded', 'Waiting']) {
            expect(statusKind(name, false, WAITING)).toBe('open')
            expect(statusKind(name)).toBe('open')
        }
    })

    it('reads the usual workflow names', () => {
        expect(statusKind('Todo')).toBe('open')
        expect(statusKind('InProgress')).toBe('active')
        expect(statusKind('in_progress')).toBe('active')
        expect(statusKind('NeedsReview')).toBe('review')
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
        expect(statusKind('Wont Do')).toBe('done')
        expect(statusKind("Won't Do")).toBe('done')
        expect(statusKind('Closed')).toBe('done')
    })
})
