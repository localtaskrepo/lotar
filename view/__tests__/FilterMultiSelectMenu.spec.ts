import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import FilterMultiSelectMenu from '../components/filter-bar/FilterMultiSelectMenu.vue'

function mountMenu(modelValue: string) {
    const labels: Record<string, string> = { '1': 'Alpha', '2': 'Beta', '3': 'Gamma' }
    return mount(FilterMultiSelectMenu, {
        props: {
            modelValue,
            menuId: 'sprint',
            label: 'Sprint',
            testId: 'filter-sprint',
            options: ['1', '2', '3'],
            optionLabel: (id: string) => labels[id] ?? `#${id}`,
            open: true,
        },
    })
}

describe('FilterMultiSelectMenu', () => {
    it('names the selection on the button by label, two at most, and all of it in the title', () => {
        const trigger = mountMenu('1,3,9').get('[data-testid="filter-sprint"]')
        expect(trigger.text()).toBe('Sprint: Alpha, Gamma (+1)')
        expect(trigger.attributes('title')).toBe('Selected: Alpha, Gamma, #9')
    })

    it('toggles, inverts and clears by value', async () => {
        const wrapper = mountMenu('1')
        const boxes = wrapper.findAll('input[type="checkbox"]')
        await boxes[1]!.trigger('change')
        await boxes[0]!.trigger('change')
        const [clear, invert] = wrapper.findAll('.filter-bar__menu-action')
        await invert!.trigger('click')
        await clear!.trigger('click')
        expect(wrapper.emitted('update:modelValue')).toEqual([['1,2'], ['2'], ['1,3'], ['']])
    })

    it('offers Clear and Invert only with a selection', () => {
        expect(mountMenu('').find('.filter-bar__menu-actions').exists()).toBe(false)
    })
})
