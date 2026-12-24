import { describe, expect, it } from 'vitest'
import type { ProviderUsageReading } from '../api/agentTypes'
import { formatReset, providerLines, resetText, usagePanel } from '../features/agents/providerUsage'

const NOW = Date.parse('2026-12-19T21:46:00Z')

const reading = (over: Partial<ProviderUsageReading>): ProviderUsageReading => ({
    provider: 'claude',
    account: null,
    window: 'seven_day',
    status: 'allowed',
    used_percent: 40,
    resets_at: '2026-12-22T16:00:00Z',
    read_at: '2026-12-19T20:46:00Z',
    job_id: null,
    ...over,
})

describe('usagePanel', () => {
    it('shows what is left, rounded, with the status as ok, warning or out', () => {
        const { rows } = usagePanel(
            [
                reading({ used_percent: 40.4 }),
                reading({ provider: 'codex', status: 'allowed_warning', used_percent: 91.6 }),
                reading({ provider: 'antigravity', status: 'rejected', used_percent: 100 }),
                reading({ provider: 'other', status: 'paused_somehow', used_percent: 10 }),
            ],
            NOW,
        )
        expect(rows.map((row) => [row.provider, row.left, row.status, row.notRead])).toEqual([
            ['Claude', 60, 'ok', false],
            ['Codex', 8, 'warning', false],
            ['Antigravity', 0, 'out', false],
            ['Other', 90, 'paused_somehow', false],
        ])
    })

    it('says not read, never full, for a window without a percent or whose reset passed', () => {
        const { rows } = usagePanel(
            [
                reading({ window: 'five_hour', used_percent: null }),
                reading({ used_percent: 0, resets_at: '2026-12-03T06:30:00Z' }),
                reading({ provider: 'codex', status: 'rejected', used_percent: null }),
            ],
            NOW,
        )
        expect(rows.map((row) => [row.provider, row.window, row.left, row.notRead])).toEqual([
            ['Claude', '5 hours', null, true],
            ['Claude', 'week', null, true],
            // Out without a percent is used up, not unread.
            ['Codex', 'week', 0, false],
        ])
    })

    it('puts one out line per provider on top, the latest reset ahead winning', () => {
        const { out, rows } = usagePanel(
            [
                reading({
                    provider: 'antigravity',
                    window: null,
                    status: 'rejected',
                    resets_at: '2026-12-20T20:13:37Z',
                }),
                reading({ provider: 'antigravity', status: 'rejected', resets_at: '2026-12-20T20:13:38Z' }),
                reading({
                    provider: 'antigravity',
                    window: 'five_hour',
                    status: 'rejected',
                    resets_at: '2026-12-20T01:00:00Z',
                }),
                // A reset that passed, or none, is not out.
                reading({ window: null, status: 'rejected', resets_at: '2026-12-03T01:30:01Z' }),
                reading({ provider: 'codex', window: null, status: 'rejected', resets_at: null }),
            ],
            NOW,
        )
        expect(out).toEqual([
            {
                group: 'antigravity\u0000',
                provider: 'Antigravity',
                until: Date.parse('2026-12-20T20:13:38Z'),
                window: 'seven_day',
                staleSince: null,
            },
        ])
        // Readings without a window feed only the out line.
        expect(rows.map((row) => row.window)).toEqual(['5 hours', 'week'])
    })

    it('marks a reading over 6 hours old as stale and says its age (DEV-1576)', () => {
        const at = (hours: number) => new Date(NOW - hours * 3_600_000).toISOString()
        const row = (hours: number) => usagePanel([reading({ read_at: at(hours) })], NOW).rows[0]!
        expect(row(6).staleSince).toBeNull()
        expect(row(9).staleSince).toBe(Date.parse(at(9)))
        expect(resetText(row(9), NOW)).toMatch(/^read 9 h ago · resets /)
        expect(resetText(row(75), NOW)).toMatch(/^read 3 days ago · resets /)
        const { out } = usagePanel([reading({ status: 'rejected', read_at: at(9) })], NOW)
        expect(out[0]!.staleSince).toBe(Date.parse(at(9)))
    })

    it('says the age of a stale reading that is not read: its reset passed, or it has no percent (DEV-1576)', () => {
        const read_at = new Date(NOW - 19 * 86_400_000).toISOString()
        const row = (over: Partial<ProviderUsageReading>) => usagePanel([reading({ read_at, ...over })], NOW).rows[0]!
        const resets_at = '2026-12-03T06:30:00Z'
        const passed = row({ window: 'five_hour', resets_at })
        expect([passed.notRead, passed.left]).toEqual([true, null])
        const reset = formatReset(Date.parse(resets_at), NOW)
        expect(resetText(passed, NOW)).toBe(`last read 19 days ago, before the ${reset} reset`)
        expect(resetText(row({ used_percent: null, resets_at: null }), NOW)).toBe('read 19 days ago · reset not given')
    })

    it('orders providers Claude, Codex, Antigravity, 3P, then others, and windows 5 hours, week, then others', () => {
        const { rows } = usagePanel(
            [
                reading({ provider: 'zeta' }),
                reading({ provider: 'antigravity-3p' }),
                reading({ provider: 'codex', window: 'monthly_extra' }),
                reading({ provider: 'codex' }),
                reading({ provider: 'codex', window: 'five_hour' }),
                reading({ provider: 'antigravity' }),
                reading({ provider: 'alpha' }),
                reading({}),
            ],
            NOW,
        )
        expect(rows.map((row) => `${row.provider} ${row.window}`)).toEqual([
            'Claude week',
            'Codex 5 hours',
            'Codex week',
            'Codex monthly extra',
            'Antigravity week',
            'Antigravity 3P week',
            'Alpha week',
            'Zeta week',
        ])
    })

    it('keeps accounts apart and names them by their folder', () => {
        const { rows } = usagePanel([reading({ account: '/Users/me/.claude-work/' }), reading({})], NOW)
        expect(rows.map((row) => row.provider)).toEqual(['Claude', 'Claude (.claude-work)'])
    })

    it('tells apart logins whose folders end alike, and groups each login on its own', () => {
        const panel = usagePanel(
            [
                reading({ account: '/Users/me/work/.claude', window: 'five_hour' }),
                reading({ account: '/Users/me/home/.claude', window: 'five_hour', status: 'rejected' }),
                reading({ account: '/Users/me/work/.claude' }),
            ],
            NOW,
        )
        expect(panel.rows.map((row) => `${row.provider} ${row.window}`)).toEqual([
            'Claude (home/.claude) 5 hours',
            'Claude (work/.claude) 5 hours',
            'Claude (work/.claude) week',
        ])
        expect(new Set(panel.rows.map((row) => row.group)).size).toBe(2)
        expect(panel.out.map((line) => line.provider)).toEqual(['Claude (home/.claude)'])
    })

    it('reads the newest reading time, and nothing for no readings', () => {
        expect(
            usagePanel([reading({}), reading({ read_at: '2026-12-19T21:00:00Z', provider: 'codex' })], NOW).readAt,
        ).toBe(Date.parse('2026-12-19T21:00:00Z'))
        expect(usagePanel([], NOW)).toEqual({ rows: [], out: [], readAt: null })
    })
})

describe('reset text', () => {
    it('shows only the time today and the day otherwise', () => {
        const today = new Date(NOW)
        today.setHours(23, 5, 0, 0)
        expect(formatReset(today.getTime(), NOW)).not.toMatch(/Dec/)
        expect(formatReset(Date.parse('2026-12-25T12:00:00Z'), NOW)).toMatch(/Dec/)
    })

    it('names the reset of an unread window, in local time today, or says none was given', () => {
        const at = (minutes: number) => new Date(NOW + minutes * 60_000).toISOString()
        const [passed10, passed20, noPercent, none, ahead] = usagePanel(
            [
                reading({ window: 'five_hour', resets_at: at(-10) }),
                reading({ resets_at: at(-20) }),
                reading({ provider: 'codex', window: 'five_hour', used_percent: null, resets_at: at(60) }),
                reading({ provider: 'codex', resets_at: null }),
                reading({ provider: 'antigravity' }),
            ],
            NOW,
        ).rows
        const time = (minutes: number) => formatReset(NOW + minutes * 60_000, NOW)
        expect(resetText(passed10!, NOW)).toBe(`last reading before ${time(-10)} reset`)
        expect(resetText(passed20!, NOW)).toBe(`last reading before ${time(-20)} reset`)
        expect(time(-10)).not.toBe(time(-20))
        expect(resetText(noPercent!, NOW)).toBe(`last reading before ${time(60)} reset`)
        expect(resetText(none!, NOW)).toBe('reset not given')
        expect(resetText(ahead!, NOW)).toMatch(/^resets /)
    })
})

describe('providerLines (DEV-1613)', () => {
    const lines = (...readings: ProviderUsageReading[]) =>
        providerLines(usagePanel(readings, NOW)).map(({ provider, window, left, state }) => [
            provider,
            window,
            left,
            state,
        ])

    it("names each provider's window with the least left, skipping those not read", () => {
        expect(
            lines(
                reading({ window: 'five_hour', used_percent: 20 }),
                reading({ used_percent: 70 }),
                reading({ window: 'month', used_percent: null }),
                reading({ provider: 'codex', status: 'allowed_warning', used_percent: 92 }),
            ),
        ).toEqual([
            ['Claude', 'week', 30, 'ok'],
            ['Codex', 'week', 8, 'low'],
        ])
    })

    it('puts out over any percentage, also from a reading without a window', () => {
        expect(
            lines(
                reading({ window: 'five_hour', used_percent: 100 }),
                reading({ status: 'rejected', used_percent: 60 }),
                reading({ provider: 'antigravity', window: null, status: 'rejected', used_percent: null }),
            ),
        ).toEqual([
            ['Claude', 'week', 0, 'out'],
            ['Antigravity', null, 0, 'out'],
        ])
    })

    it('says not read without a reading, and stale for an old one', () => {
        expect(
            lines(
                reading({ used_percent: null }),
                reading({ provider: 'codex', read_at: '2026-12-19T09:46:00Z', used_percent: 10 }),
            ),
        ).toEqual([
            ['Claude', null, null, 'not read'],
            ['Codex', 'week', 90, 'stale'],
        ])
    })
})
