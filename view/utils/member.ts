/**
 * Format a member value (assignee/reporter) for display.
 *
 * Values starting with `@` are directives (e.g. `@copilot`) and are shown as-is.
 * Bare usernames and emails are also returned as-is — no `@` is prepended.
 */
export function formatMember(value: string | null | undefined): string {
    if (!value) return ''
    return value
}

const graphemes = new Intl.Segmenter(undefined, { granularity: 'grapheme' })

/** The first `count` visible characters, upper-cased; one stays one, also where upper-casing adds letters (ß → S). */
function leadingCharacters(text: string, count: number): string {
    return Array.from(graphemes.segment(text), ({ segment }) => segment)
        .slice(0, count)
        .map((character) => {
            const upper = character.toUpperCase()
            return graphemes.segment(upper).containing(0)?.segment ?? upper
        })
        .join('')
}

/**
 * Extract 1–2 character initials from a member name for badge display.
 */
export function memberInitials(value: string | null | undefined): string {
    const name = (value || '').trim()
    if (!name) return '?'
    // Strip leading @ for directives
    const clean = name.startsWith('@') ? name.slice(1) : name
    // For emails, use local part
    const local = clean.includes('@') ? (clean.split('@')[0] ?? clean) : clean
    const parts = local.split(/[\s._-]+/).filter(Boolean)
    if (parts.length >= 2)
        return leadingCharacters(parts[0] ?? '', 1) + leadingCharacters(parts[parts.length - 1] ?? '', 1)
    return leadingCharacters(local, 2)
}

/**
 * Deterministic HSL colour derived from a member name (for avatar badges).
 * Returns a CSS `hsl(…)` string.
 */
export function memberColor(value: string | null | undefined): string {
    const name = (value || '').trim().toLowerCase()
    if (!name) return 'var(--muted)'
    let hash = 0
    for (let i = 0; i < name.length; i++) {
        hash = name.charCodeAt(i) + ((hash << 5) - hash)
    }
    const hue = ((hash % 360) + 360) % 360
    return `hsl(${hue}, 55%, 42%)`
}
