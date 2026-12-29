import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Component } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import AutomationView from '../pages/AutomationView.vue'
import ConfigView from '../pages/ConfigView.vue'
import ScanView from '../pages/ScanView.vue'

// DEV-1580: on a hub, a page without a project acts on the server's own folder only, and says so.

vi.mock('../api/client', () => ({
    api: {
        branding: vi.fn(),
        inspectAutomation: vi.fn(),
        inspectConfig: vi.fn(),
        listProjects: vi.fn(),
        referenceSnippet: vi.fn(),
        scanRun: vi.fn(),
    },
}))

vi.mock('../components/AutomationRulesEditor.vue', () => ({
    default: { name: 'AutomationRulesEditor', props: ['modelValue'], template: '<div />' },
}))

import { api } from '../api/client'
import { applyBranding } from '../composables/useBranding'
import { forgetRecentProjects } from '../composables/useProjects'

const HUB = { repository: 'main-repo', hub: true }
const SINGLE = { repository: 'main-repo' }
let unmount: (() => void) | undefined

async function mountPage(page: Component, branding: typeof HUB | typeof SINGLE) {
    applyBranding(branding)
    const router = createRouter({ history: createMemoryHistory(), routes: [{ path: '/', component: page }] })
    await router.push('/')
    await router.isReady()
    const wrapper = mount({ template: '<RouterView />' }, { global: { plugins: [router] } })
    unmount = () => wrapper.unmount()
    await flushPromises()
    return wrapper
}

type Page = Awaited<ReturnType<typeof mountPage>>
const note = (wrapper: Page) => wrapper.find('[data-testid="hub-scope-note"]')
const button = (wrapper: Page, label: string) => wrapper.findAll('button').find((entry) => entry.text() === label)!
const scanProject = (wrapper: Page) => wrapper.get('[data-testid="scan-settings"] select')

beforeEach(() => {
    vi.clearAllMocks()
    forgetRecentProjects()
    vi.mocked(api.listProjects).mockResolvedValue({
        projects: [
            { prefix: 'APP', name: 'App' },
            { prefix: 'WEB', name: 'Web' },
        ],
        total: 2,
        limit: 500,
        offset: 0,
    })
    vi.mocked(api.inspectConfig).mockResolvedValue(null as any)
    vi.mocked(api.inspectAutomation).mockResolvedValue({
        source: 'global',
        scope_yaml: '',
        effective_yaml: '',
    } as any)
    vi.mocked(api.scanRun).mockResolvedValue({
        status: 'ok',
        dry_run: true,
        summary: { created: 1, updated: 0, skipped: 0, failed: 0 },
        warnings: [],
        info: [],
        entries: [
            {
                status: 'created',
                action: 'create',
                file: 'src/lib.rs',
                line: 12,
                comment: 1,
                title: 'Add feature',
                annotation: 'TODO: Add feature',
                code_reference: 'src/lib.rs#12',
            },
        ],
    })
})

afterEach(() => {
    unmount?.()
    unmount = undefined
    applyBranding({})
})

describe.each([
    ['Config', ConfigView, 'settings'],
    ['Automation', AutomationView, 'rules'],
] as const)('%s on a hub', (_name, page, subject) => {
    it('names the folder its global scope belongs to, until a project is picked', async () => {
        const wrapper = await mountPage(page, HUB)
        expect(note(wrapper).text()).toContain(`the hub's own global ${subject}, from the folder main-repo`)
        expect(note(wrapper).text()).toContain('Pick a project')

        await wrapper.get('select[aria-label="Project scope"]').setValue('APP')
        await flushPromises()
        expect(note(wrapper).exists()).toBe(false)
    })

    it('says nothing on a single-folder server', async () => {
        expect(note(await mountPage(page, SINGLE)).exists()).toBe(false)
    })
})

describe('Scan on a hub', () => {
    it('asks for a project before it scans, then scans and previews in that project', async () => {
        const wrapper = await mountPage(ScanView, HUB)
        expect(wrapper.find('[data-testid="scan-needs-project"]').exists()).toBe(true)
        expect(scanProject(wrapper).get('option').text()).toBe('Global (main-repo)')
        expect(button(wrapper, 'Dry run').attributes('disabled')).toBeDefined()
        expect(button(wrapper, 'Run').attributes('disabled')).toBeDefined()

        await scanProject(wrapper).setValue('APP')
        await flushPromises()
        expect(wrapper.find('[data-testid="scan-needs-project"]').exists()).toBe(false)
        await button(wrapper, 'Dry run').trigger('click')
        await flushPromises()
        expect(api.scanRun).toHaveBeenCalledWith(expect.objectContaining({ project: 'APP' }))

        await wrapper.get('button[aria-label="Preview code"]').trigger('click')
        expect(api.referenceSnippet).toHaveBeenCalledWith('src/lib.rs#12', { before: 4, after: 4 }, 'APP')
    })

    it("drops one project's findings when another is picked, so Apply can't write in the wrong repository", async () => {
        const wrapper = await mountPage(ScanView, HUB)
        await scanProject(wrapper).setValue('APP')
        await flushPromises()
        await button(wrapper, 'Dry run').trigger('click')
        await flushPromises()
        expect(wrapper.text()).toContain('src/lib.rs:12')

        await scanProject(wrapper).setValue('WEB')
        await flushPromises()
        expect(wrapper.text()).not.toContain('src/lib.rs:12')
    })

    it('scans without a project on a single-folder server, as before', async () => {
        const wrapper = await mountPage(ScanView, SINGLE)
        expect(wrapper.find('[data-testid="scan-needs-project"]').exists()).toBe(false)
        expect(scanProject(wrapper).get('option').text()).toBe('Global')
        await button(wrapper, 'Dry run').trigger('click')
        await flushPromises()
        expect(api.scanRun).toHaveBeenCalledWith(expect.objectContaining({ project: undefined }))
        expect(wrapper.text()).toContain('src/lib.rs:12')
    })
})
