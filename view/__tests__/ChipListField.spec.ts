import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import ChipListField from '../components/ChipListField.vue'

function field(modelValue: string[], props: Record<string, unknown> = {}) {
    const wrapper = mount(ChipListField, {
        props: {
            modelValue,
            'onUpdate:modelValue': (value: string[]) => wrapper.setProps({ modelValue: value }),
            ...props,
        },
    })
    const labels = () => wrapper.findAll('.chip-field__chip-label').map((chip) => chip.text())
    const open = () => wrapper.get('.chip-field__add').trigger('click')
    const type = async (value: string) => {
        await wrapper.get('input').setValue(value)
        await wrapper.get('input').trigger('keydown.enter')
    }
    return { wrapper, labels, open, type }
}

describe('ChipListField', () => {
    it('adds an entry typed with a comma as one chip and keeps the others (DEV-2214)', async () => {
        const { wrapper, labels, open, type } = field(['Doe, Jane', 'bob'])
        await open()
        await type('  [A-Z]{2,}-\\d+ ')
        expect(wrapper.props('modelValue')).toEqual(['Doe, Jane', 'bob', '[A-Z]{2,}-\\d+'])
        expect(labels()).toEqual(['Doe, Jane', 'bob', '[A-Z]{2,}-\\d+'])
        expect(wrapper.get('input').element.value).toBe('')
    })

    it('removes only the chosen entry (DEV-2214)', async () => {
        const { wrapper, labels } = field(['Doe, Jane', 'bob', 'Roe, Sam'])
        await wrapper.get('[aria-label="Remove bob"]').trigger('click')
        expect(wrapper.props('modelValue')).toEqual(['Doe, Jane', 'Roe, Sam'])
        await wrapper.get('[aria-label="Remove Doe, Jane"]').trigger('click')
        expect(labels()).toEqual(['Roe, Sam'])
    })

    it('ignores a blank and a repeated entry', async () => {
        const { wrapper, open, type } = field(['bob'])
        await open()
        await type('   ')
        await type('bob')
        expect(wrapper.emitted('update:modelValue')).toBeUndefined()
    })

    it('adds a suggestion and offers only the ones not listed yet', async () => {
        const { wrapper, open } = field(['bob'], { suggestions: ['bob', 'Doe, Jane', 'carl'] })
        await open()
        const offered = () => wrapper.findAll('.chip-field__suggestion').map((button) => button.text())
        expect(offered()).toEqual(['Doe, Jane', 'carl'])
        await wrapper.get('input').setValue('jane')
        expect(offered()).toEqual(['Doe, Jane'])
        await wrapper.get('.chip-field__suggestion').trigger('click')
        expect(wrapper.props('modelValue')).toEqual(['bob', 'Doe, Jane'])
    })

    it('changes nothing while disabled', async () => {
        const { wrapper, open } = field(['bob'], { disabled: true })
        await open()
        await wrapper.get('[aria-label="Remove bob"]').trigger('click')
        expect(wrapper.find('input').exists()).toBe(false)
        expect(wrapper.emitted('update:modelValue')).toBeUndefined()
    })
})
