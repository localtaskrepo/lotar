import { afterEach, describe, expect, it, vi } from 'vitest'
import { installStaleChunkReload } from '../utils/chunkLoad'
import { renderMarkdownToHtml } from '../utils/markdown'
import { drawDiagrams, renderMermaidBlocks, type MermaidApi } from '../utils/mermaid'

function rendered(source: string) {
    const root = document.createElement('div')
    root.innerHTML = renderMarkdownToHtml(source)
    return root
}

function fakeMermaid() {
    return {
        initialize: vi.fn<MermaidApi['initialize']>(),
        parse: vi.fn<MermaidApi['parse']>(async (text) => {
            if (text.includes('-->>>')) throw new Error('Parse error on line 2')
            return {}
        }),
        render: vi.fn<MermaidApi['render']>(async (_id, text) => ({ svg: `<svg data-source="${text.length}"></svg>` })),
    }
}

/** Gives the block or diagram under `root` a width; 0 is hidden. */
function setWidth(root: Element, width: number) {
    root.querySelector('pre, .markdown-mermaid')!.getBoundingClientRect = () => new DOMRect(0, 0, width, 100)
}

/** The width Mermaid is set to draw a gantt at. */
function drawnAt(mermaid: ReturnType<typeof fakeMermaid>): number | undefined {
    const config = mermaid.initialize.mock.lastCall?.[0] as { gantt: { useWidth: number } } | undefined
    return config?.gantt.useWidth
}

describe('renderMermaidBlocks', () => {
    it('does not load Mermaid for text without a diagram', async () => {
        const root = rendered('Plain text\n\n```ts\nconst x = 1\n```')
        const load = vi.fn(async () => fakeMermaid())
        await renderMermaidBlocks(root, 'light', load)
        expect(load).not.toHaveBeenCalled()
    })

    it('draws a block in strict mode and redraws it when the mode changes', async () => {
        const root = rendered('Flow:\n\n```mermaid\nflowchart LR\n  A --> B\n```')
        const mermaid = fakeMermaid()
        const load = vi.fn(async () => mermaid)

        await renderMermaidBlocks(root, 'light', load)
        expect(mermaid.initialize).toHaveBeenCalledWith(
            expect.objectContaining({ securityLevel: 'strict', theme: 'default' }),
        )
        expect(root.querySelector('pre')).toBeNull()
        const diagram = root.querySelector<HTMLElement>('.markdown-mermaid')
        expect(diagram?.dataset.mode).toBe('light')
        expect(diagram?.querySelector('svg')).not.toBeNull()

        // Same mode: nothing to do.
        await renderMermaidBlocks(root, 'light', load)
        expect(mermaid.render).toHaveBeenCalledTimes(1)

        await renderMermaidBlocks(root, 'dark', load)
        expect(mermaid.initialize).toHaveBeenLastCalledWith(expect.objectContaining({ theme: 'dark' }))
        expect(mermaid.render).toHaveBeenLastCalledWith(expect.any(String), 'flowchart LR\n  A --> B\n')
        expect(root.querySelector<HTMLElement>('.markdown-mermaid')?.dataset.mode).toBe('dark')
    })

    it('draws a gantt at the width of its box, and no narrower than it stays readable', async () => {
        for (const [box, drawn] of [
            [900, 900],
            [336, 560],
        ]) {
            const root = rendered('```mermaid\ngantt\n  Release :b, 2027-01-06, 5d\n```')
            setWidth(root, box!)
            const mermaid = fakeMermaid()
            await renderMermaidBlocks(root, 'light', async () => mermaid)
            expect(mermaid.initialize).toHaveBeenLastCalledWith(
                expect.objectContaining({ gantt: { useWidth: drawn, useMaxWidth: false } }),
            )
        }
    })

    it('draws a gantt again when its box has another width, but not while it is hidden', async () => {
        const root = rendered('```mermaid\ngantt\n  Release :b, 2027-01-06, 5d\n```')
        const mermaid = fakeMermaid()
        mermaid.render.mockResolvedValue({ svg: '<svg aria-roledescription="gantt"></svg>' })
        const widths: unknown[] = []
        const draw = async (width: number) => {
            setWidth(root, width)
            await renderMermaidBlocks(root, 'light', async () => mermaid)
            widths.push(drawnAt(mermaid))
        }

        // Drawn while hidden: again once it shows, also at the same width.
        await draw(0)
        await draw(336.5)
        expect(mermaid.render).toHaveBeenCalledTimes(2)
        // Still narrower than it stays readable, then hidden: nothing to do.
        await draw(400)
        await draw(0)
        expect(mermaid.render).toHaveBeenCalledTimes(2)
        await draw(838.7)
        await draw(586)
        expect(mermaid.render).toHaveBeenCalledTimes(4)
        expect(widths).toEqual([560, 560, 560, 560, 838, 586])
    })

    it('draws two texts at the same time each at its own width', async () => {
        const mermaid = fakeMermaid()
        // As Mermaid: it draws with the settings of that moment.
        mermaid.render.mockImplementation(async () => ({ svg: `<svg width="${drawnAt(mermaid)}"></svg>` }))
        const roots = [586, 838].map((width) => {
            const root = rendered('```mermaid\ngantt\n  Release :b, 2027-01-06, 5d\n```')
            setWidth(root, width)
            return root
        })
        await Promise.all(roots.map((root) => renderMermaidBlocks(root, 'light', async () => mermaid)))
        expect(roots.map((root) => root.querySelector('svg')?.getAttribute('width'))).toEqual(['586', '838'])
    })

    it('keeps an invalid block as code with its error', async () => {
        const root = rendered('```mermaid\nsequenceDiagram\n  A -->>> B: hi\n```')
        const mermaid = fakeMermaid()

        await renderMermaidBlocks(root, 'light', async () => mermaid)
        expect(root.querySelector('pre > code.language-mermaid')?.textContent).toContain('A -->>> B')
        expect(root.querySelector('.markdown-mermaid__error')?.textContent).toBe(
            'Diagram not drawn: Parse error on line 2',
        )
        expect(mermaid.render).not.toHaveBeenCalled()

        // Not tried again, and the error is not repeated.
        await renderMermaidBlocks(root, 'dark', async () => mermaid)
        expect(root.querySelectorAll('.markdown-mermaid__error')).toHaveLength(1)
    })

    it('keeps the blocks as code and draws them on a retry when Mermaid fails to load', async () => {
        const root = rendered('```mermaid\nflowchart LR\n  A --> B\n```')
        const failed = new Error('Failed to fetch dynamically imported module')

        await expect(renderMermaidBlocks(root, 'light', async () => Promise.reject(failed))).rejects.toBe(failed)
        const pre = root.querySelector<HTMLElement>('pre')
        expect(pre?.dataset.mermaid).toBeUndefined()
        expect(root.querySelector('.markdown-mermaid__error')).toBeNull()

        await renderMermaidBlocks(root, 'light', async () => fakeMermaid())
        expect(root.querySelector('.markdown-mermaid')).not.toBeNull()
    })

    it('keeps a block as code without an error when its diagram type fails to download', async () => {
        const root = rendered('```mermaid\nflowchart LR\n  A --> B\n```\n\n```mermaid\nflowchart LR\n  A -->>> B\n```')
        const failed = new TypeError('Failed to fetch dynamically imported module: /assets/diagram-flowchart-x.js')
        const mermaid = fakeMermaid()
        mermaid.parse.mockRejectedValueOnce(failed)

        await expect(renderMermaidBlocks(root, 'light', async () => mermaid)).rejects.toBe(failed)
        const [first] = root.querySelectorAll<HTMLElement>('pre')
        expect(first?.dataset.mermaid).toBeUndefined()
        // The invalid block still gets its own error.
        expect(root.querySelectorAll('.markdown-mermaid__error')).toHaveLength(1)

        await renderMermaidBlocks(root, 'light', async () => fakeMermaid())
        expect(root.querySelectorAll('.markdown-mermaid')).toHaveLength(1)
        expect(root.querySelectorAll('.markdown-mermaid__error')).toHaveLength(1)
    })

    it('keeps a failed diagram-type download out of the stale-chunk reload', async () => {
        const listeners: EventListener[] = []
        const add = window.addEventListener.bind(window)
        vi.spyOn(window, 'addEventListener').mockImplementation((type, listener, options) => {
            if (type === 'vite:preloadError') listeners.push(listener as EventListener)
            add(type, listener, options)
        })
        const reload = vi.fn<() => void>()
        installStaleChunkReload(reload)
        try {
            const root = rendered('```mermaid\nflowchart LR\n  A --> B\n```')
            const failed = new TypeError('Failed to fetch dynamically imported module: /assets/diagram-flowchart-x.js')
            // Mermaid 13 rejects with its own error around the load's (DEV-2565).
            const wrapped = Object.assign(new Error(failed.message), { cause: failed })
            const mermaid = fakeMermaid()
            // As Vite's preload helper inside Mermaid: the event first, then the load rejects.
            mermaid.parse.mockImplementationOnce(() => {
                window.dispatchEvent(Object.assign(new Event('vite:preloadError'), { payload: failed }))
                return Promise.reject(wrapped)
            })

            await expect(renderMermaidBlocks(root, 'light', async () => mermaid)).rejects.toBe(wrapped)
            await new Promise((resolve) => setTimeout(resolve, 10))
            expect(reload).not.toHaveBeenCalled()
        } finally {
            for (const listener of listeners) window.removeEventListener('vite:preloadError', listener)
            vi.restoreAllMocks()
        }
    })

    it('draws a block once when two calls overlap', async () => {
        const root = rendered('```mermaid\nflowchart LR\n  A -->>> B\n```')
        const mermaid = fakeMermaid()

        await Promise.all([
            renderMermaidBlocks(root, 'light', async () => mermaid),
            renderMermaidBlocks(root, 'dark', async () => mermaid),
        ])
        expect(mermaid.parse).toHaveBeenCalledTimes(1)
        expect(root.querySelectorAll('.markdown-mermaid__error')).toHaveLength(1)
    })
})

describe('drawDiagrams', () => {
    afterEach(() => {
        delete document.documentElement.dataset.mode
    })

    it('draws in the mode the page switched to while Mermaid loaded', async () => {
        document.documentElement.dataset.mode = 'light'
        const root = rendered('```mermaid\nflowchart LR\n  A --> B\n```')
        const mermaid = fakeMermaid()
        let finishLoading = () => {}
        const loaded = new Promise<void>((resolve) => {
            finishLoading = resolve
        })
        const load = vi.fn(async () => {
            await loaded
            return mermaid
        })

        const drawing = drawDiagrams(root, load)
        document.documentElement.dataset.mode = 'dark'
        // The mode observer runs as a microtask.
        await Promise.resolve()
        finishLoading()
        await drawing

        expect(mermaid.initialize).toHaveBeenLastCalledWith(expect.objectContaining({ theme: 'dark' }))
        expect(root.querySelector<HTMLElement>('.markdown-mermaid')?.dataset.mode).toBe('dark')
    })
})
