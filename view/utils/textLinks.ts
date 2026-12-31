import { markdownAddressSources } from './markdown'
import { normalizeUrlCandidate } from './taskAttachments'

// Apart from taskAttachments.ts, so views without Markdown don't load the parser.

// After a `'`, an address ends at the closing one; a `'` before a letter or digit (`it's`) is part of it.
const ADDRESS = /(?<=')https?:\/\/(?:[^\s<>"']|'(?=[\p{L}\p{N}]))+|https?:\/\/[^\s<>"]+/giu

/** Unique normalized http(s) URLs mentioned in Markdown text, in order. */
export function extractUrlsFromText(text: string): string[] {
    const out = new Set<string>()
    if (!/https?:\/\//i.test(text)) return []
    for (const source of markdownAddressSources(text)) {
        for (const match of source.match(ADDRESS) ?? []) {
            const url = normalizeUrlCandidate(match)
            if (url) out.add(url)
        }
    }
    return [...out]
}
