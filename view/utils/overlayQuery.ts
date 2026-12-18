import type { LocationQuery } from 'vue-router'

/**
 * Query keys of overlays that open over any page: the task panel and the file
 * viewer. Pages that read the whole query as filters skip them.
 */
export const OVERLAY_QUERY_KEYS: ReadonlySet<string> = new Set(['taskPanel', 'file', 'fileProject'])

/** The overlay entries of a query, for a page that rewrites its own keys. */
export function overlayQuery(query: LocationQuery): Record<string, string> {
    const kept: Record<string, string> = {}
    for (const key of OVERLAY_QUERY_KEYS) {
        const value = query[key]
        if (typeof value === 'string') kept[key] = value
    }
    return kept
}

/**
 * A page's filters from its URL, as `?status=HelpNeeded&assignee=@me` (DEV-1448):
 * every key but the overlays and the page's own `skip` keys, first value of each.
 */
export function filtersFromQuery(query: LocationQuery, skip: readonly string[] = []): Record<string, string> {
    const filters: Record<string, string> = {}
    for (const [key, value] of Object.entries(query)) {
        if (OVERLAY_QUERY_KEYS.has(key) || skip.includes(key)) continue
        const first = Array.isArray(value) ? value[0] : value
        filters[key] = first ?? ''
    }
    return filters
}
