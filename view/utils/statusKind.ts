/**
 * DEV-1059: the shape drawn before a status name (`.status-mark` in
 * styles.css). The name is always shown beside it, so the shape only adds a
 * second cue that does not depend on colour.
 *
 * Precedence: the server's `task_state.is_done` wins (a configured done
 * state is `done` whatever its name); then `blocked` for a status the
 * project lists in `issue.waiting_states` or `issue.blocked_states` (DEV-1520:
 * from config, never from the name); otherwise the status name decides, and
 * a name that matches nothing is `open`.
 */
export type StatusKind = 'open' | 'active' | 'review' | 'blocked' | 'done'

/** The name's words, lower case: CamelCase (also `QAReview`), spaces, `_` and `-` split it. */
function statusWords(status: string): string[] {
    return status
        .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
        .replace(/([A-Z]+)([A-Z][a-z])/g, '$1 $2')
        .toLowerCase()
        .split(/[^a-z0-9']+/)
        .map((word) => word.replace(/'/g, ''))
        .filter(Boolean)
}

/** A keyword matches at the start of a word only, so "Inactive" is not active and "Aqua" not QA. */
function hasWord(words: string[], stems: string[]): boolean {
    return words.some((word) => stems.some((stem) => word.startsWith(stem)))
}

/** Case, spaces, `_` and `-` ignored, as the server compares statuses. */
function statusKey(status: string): string {
    return status
        .trim()
        .toLowerCase()
        .replace(/[\s_-]+/g, '')
}

const DONE_NAMES = new Set(['done', 'closed', 'wontdo', 'resolved', 'cancelled'])

export function statusKind(
    status: string | null | undefined,
    isDone?: boolean | null,
    waitingStates: readonly string[] = [],
): StatusKind {
    if (isDone) return 'done'
    const words = statusWords(status ?? '')
    if (words.length === 0) return 'open'
    const key = statusKey(status ?? '')
    if (waitingStates.some((waiting) => statusKey(waiting) === key)) return 'blocked'
    if (hasWord(words, ['review', 'verif', 'qa'])) return 'review'
    if (hasWord(words, ['progress', 'doing', 'active', 'started'])) return 'active'
    if (DONE_NAMES.has(words.join(''))) return 'done'
    return 'open'
}
