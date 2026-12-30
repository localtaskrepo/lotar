import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter, type Router } from 'vue-router'
import FileViewer from '../components/FileViewer.vue'

// DEV-2357: Shift-click on a line number moves one end of the range; the line
// clicked before it stays the other end.

const TEXT = Array.from({ length: 40 }, (_, index) => `line ${index + 1}`).join('\n')

let router: Router
let wrapper: VueWrapper

async function openViewer(query: Record<string, string>) {
    router = createRouter({
        history: createMemoryHistory(),
        routes: [{ path: '/', component: { template: '<div />' } }],
    })
    await router.push({ path: '/', query })
    wrapper = mount(FileViewer, { global: { plugins: [router] } })
    await linesShown()
}

async function linesShown() {
    await flushPromises()
    await vi.waitFor(() => expect(document.querySelector('[data-line="40"]')).not.toBeNull())
}

async function navigate(query: Record<string, string>) {
    await router.push({ path: '/', query })
    await linesShown()
}

async function click(line: number, options: MouseEventInit = {}) {
    const number = document.querySelector(`[data-line="${line}"] .file-viewer__number`)
    if (!number) throw new Error(`line ${line} is not shown`)
    number.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ...options }))
    await flushPromises()
    return router.currentRoute.value.query.file
}

const shiftClick = (line: number) => click(line, { shiftKey: true })

describe('FileViewer line selection', () => {
    beforeEach(() => {
        vi.stubGlobal(
            'fetch',
            vi.fn(async () => new Response(TEXT, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } })),
        )
    })

    afterEach(() => {
        wrapper.unmount()
        vi.unstubAllGlobals()
    })

    it('extends, shortens and flips the range around the line it started from', async () => {
        await openViewer({ file: 'a.txt:10' })
        expect(await shiftClick(20)).toBe('a.txt:10-20')
        expect(await shiftClick(15)).toBe('a.txt:10-15')
        expect(await shiftClick(5)).toBe('a.txt:5-10')
        expect(await shiftClick(12)).toBe('a.txt:10-12')
    })

    it('keeps the first line of a range opened from a link', async () => {
        await openViewer({ file: 'a.txt:10-20' })
        expect(await shiftClick(15)).toBe('a.txt:10-15')
        expect(await shiftClick(5)).toBe('a.txt:5-10')
        expect(await shiftClick(8)).toBe('a.txt:8-10')
    })

    it('selects one line on a plain click and ranges from there', async () => {
        await openViewer({ file: 'a.txt:10-20' })
        expect(await click(15)).toBe('a.txt:15')
        expect(await shiftClick(12)).toBe('a.txt:12-15')
        expect(await shiftClick(18)).toBe('a.txt:15-18')
    })

    it('leaves one line on a Shift-click on the fixed line', async () => {
        await openViewer({ file: 'a.txt:10' })
        await shiftClick(5)
        expect(await shiftClick(10)).toBe('a.txt:10')
        expect(await shiftClick(12)).toBe('a.txt:10-12')
    })

    it('starts a range at the first Shift-click when no line is selected', async () => {
        await openViewer({ file: 'a.txt' })
        expect(await shiftClick(7)).toBe('a.txt:7')
        expect(await shiftClick(3)).toBe('a.txt:3-7')
    })

    it.each([
        ['another file', { file: 'b.txt:5-20' }],
        ['the same path in another project', { file: 'a.txt:5-20', fileProject: 'SECOND' }],
        ['another range in the same file', { file: 'a.txt:5-25' }],
    ])('forgets the earlier click after opening %s', async (_name, query) => {
        await openViewer({ file: 'a.txt' })
        await click(20)
        await navigate(query)
        expect(await shiftClick(8)).toBe(`${query.file.split(':')[0]}:5-8`)
    })
})
