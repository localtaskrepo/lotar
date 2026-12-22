import type { ProviderUsageReading } from '../../api/agentTypes'
import { safeTimestamp } from '../../utils/date'

/** One window's row in the Agents page's Usage panel (DEV-1475). */
export interface UsageRow {
    key: string
    /** Provider and full account: rows of one login share it. */
    group: string
    provider: string
    window: string
    /** What's left, 0 to 100; null when the window was not read. */
    left: number | null
    /** `ok`, `warning`, `out`, or the reading's own status when unknown. */
    status: string
    /** The reading's reset is in the past, or it has no used % (and isn't out). */
    notRead: boolean
    resetsAt: number | null
    /** The reading's time once it is older than the queue trusts one ({@link STALE_AFTER_MS}); else null. */
    staleSince: number | null
}

/** A provider that is out until its latest reset. */
export interface UsageOut {
    group: string
    provider: string
    until: number
    window: string | null
    /** As {@link UsageRow.staleSince}. */
    staleSince: number | null
}

export interface UsagePanel {
    rows: UsageRow[]
    out: UsageOut[]
    /** The newest reading's time. */
    readAt: number | null
}

/** A reading this old holds no job: `STALE_AFTER` of the queue's provider gate (DEV-1576). */
export const STALE_AFTER_MS = 6 * 60 * 60 * 1000

export const PROVIDER_ORDER = ['claude', 'codex', 'antigravity', 'antigravity-3p']
const PROVIDER_NAMES: Record<string, string> = {
    claude: 'Claude',
    codex: 'Codex',
    antigravity: 'Antigravity',
    'antigravity-3p': 'Antigravity 3P',
}
const WINDOW_ORDER = ['five_hour', 'seven_day']
const WINDOW_NAMES: Record<string, string> = { five_hour: '5 hours', seven_day: 'week' }
const STATUS_NAMES: Record<string, string> = { allowed: 'ok', allowed_warning: 'warning', rejected: 'out' }

function accountParts(account: string | null): string[] {
    return (account ?? '').split(/[\\/]+/).filter(Boolean)
}

/**
 * Each provider and account's name: the provider, with the account folder's
 * last part when it isn't the default login, and as many more parts as it
 * takes to tell apart two accounts of a provider whose last parts match.
 */
export function providerNames(readings: Pick<ProviderUsageReading, 'provider' | 'account'>[]): Map<string, string> {
    const accounts = new Map<string, Set<string>>()
    for (const { provider, account } of readings) {
        const set = accounts.get(provider) ?? new Set<string>()
        accounts.set(provider, set)
        if (account) set.add(account)
    }
    const names = new Map<string, string>()
    for (const [provider, set] of accounts) {
        const known = PROVIDER_NAMES[provider]
        const name = known ?? provider.charAt(0).toUpperCase() + provider.slice(1)
        names.set(groupKey(provider, null), name)
        const list = [...set]
        for (const account of list) {
            const parts = accountParts(account)
            let depth = 1
            const label = () => parts.slice(-depth).join('/')
            while (
                depth < parts.length &&
                list.some((other) => other !== account && accountParts(other).slice(-depth).join('/') === label())
            ) {
                depth += 1
            }
            names.set(groupKey(provider, account), parts.length ? `${name} (${label()})` : name)
        }
    }
    return names
}

function groupKey(provider: string, account: string | null): string {
    return `${provider}\u0000${account ?? ''}`
}

export function windowName(window: string): string {
    return WINDOW_NAMES[window] ?? window.replace(/_/g, ' ')
}

function rank(order: string[], value: string): number {
    const index = order.indexOf(value)
    return index === -1 ? order.length : index
}

function compareReadings(a: ProviderUsageReading, b: ProviderUsageReading): number {
    return (
        rank(PROVIDER_ORDER, a.provider) - rank(PROVIDER_ORDER, b.provider) ||
        a.provider.localeCompare(b.provider) ||
        (a.account ?? '').localeCompare(b.account ?? '') ||
        rank(WINDOW_ORDER, a.window ?? '') - rank(WINDOW_ORDER, b.window ?? '') ||
        (a.window ?? '').localeCompare(b.window ?? '')
    )
}

/**
 * The panel from `GET /api/usage`'s readings at `now`: a row per window,
 * and one out line per provider with a `rejected` reading whose reset is
 * still ahead (also a paused job's window-less one); the latest reset wins.
 */
export function usagePanel(readings: ProviderUsageReading[], now: number): UsagePanel {
    const sorted = [...readings].sort(compareReadings)
    const names = providerNames(sorted)
    const rows: UsageRow[] = []
    const out = new Map<string, UsageOut>()
    let readAt: number | null = null
    for (const reading of sorted) {
        const read = safeTimestamp(reading.read_at)
        if (read !== null && (readAt === null || read > readAt)) readAt = read
        const staleSince = read !== null && now - read > STALE_AFTER_MS ? read : null
        const resetsAt = safeTimestamp(reading.resets_at)
        const passed = resetsAt !== null && resetsAt <= now
        const group = groupKey(reading.provider, reading.account)
        const provider = names.get(group) ?? reading.provider
        if (reading.status === 'rejected' && resetsAt !== null && !passed) {
            const last = out.get(group)
            if (!last || resetsAt > last.until)
                out.set(group, { group, provider, until: resetsAt, window: reading.window, staleSince })
        }
        if (!reading.window) continue
        const status = STATUS_NAMES[reading.status] ?? reading.status
        const used = reading.used_percent
        const notRead = passed || (used == null && status !== 'out')
        const left = notRead ? null : Math.max(0, Math.min(100, Math.round(100 - (used ?? 100))))
        rows.push({
            key: `${group}\u0000${reading.window}`,
            group,
            provider,
            window: windowName(reading.window),
            left,
            status,
            notRead,
            resetsAt,
            staleSince,
        })
    }
    return { rows, out: [...out.values()], readAt }
}

function sameDay(a: Date, b: Date): boolean {
    return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate()
}

/** A reset in the browser's zone: only the time today, else weekday, date and time. */
export function formatReset(at: number, now: number): string {
    const date = new Date(at)
    const time = date.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })
    if (sameDay(date, new Date(now))) return time
    const day = date.toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' })
    return `${day}, ${time}`
}

/** How long ago a stale reading was taken: "read 9 h ago", "read 3 days ago". */
export function ageText(staleSince: number, now: number): string {
    const hours = Math.floor((now - staleSince) / (60 * 60 * 1000))
    return hours < 48 ? `read ${hours} h ago` : `read ${Math.floor(hours / 24)} days ago`
}

/** The text after a row's chip: a stale reading's age, when it resets, or why it wasn't read. */
export function resetText(row: UsageRow, now: number): string {
    const age = row.staleSince === null ? null : ageText(row.staleSince, now)
    if (row.notRead && row.resetsAt !== null) {
        const reset = `${formatReset(row.resetsAt, now)} reset`
        return age ? `last ${age}, before the ${reset}` : `last reading before ${reset}`
    }
    const resets = row.resetsAt === null ? 'reset not given' : `resets ${formatReset(row.resetsAt, now)}`
    return age ? `${age} · ${resets}` : resets
}
