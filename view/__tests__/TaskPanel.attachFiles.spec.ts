import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick, ref } from 'vue'
import TaskPanel from '../components/TaskPanel.vue'

const last = <T>(items: T[]): T => items[items.length - 1]!
import { namePastedFiles } from '../composables/task-panel/useTaskPanelAttachmentDrop'

// DEV-216: files can be attached with a picker and by pasting (screenshots),
// not only by drag and drop, and the panel says so even before the first file.
const apiFixtures = vi.hoisted(() => {
    const makeTask = (id: string): any => ({
        id,
        title: `Task ${id}`,
        status: 'Open',
        priority: 'Medium',
        task_type: 'bug',
        reporter: '',
        assignee: '',
        due_date: '',
        effort: '',
        description: '',
        tags: [] as string[],
        relationships: {
            depends_on: [],
            blocks: [],
            related: [],
            children: [],
            fixes: [],
            parent: undefined,
            duplicate_of: undefined,
        } as any,
        comments: [] as any[],
        references: [] as any[],
        history: [] as any[],
        custom_fields: {},
    })

    const clone = <T>(value: T): T => JSON.parse(JSON.stringify(value))

    const state = {
        taskGate: Promise.resolve(),
        configGate: Promise.resolve(),
        tasks: { 'TP-1': makeTask('TP-1'), 'TP-2': makeTask('TP-2') } as Record<string, any>,
    }

    const getTaskMock = vi.fn(async (id: string) => {
        await state.taskGate
        return clone(state.tasks[id] ?? makeTask(id))
    })
    const updateTaskMock = vi.fn(async (id: string, patch: any) => ({
        ...clone(state.tasks[id] ?? makeTask(id)),
        ...patch,
    }))
    const configRefreshMock = vi.fn(async () => {
        await state.configGate
    })
    const uploadTaskAttachmentMock = vi.fn(async (payload: { id: string; filename: string }) => {
        const task = state.tasks[payload.id] ?? makeTask(payload.id)
        task.references = [...(task.references as any[]), { attachment: 'early.0123456789abcdef0123456789abcdef.bin' }]
        return {
            stored_path: 'early.0123456789abcdef0123456789abcdef.bin',
            attached: true,
            task: clone(task),
        }
    })
    const addTaskLinkReferenceMock = vi.fn(async (payload: { id: string; url: string }) => {
        const task = state.tasks[payload.id] ?? makeTask(payload.id)
        task.references = [...(task.references as any[]), { link: payload.url }]
        return { task: clone(task), added: true }
    })

    const reset = () => {
        state.taskGate = Promise.resolve()
        state.configGate = Promise.resolve()
        state.tasks = { 'TP-1': makeTask('TP-1'), 'TP-2': makeTask('TP-2') }
        getTaskMock.mockClear()
        updateTaskMock.mockClear()
        configRefreshMock.mockClear()
        uploadTaskAttachmentMock.mockClear()
        addTaskLinkReferenceMock.mockClear()
    }

    reset()

    return {
        state,
        reset,
        makeTask,
        getTaskMock,
        updateTaskMock,
        configRefreshMock,
        uploadTaskAttachmentMock,
        addTaskLinkReferenceMock,
    }
})

const showToastMock = vi.hoisted(() => vi.fn(() => 1))

const extraMocks = vi.hoisted(() => ({
    removeTaskAttachment: vi.fn(async (payload: { id: string; stored_path: string }) => ({
        task: { id: payload.id, title: 'Task', references: [] },
        deleted: true,
        still_referenced: false,
    })),
    // The server answers with the whole task.
    reorderTaskAttachments: vi.fn(async (payload: { id: string; attachments: string[] }) => ({
        ...apiFixtures.makeTask(payload.id),
        references: payload.attachments.map((attachment) => ({ attachment })),
    })),
    attachmentInfo: vi.fn(async () => ({
        items: [{ attachment: 'one.0123456789abcdef0123456789abcdef.png', size: 2048, width: 640, height: 480 }],
    })),
}))

vi.mock('../api/client', () => ({
    api: {
        whoami: vi.fn(async () => 'tester'),
        getTask: apiFixtures.getTaskMock,
        updateTask: apiFixtures.updateTaskMock,
        setStatus: vi.fn(),
        addTask: vi.fn(),
        addComment: vi.fn(),
        updateComment: vi.fn(),
        taskHistory: vi.fn(async () => []),
        suggestTasks: vi.fn(async () => []),
        suggestReferenceFiles: vi.fn(async () => []),
        referenceSnippet: vi.fn(),
        addTaskLinkReference: apiFixtures.addTaskLinkReferenceMock,
        removeTaskLinkReference: vi.fn(),
        addTaskCodeReference: vi.fn(),
        removeTaskCodeReference: vi.fn(),
        addTaskReference: vi.fn(),
        removeTaskReference: vi.fn(),
        listTasks: vi.fn(async () => []),
        listProjects: vi.fn(async () => [{ prefix: 'TP', name: 'Typed Project' }]),
        showConfig: vi.fn(async () => ({})),
        inspectConfig: vi.fn(async () => ({
            effective: { remotes: {} },
            global_effective: { remotes: {} },
            global_raw: {},
            project_raw: null,
            has_global_file: false,
            project_exists: false,
            sources: {},
        })),
        uploadTaskAttachment: apiFixtures.uploadTaskAttachmentMock,
        removeTaskAttachment: extraMocks.removeTaskAttachment,
        reorderTaskAttachments: extraMocks.reorderTaskAttachments,
        attachmentInfo: extraMocks.attachmentInfo,
        addTaskFileReference: vi.fn(),
        removeTaskFileReference: vi.fn(),
    },
}))

vi.mock('../components/toast', () => ({
    showToast: showToastMock,
    dismissToast: vi.fn(),
}))

vi.mock('../composables/useProjects', () => {
    const refresh = vi.fn(async () => {})
    return {
        useProjects: () => ({
            projects: ref([{ prefix: 'TP', name: 'Typed Project' }]),
            status: ref('ready'),
            refresh,
        }),
    }
})

vi.mock('../composables/useConfig', () => {
    return {
        useConfig: () => ({
            cfg: ref(null),
            loading: ref(false),
            error: ref(null),
            statuses: ref(['Open', 'Closed']),
            priorities: ref(['Low', 'Medium', 'High']),
            types: ref(['bug', 'feature']),
            tags: ref([]),
            customFields: ref([]),
            offeredCustomFields: ref([]),
            members: ref([] as string[]),
            defaults: {
                value: {
                    project: 'TP',
                    status: 'Open',
                    priority: 'Medium',
                    type: 'bug',
                    reporter: '',
                    assignee: '',
                    tags: [] as string[],
                    customFields: {},
                },
            },
            sprintDefaults: { value: {} },
            attachmentsDir: ref('@attachments'),
            refresh: apiFixtures.configRefreshMock,
        }),
    }
})

const drains = async () => {
    // jsdom's FileReader fires its load event on a macrotask.
    for (let i = 0; i < 10; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 0))
    }
    await flushPromises()
    await nextTick()
}

const mountPanel = async (taskId: string | null) => {
    const wrapper = mount(TaskPanel, {
        props: { open: true, taskId },
        global: { stubs: { Teleport: true } },
        attachTo: document.body,
    })
    await drains()
    return wrapper
}

function paste(target: EventTarget, files: File[], types: string[] = ['Files']) {
    const event = new Event('paste', { bubbles: true, cancelable: true })
    Object.defineProperty(event, 'clipboardData', { value: { files, types } })
    target.dispatchEvent(event)
    return event
}

const png = () => new File([new Uint8Array([137, 80, 78, 71])], 'image.png', { type: 'image/png' })

let wrappers: Array<ReturnType<typeof mount>> = []

beforeEach(() => {
    apiFixtures.reset()
    showToastMock.mockClear()
    wrappers = []
})

afterEach(() => {
    wrappers.forEach((wrapper) => wrapper.unmount())
    document.body.innerHTML = ''
})

describe('attaching files from the task panel', () => {
    it('offers an Attach button and a drop/paste hint before the first file', async () => {
        const wrapper = await mountPanel('TP-1')
        wrappers.push(wrapper)
        expect(wrapper.find('.task-panel__attach-button').exists()).toBe(true)
        expect(wrapper.find('.task-panel__attachments-empty').text()).toContain('paste a screenshot')
    })

    it('uploads files chosen with the picker', async () => {
        const wrapper = await mountPanel('TP-1')
        wrappers.push(wrapper)
        const input = wrapper.find('input[data-testid="attachment-picker"]')
        const file = new File(['spec'], 'spec.pdf', { type: 'application/pdf' })
        Object.defineProperty(input.element, 'files', { value: [file], configurable: true })
        await input.trigger('change')
        await drains()
        expect(apiFixtures.uploadTaskAttachmentMock).toHaveBeenCalledTimes(1)
        expect(apiFixtures.uploadTaskAttachmentMock.mock.calls[0]![0]).toMatchObject({
            id: 'TP-1',
            filename: 'spec.pdf',
        })
        expect(wrapper.find('.task-panel__attachments-empty').exists()).toBe(false)
    })

    it('attaches a pasted screenshot under a findable name', async () => {
        const wrapper = await mountPanel('TP-1')
        wrappers.push(wrapper)
        const event = paste(wrapper.find('.task-panel').element, [png()])
        expect(event.defaultPrevented).toBe(true)
        await drains()
        expect(apiFixtures.uploadTaskAttachmentMock).toHaveBeenCalledTimes(1)
        expect(apiFixtures.uploadTaskAttachmentMock.mock.calls[0]![0].filename).toMatch(
            /^pasted-\d{4}-\d{2}-\d{2}-\d{6}\.png$/,
        )
    })

    it('leaves text pastes into fields alone', async () => {
        const wrapper = await mountPanel('TP-1')
        wrappers.push(wrapper)
        const field = wrapper.find('input').element
        const event = paste(field, [png()], ['text/plain', 'Files'])
        expect(event.defaultPrevented).toBe(false)
        await drains()
        expect(apiFixtures.uploadTaskAttachmentMock).not.toHaveBeenCalled()
    })

    it('keeps files added while creating and uploads them once the task exists (DEV-244)', async () => {
        const { api } = await import('../api/client')
        ;(api.addTask as any).mockResolvedValue({ ...apiFixtures.makeTask('TP-9'), title: 'New one' })
        const wrapper = await mountPanel(null)
        wrappers.push(wrapper)
        expect(wrapper.find('.task-panel__attach-button').exists()).toBe(true)
        paste(wrapper.find('.task-panel').element, [png()])
        await drains()
        expect(apiFixtures.uploadTaskAttachmentMock).not.toHaveBeenCalled()
        expect(showToastMock).not.toHaveBeenCalledWith('Save the task before attaching files')
        const staged = wrapper.find('[data-testid="staged-attachments"]')
        expect(staged.text()).toMatch(/pasted-.*\.png/)
        await staged.find('button').trigger('click')
        expect(wrapper.find('[data-testid="staged-attachments"]').exists()).toBe(false)
        paste(wrapper.find('.task-panel').element, [png()])
        await drains()

        const vm = wrapper.vm as any
        vm.form.title = 'New one'
        vm.form.project = 'TP'
        await nextTick()
        await vm.handleSubmit()
        await drains()
        expect(apiFixtures.uploadTaskAttachmentMock).toHaveBeenCalledTimes(1)
        expect(apiFixtures.uploadTaskAttachmentMock.mock.calls[0]![0]).toMatchObject({ id: 'TP-9' })
        expect(showToastMock).toHaveBeenCalledWith(
            'Task TP-9',
            'Created TP-9',
            6000,
            expect.objectContaining({ label: 'Open' }),
        )
    })
})

describe('namePastedFiles', () => {
    it('renames generic clipboard names and keeps real ones', () => {
        const now = new Date(2026, 9, 26, 21, 30, 5)
        const named = namePastedFiles([png(), new File(['x'], 'design.png'), new File(['y'], 'image.jpeg')], now)
        expect(named.map((file) => file.name)).toEqual([
            'pasted-2026-10-26-213005-1.png',
            'design.png',
            'pasted-2026-10-26-213005-2.jpg',
        ])
        expect(namePastedFiles([png()], now)[0]!.name).toBe('pasted-2026-10-26-213005.png')
    })
})

const HASH = '0123456789abcdef0123456789abcdef'
const ONE = `one.${HASH}.png`
const TWO = `two.${HASH.replace('0', '1')}.png`
const DOC = `spec.${HASH.replace('0', '2')}.pdf`

async function mountWithFiles() {
    apiFixtures.state.tasks['TP-1']!.references = [{ attachment: ONE }, { attachment: DOC }, { attachment: TWO }]
    const wrapper = await mountPanel('TP-1')
    wrappers.push(wrapper)
    return wrapper
}

describe('working with attached files', () => {
    beforeEach(() => {
        Object.values(extraMocks).forEach((mock) => mock.mockClear())
    })

    it('marks the cover, makes another image the cover, and shows sizes in tooltips', async () => {
        const wrapper = await mountWithFiles()
        const items = wrapper.findAll('.task-panel__gallery-item')
        expect(items).toHaveLength(2)
        expect(items[0]!.find('.task-panel__cover-badge').exists()).toBe(true)
        expect(items[0]!.find('a').attributes('title')).toBe('one.png · 640×480 · 2.0 KB')

        await items[1]!.find('button[aria-label="Use two.png as cover"]').trigger('click')
        await drains()
        expect(extraMocks.reorderTaskAttachments).toHaveBeenCalledWith({ id: 'TP-1', attachments: [TWO, DOC, ONE] })
        expect(wrapper.findAll('.task-panel__gallery-name').map((name) => name.text())).toEqual(['two.png', 'one.png'])
    })

    it('opens the viewer on click but leaves modified clicks to the browser', async () => {
        const wrapper = await mountWithFiles()
        const link = wrapper.findAll('.task-panel__gallery-link')[1]!
        await link.trigger('click', { metaKey: true })
        expect(wrapper.find('.attachment-viewer').exists()).toBe(false)
        await link.trigger('click')
        expect(wrapper.find('.attachment-viewer').exists()).toBe(true)
        expect(wrapper.find('.attachment-viewer__count').text()).toBe('2 / 3')
    })

    it('names each remove button after its file', async () => {
        const wrapper = await mountWithFiles()
        const names = wrapper.findAll('.task-panel__attachment-remove').map((button) => button.attributes('aria-label'))
        expect(names).toEqual(['Remove attachment one.png', 'Remove attachment two.png', 'Remove attachment spec.pdf'])
    })

    it('hides a removed file at once, offers Undo, and sends the removal when the panel closes', async () => {
        const wrapper = await mountWithFiles()
        await wrapper
            .findAll('.task-panel__gallery-item')[0]!
            .find('button[aria-label^="Remove attachment "]')
            .trigger('click')
        expect(wrapper.findAll('.task-panel__gallery-item')).toHaveLength(1)
        expect(extraMocks.removeTaskAttachment).not.toHaveBeenCalled()

        const toast = last(showToastMock.mock.calls) as unknown as [
            string,
            unknown,
            number,
            { label: string; run: () => void },
        ]
        expect(toast[0]).toBe('Removed one.png')
        expect(toast[3].label).toBe('Undo')
        toast[3].run()
        await nextTick()
        expect(wrapper.findAll('.task-panel__gallery-item')).toHaveLength(2)

        await wrapper
            .findAll('.task-panel__gallery-item')[0]!
            .find('button[aria-label^="Remove attachment "]')
            .trigger('click')
        await wrapper.setProps({ open: false })
        await drains()
        expect(extraMocks.removeTaskAttachment).toHaveBeenCalledTimes(1)
        expect(extraMocks.removeTaskAttachment).toHaveBeenCalledWith({ id: 'TP-1', stored_path: ONE })
    })

    it('links a screenshot pasted into the description', async () => {
        const wrapper = await mountPanel('TP-1')
        wrappers.push(wrapper)
        await wrapper.find('.task-panel__description-display').trigger('click')
        await nextTick()
        const textarea = wrapper.find('.task-panel__description-body textarea')
        await textarea.setValue('Steps: ')
        ;(textarea.element as HTMLTextAreaElement).setSelectionRange(7, 7)
        const event = paste(textarea.element, [png()])
        expect(event.defaultPrevented).toBe(true)
        await drains()
        expect(apiFixtures.uploadTaskAttachmentMock).toHaveBeenCalledTimes(1)
        expect((textarea.element as HTMLTextAreaElement).value).toBe(`Steps: [early.bin](attachment:early.${HASH}.bin)`)
    })

    describe('with an upload still running (DEV-2554)', () => {
        const LINK = `[early.bin](attachment:early.${HASH}.bin)`

        async function openDescription(text: string, start: number, end = start) {
            apiFixtures.state.tasks['TP-1']!.description = text
            const wrapper = await mountPanel('TP-1')
            wrappers.push(wrapper)
            await wrapper.find('.task-panel__description-display').trigger('click')
            await nextTick()
            const field = wrapper.find('.task-panel__description-body textarea').element as HTMLTextAreaElement
            field.focus()
            field.setSelectionRange(start, end)
            return { wrapper, field }
        }

        /** Pastes a file and keeps its upload open until the returned function runs. */
        async function pasteHeld(field: HTMLTextAreaElement, files = [png()], storedPath?: string) {
            const upload = apiFixtures.uploadTaskAttachmentMock.getMockImplementation()!
            let release!: (fails: boolean) => void
            const held = new Promise<boolean>((resolve) => (release = resolve))
            apiFixtures.uploadTaskAttachmentMock.mockImplementationOnce(async (payload) => {
                if (await held) throw new Error('upload failed')
                const response = await upload(payload)
                return storedPath ? { ...response, stored_path: storedPath } : response
            })
            // Reading a file takes real time, more on a busy machine.
            const before = apiFixtures.uploadTaskAttachmentMock.mock.calls.length
            const uploadsStarted = (count: number) =>
                vi.waitFor(() =>
                    expect(apiFixtures.uploadTaskAttachmentMock.mock.calls.length).toBeGreaterThanOrEqual(
                        before + count,
                    ),
                )
            paste(field, files)
            await uploadsStarted(1)
            return async (fails = false) => {
                release(fails)
                await uploadsStarted(files.length)
                await drains()
            }
        }

        /** Types like a browser: one input event a character, replacing the selection. */
        function type(field: HTMLTextAreaElement, text: string) {
            for (const character of text) {
                field.setRangeText(character, field.selectionStart, field.selectionEnd, 'end')
                field.dispatchEvent(new Event('input', { bubbles: true }))
            }
        }

        function remove(field: HTMLTextAreaElement, start: number, end: number) {
            field.setRangeText('', start, end, 'end')
            field.dispatchEvent(new Event('input', { bubbles: true }))
        }

        it('keeps text typed over the selection', async () => {
            const { field } = await openDescription('replace me', 0, 10)
            const finish = await pasteHeld(field)
            type(field, 'my new words')
            await finish()
            expect(field.value).toBe(`${LINK}my new words`)
        })

        it('moves the link with text typed in front, and leaves the cursor there', async () => {
            const { field } = await openDescription('end', 3)
            const finish = await pasteHeld(field)
            field.setSelectionRange(0, 0)
            type(field, 'Start of text. ')
            await finish()
            expect(field.value).toBe(`Start of text. end${LINK}`)
            expect(field.selectionStart).toBe(15)
            expect(field.selectionEnd).toBe(15)
        })

        it('replaces the selection when nothing was typed, or only text around it', async () => {
            const { field } = await openDescription('a replace b', 2, 9)
            const finish = await pasteHeld(field)
            field.setSelectionRange(0, 0)
            type(field, 'so ')
            field.setSelectionRange(field.value.length, field.value.length)
            type(field, ' c')
            await finish()
            expect(field.value).toBe(`so a ${LINK} b c`)

            field.setSelectionRange(0, 2)
            await (
                await pasteHeld(field)
            )()
            expect(field.value).toBe(`${LINK} a ${LINK} b c`)
            expect(field.selectionEnd).toBe(LINK.length)
        })

        it('keeps a selection the user edited inside', async () => {
            const { field } = await openDescription('replace me', 0, 10)
            const finish = await pasteHeld(field)
            field.setSelectionRange(8, 8)
            type(field, 'only ')
            await finish()
            expect(field.value).toBe(`${LINK}replace only me`)
        })

        it('follows deleted text, also among equal letters', async () => {
            const { field } = await openDescription('aaaa aaaa', 5)
            const finish = await pasteHeld(field)
            remove(field, 1, 3)
            field.setSelectionRange(3, 3)
            type(field, 'a')
            await finish()
            expect(field.value).toBe(`aa ${LINK}aaaaa`)
        })

        it('does not split a word finished during the upload', async () => {
            const { field } = await openDescription('See scr', 7)
            const finish = await pasteHeld(field)
            type(field, 'een now')
            await finish()
            expect(field.value).toBe(`See screen${LINK} now`)
        })

        it('links two pastes at one place in the order they were pasted', async () => {
            const { field } = await openDescription('x', 1)
            const first = await pasteHeld(field, [png()], ONE)
            const second = await pasteHeld(field, [png()], TWO)
            await first()
            expect(field.value).toBe(`x![one.png](attachment:${ONE})`)
            await second()
            expect(field.value).toBe(`x![one.png](attachment:${ONE})![two.png](attachment:${TWO})`)
        })

        it('keeps that order when the later upload finishes first', async () => {
            const { field } = await openDescription('x', 1)
            const first = await pasteHeld(field, [png()], ONE)
            const second = await pasteHeld(field, [png()], TWO)
            await second()
            await first()
            expect(field.value).toBe(`x![one.png](attachment:${ONE})![two.png](attachment:${TWO})`)
        })

        it('leaves the description alone when the upload fails', async () => {
            const { field } = await openDescription('replace me', 0, 7)
            const finish = await pasteHeld(field)
            field.setSelectionRange(10, 10)
            type(field, ' now')
            await finish(true)
            expect(field.value).toBe('replace me now')
        })

        it('links only the stored ones of several files', async () => {
            const { field } = await openDescription('end', 3)
            const finish = await pasteHeld(field, [png(), new File(['x'], 'two.bin')])
            field.setSelectionRange(0, 0)
            type(field, 'The ')
            await finish(true)
            expect(field.value).toBe(`The end${LINK}`)
        })

        it('saves the link when the editor closed during the upload', async () => {
            const { wrapper, field } = await openDescription('end', 3)
            const finish = await pasteHeld(field)
            field.setSelectionRange(0, 0)
            type(field, 'The ')
            field.blur()
            await drains()
            apiFixtures.state.tasks['TP-1']!.description = 'The end'
            expect(wrapper.find('.task-panel__description-display').exists()).toBe(true)
            await finish()
            expect(last(apiFixtures.updateTaskMock.mock.calls)[1]).toEqual({ description: `The end${LINK}` })
        })

        it.each([
            ['the cursor at the end', 11, 11, `foo bar baz${LINK}`],
            ['a selected word', 4, 7, `foo ${LINK} baz`],
        ])('keeps the place when a title save is answered meanwhile, with %s', async (_case, start, end, expected) => {
            const { wrapper, field } = await openDescription('foo', 3)
            let answer!: () => void
            const held = new Promise<void>((resolve) => (answer = resolve))
            apiFixtures.updateTaskMock.mockImplementationOnce(async (id: string, patch: any) => {
                await held
                Object.assign(apiFixtures.state.tasks[id], { title: patch.title })
                return structuredClone(apiFixtures.state.tasks[id])
            })
            const vm = wrapper.vm as any
            vm.form.title = 'New title'
            void vm.onFieldBlur('title')
            type(field, ' bar baz')
            field.setSelectionRange(start, end)
            const finish = await pasteHeld(field)
            expect(apiFixtures.updateTaskMock).toHaveBeenCalledTimes(1)
            answer()
            await drains()
            expect(vm.task.title).toBe('New title')
            await finish()
            expect(field.value).toBe(expected)
        })

        const compose = (field: HTMLTextAreaElement, step: 'start' | 'end') =>
            field.dispatchEvent(new CompositionEvent(`composition${step}`, { bubbles: true }))

        it('links once the word being composed is finished (DEV-2556)', async () => {
            const { wrapper, field } = await openDescription('foo', 3)
            const finish = await pasteHeld(field)
            compose(field, 'start')
            type(field, 'e')
            await finish()
            expect(field.value).toBe('fooe')
            type(field, 'é')
            compose(field, 'end')
            await drains()
            expect(field.value).toBe(`fooeé${LINK}`)
            expect((wrapper.vm as any).form.description).toBe(`fooeé${LINK}`)
            expect(field.selectionStart).toBe(field.value.length)
        })

        it('links two uploads that ended during one composition, and keeps the cursor', async () => {
            const { field } = await openDescription('end', 0)
            const first = await pasteHeld(field)
            const second = await pasteHeld(field, [png()], 'second.png')
            field.setSelectionRange(3, 3)
            compose(field, 'start')
            type(field, 'é')
            await first()
            await second()
            expect(field.value).toBe('endé')
            compose(field, 'end')
            await drains()
            const links = `${LINK}![second.png](attachment:second.png)`
            expect(field.value).toBe(`${links}endé`)
            expect(field.selectionStart).toBe(links.length + 4)
        })

        it('links when the field goes away without ending the composition', async () => {
            const { wrapper, field } = await openDescription('end', 3)
            const finish = await pasteHeld(field)
            compose(field, 'start')
            await finish()
            await wrapper.find('[data-testid="description-preview-toggle"]').trigger('click')
            await drains()
            expect((wrapper.vm as any).form.description).toBe(`end${LINK}`)
        })

        it('does not link into another ticket opened during the composition', async () => {
            const { wrapper, field } = await openDescription('end', 3)
            apiFixtures.state.tasks['TP-2']!.description = 'other'
            const finish = await pasteHeld(field)
            compose(field, 'start')
            await finish()
            await wrapper.setProps({ taskId: 'TP-2' })
            await drains()
            compose(field, 'end')
            await drains()
            expect((wrapper.vm as any).form.description).not.toContain(LINK)
        })

        it('does not link into another ticket opened during the upload', async () => {
            const { wrapper, field } = await openDescription('end', 3)
            apiFixtures.state.tasks['TP-2']!.description = 'other'
            const finish = await pasteHeld(field)
            await wrapper.setProps({ taskId: 'TP-2' })
            await drains()
            await finish()
            expect((wrapper.vm as any).form.description).toBe('other')
        })
    })

    describe('with another ticket opened while a word is being composed (DEV-2560)', () => {
        async function composeWord() {
            apiFixtures.state.tasks['TP-1']!.description = 'end'
            apiFixtures.state.tasks['TP-2']!.description = 'other'
            const wrapper = await mountPanel('TP-1')
            wrappers.push(wrapper)
            await wrapper.find('.task-panel__description-display').trigger('click')
            await nextTick()
            const field = wrapper.find('.task-panel__description-body textarea').element as HTMLTextAreaElement
            field.focus()
            field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }))
            field.value = 'endé'
            field.dispatchEvent(new InputEvent('input', { bubbles: true }))
            return { wrapper, field, form: (wrapper.vm as any).form }
        }
        const endComposition = (field: HTMLTextAreaElement) =>
            field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }))

        const shownField = (wrapper: Awaited<ReturnType<typeof mountPanel>>) =>
            wrapper.find('.task-panel__description-body textarea').element as HTMLTextAreaElement

        it.each([
            ['after the other ticket loaded', true],
            ['while it still loads', false],
        ])('keeps its description when the word ends %s', async (_case, loadedFirst) => {
            const { wrapper, field, form } = await composeWord()
            let load!: () => void
            apiFixtures.state.taskGate = new Promise<void>((resolve) => (load = resolve))
            await wrapper.setProps({ taskId: 'TP-2' })
            await drains()
            if (!loadedFirst) endComposition(field)
            expect(form.description).toBe('')
            load()
            await drains()
            if (loadedFirst) endComposition(field)
            field.dispatchEvent(new InputEvent('input', { bubbles: true }))
            await drains()
            expect(form.description).toBe('other')

            const shown = shownField(wrapper)
            expect(shown.value).toBe('other')
            shown.focus()
            shown.blur()
            await drains()
            expect(apiFixtures.updateTaskMock).not.toHaveBeenCalled()
        })

        it('leaves the description of a new task empty', async () => {
            const { wrapper, field, form } = await composeWord()
            await wrapper.setProps({ taskId: 'new' })
            await drains()
            endComposition(field)
            await drains()
            expect(form.description).toBe('')
            expect(shownField(wrapper).value).toBe('')
        })

        it('keeps the word when only the preview replaced the field', async () => {
            const { wrapper, field, form } = await composeWord()
            await wrapper.find('[data-testid="description-preview-toggle"]').trigger('click')
            endComposition(field)
            expect(form.description).toBe('endé')
        })
    })
})
