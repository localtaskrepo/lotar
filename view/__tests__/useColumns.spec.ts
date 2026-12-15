import { mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { defineComponent, nextTick } from 'vue'
import { BUILTIN_COLUMNS, useColumns } from '../composables/useColumns'

function mountHarness() {
    const component = defineComponent({
        setup() {
            return useColumns()
        },
        template: '<div />',
    })
    const wrapper = mount(component)
    return { wrapper }
}

describe('useColumns', () => {
    beforeEach(() => {
        localStorage.clear()
        // The custom-field registry is shared app state; reset it between tests.
        useColumns().setCustomFieldKeys([])
    })

    afterEach(() => {
        localStorage.clear()
    })

    it('exposes the built-in column list on first render', async () => {
        const { wrapper } = mountHarness()
        await nextTick()
        expect(wrapper.vm.columnOrder.length).toBeGreaterThan(0)
        expect(wrapper.vm.columnOrder).toContain('id')
        expect(wrapper.vm.columnOrder).toContain('title')
        expect(wrapper.vm.columnOrder).not.toContain('custom:*')
    })

    it('appends custom field entries and filters out the wildcard', async () => {
        const { wrapper } = mountHarness()
        await nextTick()
        wrapper.vm.setCustomFieldKeys(['*', 'sprint', 'iteration'])
        await nextTick()
        expect(wrapper.vm.columnOrder).toContain('custom:sprint')
        expect(wrapper.vm.columnOrder).toContain('custom:iteration')
        expect(wrapper.vm.columnOrder).not.toContain('custom:*')
    })

    it('strips stored custom field keys that are no longer declared', async () => {
        const { wrapper } = mountHarness()
        await nextTick()
        wrapper.vm.setCustomFieldKeys(['sprint'])
        wrapper.vm.columns = ['id', 'custom:sprint', 'custom:stale']
        wrapper.vm.setCustomFieldKeys([])
        await nextTick()
        expect(wrapper.vm.columns).not.toContain('custom:stale')
        expect(wrapper.vm.columns).not.toContain('custom:sprint')
    })

    it('renders header labels for custom fields as words (DEV-1401)', async () => {
        const { wrapper } = mountHarness()
        await nextTick()
        wrapper.vm.setCustomFieldKeys(['sprint'])
        await nextTick()
        expect(wrapper.vm.headerLabel('custom:sprint')).toBe('Sprint')
        expect(wrapper.vm.headerLabel('id')).toBe('ID')
    })

    it('keeps custom field headers distinct when labels collide (DEV-1401)', async () => {
        const { wrapper } = mountHarness()
        await nextTick()
        wrapper.vm.setCustomFieldKeys(['source_repo', 'source repo', 'status'])
        await nextTick()
        expect(wrapper.vm.headerLabel('custom:source_repo')).toBe('Source repo (source_repo)')
        expect(wrapper.vm.headerLabel('custom:source repo')).toBe('Source repo (source repo)')
        expect(wrapper.vm.headerLabel('custom:status')).toBe('Status (status)')
    })

    it('relabels the project key when changed', async () => {
        const { wrapper } = mountHarness()
        await nextTick()
        wrapper.vm.setProjectKey('TEAM')
        wrapper.vm.setCustomFieldKeys(['sprint'])
        wrapper.vm.columns = ['id', 'custom:sprint']
        await nextTick()
        const stored = JSON.parse(localStorage.getItem('lotar.taskTable.columns::TEAM') || '[]')
        expect(stored).toContain('custom:sprint')
    })

    it('restores saved custom columns once custom fields become known', async () => {
        localStorage.setItem('lotar.taskTable.columns', JSON.stringify(['id', 'title', 'custom:sprint']))
        const { wrapper } = mountHarness()
        await nextTick()
        // Config loads async in real usage: customs become known only after the store exists.
        wrapper.vm.setCustomFieldKeys(['sprint'])
        await nextTick()
        expect(wrapper.vm.columns).toContain('custom:sprint')
        const stored = JSON.parse(localStorage.getItem('lotar.taskTable.columns') || '[]')
        expect(stored).toContain('custom:sprint')
    })

    it('migrates legacy boolean-map storage to the array format', async () => {
        localStorage.setItem('lotar.boardFields::ACME', JSON.stringify({ id: true, tags: false, sprints: true }))
        const component = defineComponent({
            setup() {
                return {
                    store: useColumns({ storagePrefix: 'lotar.boardFields', defaultVisible: ['id', 'title'] }),
                }
            },
            template: '<div />',
        })
        const wrapper = mount(component)
        wrapper.vm.store.setProjectKey('ACME')
        await nextTick()
        expect(wrapper.vm.store.isVisible('id')).toBe(true)
        expect(wrapper.vm.store.isVisible('sprints')).toBe(true)
        expect(wrapper.vm.store.isVisible('tags')).toBe(false)
        // The migrated array format is persisted on the first user change.
        wrapper.vm.store.toggleColumn('title', { target: { checked: false } } as unknown as Event)
        await nextTick()
        const stored = JSON.parse(localStorage.getItem('lotar.boardFields.columns::ACME') || 'null')
        expect(Array.isArray(stored)).toBe(true)
        expect(stored).toContain('sprints')
        expect(stored).not.toContain('tags')
        expect(stored).not.toContain('title')
    })

    it('preserves an explicitly empty selection instead of restoring defaults', async () => {
        localStorage.setItem('lotar.taskTable.columns', JSON.stringify([]))
        const { wrapper } = mountHarness()
        await nextTick()
        expect(wrapper.vm.columns).toEqual([])
        const stored = JSON.parse(localStorage.getItem('lotar.taskTable.columns') || 'null')
        expect(stored).toEqual([])
    })

    it('migrates legacy bare custom field names from boolean maps', async () => {
        useColumns().setCustomFieldKeys(['sprint'])
        localStorage.setItem('lotar.boardFields::ACME', JSON.stringify({ id: true, sprint: true, tags: false }))
        const component = defineComponent({
            setup() {
                return {
                    store: useColumns({ storagePrefix: 'lotar.boardFields', defaultVisible: ['id'] }),
                }
            },
            template: '<div />',
        })
        const wrapper = mount(component)
        wrapper.vm.store.setProjectKey('ACME')
        await nextTick()
        expect(wrapper.vm.store.isVisible('custom:sprint')).toBe(true)
        expect(wrapper.vm.store.isVisible('id')).toBe(true)
        expect(wrapper.vm.store.isVisible('tags')).toBe(false)
    })
})

describe('useColumns all-projects columns (DEV-1404)', () => {
    beforeEach(() => {
        localStorage.clear()
        useColumns().setCustomFieldKeys([])
    })

    function store() {
        return useColumns({ storagePrefix: 'test.fields', allProjectsColumns: ['project'] })
    }

    it('offers Project after the ID and shows it by default on all projects only', () => {
        const all = store()
        expect(all.columnOrder.value.slice(0, 2)).toEqual(['id', 'project'])
        expect(all.isVisible('project')).toBe(true)
        expect(all.fieldOptions.value.find((option) => option.key === 'project')?.label).toBe('Project')

        all.setProjectKey('@all')
        expect(all.isVisible('project')).toBe(true)

        all.setProjectKey('DEV')
        expect(all.isVisible('project')).toBe(false)
        expect(all.fieldOptions.value.some((option) => option.key === 'project')).toBe(false)
    })

    it('keeps Project hidden once turned off, and resets to shown', () => {
        const first = store()
        first.toggleColumn('project', { target: { checked: false } } as unknown as Event)
        expect(store().isVisible('project')).toBe(false)
        first.resetColumns()
        expect(store().isVisible('project')).toBe(true)
    })

    it('turns Project on for a selection saved before the field existed', () => {
        localStorage.setItem('test.fields.columns', JSON.stringify(['id', 'title']))
        localStorage.setItem('test.fields.columnOrder', JSON.stringify(BUILTIN_COLUMNS))
        expect(store().columns.value).toEqual(['id', 'title', 'project'])
    })
})
