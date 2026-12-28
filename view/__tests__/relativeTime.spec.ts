import { describe, expect, it } from 'vitest'
import { formatRelativeTime } from '../utils/date'

const MINUTE = 60_000
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR

/** Formats a local time as seen from another local time. The UI tests run in America/Los_Angeles. */
function relative(time: string, now: string): string {
    return formatRelativeTime(new Date(time).toISOString(), { now: new Date(now).getTime() })
}

describe('formatRelativeTime', () => {
    it.each([
        ['2026-12-26T22:00:00', '2026-12-28T08:00:00', '2 days ago'],
        ['2026-12-30T07:00:00', '2026-12-28T20:00:00', 'in 2 days'],
        ['2026-12-27T00:00:00', '2026-12-28T23:59:00', 'yesterday'],
        ['2026-12-29T23:59:00', '2026-12-28T00:00:00', 'tomorrow'],
        ['2026-12-22T00:00:00', '2026-12-28T23:59:00', '6 days ago'],
    ])('names the local calendar day: %s seen at %s', (time, now, shown) => {
        expect(relative(time, now)).toBe(shown)
    })

    it.each([
        ['2026-12-01T09:00:00', '2026-12-31T10:00:00', '1 month ago'],
        ['2026-12-31T10:00:00', '2026-12-01T09:00:00', 'in 1 month'],
        ['2026-12-18T09:00:00', '2026-12-28T10:00:00', '1 week ago'],
        ['2026-12-28T10:00:00', '2026-12-18T09:00:00', 'in 1 week'],
        ['2025-07-01T09:00:00', '2026-12-28T10:00:00', '1 year ago'],
        ['2026-12-28T10:00:00', '2025-07-01T09:00:00', 'in 1 year'],
    ])('counts weeks, months and years instead of naming one: %s seen at %s', (time, now, shown) => {
        expect(relative(time, now)).toBe(shown)
    })

    it.each([
        ['2026-12-28T08:59:00.400', '2026-12-28T09:00:00', '1 minute ago'],
        ['2026-12-28T09:00:59.600', '2026-12-28T09:00:00', 'in 1 minute'],
        ['2026-12-28T08:00:20', '2026-12-28T09:00:00', '1 hour ago'],
        ['2026-12-28T09:59:40', '2026-12-28T09:00:00', 'in 1 hour'],
        ['2026-12-27T08:20:00', '2026-12-28T08:00:00', 'yesterday'],
        ['2026-12-29T07:40:00', '2026-12-28T08:00:00', 'tomorrow'],
        ['2026-12-28T00:05:00', '2026-12-28T23:55:00', '23 hours ago'],
        ['2026-12-28T23:55:00', '2026-12-28T00:05:00', 'in 23 hours'],
        ['2026-01-04T08:00:00', '2026-12-31T08:00:00', '1 year ago'],
        ['2026-12-31T08:00:00', '2026-01-04T08:00:00', 'in 1 year'],
    ])('never rounds up to a full next unit: %s seen at %s', (time, now, shown) => {
        expect(relative(time, now)).toBe(shown)
    })

    it('shows no full next unit for any distance up to two years', () => {
        const now = new Date('2026-12-28T08:00:00').getTime()
        const distances = [
            ...Array.from({ length: 2 * 60 * 10 }, (_, i) => i * 100),
            ...Array.from({ length: 48 * 60 * 2 }, (_, i) => i * 30_000),
            ...Array.from({ length: 730 * 4 }, (_, i) => i * 6 * HOUR),
        ]
        const shown = new Set(
            distances.flatMap((distance) =>
                [now - distance, now + distance].map((time) =>
                    formatRelativeTime(new Date(time).toISOString(), { now }),
                ),
            ),
        )
        expect(
            [...shown].filter((text) => /\b(60 seconds|60 minutes|24 hours|7 days|5 weeks|12 months)\b/.test(text)),
        ).toEqual([])
    })

    it('counts days across a clock change', () => {
        // The clock goes forward on 2026-03-08 and back on 2026-11-01.
        expect(relative('2026-03-07T22:00:00', '2026-03-09T08:00:00')).toBe('2 days ago')
        expect(relative('2026-03-09T08:00:00', '2026-03-07T22:00:00')).toBe('in 2 days')
        expect(relative('2026-03-08T00:00:00', '2026-03-09T00:00:00')).toBe('23 hours ago')
        expect(relative('2026-10-31T12:00:00', '2026-11-01T12:00:00')).toBe('yesterday')
        // 24.5 hours apart, both on the 25-hour day.
        expect(relative('2026-11-01T00:00:00', '2026-11-01T23:30:00')).toBe('23 hours ago')
        expect(relative('2026-11-01T23:30:00', '2026-11-01T00:00:00')).toBe('in 23 hours')
    })

    it('keeps rounding to the nearest count within a unit', () => {
        const now = new Date('2026-12-28T12:00:00').getTime()
        const ago = (ms: number) => formatRelativeTime(new Date(now - ms).toISOString(), { now })
        expect(ago(0)).toBe('now')
        expect(ago(10_000)).toBe('10 seconds ago')
        expect(ago(1.6 * MINUTE)).toBe('2 minutes ago')
        expect(ago(1.6 * HOUR)).toBe('2 hours ago')
        expect(ago(13 * DAY)).toBe('2 weeks ago')
        expect(ago(60 * DAY)).toBe('2 months ago')
        expect(ago(3 * 365 * DAY)).toBe('3 years ago')
    })

    it('gives opts.empty for an empty value and returns an unreadable one unchanged', () => {
        expect(formatRelativeTime(null)).toBe('')
        expect(formatRelativeTime('', { empty: '—' })).toBe('—')
        expect(formatRelativeTime('soon', { empty: '—' })).toBe('soon')
    })
})
