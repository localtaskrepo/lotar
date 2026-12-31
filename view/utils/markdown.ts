import DOMPurify from 'dompurify'
import { compile, parse, postprocess, preprocess, type Options } from 'micromark'
import { gfm, gfmHtml } from 'micromark-extension-gfm'
import { parseChartSpec, type ChartParseResult } from './chartSpec'
import { codeFileCandidate, parseFileLocation, textFileCandidates, type FileLocation } from './fileReferences'
import { parseTaskId } from './text'

export interface RenderMarkdownOptions {
    /**
     * Resolve `attachment:<stored name>` links and images (inserted when a
     * screenshot is pasted into a description) to their URLs. Without it they
     * are dropped by the sanitizer, like any unknown scheme.
     */
    resolveAttachment?: (stored: string) => string
    /**
     * Turn plain task IDs such as `DEV-12` into links. Only IDs whose project
     * prefix `isProject` accepts are linked, so `UTF-8` or `SHA-256` stay text.
     * Text inside links, inline code and code blocks is left alone.
     */
    taskReferences?: {
        isProject: (prefix: string) => boolean
        href: (id: string) => string
    }
    /**
     * Turn names of repository files into links: markdown links to relative
     * paths, inline code holding a path, and file names in prose. Only names
     * `resolve` maps to a repository path are linked, so a file that does not
     * exist stays text. Text inside code blocks is left alone. Images with a
     * relative source load the repository file through `src`.
     */
    fileReferences?: {
        /** Repository path of the file a name refers to; null or undefined when unknown. */
        resolve: (reference: string) => string | null | undefined
        href: (location: FileLocation) => string
        /** URL of a repository file's bytes, for images. */
        src: (path: string) => string
    }
}

/** Class and data attribute that mark a linked task reference. */
export const TASK_REFERENCE_CLASS = 'task-ref'
export const TASK_REFERENCE_ATTRIBUTE = 'data-task-ref'

/** Class and data attributes that mark a linked repository file. */
export const FILE_REFERENCE_CLASS = 'file-ref'
export const FILE_REFERENCE_ATTRIBUTE = 'data-file-ref'
export const FILE_LINE_ATTRIBUTE = 'data-file-line'
export const FILE_END_LINE_ATTRIBUTE = 'data-file-end-line'

// A run of ID characters ending in `-<digits>`, not glued to more ID characters
// on either side. The project prefix may contain dashes (`ABC-OPS-12`).
const TASK_REFERENCE_CANDIDATE =
    /(?<![\p{Alphabetic}\p{Number}_-])[\p{Alphabetic}\p{Number}][\p{Alphabetic}\p{Number}_-]*-[0-9]+(?![\p{Alphabetic}\p{Number}_-])/gu

const ATTACHMENT_SCHEME = 'attachment:'
// Our own event, put at the end of every link and image target.
const TARGET_END = 'lotarTargetEnd'

type Compile = ReturnType<typeof compile>
type HtmlExtension = NonNullable<Options['htmlExtensions']>[number]

function parseMarkdown(source: string) {
    return postprocess(
        parse({ extensions: [gfm()] })
            .document()
            .write(preprocess()(source, undefined, true)),
    )
}

/**
 * micromark's own steps, with `attachment:` targets resolved between parsing
 * and compiling. micromark blanks unknown URL schemes; the resolved
 * same-origin URLs pass its check, which still applies to every target.
 */
function markdownToHtml(source: string, resolve: RenderMarkdownOptions['resolveAttachment']): string {
    const resolveTargets = {
        exit: {
            // micromark collects the decoded target in a buffer: take it out
            // and put back what the target should be.
            [TARGET_END](this: { resume: () => string; buffer: () => void; raw: (value: string) => void }) {
                const target = this.resume()
                const stored = target.startsWith(ATTACHMENT_SCHEME) ? target.slice(ATTACHMENT_SCHEME.length) : ''
                this.buffer()
                this.raw(resolve && stored.trim() ? resolve(stored) : target)
            },
        },
    } as HtmlExtension

    const withTargetEnds = parseMarkdown(source).flatMap((event) => {
        const [kind, token, context] = event
        const endsTarget =
            kind === 'exit' &&
            (token.type === 'resourceDestinationString' || token.type === 'definitionDestinationString')
        return endsTarget ? [['exit', { ...token, type: TARGET_END }, context], event] : [event]
    }) as Parameters<Compile>[0]
    return compile({ htmlExtensions: [gfmHtml(), resolveTargets] })(withTargetEnds)
}

// Text that micromark splits at every possible mark; neighbours belong together.
const TEXT_TOKENS = new Set<string>(['data', 'characterEscape', 'characterReference'])
const WHOLE_TOKENS = new Set<string>([
    'literalAutolinkHttp',
    'autolinkProtocol',
    'codeTextData',
    'codeFlowValue',
    'htmlTextData',
    'htmlFlowData',
])
const LABEL_TOKENS = new Set<string>(['label', 'definitionLabel'])

/**
 * The pieces of a Markdown source that can hold an address, in order and
 * without Markdown marks: prose, link targets, code and HTML. The text of a
 * link is left out, since its target is the address.
 */
export function markdownAddressSources(source: string): string[] {
    const pieces: string[] = []
    let labelDepth = 0
    let targetDepth = 0
    let textEnd = -1
    for (const [kind, token, context] of parseMarkdown(source)) {
        const type: string = token.type
        const step = kind === 'enter' ? 1 : -1
        if (LABEL_TOKENS.has(type)) labelDepth += step
        // An image in a link's text has a target of its own.
        if (type === 'resource') targetDepth += step
        if (kind === 'exit' || labelDepth > targetDepth) continue

        if (WHOLE_TOKENS.has(type)) {
            const text = context.sliceSerialize(token)
            pieces.push(text)
            // GFM ends a plain address before a last `]` or `.)`, also one that closes a bracket of
            // the address: with one still open, the text after it continues the address.
            const hasOpenBracket = ['[]', '()'].some(
                ([open = '', close = '']) => text.split(open).length > text.split(close).length,
            )
            if (type === 'literalAutolinkHttp' && hasOpenBracket) textEnd = token.end.offset
        } else if (TEXT_TOKENS.has(type)) {
            const text = context.sliceSerialize(token).slice(type === 'characterEscape' ? 1 : 0)
            if (token.start.offset === textEnd) pieces[pieces.length - 1] += text
            else pieces.push(text)
            textEnd = token.end.offset
        }
    }
    return pieces
}

export function renderMarkdownToHtml(source: string, options: RenderMarkdownOptions = {}): string {
    const rawHtml = markdownToHtml(source, options.resolveAttachment)

    const safeHtml = DOMPurify.sanitize(rawHtml, {
        USE_PROFILES: {
            html: true,
        },
    })

    const { taskReferences, fileReferences } = options
    if (!taskReferences && !fileReferences) return safeHtml
    const template = document.createElement('template')
    template.innerHTML = safeHtml
    // Files first: a path such as `src/x-12.rs` must not become a task link.
    const files = fileReferences ? linkFileReferences(template.content, fileReferences) : false
    const tasks =
        taskReferences && /-[0-9]/.test(safeHtml) ? linkTaskReferences(template.content, taskReferences) : false
    return files || tasks ? template.innerHTML : safeHtml
}

// Hrefs that already go somewhere: a scheme, a fragment, a query, another
// host, or the API (resolved attachments).
const NON_FILE_HREF = /^(?:[a-z][a-z0-9+.-]*:|#|\?|\/\/|\/api\/)/i

/** The file name an address spells: `%23` is a `#` in the name. */
function decodeFileName(uri: string) {
    try {
        return decodeURIComponent(uri)
    } catch {
        return uri
    }
}

/**
 * The file a markdown link names. A `#` can be part of the name or start a
 * heading (`docs/a.md#usage`): the whole name wins when it is a file, else the
 * part before the last `#`, which opens at the top.
 */
function linkedFile(
    name: string,
    resolve: NonNullable<RenderMarkdownOptions['fileReferences']>['resolve'],
): FileLocation | null {
    const location = parseFileLocation(name)
    const heading = /#[^#/]*$/.exec(name)
    // Both names are asked for at once, so they share one request.
    const whole = resolve(location.path)
    const file = heading && !location.line ? resolve(name.slice(0, heading.index)) : null
    if (whole) return { ...location, path: whole }
    return whole === null && file ? { path: file } : null
}

function fileLink(
    location: FileLocation,
    path: string,
    refs: NonNullable<RenderMarkdownOptions['fileReferences']>,
    link = document.createElement('a'),
) {
    link.classList.add(FILE_REFERENCE_CLASS)
    link.setAttribute(FILE_REFERENCE_ATTRIBUTE, path)
    if (location.line) link.setAttribute(FILE_LINE_ATTRIBUTE, String(location.line))
    if (location.endLine) link.setAttribute(FILE_END_LINE_ATTRIBUTE, String(location.endLine))
    link.href = refs.href({ ...location, path })
    return link
}

/**
 * Link file names in already-sanitized HTML. Builds the links with DOM APIs,
 * so it cannot reintroduce markup.
 */
function linkFileReferences(
    root: DocumentFragment,
    refs: NonNullable<RenderMarkdownOptions['fileReferences']>,
): boolean {
    let changed = false

    for (const image of root.querySelectorAll<HTMLImageElement>('img[src]')) {
        const src = image.getAttribute('src') ?? ''
        if (!src || NON_FILE_HREF.test(src)) continue
        const path = refs.resolve(decodeFileName(src))
        // A name that names no file keeps its source; while the lookup is
        // pending, no source, so the browser does not ask the app URL for it.
        if (path === null) continue
        if (path) image.src = refs.src(path)
        else image.removeAttribute('src')
        changed = true
    }

    for (const anchor of root.querySelectorAll<HTMLAnchorElement>('a[href]')) {
        const href = anchor.getAttribute('href') ?? ''
        if (!href || NON_FILE_HREF.test(href)) continue
        const location = linkedFile(decodeFileName(href), refs.resolve)
        if (!location) continue
        fileLink(location, location.path, refs, anchor)
        changed = true
    }

    for (const code of root.querySelectorAll('code')) {
        if (code.closest('a, pre')) continue
        const location = codeFileCandidate(code.textContent)
        const path = location && refs.resolve(location.path)
        if (!location || !path) continue
        const link = fileLink(location, path, refs)
        code.replaceWith(link)
        link.append(code)
        changed = true
    }

    for (const node of textNodesOutsideLinksAndCode(root)) {
        const text = node.data
        let last = 0
        let fragment: DocumentFragment | null = null
        for (const candidate of textFileCandidates(text)) {
            const path = refs.resolve(candidate.location.path)
            if (!path) continue
            fragment ??= document.createDocumentFragment()
            if (candidate.index > last) fragment.append(text.slice(last, candidate.index))
            const link = fileLink(candidate.location, path, refs)
            link.textContent = candidate.text
            fragment.append(link)
            last = candidate.index + candidate.text.length
        }
        if (!fragment) continue
        if (last < text.length) fragment.append(text.slice(last))
        node.replaceWith(fragment)
        changed = true
    }

    return changed
}

function textNodesOutsideLinksAndCode(root: DocumentFragment): Text[] {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT)
    const nodes: Text[] = []
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (node.parentElement?.closest('a, code, pre')) continue
        nodes.push(node as Text)
    }
    return nodes
}

/**
 * Wrap task IDs in already-sanitized HTML in links. Runs on text nodes only and
 * builds the links with DOM APIs, so it cannot reintroduce markup.
 */
function linkTaskReferences(
    root: DocumentFragment,
    refs: NonNullable<RenderMarkdownOptions['taskReferences']>,
): boolean {
    let changed = false
    for (const node of textNodesOutsideLinksAndCode(root)) {
        const text = node.data
        let last = 0
        let fragment: DocumentFragment | null = null
        for (const match of text.matchAll(TASK_REFERENCE_CANDIDATE)) {
            const id = match[0]
            const parsed = parseTaskId(id)
            if (!parsed || !refs.isProject(parsed.project)) continue
            fragment ??= document.createDocumentFragment()
            const start = match.index
            if (start > last) fragment.append(text.slice(last, start))
            const link = document.createElement('a')
            link.className = TASK_REFERENCE_CLASS
            link.setAttribute(TASK_REFERENCE_ATTRIBUTE, id)
            link.href = refs.href(id)
            link.textContent = id
            fragment.append(link)
            last = start + id.length
        }
        if (!fragment) continue
        if (last < text.length) fragment.append(text.slice(last))
        node.replaceWith(fragment)
        changed = true
    }

    return changed
}

/** A run of rendered markdown, or a ```chart block with its parsed spec. */
export type MarkdownPart = { kind: 'html'; html: string } | { kind: 'chart'; html: string; result: ChartParseResult }

/**
 * Split rendered, sanitized HTML at its top-level ```chart code blocks, so
 * the view can draw each one. A chart block inside a list or quote stays code.
 * Returns one html part when there is no chart block.
 */
export function splitChartBlocks(html: string): MarkdownPart[] {
    if (!html.includes('language-chart')) return [{ kind: 'html', html }]
    const template = document.createElement('template')
    template.innerHTML = html
    const parts: MarkdownPart[] = []
    let run: HTMLElement | null = null
    // The newlines between blocks make no part of their own.
    const flush = () => {
        if (run?.innerHTML.trim()) parts.push({ kind: 'html', html: run.innerHTML })
        run = null
    }
    for (const node of [...template.content.childNodes]) {
        const code = node instanceof HTMLPreElement ? node.querySelector(':scope > code.language-chart') : null
        if (code && node instanceof HTMLPreElement) {
            flush()
            parts.push({ kind: 'chart', html: node.outerHTML, result: parseChartSpec(code.textContent) })
            continue
        }
        run ??= document.createElement('div')
        run.append(node)
    }
    flush()
    return parts
}
