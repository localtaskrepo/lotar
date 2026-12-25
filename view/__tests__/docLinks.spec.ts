import { existsSync, globSync, readFileSync, statSync } from 'node:fs'
import { dirname, join, posix, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { micromark } from 'micromark'
import { gfm, gfmHtml } from 'micromark-extension-gfm'
import { describe, expect, it } from 'vitest'

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const DOCS = ['docs/**/*.md', 'README.md', 'AGENTS.md', '.github/**/*.md']

/** The page GitHub shows for a markdown file, with the HTML written in it. */
function render(markdown: string): Document {
    const html = micromark(markdown, {
        allowDangerousHtml: true,
        allowDangerousProtocol: true,
        extensions: [gfm()],
        htmlExtensions: [gfmHtml()],
    })
    return new DOMParser().parseFromString(html, 'text/html')
}

/** The `#anchor`s of a page: GitHub's heading slugs (a repeated one gets `-1`, `-2`, …) and explicit ids. */
function anchors(page: Document): Set<string> {
    const found = new Set<string>()
    for (const heading of page.querySelectorAll('h1, h2, h3, h4, h5, h6')) {
        const slug = heading.textContent
            .trim()
            .toLowerCase()
            .replace(/[^\p{L}\p{M}\p{N}\p{Pc}\- ]/gu, '')
            .replace(/ /g, '-')
        let anchor = slug
        for (let n = 1; found.has(anchor); n += 1) anchor = `${slug}-${n}`
        found.add(anchor)
    }
    for (const element of page.querySelectorAll('[id], a[name]')) {
        found.add(element.id || (element.getAttribute('name') ?? ''))
    }
    return found
}

/**
 * The relative links and images of `files` that lead nowhere, as `<file>: <link> (<reason>)`. `read` gives a repository
 * file's text ('' for a folder), or null when there is none. Code renders as `<code>`, so its links never count.
 */
function deadLinks(files: string[], read: (path: string) => string | null): string[] {
    // Many links share a target, and the big pages take a second to render: each page once.
    const pages = new Map<string, { links: string[]; anchors: Set<string> }>()
    const pageOf = (file: string) => {
        let page = pages.get(file)
        if (!page) {
            const html = render(read(file) ?? '')
            const links = [...html.querySelectorAll('a[href], img[src]')].map(
                (element) => element.getAttribute('href') ?? element.getAttribute('src') ?? '',
            )
            page = { links, anchors: anchors(html) }
            pages.set(file, page)
        }
        return page
    }
    return files.flatMap((file) => pageOf(file).links.flatMap((link) => deadLink(file, link)))

    function deadLink(file: string, link: string): string[] {
        if (/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(link)) return []
        const [, path = '', fragment = ''] = /^([^?#]*)(?:\?[^#]*)?(?:#(.*))?$/.exec(link) ?? []
        const name = decodeURIComponent(path)
        // GitHub reads a leading slash as the repository root.
        const target = name ? posix.join(name.startsWith('/') ? '.' : posix.dirname(file), name) : file
        if (read(target) === null) return [`${file}: ${link} (no file ${target})`]
        if (!fragment || !target.endsWith('.md') || pageOf(target).anchors.has(decodeURIComponent(fragment))) return []
        return [`${file}: ${link} (no heading #${fragment} in ${target})`]
    }
}

describe('links between the docs', () => {
    it('lead to a file and heading that exist', () => {
        const files = DOCS.flatMap((pattern) => globSync(pattern, { cwd: ROOT })).map((file) =>
            file.replace(/\\/g, '/'),
        )
        for (const file of ['docs/help/agent.md', 'README.md', 'AGENTS.md', '.github/copilot-instructions.md']) {
            expect(files).toContain(file)
        }
        const read = (path: string) => {
            const full = join(ROOT, path)
            if (relative(ROOT, full).startsWith('..') || !existsSync(full)) return null
            return statSync(full).isDirectory() ? '' : readFileSync(full, 'utf8')
        }
        expect(deadLinks(files, read)).toEqual([])
    })

    const check = (markdown: string) => {
        const pages: Record<string, string> = {
            'docs/page.md': markdown,
            'docs/other.md': '# Other\n\n## `lotar add`: tips & tricks\n\n## Twice\n\n## Twice\n\n<a id="custom"></a>',
            'README.md': '# Readme',
        }
        return deadLinks(['docs/page.md'], (path) => pages[path] ?? null)
    }

    it('names the file and the link when the file or heading is missing', () => {
        expect(check('## Queue stalls\n\n[a](#queue-stall) [b](gone.md) [c](other.md#gone) ![d](gone.png)')).toEqual([
            'docs/page.md: #queue-stall (no heading #queue-stall in docs/page.md)',
            'docs/page.md: gone.md (no file docs/gone.md)',
            'docs/page.md: other.md#gone (no heading #gone in docs/other.md)',
            'docs/page.md: gone.png (no file docs/gone.png)',
        ])
        expect(check('[a][ref] <a href="gone.md">b</a>\n\n[ref]: missing.md')).toEqual([
            'docs/page.md: missing.md (no file docs/missing.md)',
            'docs/page.md: gone.md (no file docs/gone.md)',
        ])
    })

    it('accepts headings as GitHub names them, explicit ids and paths from the repository root', () => {
        const links = [
            'other.md#lotar-add-tips--tricks',
            './other.md#twice-1',
            'other.md#custom',
            '../README.md#readme',
        ]
        expect(check([...links, '/README.md'].map((link) => `[x](${link})`).join('\n'))).toEqual([])
    })

    it('ignores links in code and web links', () => {
        const code = '`[a](gone.md)`\n\n```md\n[b](gone.md#x)\n```\n\n    [c](gone.md)\n\n'
        expect(check(`${code}[d](https://example.com/gone.md#x) [e](mailto:a@example.com) [f](//example.com)`)).toEqual(
            [],
        )
    })
})
