import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import type { ConfigInspectResult, ProjectDTO } from '../api/types'
import ConfigSearch from '../components/ConfigSearch.vue'
import { useConfigForm } from '../composables/useConfigForm'
import ConfigView from '../pages/ConfigView.vue'
import { configSections, resolveSection } from '../utils/configSections'

// DEV-19: the Config page shows one section at a time, routed through
// ?section=, without losing unsaved edits.

vi.mock('../api/client', () => ({
    api: {
        inspectConfig: vi.fn(),
        inspectAutomation: vi.fn(),
        setConfig: vi.fn(),
        setAutomation: vi.fn(),
        listProjects: vi.fn(),
        createProject: vi.fn(),
        status: vi.fn().mockRejectedValue(new Error('no readings')),
        providerUsage: vi.fn().mockResolvedValue({ readings: [] }),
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
// Loaded up front, so the lazy component shows within a flush.
import { registerAgentsFeature } from './agentsFeature'

registerAgentsFeature()

function resolved() {
    return {
        review_reviewers: [],
        server_port: 8080,
        default_project: 'APP',
        attachments_dir: '@attachments',
        attachments_max_upload_mb: 10,
        sync_reports_dir: '@reports',
        sync_write_reports: true,
        default_assignee: null,
        default_reporter: null,
        default_tags: [],
        default_priority: 'Medium',
        default_status: 'Todo',
        issue_states: ['Todo', 'Done'],
        issue_types: ['Feature'],
        issue_priorities: ['Low', 'Medium'],
        issue_done_states: null,
        effective_done_states: ['Done'],
        done_states_mode: 'inferred',
        task_calendar_day: '2026-10-24',
        tags: ['*'],
        custom_fields: ['*'],
        auto_set_reporter: true,
        auto_assign_on_status: true,
        auto_codeowners_assign: true,
        auto_tags_from_path: true,
        auto_branch_infer_type: true,
        auto_branch_infer_status: true,
        auto_branch_infer_priority: true,
        auto_identity: true,
        auto_identity_git: true,
        scan_signal_words: [],
        scan_ticket_patterns: [],
        scan_enable_ticket_words: true,
        scan_enable_mentions: true,
        scan_strip_attributes: true,
        branch_type_aliases: {},
        branch_status_aliases: {},
        branch_priority_aliases: {},
        members: [],
        strict_members: false,
        auto_populate_members: true,
        agent_context_enabled: true,
        agent_context_extension: '.context',
        agent_worktree: { enabled: false, branch_prefix: 'agent/' },
        sprint_defaults: {},
        sprint_notifications: { enabled: true },
    } as ConfigInspectResult['effective']
}

function inspect(projectRaw: ConfigInspectResult['project_raw'] = null): ConfigInspectResult {
    return {
        effective: resolved(),
        global_effective: resolved(),
        global_raw: {} as ConfigInspectResult['global_raw'],
        auth_profiles: {},
        project_raw: projectRaw,
        has_global_file: true,
        version: 'c1',
        project_exists: !!projectRaw,
        sources: {},
    }
}

async function mountAt(path: string) {
    const router = createRouter({
        history: createMemoryHistory(),
        routes: [
            { path: '/config', component: ConfigView },
            { path: '/other', component: { template: '<div />' } },
        ],
    })
    await router.push(path)
    await router.isReady()
    // Rendered through RouterView like the app, so route-leave guards apply.
    const wrapper = mount(
        { template: '<RouterView />' },
        {
            attachTo: document.body,
            global: { plugins: [router] },
        },
    )
    await flushPromises()
    const vm = () => wrapper.findComponent(ConfigView).vm as any
    return { wrapper, router, vm }
}

const visibleSection = (wrapper: ReturnType<typeof mount>) =>
    wrapper
        .findAll('section.config-section')
        .filter((section) => (section.element as HTMLElement).style.display !== 'none')
        .map((section) => section.attributes('data-section'))

describe('Config section map (DEV-19)', () => {
    it('assigns every editable setting to exactly one section', () => {
        const form = useConfigForm({
            project: ref(''),
            projects: ref<ProjectDTO[]>([]),
            inspectData: ref(inspect()),
        })
        const keys = Object.keys(form.snapshotForm())
        const mapped = configSections.value.flatMap((section) => section.fields as string[])
        expect(new Set(mapped)).toEqual(new Set(keys))
        expect(new Set(mapped).size).toBe(mapped.length)
    })

    it('falls back to the first section for unknown or scope-unavailable sections', () => {
        expect(resolveSection('workflow', true)).toBe('workflow')
        expect(resolveSection('nope', true)).toBe('general')
        expect(resolveSection('sprints', true)).toBe('sprints')
        expect(resolveSection('sprints', false)).toBe('general')
    })
})

describe('ConfigView sections (DEV-19)', () => {
    beforeEach(() => {
        vi.clearAllMocks()
        ;(api.listProjects as any).mockResolvedValue({
            total: 1,
            limit: 50,
            offset: 0,
            projects: [{ name: 'App', prefix: 'APP' }],
        })
        ;(api.inspectConfig as any).mockImplementation(async (project?: string) =>
            inspect(project ? { project_name: 'App' } : null),
        )
        ;(api.inspectAutomation as any).mockResolvedValue({
            source: 'global',
            scope_exists: true,
            scope_yaml: '',
            effective_yaml: '',
        })
    })

    it('finds settings by name or description and opens their section (DEV-166)', async () => {
        const { wrapper, router } = await mountAt('/config')
        const search = wrapper.get('[data-testid="config-search"]')
        await search.setValue('jobs at once')
        await search.trigger('focus')
        const options = wrapper.findAll('.config-search__result')
        expect(options.length).toBeGreaterThan(0)
        expect(options[0]!.text()).toContain('Jobs at once')
        expect(options[0]!.text()).toContain('Agents')

        // Description words match too, and Enter picks the highlighted result.
        await search.setValue('build output')
        expect(wrapper.findAll('.config-search__result')[0]!.text()).toContain('Ignore build output')
        await search.setValue('jobs at once')
        await search.trigger('keydown', { key: 'Enter' })
        await flushPromises()
        expect(router.currentRoute.value.query.section).toBe('agents')
        const field = wrapper.get('[data-testid="config-agent-max-jobs"]').element
        expect(field.closest('.config-search-hit')).not.toBeNull()
        expect(document.activeElement).toBe(field)

        // Back in the box right after a pick (blur pending): new results stay open.
        await search.trigger('blur')
        await search.trigger('focus')
        await search.setValue('build output')
        await new Promise((resolve) => setTimeout(resolve, 200))
        expect(wrapper.findAll('.config-search__result').length).toBeGreaterThan(0)

        await search.setValue('nothing like this')
        expect(wrapper.text()).toContain('No settings match.')
        wrapper.unmount()
    })

    it.each([
        ['global', '/config'],
        ['project', '/config?project=APP'],
    ])('finds the tag colours in %s scope and opens them (DEV-2370)', async (_scope, path) => {
        ;(api.inspectConfig as any).mockImplementation(async (project?: string) => ({
            ...inspect(project ? { project_name: 'App' } : null),
            sources: { tag_properties: project ? 'project' : 'global' },
        }))
        const { wrapper, router } = await mountAt(path)
        const field = wrapper.get('[data-testid="config-tag-colors"]')
        // The badge is on the page, so its absence from the result means something.
        expect(field.find('.field-label .provenance').exists()).toBe(true)

        const search = wrapper.get('[data-testid="config-search"]')
        for (const query of ['colour', 'tag colours']) {
            await search.setValue(query)
            const first = wrapper.findAll('.config-search__result')[0]!
            expect(first.get('.config-search__label').text()).toBe('Tag colours')
            expect(first.get('.config-search__section').text()).toBe('Tags & fields')
        }
        const scrolledTo: Element[] = []
        field.element.scrollIntoView = function (this: Element) {
            scrolledTo.push(this)
        }
        await search.trigger('keydown', { key: 'Enter' })
        await flushPromises()
        expect(router.currentRoute.value.query.section).toBe('fields')
        expect(visibleSection(wrapper)).toEqual(['fields'])
        expect(scrolledTo).toEqual([field.element])
        wrapper.unmount()
    })

    it.each([
        ['global', '/config'],
        ['project', '/config?project=APP'],
    ])('finds each branch alias list in %s scope and opens it (DEV-2372)', async (_scope, path) => {
        ;(api.inspectConfig as any).mockImplementation(async (project?: string) => {
            const source = project ? 'project' : 'global'
            return {
                ...inspect(project ? { project_name: 'App' } : null),
                sources: {
                    branch_type_aliases: source,
                    branch_status_aliases: source,
                    branch_priority_aliases: source,
                },
            }
        })
        const { wrapper, router } = await mountAt(path)
        const search = wrapper.get('[data-testid="config-search"]')
        for (const name of ['Type aliases', 'Status aliases', 'Priority aliases']) {
            await router.replace(path)
            await flushPromises()
            const list = wrapper.get(`.alias-section[aria-label="${name}"]`)
            // The badge is on the page, so its absence from the result means something.
            expect(list.find('.alias-title .provenance').exists()).toBe(true)

            await search.setValue(name.toLowerCase())
            const first = wrapper.findAll('.config-search__result')[0]!
            expect(first.get('.config-search__label').text()).toBe(name)
            expect(first.get('.config-search__section').text()).toBe('Git & scanning')
            const scrolledTo: Element[] = []
            list.element.scrollIntoView = function (this: Element) {
                scrolledTo.push(this)
            }
            await search.trigger('keydown', { key: 'Enter' })
            await flushPromises()
            expect(visibleSection(wrapper)).toEqual(['git'])
            expect(scrolledTo).toEqual([list.element])
        }
        wrapper.unmount()
    })

    it.each([
        ['global', '/config'],
        ['project', '/config?project=APP'],
    ])('leaves no setting out of the search in %s scope (DEV-2370)', async (_scope, path) => {
        const { wrapper } = await mountAt(path)
        const entries: { element: HTMLElement | null }[] = (wrapper.findComponent(ConfigSearch).vm as any).collect()
        const found = new Set(entries.map((entry) => entry.element))
        const isFound = (element: Element) => found.has(element as HTMLElement)

        // Each alias list needs a result of its own, not only its group's.
        const aliasLists = wrapper.findAll('.alias-section').map((list) => list.element)
        expect(aliasLists).toHaveLength(3)
        expect(aliasLists.filter((list) => !isFound(list)).map((list) => list.getAttribute('aria-label'))).toEqual([])

        const sections = wrapper.findAll('section.config-section')
        const linked = wrapper.findAll('[data-section-link]').map((link) => link.attributes('data-section-link'))
        expect(new Set(sections.map((section) => section.attributes('data-section')))).toEqual(new Set(linked))
        for (const section of sections) {
            const settings = [...section.element.querySelectorAll('.field, .cfg-toggle, .config-group')]
            expect(settings.length, section.attributes('data-section')).toBeGreaterThan(0)
            // A block that only groups settings needs no name of its own.
            const missing = settings.filter(
                (setting) => !isFound(setting) && ![...setting.querySelectorAll('*')].some(isFound),
            )
            expect(missing.map((setting) => setting.outerHTML.slice(0, 200))).toEqual([])
        }
        wrapper.unmount()
    })

    it('routes the visible section through ?section= and keeps edits across sections', async () => {
        const { wrapper, router, vm: view } = await mountAt('/config')
        expect(visibleSection(wrapper)).toEqual(['general'])

        await wrapper.get('[data-section-link="defaults"]').trigger('click')
        await flushPromises()
        expect(router.currentRoute.value.query.section).toBe('defaults')
        expect(visibleSection(wrapper)).toEqual(['defaults'])
        expect(wrapper.get('[data-section-link="defaults"]').attributes('aria-current')).toBe('page')

        const vm = view()
        vm.form.defaultReporter = 'alice'
        await flushPromises()
        expect(wrapper.get('[data-section-link="defaults"]').find('.config-nav__badge--dirty').exists()).toBe(true)

        await wrapper.get('[data-section-link="people"]').trigger('click')
        await flushPromises()
        expect(visibleSection(wrapper)).toEqual(['people'])
        expect(vm.form.defaultReporter).toBe('alice')
        expect(wrapper.get('[data-section-link="defaults"]').find('.config-nav__badge--dirty').exists()).toBe(true)
        expect(wrapper.get('[data-section-link="people"]').find('.config-nav__badge').exists()).toBe(false)
        wrapper.unmount()
    })

    it('hides global-only sections in project scope and keeps the section across scope switches', async () => {
        const { wrapper, router } = await mountAt('/config?section=sprints')
        expect(visibleSection(wrapper)).toEqual(['sprints'])

        const select = wrapper.get('select[aria-label="Project scope"]')
        await select.setValue('APP')
        await flushPromises()
        expect(router.currentRoute.value.query.project).toBe('APP')
        expect(wrapper.find('[data-section-link="sprints"]').exists()).toBe(false)
        expect(visibleSection(wrapper)).toEqual(['general'])

        await wrapper.get('[data-section-link="workflow"]').trigger('click')
        await flushPromises()
        expect(router.currentRoute.value.query).toMatchObject({ project: 'APP', section: 'workflow' })
        wrapper.unmount()
    })

    it('asks before a scope switch or navigation discards unsaved changes', async () => {
        const { wrapper, router, vm: view } = await mountAt('/config?section=defaults')
        const vm = view()
        vm.form.defaultAssignee = 'bob'
        await flushPromises()

        await wrapper.get('select[aria-label="Project scope"]').setValue('APP')
        await flushPromises()
        const dialog = () => wrapper.find('[data-testid="config-discard-dialog"]')
        expect(dialog().exists()).toBe(true)

        await dialog()
            .findAll('button')
            .find((b) => b.text() === 'Keep editing')!
            .trigger('click')
        await flushPromises()
        expect(router.currentRoute.value.query.project).toBeUndefined()
        expect(vm.project).toBe('')
        expect(vm.form.defaultAssignee).toBe('bob')
        expect((wrapper.get('select[aria-label="Project scope"]').element as HTMLSelectElement).value).toBe('')

        const leaving = router.push('/other')
        await flushPromises()
        expect(dialog().exists()).toBe(true)
        await dialog()
            .findAll('button')
            .find((b) => b.text() === 'Keep editing')!
            .trigger('click')
        await leaving
        expect(router.currentRoute.value.path).toBe('/config')

        await wrapper.get('select[aria-label="Project scope"]').setValue('APP')
        await flushPromises()
        await dialog()
            .findAll('button')
            .find((b) => b.text() === 'Discard changes')!
            .trigger('click')
        await flushPromises()
        expect(router.currentRoute.value.query).toMatchObject({ project: 'APP', section: 'defaults' })
        expect(vm.form.defaultAssignee).toBe('')
        wrapper.unmount()
    })

    it('takes no edits while a save or a load would replace them (DEV-2305)', async () => {
        const later = () => {
            let resolve!: (value: unknown) => void
            const promise = new Promise((done) => (resolve = done))
            return { promise, resolve }
        }
        const { wrapper, vm } = await mountAt('/config?section=defaults')
        const locked = (selector: string) => wrapper.get(selector).attributes('inert') !== undefined
        const disabled = (selector: string) => wrapper.get(selector).attributes('disabled') !== undefined
        const others = [
            'select[aria-label="Project scope"]',
            '.new-project-button',
            '[aria-label="Reload configuration"]',
        ]
        expect(locked('.config-main')).toBe(false)
        expect(others.map(disabled)).toEqual([false, false, false])

        const saved = later()
        const loaded = later()
        const rules = later()
        ;(api.setConfig as any).mockReturnValue(saved.promise)
        ;(api.inspectConfig as any).mockReturnValue(loaded.promise)
        ;(api.inspectAutomation as any).mockReturnValue(rules.promise)
        vm().form.defaultReporter = 'alice'
        await flushPromises()
        const [save, reset] = wrapper.findAll('.floating-actions__buttons button')
        await save!.trigger('click')
        expect(locked('.config-main')).toBe(true)
        expect(others.map(disabled)).toEqual([true, true, true])
        expect(reset!.attributes('disabled')).toBeDefined()

        saved.resolve({ updated: true, warnings: [], info: [], errors: [] })
        await flushPromises()
        expect(locked('.config-main')).toBe(true)
        loaded.resolve(inspect())
        await flushPromises()
        expect(locked('.config-main')).toBe(true)
        rules.resolve({ source: 'global', scope_yaml: '' })
        await flushPromises()
        expect(locked('.config-main')).toBe(false)
        expect(others.map(disabled)).toEqual([false, false, false])

        // Loading again fills the form too; the rules come after it and lock only their editor.
        const again = later()
        const rulesAgain = later()
        ;(api.inspectConfig as any).mockReturnValue(again.promise)
        ;(api.inspectAutomation as any).mockReturnValue(rulesAgain.promise)
        await wrapper.get('[aria-label="Reload configuration"]').trigger('click')
        expect(locked('.config-main')).toBe(true)
        again.resolve(inspect())
        await flushPromises()
        expect(locked('.config-main')).toBe(false)
        expect(locked('[data-testid="config-automation-rules"]')).toBe(true)
        rulesAgain.resolve({ source: 'global', scope_yaml: '' })
        await flushPromises()
        expect(locked('[data-testid="config-automation-rules"]')).toBe(false)
        wrapper.unmount()
    })

    it('unlocks the settings with the edits kept when a save fails (DEV-2305)', async () => {
        const { wrapper, vm } = await mountAt('/config?section=defaults')
        ;(api.setConfig as any).mockRejectedValue(new Error('disk full'))
        vm().form.defaultReporter = 'alice'
        await flushPromises()
        await wrapper.get('.floating-actions__buttons button').trigger('click')
        await flushPromises()
        expect(wrapper.text()).toContain('disk full')
        expect(wrapper.get('.config-main').attributes('inert')).toBeUndefined()
        expect(vm().form.defaultReporter).toBe('alice')
        wrapper.unmount()
    })

    it('jumps to the first section with validation errors when saving', async () => {
        const { wrapper, router, vm: view } = await mountAt('/config?section=general')
        const vm = view()
        vm.form.sprintLength = 'soon'
        await flushPromises()

        await wrapper.get('.floating-actions__buttons .btn').trigger('click')
        await flushPromises()
        expect(api.setConfig).not.toHaveBeenCalled()
        expect(router.currentRoute.value.query.section).toBe('sprints')
        expect(wrapper.get('[data-section-link="sprints"]').find('.config-nav__badge--error').exists()).toBe(true)
        wrapper.unmount()
    })

    const rulesEditor = (wrapper: ReturnType<typeof mount>) =>
        wrapper.findComponent({ name: 'AutomationRulesEditor' }) as any
    async function click(wrapper: ReturnType<typeof mount>, label: string) {
        await wrapper
            .findAll('button')
            .find((button) => button.text() === label)!
            .trigger('click')
        await flushPromises()
    }

    describe('rules that changed since the page loaded (DEV-2266)', () => {
        beforeEach(() => {
            ;(api.inspectAutomation as any).mockResolvedValue({ source: 'global', scope_yaml: 'old', version: 'v1' })
            ;(api.setConfig as any).mockResolvedValue({
                updated: true,
                warnings: [],
                info: [],
                errors: [],
                version: 'c2',
            })
            ;(api.setAutomation as any).mockRejectedValue(Object.assign(new Error('conflict'), { status: 409 }))
        })

        it('says so, keeps the edits and reloads only the rules', async () => {
            const { wrapper, vm } = await mountAt('/config?section=automation')
            await rulesEditor(wrapper).vm.$emit('update:modelValue', 'mine')
            await flushPromises()
            await click(wrapper, 'Save changes')
            expect(api.setAutomation).toHaveBeenLastCalledWith({
                yaml: 'mine',
                project: undefined,
                expected_version: 'v1',
            })
            expect(wrapper.get('[role="alert"]').text()).toContain('rules changed since this page loaded')
            expect(wrapper.get('[role="alert"]').text()).not.toContain('other settings')
            expect(rulesEditor(wrapper).props('modelValue')).toBe('mine')

            vm().form.defaultReporter = 'alice'
            ;(api.inspectAutomation as any).mockResolvedValue({
                source: 'global',
                scope_yaml: 'theirs',
                version: 'v2',
            })
            await click(wrapper, 'Reload rules')
            await click(wrapper, 'Keep editing')
            expect(rulesEditor(wrapper).props('modelValue')).toBe('mine')
            await click(wrapper, 'Reload rules')
            await click(wrapper, 'Discard changes')
            expect(rulesEditor(wrapper).props('modelValue')).toBe('theirs')
            expect(wrapper.find('[role="alert"]').exists()).toBe(false)
            expect(vm().form.defaultReporter).toBe('alice')
            wrapper.unmount()
        })

        it('says that the other settings of the same save were saved', async () => {
            const { wrapper, vm } = await mountAt('/config?section=defaults')
            vm().form.defaultReporter = 'alice'
            await rulesEditor(wrapper).vm.$emit('update:modelValue', 'mine')
            await flushPromises()
            await click(wrapper, 'Save changes')
            expect(api.setConfig).toHaveBeenCalledTimes(1)
            expect(wrapper.get('[role="alert"]').text()).toContain('other settings were saved')
            const badge = (section: string) =>
                wrapper.get(`[data-section-link="${section}"]`).find('.config-nav__badge--dirty').exists()
            expect(badge('defaults')).toBe(false)
            expect(badge('automation')).toBe(true)
            wrapper.unmount()
        })
    })

    describe('settings that changed since the page loaded (DEV-2271)', () => {
        const conflict = () => Object.assign(new Error('conflict'), { status: 409 })
        const alert = (wrapper: ReturnType<typeof mount>) => wrapper.get('[role="alert"]').text()

        beforeEach(() => {
            ;(api.inspectAutomation as any).mockResolvedValue({ source: 'global', scope_yaml: 'old', version: 'v1' })
            ;(api.setConfig as any).mockRejectedValue(conflict())
        })

        it('says so, keeps the edits and reloads the settings', async () => {
            const { wrapper, vm } = await mountAt('/config?section=defaults')
            vm().form.defaultReporter = 'alice'
            await flushPromises()
            await click(wrapper, 'Save changes')
            expect((api.setConfig as any).mock.lastCall[0].expected_version).toBe('c1')
            expect(alert(wrapper)).toContain('settings changed since this page loaded')
            expect(alert(wrapper)).not.toContain('rule edits')
            expect(vm().form.defaultReporter).toBe('alice')

            const theirs = inspect()
            theirs.version = 'c5'
            theirs.global_raw = { default_reporter: 'bob' } as ConfigInspectResult['global_raw']
            theirs.effective.default_reporter = theirs.global_effective.default_reporter = 'bob'
            ;(api.inspectConfig as any).mockResolvedValue(theirs)
            await click(wrapper, 'Reload settings')
            await click(wrapper, 'Keep editing')
            expect(vm().form.defaultReporter).toBe('alice')
            await click(wrapper, 'Reload settings')
            await click(wrapper, 'Discard changes')
            expect(vm().form.defaultReporter).toBe('bob')
            expect(wrapper.find('[role="alert"]').exists()).toBe(false)
            wrapper.unmount()
        })

        it('says that the rules of the same save were not saved either', async () => {
            const { wrapper, vm } = await mountAt('/config?section=defaults')
            vm().form.defaultReporter = 'alice'
            await rulesEditor(wrapper).vm.$emit('update:modelValue', 'mine')
            await flushPromises()
            await click(wrapper, 'Save changes')
            expect(api.setAutomation).not.toHaveBeenCalled()
            expect(alert(wrapper)).toContain('rule edits were not saved either')
            expect(rulesEditor(wrapper).props('modelValue')).toBe('mine')
            wrapper.unmount()
        })

        it('loads the rules once after a save, so no late answer replaces the next edit', async () => {
            ;(api.setConfig as any).mockResolvedValue({
                updated: true,
                warnings: [],
                info: [],
                errors: [],
                version: 'c2',
            })
            const { wrapper, vm } = await mountAt('/config?section=defaults')
            vm().form.defaultReporter = 'alice'
            await flushPromises()
            ;(api.inspectAutomation as any).mockClear()
            await click(wrapper, 'Save changes')
            expect(api.inspectAutomation).toHaveBeenCalledTimes(1)
            wrapper.unmount()
        })

        it('says which part was saved when the rules are refused, and saves on from there', async () => {
            ;(api.setConfig as any).mockResolvedValue({
                updated: true,
                warnings: [],
                info: [],
                errors: [],
                version: 'c2',
            })
            ;(api.setAutomation as any).mockRejectedValue(new Error('Bad rule'))
            const { wrapper, vm } = await mountAt('/config?section=defaults')
            vm().form.defaultReporter = 'alice'
            await rulesEditor(wrapper).vm.$emit('update:modelValue', 'mine')
            await flushPromises()
            await click(wrapper, 'Save changes')
            expect(wrapper.text()).toContain('Your settings were saved, your automation rules were not: Bad rule')

            vm().form.defaultReporter = 'carol'
            await flushPromises()
            await click(wrapper, 'Save changes')
            expect((api.setConfig as any).mock.lastCall[0].expected_version).toBe('c2')
            wrapper.unmount()
        })
    })
})
