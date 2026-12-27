import { reactive } from 'vue'
import { api } from '../api/client'

// Repository path for each file name looked up so far (null: names no file),
// keyed by the project whose repository it is in, the directory it was
// written in and the name. Shared by every
// rendered markdown block; reading it inside a computed re-renders that block
// once its lookup answers.
const resolved = reactive(new Map<string, string | null>())
// Names to look up, by project and directory (`key(project, base)`).
const queued = new Map<string, { project: string; base: string; names: Set<string> }>()
// Keys queued or in flight, so a re-render meanwhile does not ask again.
const requested = new Set<string>()
let flushTimer: ReturnType<typeof setTimeout> | null = null

// The server takes at most this many references per request.
const BATCH = 500

function key(...parts: string[]) {
    return parts.join('\n')
}

/**
 * Repository path of the file `reference` names, written in a file inside
 * directory `base` ('' for ticket text), in the repository of `project` (''
 * for the server's own). Undefined until the lookup answers: names written
 * in one tick are looked up in one request.
 *
 * A failed lookup leaves the name unanswered, to be asked for again. `asked`
 * collects the names one showing of a text asked for: a render with the same
 * set sends no second request for them, so an unreachable server is not asked
 * in a loop (DEV-2122).
 */
export function lookupFile(
    reference: string,
    base = '',
    project = '',
    asked = new Set<string>(),
): string | null | undefined {
    const entry = key(project, base, reference)
    if (resolved.has(entry)) return resolved.get(entry)
    if (asked.has(entry)) return undefined
    asked.add(entry)
    if (requested.has(entry)) return undefined
    requested.add(entry)
    const group = key(project, base)
    let batch = queued.get(group)
    if (!batch) {
        batch = { project, base, names: new Set() }
        queued.set(group, batch)
    }
    batch.names.add(reference)
    flushTimer ??= setTimeout(flush, 0)
    return undefined
}

function flush() {
    flushTimer = null
    const batches = [...queued.values()]
    queued.clear()
    for (const { project, base, names } of batches) {
        const references = [...names]
        for (let start = 0; start < references.length; start += BATCH) {
            void resolveBatch(project, base, references.slice(start, start + BATCH))
        }
    }
}

async function resolveBatch(project: string, base: string, references: string[]) {
    try {
        const response = await api.resolveFiles({
            base: base || undefined,
            project: project || undefined,
            references,
        })
        const paths = new Map(response.items.map((item) => [item.reference, item.path]))
        for (const reference of references) resolved.set(key(project, base, reference), paths.get(reference) ?? null)
    } catch {
        // The names stay without links until a text that names them is shown again.
    } finally {
        for (const reference of references) requested.delete(key(project, base, reference))
    }
}
