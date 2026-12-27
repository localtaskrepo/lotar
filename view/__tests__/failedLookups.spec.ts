import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'

// DEV-2122: a request that failed, such as while the server restarts, is sent
// again the next time its answer is needed, without a page reload.

const mocks = vi.hoisted(() => ({ resolveFiles: vi.fn(), listProjects: vi.fn() }))

vi.mock('../api/client', () => ({
    api: {
        resolveFiles: mocks.resolveFiles,
        listProjects: mocks.listProjects,
        fileContentUrl: (path: string) => `/api/files/content?path=${path}`,
        showConfig: vi.fn(async () => ({})),
    },
}))

const unreachable = () => Promise.reject(new Error('Failed to fetch'))
const projectList = async () => ({
    projects: [{ prefix: 'APP', name: 'Platform' }],
    total: 1,
    limit: 500,
    offset: 0,
})

/** Fresh modules per test: lookups and the project list are kept for the whole page. */
async function page() {
    const { default: MarkdownContent } = await import('../components/MarkdownContent.vue')
    const show = async (source: string) => {
        const wrapper = mount(MarkdownContent, { props: { source } })
        await settle()
        return wrapper
    }
    return { show }
}

// Lookups wait for a timer before they are sent.
async function settle() {
    for (let round = 0; round < 5; round += 1) {
        await new Promise((resolve) => setTimeout(resolve, 0))
        await flushPromises()
    }
}

beforeEach(() => {
    vi.resetModules()
    mocks.resolveFiles.mockReset().mockImplementation(async ({ references }: { references: string[] }) => ({
        items: references
            .filter((reference) => !reference.includes('missing'))
            .map((reference) => ({ reference, path: `docs/${reference}` })),
    }))
    mocks.listProjects.mockReset().mockImplementation(projectList)
})

describe('file names after a failed lookup', () => {
    it('links the name once its text is shown again, also where it was already shown', async () => {
        const { show } = await page()
        mocks.resolveFiles.mockImplementationOnce(unreachable)
        const first = await show('See `guide.md` and ![flow](flow.png)')
        expect(first.find('a.file-ref').exists()).toBe(false)

        const again = await show('See `guide.md` and ![flow](flow.png)')
        for (const wrapper of [again, first]) {
            expect(wrapper.find('a.file-ref').attributes('data-file-ref')).toBe('docs/guide.md')
            expect(wrapper.find('img').attributes('src')).toBe('/api/files/content?path=docs/flow.png')
        }
        expect(mocks.resolveFiles).toHaveBeenCalledTimes(2)
    })

    it('looks the name up again when the same block shows another text that names it', async () => {
        const { show } = await page()
        mocks.resolveFiles.mockImplementationOnce(unreachable)
        const wrapper = await show('See `guide.md`')
        await wrapper.setProps({ source: 'Read `guide.md` first' })
        await settle()
        expect(wrapper.find('a.file-ref').exists()).toBe(true)
    })

    it('does not ask again for a name the server answered as no file', async () => {
        const { show } = await page()
        await show('See `missing.md`')
        const again = await show('See `missing.md`')
        expect(again.find('a.file-ref').exists()).toBe(false)
        expect(mocks.resolveFiles).toHaveBeenCalledTimes(1)
    })
})

describe('project names after a failed load', () => {
    it('loads the list for the next component, and names appear in the ones already shown', async () => {
        const { show } = await page()
        const { useProjectNames } = await import('../composables/useProjectNames')
        mocks.listProjects.mockImplementationOnce(unreachable)
        const { projectName } = useProjectNames()
        await settle()
        expect(projectName('APP')).toBe('APP')

        const first = await show('Needs APP-1')
        expect(projectName('APP')).toBe('Platform')
        expect(first.find('a.task-ref').text()).toBe('APP-1')
        expect(mocks.listProjects).toHaveBeenCalledTimes(2)

        await show('Needs APP-2')
        expect(mocks.listProjects).toHaveBeenCalledTimes(2)
    })

    it('links ticket IDs in a text shown before the list loaded', async () => {
        const { show } = await page()
        mocks.listProjects.mockImplementationOnce(unreachable)
        const first = await show('Needs APP-1')
        expect(first.find('a.task-ref').exists()).toBe(false)
        await show('Other text')
        expect(first.find('a.task-ref').exists()).toBe(true)
    })
})

describe('while the server stays unreachable', () => {
    it('sends one request of each kind per showing, none for a failed answer or a re-render', async () => {
        const { show } = await page()
        mocks.resolveFiles.mockImplementation(unreachable)
        mocks.listProjects.mockImplementation(unreachable)

        const first = await show('See `guide.md` for APP-1')
        expect(mocks.resolveFiles).toHaveBeenCalledTimes(1)
        expect(mocks.listProjects).toHaveBeenCalledTimes(1)

        // Renders the same text anew.
        await first.setProps({ taskReferences: false })
        await settle()
        expect(mocks.resolveFiles).toHaveBeenCalledTimes(1)
        expect(mocks.listProjects).toHaveBeenCalledTimes(1)

        await show('See `guide.md` for APP-1')
        expect(mocks.resolveFiles).toHaveBeenCalledTimes(2)
        expect(mocks.listProjects).toHaveBeenCalledTimes(2)
    })
})
