import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick, ref } from 'vue'
import TaskPanel from '../components/TaskPanel.vue'

const apiFixtures = vi.hoisted(() => {
    const baseTask = {
        id: 'DEMO-123',
        title: 'Demo task',
        status: 'Open',
        priority: 'Medium',
        task_type: 'bug',
        reporter: '',
        assignee: '',
        due_date: '',
        effort: '',
        description: '',
        tags: [] as string[],
        sprints: [101, 999] as number[],
        relationships: {
            depends_on: ['DEMO-101'],
            blocks: [],
            related: [],
            children: [],
            fixes: [],
            parent: undefined,
            duplicate_of: undefined,
        } as any,
        comments: [] as any[],
        references: [
            {
                code: 'src/lib.rs',
                link: 'https://example.com/lib.rs',
            },
        ] as any[],
        history: [
            {
                at: '2025-09-30T00:00:00.000Z',
                actor: 'alice',
                changes: [{ field: 'title', old: 'Old title', new: 'Demo task' }],
            },
        ],
        custom_fields: { product: 'Core' },
    }

    const baseCommits = [
        {
            commit: 'abc1234',
            author: 'Bob',
            email: 'bob@example.com',
            date: '2025-09-29T10:00:00.000Z',
            message: 'Initial commit',
        },
    ]

    const clone = <T>(value: T): T => JSON.parse(JSON.stringify(value))

    const state = {
        task: clone(baseTask),
    }

    const getTaskMock = vi.fn(async () => {
        state.task = clone(baseTask)
        return clone(state.task)
    })

    const updateTaskMock = vi.fn(async (_id: string, patch: any) => {
        state.task = {
            ...state.task,
            ...patch,
            tags: patch.tags !== undefined ? [...patch.tags] : state.task.tags,
            relationships: patch.relationships !== undefined ? clone(patch.relationships) : state.task.relationships,
            custom_fields:
                patch.custom_fields !== undefined ? clone(patch.custom_fields) : clone(state.task.custom_fields),
            sprints: patch.sprints !== undefined ? [...patch.sprints] : state.task.sprints,
        }
        return clone(state.task)
    })

    const taskHistoryMock = vi.fn(async () => clone(baseCommits))
    const relationshipMutateMock = vi.fn(async (_payload: any) => ({
        changed: true,
        changed_tasks: ['DEMO-123'],
        revision: 'r2',
    }))
    const suggestTasksMock = vi.fn(async () => [{ id: 'DEMO-777', title: 'Suggested work item' }])
    const referenceSnippetMock = vi.fn(async () => ({
        path: 'src/lib.rs',
        highlight_start: 10,
        highlight_end: 12,
        lines: [
            { number: 10, text: 'fn demo() {}' },
            { number: 11, text: 'println!("hi");' },
        ],
        has_more_before: false,
        has_more_after: false,
        total_lines: 2,
    }))
    const addCommentMock = vi.fn()
    const setStatusMock = vi.fn(async (_id: string, status: string) => ({
        ...clone(baseTask),
        status,
    }))
    const listTasksMock = vi.fn(async () => [])
    const listProjectsMock = vi.fn(async () => [{ prefix: 'DEMO', name: 'Demo Project' }])
    const showConfigMock = vi.fn(async () => ({
        issue_states: ['Open', 'Closed'],
        issue_priorities: ['Low', 'Medium', 'High'],
        issue_types: ['bug', 'feature'],
        tags: ['alpha', 'beta', 'gamma'],
        custom_fields: ['product'],
        default_project: 'DEMO',
        default_status: 'Open',
        default_priority: 'Medium',
        default_type: 'bug',
        default_reporter: '',
        default_assignee: '',
        default_tags: [],
    }))
    const sprintListMock = vi.fn(async () => ({
        status: 'ok',
        count: 2,
        sprints: [
            {
                id: 101,
                label: 'Sprint 101',
                display_name: 'Sprint 101',
                state: 'active',
                planned_start: null,
                planned_end: null,
                actual_start: null,
                actual_end: null,
                computed_end: null,
                warnings: [],
            },
        ],
        missing_sprints: [999],
    }))

    const reset = () => {
        state.task = clone(baseTask)
        getTaskMock.mockReset()
        updateTaskMock.mockReset()
        taskHistoryMock.mockReset()
        relationshipMutateMock.mockClear()
        suggestTasksMock.mockReset()
        referenceSnippetMock.mockReset()
        addCommentMock.mockReset()
        setStatusMock.mockReset()
        listTasksMock.mockReset()
        listProjectsMock.mockReset()
        showConfigMock.mockReset()
        sprintListMock.mockReset()

        getTaskMock.mockImplementation(async () => {
            state.task = clone(baseTask)
            return clone(state.task)
        })
        updateTaskMock.mockImplementation(async (_id: string, patch: any) => {
            state.task = {
                ...state.task,
                ...patch,
                tags: patch.tags !== undefined ? [...patch.tags] : state.task.tags,
                relationships:
                    patch.relationships !== undefined ? clone(patch.relationships) : state.task.relationships,
                sprints: patch.sprints !== undefined ? [...patch.sprints] : state.task.sprints,
            }
            return clone(state.task)
        })
        taskHistoryMock.mockImplementation(async () => clone(baseCommits))
        suggestTasksMock.mockImplementation(async () => [{ id: 'DEMO-777', title: 'Suggested work item' }])
        referenceSnippetMock.mockImplementation(async () => ({
            path: 'src/lib.rs',
            highlight_start: 10,
            highlight_end: 12,
            lines: [
                { number: 10, text: 'fn demo() {}' },
                { number: 11, text: 'println!("hi");' },
            ],
            has_more_before: false,
            has_more_after: false,
            total_lines: 2,
        }))
        addCommentMock.mockImplementation(async () => clone(baseTask))
        setStatusMock.mockImplementation(async (_id: string, status: string) => ({
            ...clone(baseTask),
            status,
        }))
        listTasksMock.mockImplementation(async () => [])
        listProjectsMock.mockImplementation(async () => [{ prefix: 'DEMO', name: 'Demo Project' }])
        showConfigMock.mockImplementation(async () => ({
            issue_states: ['Open', 'Closed'],
            issue_priorities: ['Low', 'Medium', 'High'],
            issue_types: ['bug', 'feature'],
            tags: ['alpha', 'beta', 'gamma'],
            custom_fields: ['product'],
            default_project: 'DEMO',
            default_status: 'Open',
            default_priority: 'Medium',
            default_type: 'bug',
            default_reporter: '',
            default_assignee: '',
            default_tags: [],
        }))
        sprintListMock.mockImplementation(async () => ({
            status: 'ok',
            count: 2,
            sprints: [
                {
                    id: 101,
                    label: 'Sprint 101',
                    display_name: 'Sprint 101',
                    state: 'active',
                    planned_start: null,
                    planned_end: null,
                    actual_start: null,
                    actual_end: null,
                    computed_end: null,
                    warnings: [],
                },
            ],
            missing_sprints: [999],
        }))
    }

    reset()

    return {
        baseTask,
        state,
        clone,
        getTaskMock,
        updateTaskMock,
        taskHistoryMock,
        relationshipMutateMock,
        suggestTasksMock,
        referenceSnippetMock,
        addCommentMock,
        setStatusMock,
        listTasksMock,
        listProjectsMock,
        showConfigMock,
        sprintListMock,
        reset,
    }
})

vi.mock('../api/client', () => ({
    api: {
        whoami: vi.fn(async () => 'tester'),
        getTask: apiFixtures.getTaskMock,
        updateTask: apiFixtures.updateTaskMock,
        relationshipMutate: apiFixtures.relationshipMutateMock,
        relationshipGraph: vi.fn(async () => ({
            nodes: [],
            edges: [],
            issues: [],
            revision: 'r1',
            complete: true,
            truncated: false,
        })),
        setStatus: apiFixtures.setStatusMock,
        addTask: vi.fn(),
        addComment: apiFixtures.addCommentMock,
        addTaskLinkReference: vi.fn(async (payload: any) => {
            const id = typeof payload?.id === 'string' ? payload.id : ''
            const url = typeof payload?.url === 'string' ? payload.url.trim() : ''
            if (!id || !url) {
                return { task: apiFixtures.clone(apiFixtures.state.task), added: false }
            }

            const refs = Array.isArray(apiFixtures.state.task.references) ? apiFixtures.state.task.references : []
            const exists = refs.some((ref: any) => (typeof ref?.link === 'string' ? ref.link.trim() : '') === url)
            if (!exists) {
                refs.push({ link: url })
                apiFixtures.state.task.references = refs
            }

            return { task: apiFixtures.clone(apiFixtures.state.task), added: !exists }
        }),
        removeTaskLinkReference: vi.fn(async (payload: any) => {
            const id = typeof payload?.id === 'string' ? payload.id : ''
            const url = typeof payload?.url === 'string' ? payload.url.trim() : ''
            if (!id || !url) {
                return { task: apiFixtures.clone(apiFixtures.state.task), removed: false }
            }

            const refs = Array.isArray(apiFixtures.state.task.references) ? apiFixtures.state.task.references : []
            const next = refs.filter((ref: any) => (typeof ref?.link === 'string' ? ref.link.trim() : '') !== url)
            const removed = next.length !== refs.length
            apiFixtures.state.task.references = next

            return { task: apiFixtures.clone(apiFixtures.state.task), removed }
        }),
        taskHistory: apiFixtures.taskHistoryMock,
        suggestTasks: apiFixtures.suggestTasksMock,
        referenceSnippet: apiFixtures.referenceSnippetMock,
        listTasks: apiFixtures.listTasksMock,
        listProjects: apiFixtures.listProjectsMock,
        showConfig: apiFixtures.showConfigMock,
        inspectConfig: vi.fn(async () => ({
            effective: { remotes: {} },
            global_effective: { remotes: {} },
            global_raw: {},
            project_raw: null,
            has_global_file: false,
            project_exists: false,
            sources: {},
        })),
        sprintList: apiFixtures.sprintListMock,
    },
}))

vi.mock('../components/toast', () => ({
    showToast: vi.fn(),
}))

vi.mock('../composables/useProjects', () => {
    const refresh = vi.fn(async () => {})
    return {
        useProjects: () => ({
            projects: ref([{ prefix: 'DEMO', name: 'Demo Project' }]),
            status: ref('ready'),
            refresh,
        }),
    }
})

vi.mock('../composables/useConfig', () => {
    const refresh = vi.fn(async () => {})
    const statuses = ref(['Open', 'Closed'])
    const priorities = ref(['Low', 'Medium', 'High'])
    const types = ref(['bug', 'feature'])
    const tags = ref(['alpha', 'beta', 'gamma'])
    const customFields = ref(['product'])
    const defaults = {
        project: 'DEMO',
        status: 'Open',
        priority: 'Medium',
        type: 'bug',
        reporter: '',
        assignee: '',
        tags: [] as string[],
        customFields: { product: 'Core Systems' },
    }
    return {
        useConfig: () => ({
            statuses,
            priorities,
            types,
            tags,
            customFields,
            members: ref([] as string[]),
            defaults: { value: defaults },
            refresh,
        }),
    }
})

let configDefaults: { reporter: string }

beforeAll(async () => {
    const module = await import('../composables/useConfig')
    configDefaults = module.useConfig().defaults.value
})

const mountTaskPanel = async () => {
    const wrapper = mount(TaskPanel, {
        props: {
            open: true,
            taskId: 'DEMO-123',
        },
        global: {
            stubs: {
                Teleport: true,
            },
        },
        attachTo: document.body,
    })

    await flushPromises()
    await nextTick()
    await flushPromises()

    return wrapper
}

beforeEach(() => {
    apiFixtures.reset()
    configDefaults.reporter = ''

    try {
        localStorage.removeItem('lotar.preferences.taskPanel.showAttachments')
        localStorage.removeItem('lotar.preferences.taskPanel.showLinksInAttachments')
        localStorage.removeItem('lotar.preferences.taskPanel.autoDetectLinks')
    } catch {
        // ignore
    }
})

afterEach(() => {
    vi.useRealTimers()
    document.body.innerHTML = ''
})

describe('TaskPanel integration safeguards', () => {
    it('renders description as markdown until clicked', async () => {
        apiFixtures.baseTask.description = 'Hello **world**'
        const wrapper = await mountTaskPanel()

        const display = wrapper.find('.task-panel__description-display')
        expect(display.exists()).toBe(true)
        expect(display.find('strong').exists()).toBe(true)

        expect(wrapper.find('.task-panel__description textarea').exists()).toBe(false)

        await display.trigger('click')
        await nextTick()

        const textarea = wrapper.find('.task-panel__description textarea')
        expect(textarea.exists()).toBe(true)

        const previewToggle = wrapper.find('.task-panel__description-preview-toggle')
        expect(previewToggle.exists()).toBe(true)

        await previewToggle.trigger('click')
        await nextTick()

        expect(wrapper.find('.task-panel__description-preview').exists()).toBe(true)
        expect(wrapper.find('.task-panel__description textarea').exists()).toBe(false)
    })

    it('saves description when leaving the editor', async () => {
        apiFixtures.baseTask.description = 'Initial'
        const wrapper = await mountTaskPanel()
        apiFixtures.updateTaskMock.mockClear()

        await wrapper.find('.task-panel__description-display').trigger('click')
        await nextTick()

        const textarea = wrapper.find('.task-panel__description textarea')
        await textarea.setValue('Updated')

        ;(textarea.element as HTMLTextAreaElement).focus()

        const closeButton = wrapper.find('button[aria-label="Close panel"]')
        expect(closeButton.exists()).toBe(true)

        ;(closeButton.element as HTMLButtonElement).focus()
        await new Promise((resolve) => setTimeout(resolve, 0))
        await flushPromises()

        expect(apiFixtures.updateTaskMock).toHaveBeenCalled()
        expect(apiFixtures.updateTaskMock.mock.calls.some((call) => call[1]?.description === 'Updated')).toBe(true)
    })

    it('updates tags via API when a suggestion is chosen', async () => {
        const wrapper = await mountTaskPanel()
        apiFixtures.updateTaskMock.mockClear()

        const tagSection = wrapper.find('.task-panel__tags-section')
        const tagAddButton = tagSection.find('[data-testid="tags-add"]')
        expect(tagAddButton.exists()).toBe(true)
        await tagAddButton.trigger('click')
        await nextTick()

        const tagDialog = wrapper.find('[data-testid="tag-dialog"]')
        expect(tagDialog.exists()).toBe(true)

        const tagInput = tagDialog.find('#task-panel-tags-input')
        expect(tagInput.exists()).toBe(true)

        await tagInput.trigger('focus')
        await tagInput.setValue('al')
        await nextTick()

        const suggestions = tagDialog.findAll('.task-panel__tag-suggestion')
        expect(suggestions.length).toBeGreaterThan(0)

        await suggestions[0]!.trigger('click')
        await flushPromises()

        const closeButton = tagDialog.find('[data-testid="tag-dialog-done"]')
        expect(closeButton.exists()).toBe(true)
        await closeButton.trigger('click')

        expect((wrapper.vm as any).form.tags).toContain('alpha')
        expect(apiFixtures.updateTaskMock).toHaveBeenCalledTimes(1)
        expect(apiFixtures.updateTaskMock.mock.calls[0]![1]).toMatchObject({ tags: ['alpha'] })

        wrapper.unmount()
    })

    it('shows the task tags inside the tag dialog as they are added and removed', async () => {
        const wrapper = await mountTaskPanel()

        await wrapper.get('[data-testid="tags-add"]').trigger('click')
        await nextTick()
        const tagDialog = wrapper.get('[data-testid="tag-dialog"]')
        const current = () => wrapper.get('[data-testid="tag-dialog-current"]')
        expect(current().text()).toContain('No tags yet')

        const tagInput = tagDialog.get('#task-panel-tags-input')
        await tagInput.setValue('alpha')
        await tagInput.trigger('keydown', { key: 'Enter' })
        await flushPromises()

        const added = current().findAll('.task-panel__tag')
        expect(added.map((chip) => chip.get('.task-panel__tag-label').text())).toEqual(['alpha'])
        expect(added[0]!.classes()).toContain('task-panel__tag--recent')
        expect(current().attributes('aria-live')).toBe('polite')

        await current().get('button[aria-label="Remove alpha"]').trigger('click')
        await flushPromises()
        expect(current().findAll('.task-panel__tag')).toHaveLength(0)
        expect((wrapper.vm as any).form.tags).toEqual([])

        wrapper.unmount()
    })

    it('adds relationship chips atomically without saving a stale whole map', async () => {
        vi.useFakeTimers()
        const wrapper = await mountTaskPanel()
        apiFixtures.updateTaskMock.mockClear()

        const relationshipsTab = wrapper.findAll('.task-panel__tab').find((tab) => tab.text().includes('Relationships'))
        expect(relationshipsTab).toBeTruthy()
        await relationshipsTab!.trigger('click')
        await nextTick()

        await wrapper.get('section[aria-label="Depends on"] .relationship-add-toggle').trigger('click')
        const dependsInput = wrapper.find('section[aria-label="Depends on"] input')
        expect(dependsInput.exists()).toBe(true)

        await dependsInput.trigger('blur')
        await flushPromises()
        expect(apiFixtures.updateTaskMock).not.toHaveBeenCalled()

        await dependsInput.setValue('99')
        await nextTick()

        vi.runAllTimers()
        await flushPromises()

        const suggestionItems = wrapper.findAll('section[aria-label="Depends on"] [role="option"] button')
        expect(suggestionItems.length).toBeGreaterThan(0)

        apiFixtures.getTaskMock.mockImplementation(async () =>
            apiFixtures.clone({
                ...apiFixtures.state.task,
                relationships: { ...apiFixtures.state.task.relationships, depends_on: ['DEMO-101', 'DEMO-777'] },
            }),
        )
        await suggestionItems[0]!.trigger('click')
        await flushPromises()

        expect(apiFixtures.updateTaskMock).not.toHaveBeenCalled()
        expect(apiFixtures.relationshipMutateMock).toHaveBeenCalledExactlyOnceWith({
            source: 'DEMO-123',
            target: 'DEMO-777',
            kind: 'depends_on',
            operation: 'add',
        })
        expect(wrapper.get('section[aria-label="Depends on"]').text()).toContain('DEMO-777')

        wrapper.unmount()
    })

    it('shows commit entries in the commits tab and refreshes on demand', async () => {
        const wrapper = await mountTaskPanel()
        await flushPromises()

        const commitsTab = wrapper.findAll('.task-panel__tab').find((tab) => tab.text().includes('Commits'))
        expect(commitsTab).toBeTruthy()
        await commitsTab!.trigger('click')
        await nextTick()

        const commitEntries = wrapper.findAll('.task-panel__commits-list .task-panel__history-item')
        expect(commitEntries.length).toBeGreaterThan(0)

        apiFixtures.taskHistoryMock.mockClear()
        const refreshButton = wrapper.find('button[aria-label="Refresh commits"]')
        expect(refreshButton.exists()).toBe(true)
        await refreshButton.trigger('click')
        await flushPromises()

        expect(apiFixtures.taskHistoryMock).toHaveBeenCalledTimes(1)

        wrapper.unmount()
    })

    it('shows the task while commit history hangs, then the history error on its own (DEV-466)', async () => {
        let failHistory: (error: Error) => void = () => {}
        apiFixtures.taskHistoryMock.mockImplementation(() => new Promise((_, reject) => (failHistory = reject)))
        const wrapper = await mountTaskPanel()
        await flushPromises()

        expect(wrapper.find('.task-panel__loading').exists()).toBe(false)
        const commitsTab = wrapper.findAll('.task-panel__tab').find((tab) => tab.text().includes('Commits'))
        await commitsTab!.trigger('click')
        await nextTick()
        expect(wrapper.text()).toContain('Loading commits…')

        failHistory(new Error('git did not finish within 20s'))
        await flushPromises()
        expect(wrapper.find('.task-panel__commits-error').text()).toContain('git did not finish within 20s')
        expect(wrapper.find('.task-panel__loading').exists()).toBe(false)

        wrapper.unmount()
    })

    it('renders sprint assignments with missing indicators', async () => {
        const wrapper = await mountTaskPanel()
        await flushPromises()

        const sprintGroup = wrapper.findAll('legend').find((legend) => legend.text() === 'Sprints')
        expect(sprintGroup).toBeTruthy()

        const sprintChips = wrapper.findAll('.task-panel__sprint-chip')
        expect(sprintChips.length).toBe(2)
        expect(sprintChips[0]!.text()).toContain('#101')
        expect(sprintChips[0]!.classes()).toContain('task-panel__sprint-chip--active')
        expect(sprintChips[1]!.text()).toContain('#999')
        expect(sprintChips[1]!.classes()).toContain('task-panel__sprint-chip--missing')

        const warning = wrapper.find('.task-panel__sprint-warning')
        expect(warning.exists()).toBe(true)
        expect(warning.text()).toContain('#999')

        wrapper.unmount()
    })

    it('resolves @me reporter defaults to the current identity in create mode', async () => {
        configDefaults.reporter = '@me'

        const wrapper = mount(TaskPanel, {
            props: {
                open: true,
                taskId: 'new',
            },
            global: {
                stubs: {
                    Teleport: true,
                },
            },
            attachTo: document.body,
        })

        await flushPromises()
        await nextTick()
        await flushPromises()

        expect((wrapper.vm as any).form.reporter).toBe('tester')

        wrapper.unmount()
    })

    it('prefills a valid initialStatus in create mode', async () => {
        const wrapper = mount(TaskPanel, {
            props: {
                open: true,
                taskId: 'new',
                initialStatus: 'Closed',
            },
            global: {
                stubs: {
                    Teleport: true,
                },
            },
            attachTo: document.body,
        })

        await flushPromises()
        await nextTick()
        await flushPromises()

        expect((wrapper.vm as any).form.status).toBe('Closed')

        wrapper.unmount()
    })

    it('ignores an initialStatus the project does not define', async () => {
        const wrapper = mount(TaskPanel, {
            props: {
                open: true,
                taskId: 'new',
                initialStatus: 'Bogus',
            },
            global: {
                stubs: {
                    Teleport: true,
                },
            },
            attachTo: document.body,
        })

        await flushPromises()
        await nextTick()
        await flushPromises()

        expect((wrapper.vm as any).form.status).toBe('Open')

        wrapper.unmount()
    })

    it('prefills initialDueDate in create mode', async () => {
        const wrapper = mount(TaskPanel, {
            props: {
                open: true,
                taskId: 'new',
                initialDueDate: '2026-09-09',
            },
            global: {
                stubs: {
                    Teleport: true,
                },
            },
            attachTo: document.body,
        })

        await flushPromises()
        await nextTick()
        await flushPromises()

        expect((wrapper.vm as any).form.due_date).toBe('2026-09-09')

        wrapper.unmount()
    })
})

describe('TaskPanel attachments-area link preferences', () => {
    it('hides the entire attachments area when showAttachments is disabled', async () => {
        localStorage.setItem('lotar.preferences.taskPanel.showAttachments', 'false')
        localStorage.setItem('lotar.preferences.taskPanel.showLinksInAttachments', 'true')
        localStorage.setItem('lotar.preferences.taskPanel.autoDetectLinks', 'true')

        apiFixtures.baseTask.references = [{ link: 'https://example.com/foo' }] as any
        const wrapper = await mountTaskPanel()

        expect(wrapper.find('.task-panel__attachments').exists()).toBe(false)
    })

    it('keeps managed attachments visible when showLinksInAttachments is disabled', async () => {
        localStorage.setItem('lotar.preferences.taskPanel.showAttachments', 'true')
        localStorage.setItem('lotar.preferences.taskPanel.showLinksInAttachments', 'false')
        localStorage.setItem('lotar.preferences.taskPanel.autoDetectLinks', 'false')

        // DEV-61: managed blobs live under the typed `attachment` key.
        apiFixtures.baseTask.references = [
            { attachment: 'demo/attachment.txt' },
            { link: 'https://example.com/foo' },
        ] as any
        const wrapper = await mountTaskPanel()

        const attachmentsArea = wrapper.find('.task-panel__attachments')
        expect(attachmentsArea.exists()).toBe(true)
        expect(attachmentsArea.text()).toContain('Attachments')
        expect(attachmentsArea.text()).not.toContain('Links')
    })

    it('shows link references in the attachments area by default', async () => {
        apiFixtures.baseTask.references = [{ link: 'https://example.com/foo' }] as any
        const wrapper = await mountTaskPanel()

        const attachmentsArea = wrapper.find('.task-panel__attachments')
        expect(attachmentsArea.exists()).toBe(true)
        expect(attachmentsArea.text()).toContain('Links')
        expect(attachmentsArea.text()).toContain('example.com')
    })
})

describe('TaskPanel references manual link add', () => {
    it('adds a link reference via the dialog', async () => {
        const wrapper = await mountTaskPanel()

        const tabs = wrapper.findAll('button.task-panel__tab')
        const referencesTab = tabs.find((tab) => tab.text().trim() === 'References')
        expect(referencesTab).toBeTruthy()
        await referencesTab!.trigger('click')
        await nextTick()

        const addButton = wrapper.find('[data-testid="references-add"]')
        expect(addButton.exists()).toBe(true)
        await addButton.trigger('click')
        await nextTick()

        const dialog = wrapper.find('[data-testid="references-add-dialog"]')
        expect(dialog.exists()).toBe(true)

        const input = dialog.find('#task-panel-add-link-input')
        expect(input.exists()).toBe(true)
        await input.setValue('https://example.com/manual')

        await dialog.find('form').trigger('submit')
        await flushPromises()

        const { api } = await import('../api/client')
        expect((api as any).addTaskLinkReference).toHaveBeenCalled()

        // Should show up in the references list.
        expect(wrapper.text()).toContain('https://example.com/manual')
    })

    it('removes a link reference via the references list', async () => {
        localStorage.setItem('lotar.preferences.taskPanel.showAttachments', 'true')
        localStorage.setItem('lotar.preferences.taskPanel.showLinksInAttachments', 'true')

        apiFixtures.baseTask.references = [{ link: 'https://example.com/foo' }] as any
        const wrapper = await mountTaskPanel()

        const attachmentsArea = wrapper.find('.task-panel__attachments')
        expect(attachmentsArea.exists()).toBe(true)
        expect(attachmentsArea.text()).toContain('example.com')

        const tabs = wrapper.findAll('button.task-panel__tab')
        const referencesTab = tabs.find((tab) => tab.text().trim() === 'References')
        expect(referencesTab).toBeTruthy()
        await referencesTab!.trigger('click')
        await nextTick()

        const referenceItem = wrapper
            .findAll('.task-panel__reference-item')
            .find((item) =>
                item
                    .findAll('a.task-panel__reference-link')
                    .some((link) => link.attributes('href') === 'https://example.com/foo'),
            )
        expect(referenceItem).toBeTruthy()

        const removeButton = referenceItem!.find('button[aria-label^="Remove link "]')
        expect(removeButton.exists()).toBe(true)
        await removeButton.trigger('click')
        await flushPromises()

        const { api } = await import('../api/client')
        expect((api as any).removeTaskLinkReference).toHaveBeenCalledWith({
            id: 'DEMO-123',
            url: 'https://example.com/foo',
        })

        expect(wrapper.text()).not.toContain('https://example.com/foo')
        const attachmentsAfter = wrapper.find('.task-panel__attachments')
        if (attachmentsAfter.exists()) {
            expect(attachmentsAfter.text()).not.toContain('example.com')
        }
    })
})
