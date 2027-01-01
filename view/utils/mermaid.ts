import { errorText } from './errors'
import { loadWithInPlaceRecovery } from './chunkLoad'
import './mermaid.css'

/** The part of Mermaid's API lotar uses. */
export interface MermaidApi {
    initialize: (config: Record<string, unknown>) => void
    parse: (text: string) => Promise<unknown>
    render: (id: string, text: string) => Promise<{ svg: string }>
}

export type ColorMode = 'light' | 'dark'

/** Code blocks fenced as ```mermaid in rendered markdown. */
const MERMAID_BLOCK_SELECTOR = 'pre > code.language-mermaid'
const DIAGRAM_CLASS = 'markdown-mermaid'
const ERROR_CLASS = 'markdown-mermaid__error'

// A critical gantt bar: on Mermaid's pure red the label stays under 4.5:1 in both
// modes (DEV-2567). Bar and label together, as a diagram that picks its own theme
// keeps these.
const CRITICAL_BAR: Record<ColorMode, { critBkgColor: string; critTextColor: string }> = {
    light: { critBkgColor: '#ff4d4d', critTextColor: '#000000' },
    dark: { critBkgColor: '#cc0000', critTextColor: '#ffffff' },
}

// A gantt's text has a fixed size, so it is drawn at the width it is shown at
// and never shrunk (mermaid.css, DEV-2570). In a narrower box, such as on a
// phone, it keeps this width and scrolls.
const GANTT_MIN_WIDTH = 560
const GANTT_SELECTOR = 'svg[aria-roledescription="gantt"]'
/** How long a gantt's box keeps its width before the gantt is drawn again, in ms. */
const RESIZE_SETTLE_MS = 100
/** Space kept between two dates on a gantt's axis, in px. */
const GANTT_DATE_GAP = 6

// Mermaid is large: load it only when a page shows a diagram. A failed
// download shows with a retry (MarkdownContent.vue), so the stale-chunk reload
// leaves it alone (DEV-992).
const loadMermaid = (): Promise<MermaidApi> => loadWithInPlaceRecovery(async () => (await import('mermaid')).default)

// A drawn diagram's source, to draw it again when the mode changes.
const sources = new WeakMap<Element, string>()
// The width each gantt was drawn for, to draw it again when its box changes
// (DEV-2573). 0: drawn while hidden, its dates not measured.
const ganttWidths = new WeakMap<Element, number>()
let nextId = 0

/**
 * Draw the ```mermaid blocks under `root` as diagrams, and redraw diagrams
 * drawn in another mode and gantts drawn for another width. A block Mermaid can't parse stays code, with its
 * error below. Loads Mermaid only when there is something to draw; when that
 * load, or of a diagram type's code, fails, leaves the blocks as they were and
 * rejects.
 */
export async function renderMermaidBlocks(
    root: ParentNode,
    mode: ColorMode,
    load: () => Promise<MermaidApi> = loadMermaid,
): Promise<void> {
    const blocks = [...root.querySelectorAll<HTMLElement>(MERMAID_BLOCK_SELECTOR)]
        .map((code) => code.parentElement)
        // Skip blocks already failed, or being drawn by an earlier call.
        .filter((pre): pre is HTMLElement => pre !== null && pre.dataset.mermaid === undefined)
    const stale = [...root.querySelectorAll<HTMLElement>(`.${DIAGRAM_CLASS}`)].filter(
        (diagram) => (diagram.dataset.mode !== mode || ganttOutgrown(diagram)) && diagram.dataset.mermaid === undefined,
    )
    if (!blocks.length && !stale.length) return
    const elements = [...blocks, ...stale]
    for (const element of elements) element.dataset.mermaid = 'drawing'

    let mermaid: MermaidApi
    try {
        mermaid = await load()
    } catch (error) {
        // Mermaid didn't download: leave the blocks as they were, to draw on a retry.
        for (const element of elements) delete element.dataset.mermaid
        throw error
    }
    // Strict: labels are text, no scripts or click handlers.
    const config = {
        startOnLoad: false,
        securityLevel: 'strict',
        theme: mode === 'dark' ? 'dark' : 'default',
        themeVariables: CRITICAL_BAR[mode],
    }

    let downloadFailure: Error | null = null
    for (const element of elements) {
        const source = sources.get(element) ?? element.textContent
        const id = `lotar-mermaid-${++nextId}`
        try {
            const { svg, width } = await inTurn(async () => {
                const width = ganttWidth(element)
                mermaid.initialize({
                    ...config,
                    gantt: { useWidth: width || GANTT_MIN_WIDTH, useMaxWidth: false },
                })
                // Parsing downloads the diagram type's code: its failure stays here too.
                await loadWithInPlaceRecovery(() => mermaid.parse(source))
                const { svg } = await loadWithInPlaceRecovery(() => mermaid.render(id, source))
                return { svg, width }
            })
            const diagram = document.createElement('div')
            diagram.className = DIAGRAM_CLASS
            diagram.dataset.mode = mode
            diagram.dataset.testid = 'markdown-mermaid'
            // Mermaid escapes labels and checks links under securityLevel strict.
            diagram.innerHTML = svg
            sources.set(diagram, source)
            element.replaceWith(diagram)
            resizeObserver?.unobserve(element)
            if (diagram.querySelector(GANTT_SELECTOR)) {
                thinGanttDates(diagram)
                ganttWidths.set(diagram, width)
                resizeObserver?.observe(diagram)
            }
        } catch (error) {
            // A diagram that drew before keeps its old colors. A block whose
            // diagram type didn't download (Mermaid loads it while parsing)
            // stays code, to draw on a retry.
            const download = isDownloadError(error)
            if (element.tagName !== 'PRE' || download) {
                if (download && element.tagName === 'PRE') downloadFailure ??= error
                delete element.dataset.mermaid
                continue
            }
            element.dataset.mermaid = 'error'
            const message = document.createElement('p')
            message.className = ERROR_CLASS
            message.dataset.testid = 'markdown-mermaid-error'
            message.textContent = `Diagram not drawn: ${errorMessage(error)}`
            element.after(message)
        }
    }
    // Left as code, to draw on a retry (MarkdownContent.vue).
    if (downloadFailure !== null) throw downloadFailure
}

// Mermaid's settings are global: a description and a comment drawn at the same
// time would get each other's width and colors.
let lastTurn: Promise<unknown> = Promise.resolve()
function inTurn<T>(draw: () => Promise<T>): Promise<T> {
    const turn = lastTurn.then(draw)
    lastTurn = turn.catch(() => {})
    return turn
}

/** The width to draw a gantt at in `element`'s place; 0 while that is hidden. */
function ganttWidth(element: Element): number {
    // Not clientWidth: it leaves out a code block's border, which the diagram
    // doesn't have, and rounds up, which makes the box scroll. While the panel
    // slides in, 592 px can measure as 591.99.
    const box = Math.floor(element.getBoundingClientRect().width + 0.1)
    return box && Math.max(box, GANTT_MIN_WIDTH)
}

/** The diagram is a gantt whose box has another width than it was drawn for. */
function ganttOutgrown(diagram: Element): boolean {
    const drawn = ganttWidths.get(diagram)
    const width = ganttWidth(diagram)
    return drawn !== undefined && width !== 0 && width !== drawn
}

/** Mermaid labels every tick of a gantt's axis, also where the dates overlap: remove those that don't fit. */
function thinGanttDates(diagram: HTMLElement): void {
    // By the label's height on the chart: dates can show above and below it.
    const ends = new Map<string | null, number>()
    for (const date of diagram.querySelectorAll(`${GANTT_SELECTOR} .tick text`)) {
        const { left, right, width } = date.getBoundingClientRect()
        // Not laid out: nothing to measure.
        if (!width) return
        const axis = date.getAttribute('y')
        if (left < (ends.get(axis) ?? -Infinity) + GANTT_DATE_GAP) date.remove()
        else ends.set(axis, right)
    }
}

/** A chunk download failed, in Chromium, Firefox or Safari, or Vite's CSS preload. */
function isDownloadError(error: unknown): error is Error {
    return (
        error instanceof Error &&
        /dynamically imported module|Importing a module script failed|Unable to preload CSS/i.test(error.message)
    )
}

function errorMessage(error: unknown): string {
    const text = errorText(error)
    return text.trim() || 'Mermaid could not read it'
}

/** The page's light/dark mode: utils/theme.ts sets `data-mode` on <html>. */
function pageMode(): ColorMode {
    return document.documentElement.dataset.mode === 'dark' ? 'dark' : 'light'
}

// The draws running, by root, and the calls each has had.
const running = new Map<ParentNode, { requests: number }>()
let observer: MutationObserver | null = null

/** What to call `drawDiagrams` with to draw `diagram` again. */
const diagramRoot = (diagram: Element): ParentNode | null =>
    diagram.closest('.markdown-content') ?? diagram.parentElement

// Gantts whose box changed, drawn again together once it keeps its width, not
// at every step of a dragged window edge.
const resized = new Set<Element>()
let resizeTimer: ReturnType<typeof setTimeout> | undefined
const resizeObserver =
    typeof ResizeObserver === 'undefined'
        ? null
        : new ResizeObserver((entries) => {
              for (const { target } of entries) if (ganttOutgrown(target)) resized.add(target)
              if (!resized.size) return
              clearTimeout(resizeTimer)
              resizeTimer = setTimeout(() => {
                  const roots = new Set([...resized].filter(ganttOutgrown).map(diagramRoot))
                  resized.clear()
                  // Mermaid is loaded already; a gantt that fails to draw stays as it was.
                  for (const root of roots) if (root) drawDiagrams(root).catch(() => {})
              }, RESIZE_SETTLE_MS)
          })

/**
 * Draw the ```mermaid blocks under `root` in the page's mode, and keep them
 * in the page's mode. A call while a draw runs for `root` draws again after
 * it, in the mode the page has then.
 */
export async function drawDiagrams(root: ParentNode, load: () => Promise<MermaidApi> = loadMermaid): Promise<void> {
    if (!observer) {
        // On a mode change, draw again where a draw runs or a diagram shows.
        observer = new MutationObserver(() => {
            const drawn = [...document.querySelectorAll(`.${DIAGRAM_CLASS}`)].map(diagramRoot)
            for (const known of new Set([...running.keys(), ...drawn])) {
                // A failed load shows where the draw started (MarkdownContent.vue).
                if (known) drawDiagrams(known, load).catch(() => {})
            }
        })
        observer.observe(document.documentElement, { attributes: true, attributeFilter: ['data-mode'] })
    }

    const current = running.get(root)
    if (current) {
        current.requests += 1
        return
    }
    const state = { requests: 1 }
    running.set(root, state)
    try {
        for (let done = 0; done < state.requests;) {
            done = state.requests
            await renderMermaidBlocks(root, pageMode(), load)
        }
    } finally {
        running.delete(root)
    }
}
