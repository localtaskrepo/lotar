import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter } from 'vue-router'
import FileViewer from '../components/FileViewer.vue'
import MarkdownContent from '../components/MarkdownContent.vue'

// DEV-2465: a link that names a heading opens its file, from ticket text
// (descriptions and comments render the same component) and from a markdown
// file shown in the viewer.

const files: Record<string, string> = {
    'docs/guide.md': '# Guide\n\n[set it up](setup.md#install)',
    'docs/setup.md': '# Setup\n\n## Install',
}

afterEach(() => vi.unstubAllGlobals())

it('opens the file of a link that names a heading', async () => {
    const lookups: string[][] = []
    vi.stubGlobal(
        'fetch',
        vi.fn(async (input: string, init?: { body?: string }) => {
            const url = new URL(input, 'http://localhost')
            if (url.pathname === '/api/files/resolve') {
                const { base, references } = JSON.parse(init?.body ?? '') as { base?: string; references: string[] }
                lookups.push(references)
                const items = references
                    .map((reference) => ({ reference, path: base ? `${base}/${reference}` : reference }))
                    .filter(({ path }) => path in files)
                return Response.json({ data: { items } })
            }
            if (url.pathname === '/api/files/content') {
                return new Response(files[url.searchParams.get('path') ?? ''], {
                    headers: { 'Content-Type': 'text/plain; charset=utf-8' },
                })
            }
            return Response.json({ data: {} })
        }),
    )
    const router = createRouter({
        history: createMemoryHistory(),
        routes: [{ path: '/', component: { template: '<div />' } }],
    })
    await router.push('/')
    const global = { plugins: [router] }
    const text = mount(MarkdownContent, { global, props: { source: '[the guide](docs/guide.md#start)' } })
    const viewer = mount(FileViewer, { global })

    await vi.waitFor(() => expect(text.find('a.file-ref').exists()).toBe(true))
    // The whole name and the name without its heading go in one request.
    expect(lookups).toEqual([['docs/guide.md#start', 'docs/guide.md']])
    await text.find('a.file-ref').trigger('click')
    await flushPromises()
    expect(router.currentRoute.value.query.file).toBe('docs/guide.md')

    const link = await vi.waitFor(() => {
        const found = document.querySelector<HTMLElement>('[role="dialog"] a.file-ref')
        if (!found) throw new Error('the viewer shows no file link')
        return found
    })
    link.click()
    await flushPromises()
    expect(router.currentRoute.value.query.file).toBe('docs/setup.md')

    text.unmount()
    viewer.unmount()
})
