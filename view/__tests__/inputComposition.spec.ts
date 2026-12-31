import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Component } from 'vue'
import AssigneePicker from '../components/AssigneePicker.vue'
import BoardColumnsDialog from '../components/BoardColumnsDialog.vue'
import ChipListField from '../components/ChipListField.vue'
import CommandPalette from '../components/CommandPalette.vue'
import ConfigSearch from '../components/ConfigSearch.vue'
import FilterBar from '../components/FilterBar.vue'
import AutomationTemplateField from '../components/automation/AutomationTemplateField.vue'
import FilterCustomFieldMenu from '../components/filter-bar/FilterCustomFieldMenu.vue'
import TaskPanelCommentsTab from '../components/task-panel/TaskPanelCommentsTab.vue'
import TaskPanelRelationshipsTab from '../components/task-panel/TaskPanelRelationshipsTab.vue'
import TaskPanelTagEditor from '../components/task-panel/TaskPanelTagEditor.vue'

vi.mock('../api/client', () => ({ api: { suggestTasks: vi.fn(async () => []) } }))
vi.mock('../composables/useProjects', async () => {
    const { ref } = await import('vue')
    return { useProjects: () => ({ projects: ref([]), refresh: async () => {} }) }
})

const wrappers: VueWrapper[] = []

beforeEach(() => localStorage.clear())
afterEach(() => {
    for (const wrapper of wrappers.splice(0)) wrapper.unmount()
    document.body.replaceChildren()
})

function show(component: Component, props: Record<string, unknown>) {
    const wrapper = mount(component, { props, attachTo: document.body })
    wrappers.push(wrapper)
    return wrapper
}

async function click(selector: string) {
    document.querySelector<HTMLElement>(selector)!.click()
    await flushPromises()
}

async function type(selector: string, text: string) {
    const input = document.querySelector<HTMLInputElement>(selector)!
    input.focus()
    input.value = text
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await flushPromises()
    return input
}

/** Each field with text typed and, where it has one, its list open; `result` is what the next Enter must change. */
interface Field {
    open: () => Promise<{ input: HTMLElement; result: () => unknown }>
    /** What `result` gives after an Enter outside composition. */
    entered: unknown
    ctrlKey?: boolean
}

const fields: Record<string, Field> = {
    'search box': {
        async open() {
            const wrapper = show(FilterBar, { value: {} })
            const input = await type('[data-testid="filter-search"]', 'にほん')
            return { input, result: () => wrapper.emitted<[{ q?: string }]>('update:value')?.map(([value]) => value.q) }
        },
        entered: ['にほん'],
    },
    'search box with suggestions': {
        async open() {
            const wrapper = show(FilterBar, { value: {}, statuses: ['Todo', 'Done'] })
            const input = await type('[data-testid="filter-search"]', 'stat')
            expect(document.querySelector('[role="option"]')).not.toBeNull()
            return { input, result: () => (wrapper.get('input').element as HTMLInputElement).value }
        },
        entered: 'status:',
    },
    'tag dialog': {
        async open() {
            const wrapper = show(TaskPanelTagEditor, {
                tags: [],
                configuredTags: [],
                knownTags: [],
                allowCustomTags: true,
            })
            await click('button')
            const input = await type('#task-panel-tags-input', 'にほ')
            return { input, result: () => wrapper.emitted('update:tags') }
        },
        entered: [[['にほ']]],
    },
    'tag dialog with suggestions': {
        async open() {
            const wrapper = show(TaskPanelTagEditor, {
                tags: [],
                configuredTags: ['日本', '日本語'],
                knownTags: [],
                allowCustomTags: true,
            })
            await click('button')
            const input = await type('#task-panel-tags-input', '日')
            return { input, result: () => wrapper.emitted('update:tags') }
        },
        entered: [[['日本']]],
    },
    'settings search': {
        async open() {
            const wrapper = show(ConfigSearch, {
                root: null,
                sections: ['project', 'taxonomy', 'workflow', 'people'],
                openSection: async () => {},
            })
            const input = await type('input', 'o')
            expect(document.querySelectorAll('[role="option"]').length).toBeGreaterThan(1)
            return { input, result: () => wrapper.find('[role="listbox"]').exists() }
        },
        entered: false,
    },
    'relationship field': {
        async open() {
            const mutate = vi.fn(async () => {})
            show(TaskPanelRelationshipsTab, { mode: 'edit', taskId: 'DEV-8', relationships: {}, mutate })
            await click('section[aria-label="Depends on"] .relationship-add-toggle')
            const input = await type('.relationship-add input', 'DEV-1')
            return { input, result: () => mutate.mock.calls.length }
        },
        entered: 1,
    },
    'automation template field': {
        async open() {
            const wrapper = show(AutomationTemplateField, {
                modelValue: '${{',
                label: 'Text',
                variables: [
                    { name: 'ticket.id', group: 'Ticket', description: 'ID' },
                    { name: 'ticket.title', group: 'Ticket', description: 'Title' },
                ],
            })
            const input = await type('input', '${{')
            expect(document.querySelectorAll('[role="option"]').length).toBeGreaterThan(1)
            return { input, result: () => wrapper.emitted('update:modelValue')?.length }
        },
        entered: 2,
    },
    'board column name': {
        async open() {
            show(BoardColumnsDialog, {
                open: true,
                statuses: [{ key: 'todo', label: 'Todo' }],
                layout: { columns: [{ statuses: ['todo'] }], hidden: [] },
            })
            await flushPromises()
            await click('[aria-label="Rename column Todo"]')
            const input = await type('.board-columns-dialog__rename', 'にほ')
            return { input, result: () => document.querySelector('.board-columns-dialog__title')?.textContent }
        },
        entered: 'にほ',
    },
    'custom field finder': {
        async open() {
            const wrapper = show(FilterCustomFieldMenu, {
                menuId: 'fields',
                fieldNames: Array.from({ length: 12 }, (_, index) => `field${index}`),
                applied: {},
                open: true,
            })
            const input = await type('input', 'field1')
            return { input, result: () => wrapper.emitted('pick') }
        },
        entered: [['field1']],
    },
    'command palette': {
        async open() {
            const run = vi.fn()
            show(CommandPalette, {
                open: true,
                commands: ['日本', '日本語'].map((label) => ({ id: label, group: 'Go to', label, run })),
            })
            await flushPromises()
            const input = await type('[data-testid="command-palette-input"]', '日')
            return { input, result: () => run.mock.calls.length }
        },
        entered: 1,
    },
    'assignee search': {
        async open() {
            const wrapper = show(AssigneePicker, {
                id: 'picker',
                ariaLabel: 'Assignee',
                emptyLabel: 'Unassigned',
                people: ['山田', '山本'],
                profiles: [],
                modelValue: '',
            })
            await click('#picker')
            const input = await type('[data-testid="assignee-picker-search"]', '山')
            return { input, result: () => wrapper.emitted('update:modelValue') }
        },
        entered: [['山本']],
    },
    'chip list': {
        async open() {
            const wrapper = show(ChipListField, { modelValue: [] })
            await click('.chip-field__add')
            const input = await type('input', 'にほ')
            return { input, result: () => wrapper.emitted('update:modelValue') }
        },
        entered: [[['にほ']]],
    },
    'comment editor': {
        async open() {
            const wrapper = show(TaskPanelCommentsTab, {
                mode: 'edit',
                task: { comments: [{ date: '2026-12-30', author: 'sam', text: 'にほ' }] },
                newComment: '',
                submitting: false,
                editingCommentIndex: 0,
                editingCommentText: 'にほ',
                editingCommentSubmitting: false,
                formatDate: (input: string) => input,
                setEditingTextarea: () => {},
            })
            const input = document.querySelector<HTMLElement>('.task-panel__comment-edit')!
            return { input, result: () => wrapper.emitted('saveEdit') }
        },
        entered: [[0]],
        ctrlKey: true,
    },
}

/** The confirming Enter comes during composition, in Safari just after it with only `keyCode` 229 to tell. */
const composing: Record<string, object> = {
    'during composition': { isComposing: true },
    'with keyCode 229 (Safari)': { keyCode: 229 },
}

async function press(input: HTMLElement, key: string, init: KeyboardEventInit = {}) {
    const events = ['keydown', 'keyup'].map(
        // The keyup comes after the composition: it looks like any other.
        (name) =>
            new KeyboardEvent(name, { key, bubbles: true, cancelable: true, ...(name === 'keydown' ? init : {}) }),
    )
    for (const event of events) {
        input.dispatchEvent(event)
        await flushPromises()
    }
    return events.some((event) => event.defaultPrevented)
}

describe.each(Object.entries(fields))('%s and an input method (DEV-2480)', (_name, field) => {
    it.each(Object.entries(composing))('leaves its keys alone %s, then takes Enter', async (_when, init) => {
        const { input, result } = await field.open()
        const { ctrlKey } = field
        const before = { html: document.body.innerHTML, result: result() }
        for (const key of ['Enter', 'Tab', 'Escape', 'ArrowDown', 'ArrowUp', 'Home', 'End']) {
            expect(await press(input, key, { ctrlKey, ...init }), `${key} prevented`).toBe(false)
            expect({ html: document.body.innerHTML, result: result() }, key).toEqual(before)
        }
        await press(input, 'Enter', { ctrlKey })
        expect(result()).toEqual(field.entered)
    })
})
