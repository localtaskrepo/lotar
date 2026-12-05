/**
 * DEV-1059: the shape drawn before a status name (`.status-mark` in
 * styles.css). The name is always shown beside it, so the shape only adds a
 * second cue that does not depend on colour.
 *
 * Precedence: the server's `task_state.is_done` wins (a configured done
 * state is `done` whatever its name); otherwise the status name decides, and
 * a name that matches nothing is `open`.
 */
export type StatusKind = 'open' | 'active' | 'review' | 'blocked' | 'done'

export function statusKind(status: string | null | undefined, isDone?: boolean | null): StatusKind {
    if (isDone) return 'done'
    const key = (status ?? '').toLowerCase().replace(/[\s_-]+/g, '')
    if (!key) return 'open'
    if (key.includes('block') || key.includes('help') || key.includes('wait')) return 'blocked'
    if (key.includes('review') || key.includes('verify') || key.includes('qa')) return 'review'
    if (key.includes('progress') || key.includes('doing') || key.includes('active') || key.includes('started'))
        return 'active'
    if (key === 'done' || key === 'closed' || key === 'wontdo' || key === 'resolved' || key === 'cancelled')
        return 'done'
    return 'open'
}
