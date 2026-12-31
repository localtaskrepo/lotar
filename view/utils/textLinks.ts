import { markdownAddressSources } from './markdown'
import { normalizeUrlCandidate } from './taskAttachments'

// Apart from taskAttachments.ts, so views without Markdown don't load the parser.

/** Unique normalized http(s) URLs mentioned in Markdown text, in order. */
export function extractUrlsFromText(text: string): string[] {
    const out = new Set<string>()
    if (!/https?:\/\//i.test(text)) return []
    for (const source of markdownAddressSources(text)) {
        for (const match of source.match(/https?:\/\/[^\s<>"]+/gi) ?? []) {
            const url = normalizeUrlCandidate(match)
            if (url) out.add(url)
        }
    }
    return [...out]
}
