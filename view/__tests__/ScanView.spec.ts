import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter } from 'vue-router'
import type { ConfigInspectResult, GlobalConfigRaw, ResolvedConfigDTO } from '../api/types'
import ScanView from '../pages/ScanView.vue'

vi.mock('../api/client', () => ({
    api: {
        scanRun: vi.fn(),
        referenceSnippet: vi.fn(),
        listProjects: vi.fn(),
        inspectConfig: vi.fn(),
        setConfig: vi.fn(),
    },
}))

vi.mock('../components/UiModal.vue', () => ({
    default: {
        name: 'UiModal',
        props: ['open', 'ariaLabel', 'ariaLabelledby', 'ariaDescribedby', 'dismissible', 'initialFocus', 'size'],
        emits: ['close'],
        template: '<div v-if="open" class="ui-modal-stub"><slot /></div>',
    },
}))

import { api } from '../api/client'
import { forgetRecentProjects } from '../composables/useProjects'

const stubs = {
    UiInput: {
        template: '<input :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />',
        props: ['modelValue'],
        emits: ['update:modelValue'],
    },
    UiSelect: {
        template:
            '<select :value="modelValue" @change="$emit(\'update:modelValue\', $event.target.value)"><slot /></select>',
        props: ['modelValue'],
        emits: ['update:modelValue'],
    },
    UiButton: {
        template: '<button type="button" @click="$emit(\'click\')"><slot /></button>',
        emits: ['click'],
    },
    UiCard: { template: '<section><slot /></section>' },
    UiLoader: { template: '<div><slot /></div>' },
}

function baseResolvedConfig(): ResolvedConfigDTO {
    return {
        review_reviewers: [],
        server_port: 8080,
        default_project: 'TEST',
        attachments_dir: '@attachments',
        attachments_max_upload_mb: 10,
        sync_reports_dir: '@reports',
        sync_write_reports: true,
        default_assignee: null,
        default_reporter: null,
        default_tags: [],
        default_priority: 'Medium',
        default_status: 'Todo',
        issue_states: ['Todo', 'InProgress', 'Done'],
        issue_types: ['Feature', 'Bug'],
        issue_priorities: ['Low', 'Medium', 'High'],
        issue_done_states: null,
        effective_done_states: ['Done'],
        done_states_mode: 'inferred',
        task_calendar_day: '2026-10-02',
        tags: [],
        custom_fields: [],
        auto_set_reporter: true,
        auto_assign_on_status: true,
        auto_codeowners_assign: true,
        auto_tags_from_path: true,
        auto_branch_infer_type: true,
        auto_branch_infer_status: true,
        auto_branch_infer_priority: true,
        auto_identity: true,
        auto_identity_git: true,
        scan_signal_words: ['TODO'],
        scan_ticket_patterns: [],
        scan_enable_ticket_words: true,
        scan_enable_mentions: true,
        scan_strip_attributes: true,
        branch_type_aliases: {},
        branch_status_aliases: {},
        branch_priority_aliases: {},
        remotes: {},
    }
}

function baseGlobalRaw(): GlobalConfigRaw {
    return {
        server_port: 8080,
        default_project: 'TEST',
        attachments_dir: '@attachments',
        attachments_max_upload_mb: 10,
        sync_reports_dir: '@reports',
        sync_write_reports: true,
        issue_states: ['Todo', 'InProgress', 'Done'],
        issue_types: ['Feature', 'Bug'],
        issue_priorities: ['Low', 'Medium', 'High'],
        tags: [],
        default_assignee: null,
        default_reporter: null,
        default_tags: [],
        auto_set_reporter: true,
        auto_assign_on_status: true,
        auto_identity: true,
        auto_identity_git: true,
        auto_codeowners_assign: true,
        auto_tags_from_path: true,
        auto_branch_infer_type: true,
        auto_branch_infer_status: true,
        auto_branch_infer_priority: true,
        default_priority: 'Medium',
        default_status: 'Todo',
        custom_fields: [],
        scan_signal_words: ['TODO'],
        scan_ticket_patterns: [],
        scan_enable_ticket_words: true,
        scan_enable_mentions: true,
        scan_strip_attributes: true,
        branch_type_aliases: {},
        branch_status_aliases: {},
        branch_priority_aliases: {},
    }
}

function baseConfigInspect(): ConfigInspectResult {
    return {
        effective: baseResolvedConfig(),
        global_effective: baseResolvedConfig(),
        global_raw: baseGlobalRaw(),
        auth_profiles: {},
        project_raw: null,
        has_global_file: true,
        version: 'c1',
        project_exists: true,
        sources: {},
    }
}

describe('ScanView', () => {
    it('runs a dry scan and renders results', async () => {
        ;(api.listProjects as any).mockResolvedValue({
            projects: [{ prefix: 'TEST', name: 'Test' }],
            limit: 1,
            offset: 0,
            total: 1,
        })
        ;(api.inspectConfig as any).mockResolvedValue(baseConfigInspect())
        ;(api.scanRun as any).mockResolvedValue({
            status: 'ok',
            dry_run: true,
            project: 'TEST',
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

        const router = createRouter({
            history: createMemoryHistory(),
            routes: [{ path: '/scan', component: ScanView }],
        })
        await router.push('/scan')
        await router.isReady()

        const wrapper = mount(ScanView, { global: { plugins: [router], stubs } })
        await flushPromises()

        const dryRunButton = wrapper.findAll('button').find((btn) => btn.text() === 'Dry run')
        await dryRunButton?.trigger('click')
        await flushPromises()

        expect(api.scanRun).toHaveBeenCalled()
        expect(wrapper.text()).toContain('Add feature')
        expect(wrapper.text()).toContain('src/lib.rs:12')
    })
})

describe('ScanView run confirmation dialog', () => {
    const SKIP_KEY = 'scan-skip-run-confirm'

    beforeEach(() => {
        // Each test mounts with its own project list (DEV-1359 reuses a list loaded in the last 2 s).
        forgetRecentProjects()
        vi.clearAllMocks()
        localStorage.removeItem(SKIP_KEY)
        ;(api.listProjects as any).mockResolvedValue({ projects: [], limit: 0, offset: 0, total: 0 })
        ;(api.inspectConfig as any).mockResolvedValue(baseConfigInspect())
        ;(api.scanRun as any).mockResolvedValue({
            status: 'ok',
            dry_run: false,
            project: '',
            summary: { created: 0, updated: 0, skipped: 0, failed: 0 },
            warnings: [],
            info: [],
            entries: [],
        })
    })

    afterEach(() => vi.restoreAllMocks())

    async function mountScanView() {
        const router = createRouter({
            history: createMemoryHistory(),
            routes: [{ path: '/scan', component: ScanView }],
        })
        await router.push('/scan')
        await router.isReady()
        const wrapper = mount(ScanView, { global: { plugins: [router], stubs } })
        await flushPromises()
        return wrapper
    }

    function mainRunButton(wrapper: ReturnType<typeof mount>) {
        return wrapper.findAll('button').find((btn) => btn.text() === 'Run')
    }

    async function openRunConfirm(wrapper: ReturnType<typeof mount>) {
        await mainRunButton(wrapper)?.trigger('click')
        await flushPromises()
    }

    it('binds the dialog title through aria-labelledby and autofocuses Cancel', async () => {
        const wrapper = await mountScanView()
        await openRunConfirm(wrapper)

        const modal = wrapper.findComponent({ name: 'UiModal' })
        expect(modal.props('open')).toBe(true)

        const heading = wrapper.find('.scan-dialog h3')
        expect(heading.text()).toBe('Run scan?')
        expect(heading.attributes('id')).toBeTruthy()
        expect(modal.props('ariaLabelledby')).toBe(heading.attributes('id'))
        expect(modal.props('ariaDescribedby')).toBe(wrapper.find('.scan-dialog p').attributes('id'))

        const autofocus = wrapper.findAll('.scan-dialog [data-autofocus]')
        expect(autofocus.length).toBe(1)
        expect(autofocus[0]!.text()).toBe('Cancel')

        wrapper.unmount()
    })

    it('cancels safely without running the scan or persisting the skip flag', async () => {
        const wrapper = await mountScanView()
        await openRunConfirm(wrapper)

        const cancelButton = wrapper.findAll('.scan-dialog__actions button').find((btn) => btn.text() === 'Cancel')
        await cancelButton?.trigger('click')
        await flushPromises()

        expect(api.scanRun).not.toHaveBeenCalled()
        expect(localStorage.getItem(SKIP_KEY)).toBeNull()
        expect(wrapper.findComponent({ name: 'UiModal' }).props('open')).toBe(false)
        expect(wrapper.find('.scan-dialog').exists()).toBe(false)

        wrapper.unmount()
    })

    it('confirms the destructive run exactly once and persists the skip flag', async () => {
        ;(api.scanRun as any).mockResolvedValue({
            status: 'ok',
            dry_run: false,
            project: '',
            summary: { created: 0, updated: 0, skipped: 0, failed: 0 },
            warnings: [],
            info: [],
            entries: [],
        })
        const wrapper = await mountScanView()
        await openRunConfirm(wrapper)

        const checkbox = wrapper.find('.scan-dialog__checkbox input')
        await checkbox.setValue(true)

        const confirmButton = wrapper.findAll('.scan-dialog__actions button').find((btn) => btn.text() === 'Run')
        await confirmButton?.trigger('click')
        await confirmButton?.trigger('click')
        await flushPromises()

        expect(api.scanRun).toHaveBeenCalledTimes(1)
        expect(api.scanRun).toHaveBeenCalledWith(expect.objectContaining({ dry_run: false }))
        expect(localStorage.getItem(SKIP_KEY)).toBe('true')
        expect(wrapper.find('.scan-dialog').exists()).toBe(false)

        wrapper.unmount()
    })

    it('marks the dialog non-dismissible while a scan mutation is busy', async () => {
        ;(api.scanRun as any).mockImplementation(() => new Promise(() => {}))
        const wrapper = await mountScanView()
        await openRunConfirm(wrapper)

        const modal = wrapper.findComponent({ name: 'UiModal' })
        expect(modal.props('dismissible')).toBe(true)

        ;(wrapper.vm as any).loading = true
        await wrapper.vm.$nextTick()
        expect(modal.props('dismissible')).toBe(false)

        wrapper.unmount()
    })

    it('skips the confirmation dialog when the saved preference is set', async () => {
        localStorage.setItem(SKIP_KEY, 'true')
        ;(api.scanRun as any).mockResolvedValue({
            status: 'ok',
            dry_run: false,
            project: '',
            summary: { created: 0, updated: 0, skipped: 0, failed: 0 },
            warnings: [],
            info: [],
            entries: [],
        })
        const wrapper = await mountScanView()

        await mainRunButton(wrapper)?.trigger('click')
        await flushPromises()

        expect(wrapper.find('.scan-dialog').exists()).toBe(false)
        expect(api.scanRun).toHaveBeenCalledTimes(1)
        expect(api.scanRun).toHaveBeenCalledWith(expect.objectContaining({ dry_run: false }))

        wrapper.unmount()
    })

    for (const failure of ['getItem', 'storage getter'] as const) {
        it(`shows safe confirmation and runs once when ${failure} is denied`, async () => {
            const wrapper = await mountScanView()
            try {
                const denied = () => {
                    throw new DOMException('Storage unavailable', 'SecurityError')
                }
                if (failure === 'getItem') vi.spyOn(localStorage, 'getItem').mockImplementation(denied)
                else vi.spyOn(globalThis, 'localStorage', 'get').mockImplementation(denied)
                expect(() => (wrapper.vm as any).confirmRun()).not.toThrow()
                await flushPromises()
                expect(wrapper.find('.scan-dialog').exists()).toBe(true)
                expect(api.scanRun).not.toHaveBeenCalled()
                expect(() => (wrapper.vm as any).handleRunConfirm(false)).not.toThrow()
                ;(wrapper.vm as any).handleRunConfirm(false)
                await flushPromises()
                expect(api.scanRun).toHaveBeenCalledTimes(1)
                expect(api.scanRun).toHaveBeenCalledWith(expect.objectContaining({ dry_run: false }))
            } finally {
                wrapper.unmount()
            }
        })
    }

    it('keeps one approved scan submission when preference persistence exceeds quota', async () => {
        const wrapper = await mountScanView()
        try {
            await openRunConfirm(wrapper)
            vi.spyOn(localStorage, 'setItem').mockImplementation(() => {
                throw new DOMException('Quota exceeded', 'QuotaExceededError')
            })
            expect(() => (wrapper.vm as any).handleRunConfirm(true)).not.toThrow()
            ;(wrapper.vm as any).handleRunConfirm(true)
            await flushPromises()
            expect(api.scanRun).toHaveBeenCalledTimes(1)
            expect(wrapper.find('.scan-dialog').exists()).toBe(false)
            expect(localStorage.getItem(SKIP_KEY)).toBeNull()
        } finally {
            wrapper.unmount()
        }
    })

    it('preserves safe Cancel and one subsequent confirmation when all storage operations fail', async () => {
        const wrapper = await mountScanView()
        try {
            const denied = () => {
                throw new DOMException('Storage unavailable', 'SecurityError')
            }
            vi.spyOn(localStorage, 'getItem').mockImplementation(denied)
            vi.spyOn(localStorage, 'setItem').mockImplementation(denied)
            expect(() => (wrapper.vm as any).confirmRun()).not.toThrow()
            ;(wrapper.vm as any).cancelRunConfirm()
            expect(api.scanRun).not.toHaveBeenCalled()
            expect(() => (wrapper.vm as any).confirmRun()).not.toThrow()
            expect(() => (wrapper.vm as any).handleRunConfirm(true)).not.toThrow()
            ;(wrapper.vm as any).handleRunConfirm(true)
            await flushPromises()
            expect(api.scanRun).toHaveBeenCalledTimes(1)
        } finally {
            wrapper.unmount()
        }
    })
})

describe('ScanView settings while the page loads (DEV-2305)', () => {
    const lists: Record<string, () => Promise<unknown>> = {
        'is slow': () => new Promise(() => {}),
        fails: () => Promise.reject(new Error('down')),
    }

    for (const [state, list] of Object.entries(lists)) {
        it(`shows the loader until the settings are loaded when the project list ${state}`, async () => {
            forgetRecentProjects()
            vi.clearAllMocks()
            ;(api.listProjects as any).mockImplementation(list)
            let answer!: (config: ConfigInspectResult) => void
            ;(api.inspectConfig as any).mockReturnValue(new Promise((resolve) => (answer = resolve)))

            const wrapper = mount(ScanView, { global: { stubs } })
            const settings = () => wrapper.find('[data-testid="scan-settings"]')
            expect(settings().exists()).toBe(false)
            await flushPromises()
            expect(settings().exists()).toBe(false)
            expect(wrapper.find('.scan-loading').exists()).toBe(true)

            answer(baseConfigInspect())
            await flushPromises()
            expect(wrapper.find('.scan-loading').exists()).toBe(false)
            expect((wrapper.get('#scan-mentions').element as HTMLInputElement).checked).toBe(true)
            wrapper.unmount()
        })
    }
})

describe('ScanView scanner settings save (DEV-264)', () => {
    beforeEach(() => {
        // Each test mounts with its own project list (DEV-1359 reuses a list loaded in the last 2 s).
        forgetRecentProjects()
        vi.clearAllMocks()
        ;(api.listProjects as any).mockResolvedValue({
            projects: [{ prefix: 'DEMO', name: 'Demo' }],
            limit: 1,
            offset: 0,
            total: 1,
        })
        ;(api.setConfig as any).mockResolvedValue({ updated: true, warnings: [], info: [], errors: [], version: 'c2' })
    })

    function inspectWith(patch: Partial<ResolvedConfigDTO>): ConfigInspectResult {
        const base = baseConfigInspect()
        return { ...base, effective: { ...base.effective, ...patch } }
    }

    async function mountScanView() {
        const router = createRouter({
            history: createMemoryHistory(),
            routes: [{ path: '/scan', component: ScanView }],
        })
        await router.push('/scan')
        await router.isReady()
        const wrapper = mount(ScanView, { global: { plugins: [router], stubs } })
        await flushPromises()
        return wrapper
    }

    function saveButton(wrapper: ReturnType<typeof mount>) {
        return wrapper.findAll('button').find((btn) => btn.text() === 'Save')!
    }

    it('saves only the changed setting to the global config when Global is selected', async () => {
        ;(api.inspectConfig as any).mockResolvedValue(inspectWith({ scan_ticket_patterns: ['[A-Z]+-\\d+'] }))
        const wrapper = await mountScanView()

        await wrapper.get('#scan-mentions').setValue(false)
        await saveButton(wrapper).trigger('click')
        await flushPromises()

        expect(api.setConfig).toHaveBeenCalledTimes(1)
        expect((api.setConfig as any).mock.calls[0][0]).toEqual({
            values: { scan_enable_mentions: 'false' },
            project: undefined,
            global: true,
            expected_version: 'c1',
        })
    })

    it('saves to the selected project without the global flag', async () => {
        ;(api.inspectConfig as any).mockResolvedValue(baseConfigInspect())
        const wrapper = await mountScanView()
        await wrapper.findAll('select')[1]!.setValue('DEMO')
        await flushPromises()

        await wrapper.get('#scan-strip-config').setValue(false)
        await saveButton(wrapper).trigger('click')
        await flushPromises()

        expect((api.setConfig as any).mock.calls[0][0]).toEqual({
            values: { scan_strip_attributes: 'false' },
            project: 'DEMO',
            global: false,
            expected_version: 'c1',
        })
    })

    it('keeps ticket patterns with commas intact, one per line', async () => {
        ;(api.inspectConfig as any).mockResolvedValue(inspectWith({ scan_ticket_patterns: ['[A-Z]{2,5}-\\d+'] }))
        const wrapper = await mountScanView()
        const patterns = wrapper.get('[data-testid="scan-ticket-patterns"]')
        expect((patterns.element as HTMLTextAreaElement).value).toBe('[A-Z]{2,5}-\\d+')

        // Changing something else leaves the pattern alone.
        await wrapper.get('#scan-mentions').setValue(false)
        expect(saveButton(wrapper).exists()).toBe(true)
        await patterns.setValue('[A-Z]{2,5}-\\d+\n[,;]ID-\\d+\n')
        await saveButton(wrapper).trigger('click')
        await flushPromises()

        const values = (api.setConfig as any).mock.calls[0][0].values
        expect(JSON.parse(values.scan_ticket_patterns)).toEqual(['[A-Z]{2,5}-\\d+', '[,;]ID-\\d+'])
        expect(values.scan_enable_mentions).toBe('false')
        expect(values.scan_signal_words).toBeUndefined()
    })

    it('says that the settings changed since the page loaded, keeps the edit and reloads (DEV-2271)', async () => {
        ;(api.inspectConfig as any).mockResolvedValue(baseConfigInspect())
        ;(api.setConfig as any).mockRejectedValueOnce(Object.assign(new Error('conflict'), { status: 409 }))
        const wrapper = await mountScanView()
        const mentions = () => wrapper.get('#scan-mentions').element as HTMLInputElement
        await wrapper.get('#scan-mentions').setValue(false)
        await saveButton(wrapper).trigger('click')
        await flushPromises()
        expect(wrapper.get('[role="alert"]').text()).toContain('settings changed since this page loaded')
        expect(mentions().checked).toBe(false)

        ;(api.inspectConfig as any).mockResolvedValue({ ...baseConfigInspect(), version: 'c5' })
        await wrapper
            .findAll('button')
            .find((button) => button.text() === 'Reload settings')!
            .trigger('click')
        await flushPromises()
        expect(wrapper.find('[role="alert"]').exists()).toBe(false)
        expect(mentions().checked).toBe(true)

        await wrapper.get('#scan-mentions').setValue(false)
        await saveButton(wrapper).trigger('click')
        await flushPromises()
        expect((api.setConfig as any).mock.lastCall[0].expected_version).toBe('c5')
    })

    it('shows errors and warnings from the save response', async () => {
        ;(api.inspectConfig as any).mockResolvedValue(baseConfigInspect())
        ;(api.setConfig as any).mockResolvedValueOnce({
            version: 'c1',
            updated: false,
            warnings: [],
            info: [],
            errors: ['Invalid regex'],
        })
        const wrapper = await mountScanView()
        await wrapper.get('#scan-mentions').setValue(false)
        await saveButton(wrapper).trigger('click')
        await flushPromises()
        expect(wrapper.get('[data-testid="scan-settings-error"]').text()).toContain('Invalid regex')
        // The edit is kept so the user can fix it.
        expect((wrapper.get('#scan-mentions').element as HTMLInputElement).checked).toBe(false)

        ;(api.setConfig as any).mockResolvedValueOnce({
            version: 'c2',
            updated: true,
            warnings: ['Pattern overlaps'],
            info: [],
            errors: [],
        })
        await saveButton(wrapper).trigger('click')
        await flushPromises()
        expect(wrapper.find('[data-testid="scan-settings-error"]').exists()).toBe(false)
        expect(wrapper.get('[data-testid="scan-settings-warnings"]').text()).toContain('Pattern overlaps')
    })
})

describe('ScanView settings that fail to load (DEV-2106)', () => {
    const LOAD_ERROR = 'Invalid config YAML at line 2 column 1'
    let brokenLoads: boolean

    beforeEach(() => {
        forgetRecentProjects()
        vi.clearAllMocks()
        brokenLoads = true
        ;(api.listProjects as any).mockResolvedValue({
            projects: [
                { prefix: 'DEMO', name: 'Demo' },
                { prefix: 'BAD', name: 'Broken' },
            ],
            limit: 2,
            offset: 0,
            total: 2,
        })
        ;(api.inspectConfig as any).mockImplementation(async (project?: string) => {
            if (project === 'BAD' && brokenLoads) throw new Error(LOAD_ERROR)
            return baseConfigInspect()
        })
    })

    async function mountScanView() {
        const router = createRouter({
            history: createMemoryHistory(),
            routes: [{ path: '/scan', component: ScanView }],
        })
        await router.push('/scan')
        await router.isReady()
        const wrapper = mount(ScanView, { global: { plugins: [router], stubs } })
        await flushPromises()
        return wrapper
    }

    type Wrapper = Awaited<ReturnType<typeof mountScanView>>

    function projectPicker(wrapper: Wrapper) {
        return wrapper.get('[data-testid="scan-settings"]').get('select')
    }

    async function pick(wrapper: Wrapper, project: string) {
        await projectPicker(wrapper).setValue(project)
        await flushPromises()
    }

    function saveButton(wrapper: Wrapper) {
        return wrapper.findAll('button').find((btn) => btn.text() === 'Save')!
    }

    for (const target of ['', 'DEMO']) {
        it(`keeps the project picker, so ${target || 'Global'} can be picked instead`, async () => {
            const wrapper = await mountScanView()
            await pick(wrapper, 'BAD')
            expect(wrapper.text()).toContain(LOAD_ERROR)
            expect((projectPicker(wrapper).element as HTMLSelectElement).value).toBe('BAD')

            await pick(wrapper, target)
            expect(api.inspectConfig).toHaveBeenLastCalledWith(target || undefined)
            expect(wrapper.text()).not.toContain(LOAD_ERROR)
            expect(wrapper.find('#scan-mentions').exists()).toBe(true)
        })
    }

    it('offers no settings and no Save, even after an unsaved edit in the project before', async () => {
        const wrapper = await mountScanView()
        await wrapper.get('#scan-mentions').setValue(false)
        expect(saveButton(wrapper).attributes('disabled')).toBeUndefined()

        await pick(wrapper, 'BAD')
        const settings = wrapper.get('[data-testid="scan-settings"]')
        expect(settings.findAll('input, textarea')).toHaveLength(0)
        expect(saveButton(wrapper).attributes('disabled')).toBeDefined()
        expect(saveButton(wrapper).attributes('aria-hidden')).toBe('true')
        await saveButton(wrapper).trigger('click')
        await flushPromises()
        expect(api.setConfig).not.toHaveBeenCalled()
    })

    it('retries the picked project with Reload config', async () => {
        const wrapper = await mountScanView()
        await pick(wrapper, 'BAD')
        brokenLoads = false
        await wrapper.get('button[aria-label="Reload config"]').trigger('click')
        await flushPromises()

        expect(api.inspectConfig).toHaveBeenLastCalledWith('BAD')
        expect(wrapper.text()).not.toContain(LOAD_ERROR)
        expect((projectPicker(wrapper).element as HTMLSelectElement).value).toBe('BAD')
        expect(wrapper.find('#scan-mentions').exists()).toBe(true)
    })
})

describe('ScanView targeted apply (DEV-264)', () => {
    beforeEach(() => {
        // Each test mounts with its own project list (DEV-1359 reuses a list loaded in the last 2 s).
        forgetRecentProjects()
        vi.clearAllMocks()
        ;(api.listProjects as any).mockResolvedValue({ projects: [], limit: 0, offset: 0, total: 0 })
        ;(api.inspectConfig as any).mockResolvedValue(baseConfigInspect())
    })

    function entry(line: number, extra: Record<string, unknown> = {}) {
        return {
            status: 'created',
            action: 'create',
            file: 'src/lib.rs',
            line,
            comment: 1,
            title: `Finding ${line}`,
            annotation: `TODO: Finding ${line}`,
            code_reference: `src/lib.rs#${line}`,
            message: 'Dry run: would create a task',
            ...extra,
        }
    }

    it('counts and lists the files read only in part, also after applying a finding', async () => {
        const response = {
            status: 'ok',
            dry_run: true,
            project: 'TEST',
            summary: { created: 1, updated: 0, skipped: 0, failed: 0 },
            warnings: [],
            info: [],
            entries: [entry(1)],
        }
        ;(api.scanRun as any)
            .mockResolvedValueOnce(response)
            .mockResolvedValueOnce({
                ...response,
                partial_files: [
                    { file: 'src/a.ts', lines: [12] },
                    { file: 'src/App.vue', lines: [3, 40] },
                ],
            })
            .mockResolvedValueOnce({ ...response, dry_run: false, partial_files: [{ file: 'src/a.ts', lines: [13] }] })
        const router = createRouter({
            history: createMemoryHistory(),
            routes: [{ path: '/scan', component: ScanView }],
        })
        await router.push('/scan')
        await router.isReady()
        const wrapper = mount(ScanView, { global: { plugins: [router], stubs } })
        await flushPromises()
        const button = (text: string) => wrapper.findAll('button').find((node) => node.text() === text)!
        await button('Dry run').trigger('click')
        await flushPromises()
        expect(wrapper.find('[data-testid="scan-partial"]').exists()).toBe(false)

        await button('Dry run').trigger('click')
        await flushPromises()
        const listed = () => wrapper.findAll('[data-testid="scan-partial"] li').map((node) => node.text())
        expect(wrapper.get('[data-testid="scan-partial"] summary').text()).toContain('2 files read only in part')
        expect(listed()).toEqual(['src/a.ts:12', 'src/App.vue:3, 40'])
        await button('Apply').trigger('click')
        await flushPromises()
        expect(listed()).toEqual(['src/a.ts:12', 'src/App.vue:3, 40'])
    })

    it('counts and lists the files scan could not read (DEV-2041)', async () => {
        ;(api.scanRun as any).mockResolvedValueOnce({
            status: 'ok',
            dry_run: true,
            summary: { created: 0, updated: 0, skipped: 0, failed: 0 },
            entries: [],
            unread_files: [
                { file: 'src/l.js', reason: 'not valid UTF-8' },
                { file: 'src/locked.js', reason: 'Permission denied (os error 13)' },
            ],
        })
        const router = createRouter({
            history: createMemoryHistory(),
            routes: [{ path: '/scan', component: ScanView }],
        })
        await router.push('/scan')
        await router.isReady()
        const wrapper = mount(ScanView, { global: { plugins: [router], stubs } })
        await flushPromises()
        await wrapper
            .findAll('button')
            .find((node) => node.text() === 'Dry run')!
            .trigger('click')
        await flushPromises()
        expect(wrapper.find('[data-testid="scan-partial"]').exists()).toBe(false)
        const unread = wrapper.get('[data-testid="scan-unread"]')
        expect(unread.get('summary').text()).toContain('2 files could not be read')
        expect(unread.findAll('li').map((node) => node.text())).toEqual([
            'src/l.js: not valid UTF-8',
            'src/locked.js: Permission denied (os error 13)',
        ])
    })

    it('says Created only for a ticket the scan created (DEV-2010)', async () => {
        const known = { existing_key: 'TEST-1', task_id: 'TEST-1' }
        ;(api.scanRun as any).mockResolvedValueOnce({
            status: 'ok',
            dry_run: true,
            summary: { created: 1, updated: 1, skipped: 1, failed: 0 },
            warnings: [],
            info: [],
            entries: [
                entry(1, { task_id: 'TEST-9' }),
                entry(2, {
                    ...known,
                    status: 'updated',
                    action: 'refresh',
                    message: 'Dry run: would refresh reference',
                }),
                entry(3, { ...known, status: 'skipped', action: 'skip', message: 'Reference is up to date' }),
            ],
        })
        const router = createRouter({
            history: createMemoryHistory(),
            routes: [{ path: '/scan', component: ScanView }],
        })
        await router.push('/scan')
        await router.isReady()
        const wrapper = mount(ScanView, { global: { plugins: [router], stubs } })
        await flushPromises()
        const button = (text: string) => wrapper.findAll('button').find((node) => node.text() === text)!
        await button('Dry run').trigger('click')
        await flushPromises()

        const [created, moved, current] = wrapper.findAll('.scan-entry').map((node) => node.text())
        expect(created).toContain('Created: TEST-9')
        expect(moved).toContain('Existing key: TEST-1')
        expect(moved).not.toContain('Created:')
        expect(moved).toContain('Apply')
        expect(current).toContain('Reference is up to date')
        // Red is for failures only.
        expect(wrapper.find('.scan-entry__message').exists()).toBe(false)
        expect(current).not.toContain('Created:')
        expect(current).not.toContain('Apply')
    })

    it('keeps the other findings and their Apply buttons after applying one', async () => {
        ;(api.scanRun as any).mockResolvedValueOnce({
            status: 'ok',
            dry_run: true,
            summary: { created: 2, updated: 0, skipped: 0, failed: 0 },
            warnings: [],
            info: [],
            entries: [entry(1), entry(3)],
        })
        const router = createRouter({
            history: createMemoryHistory(),
            routes: [{ path: '/scan', component: ScanView }],
        })
        await router.push('/scan')
        await router.isReady()
        const wrapper = mount(ScanView, { global: { plugins: [router], stubs } })
        await flushPromises()
        await wrapper
            .findAll('button')
            .find((btn) => btn.text() === 'Dry run')!
            .trigger('click')
        await flushPromises()
        expect(wrapper.findAll('button').filter((btn) => btn.text() === 'Apply')).toHaveLength(2)

        ;(api.scanRun as any).mockResolvedValueOnce({
            status: 'ok',
            dry_run: false,
            summary: { created: 1, updated: 0, skipped: 0, failed: 0 },
            warnings: [],
            info: [],
            entries: [entry(1, { task_id: 'TEST-9', message: null, updated_line: '// TODO TEST-9: Finding 1' })],
        })
        await wrapper
            .findAll('button')
            .find((btn) => btn.text() === 'Apply')!
            .trigger('click')
        await flushPromises()

        expect((api.scanRun as any).mock.calls[1][0]).toMatchObject({
            dry_run: false,
            targets: [{ file: 'src/lib.rs', line: 1, comment: 1 }],
        })
        const entries = wrapper.findAll('.scan-entry')
        expect(entries).toHaveLength(2)
        expect(entries[0]!.text()).toContain('Applied')
        expect(entries[0]!.text()).toContain('Created: TEST-9')
        expect(entries[0]!.findAll('button').some((btn) => btn.text() === 'Apply')).toBe(false)
        expect(entries[1]!.findAll('button').some((btn) => btn.text() === 'Apply')).toBe(true)
    })

    it('applies only the picked finding when a line holds two', async () => {
        const preview = [entry(1, { title: 'alpha' }), entry(1, { comment: 2, title: 'beta' })]
        const response = { status: 'ok', dry_run: true, summary: {}, warnings: [], info: [], entries: preview }
        ;(api.scanRun as any).mockResolvedValueOnce(response).mockResolvedValueOnce({
            ...response,
            dry_run: false,
            entries: [entry(1, { comment: 2, title: 'beta', task_id: 'TEST-9', message: null })],
        })
        const router = createRouter({
            history: createMemoryHistory(),
            routes: [{ path: '/scan', component: ScanView }],
        })
        await router.push('/scan')
        await router.isReady()
        const wrapper = mount(ScanView, { global: { plugins: [router], stubs } })
        await flushPromises()
        const button = (text: string) => wrapper.findAll('button').filter((node) => node.text() === text)
        await button('Dry run')[0]!.trigger('click')
        await flushPromises()
        await button('Apply')[1]!.trigger('click')
        await flushPromises()

        expect((api.scanRun as any).mock.calls[1][0].targets).toEqual([{ file: 'src/lib.rs', line: 1, comment: 2 }])
        const [alpha, beta] = wrapper.findAll('.scan-entry').map((node) => node.text())
        expect(alpha).toContain('alpha')
        expect(alpha).toContain('Apply')
        expect(alpha).not.toContain('Applied')
        expect(beta).toContain('beta')
        expect(beta).toContain('Created: TEST-9')
        expect(beta).toContain('Applied')
    })
})
