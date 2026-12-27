import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import TaskPanelCustomFieldsSection from '../components/task-panel/TaskPanelCustomFieldsSection.vue'

describe('task panel custom fields', () => {
    it('suggests the versions a version field already holds, in version order', () => {
        const wrapper = mount(TaskPanelCustomFieldsSection, {
            props: {
                customFields: { affects: '', product: '' },
                customFieldKeys: { affects: 'affects', product: 'product' },
                newFieldKey: '',
                newFieldValue: '',
                allowNewFields: false,
                versionFields: ['affects'],
                knownValues: { affects: ['0.15.0', '0.9', 'soon', '0.15'], product: ['web'] },
            },
        })
        const rows = wrapper.findAll('.task-panel__custom-row')
        const versionInput = rows[0]!.findAll('input')[1]!
        const listId = versionInput.attributes('list')
        expect(listId).toBeTruthy()
        const options = wrapper.findAll(`datalist[id="${listId}"] option`).map((option) => option.attributes('value'))
        expect(options).toEqual(['0.9', '0.15', '0.15.0'])
        expect(rows[1]!.findAll('input')[1]!.attributes('list')).toBeUndefined()
    })

    it("names each row's inputs and button after its field (DEV-2076)", async () => {
        const wrapper = mount(TaskPanelCustomFieldsSection, {
            props: {
                customFields: { affects: '0.15', product: 'web' },
                customFieldKeys: { affects: 'affects', product: 'product' },
                newFieldKey: '',
                newFieldValue: '',
                allowNewFields: true,
                versionFields: ['affects'],
            },
        })
        const names = () =>
            wrapper
                .findAll('.task-panel__custom-row')
                .map((row) => row.findAll('input, button').map((control) => control.attributes('aria-label')))
        expect(names()).toEqual([
            ['Field name: affects', 'Value of affects', 'Remove field affects'],
            ['Field name: product', 'Value of product', 'Remove field product'],
            ['New field name', 'New field value', 'Add new field'],
        ])
        for (const button of wrapper.findAll('button')) expect(button.attributes('aria-label')).toContain(button.text())

        // A renamed field goes by its new name; an emptied one by the name it had.
        await wrapper.setProps({ customFieldKeys: { affects: ' ', product: 'area' } })
        expect(names().slice(0, 2)).toEqual([
            ['Field name: affects', 'Value of affects', 'Remove field affects'],
            ['Field name: area', 'Value of area', 'Remove field area'],
        ])
    })
})
