import type { RelationshipField, RelationshipMutationRequest, TaskRelationships } from '../api/types'

export const relationshipMime = 'application/x-lotar-relationship'
export const relationshipCategories = [
    { key: 'depends_on', label: 'Depends on', description: 'Prerequisites of this task' },
    { key: 'blocks', label: 'Blocks', description: 'Tasks waiting for this task' },
    { key: 'related', label: 'Related', description: 'Associated tasks, without dependency direction' },
    { key: 'children', label: 'Children', description: 'Tasks beneath this task' },
    { key: 'fixes', label: 'Fixes', description: 'Tasks fixed by this task' },
    { key: 'parent', label: 'Parent', description: 'The single task above this task' },
    { key: 'duplicate_of', label: 'Duplicate of', description: 'The single original task' },
] as const

export type RelationshipCategory = RelationshipField
export type RelationshipIntent = {
    action: 'add' | 'remove' | 'change_kind'
    kind: RelationshipCategory
    target: string
    from_kind?: RelationshipCategory
    expected_current?: string
}
export function relationshipMutation(task: string, intent: RelationshipIntent): RelationshipMutationRequest {
    return {
        source: task,
        target: intent.target,
        kind: intent.kind,
        operation: intent.action,
        ...(intent.from_kind ? { from_kind: intent.from_kind } : {}),
        ...(intent.expected_current ? { expected_current: intent.expected_current } : {}),
    }
}
const linkKinds = ['depends_on', 'blocks', 'related', 'parent', 'children', 'fixes', 'duplicate_of']

/** `+ depends-on APP-2, + related APP-3` for the links in `json`, or null when it does not hold links. */
function linkWords(sign: '+' | '-', json: string): string | null {
    let links: unknown
    try {
        links = JSON.parse(json)
    } catch {
        return null
    }
    if (links === null || typeof links !== 'object' || Array.isArray(links)) return null
    const values = new Map<string, unknown>(Object.entries(links))
    const unknownKinds = [...values.keys()].filter((kind) => !linkKinds.includes(kind)).sort()
    const words: string[] = []
    for (const kind of [...linkKinds.filter((known) => values.has(known)), ...unknownKinds]) {
        const known = linkKinds.includes(kind)
        const value = values.get(kind)
        const items: unknown[] = Array.isArray(value) ? value : [value]
        if (known && !items.every((item) => typeof item === 'string')) return null
        const targets = items.map((item) => (typeof item === 'string' ? item : JSON.stringify(item))).join(', ')
        // A kind this version does not know keeps its key.
        words.push(`${sign} ${known ? kind.replace(/_/g, '-') : kind} ${targets}`)
    }
    return words.join(', ') || null
}

/**
 * A recorded link change in words, `- depends-on APP-2, + blocks APP-2`, as `lotar task timeline` prints it
 * (`TaskChange::link_text` in crates/lotar-core/src/types.rs). Null for other fields and for values that are not
 * `removed: <JSON>` and `added: <JSON>`, such as older snapshots.
 */
export function linkChangeText(change: { field: string; old?: string | null; new?: string | null }): string | null {
    if (change.field !== 'relationships') return null
    const words: string[] = []
    for (const [sign, label, value] of [
        ['-', 'removed: ', change.old],
        ['+', 'added: ', change.new],
    ] as const) {
        if (value === undefined || value === null) continue
        const links = value.startsWith(label) ? linkWords(sign, value.slice(label.length)) : null
        if (links === null) return null
        words.push(links)
    }
    return words.join(', ') || null
}

/** `repo:ID` names a task in another repo's LoTaR (DEV-386). */
export function crossRepoReference(value: string) {
    return /^[A-Za-z0-9][A-Za-z0-9._-]*:[^\s:]+-\d+$/.test(value.trim())
}
/** The only kinds that may hold a task in another repo (DEV-386; parent and children: DEV-1063). */
export function crossRepoKind(kind: RelationshipCategory) {
    return kind === 'depends_on' || kind === 'related' || kind === 'parent' || kind === 'children'
}
export function singletonRelationship(kind: string) {
    return kind === 'parent' || kind === 'duplicate_of'
}
export function relationshipEntries(
    relationships: TaskRelationships | Record<string, string>,
    kind: RelationshipCategory,
): string[] {
    const raw = relationships[kind]
    const entries = Array.isArray(raw) ? raw : typeof raw === 'string' ? raw.split(',') : []
    return [...new Set(entries.map((id) => id.trim()).filter(Boolean))]
}

export function relationshipMoveDescription(from: RelationshipCategory, to: RelationshipCategory): string {
    if ((from === 'depends_on' && to === 'blocks') || (from === 'blocks' && to === 'depends_on')) {
        return 'This reverses dependency direction: prerequisite and dependent exchange roles.'
    }
    if ((from === 'parent' && to === 'children') || (from === 'children' && to === 'parent')) {
        return 'This reverses hierarchy direction: parent and child exchange roles.'
    }
    return 'Only this relationship kind changes. Other relationship kinds are preserved.'
}
