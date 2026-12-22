import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import SprintAssignDialog from '../components/SprintAssignDialog.vue'

const mountDialog = (props: Record<string, unknown> = {}) =>
    mount(SprintAssignDialog, {
        props: {
            open: true,
            title: 'Add 1 task to sprint',
            mode: 'add',
            options: [{ value: 'active', label: 'Auto' }],
            submitting: false,
            selection: 'active',
            allowClosed: false,
            ...props,
        },
        global: { stubs: { Teleport: true } },
    })

describe('SprintAssignDialog', () => {
    it('asks about other memberships only where the page offers it', () => {
        expect(mountDialog().text()).not.toContain('Keep existing sprint memberships')
        expect(mountDialog({ offerKeepExisting: true }).text()).toContain('Keep existing sprint memberships')
    })

    it('hides the add choices when removing', () => {
        const wrapper = mountDialog({ mode: 'remove', offerKeepExisting: true })
        expect(wrapper.findAll('input[type="checkbox"]')).toHaveLength(0)
        expect(wrapper.find('button[type="submit"]').text()).toBe('Remove from sprint')
    })

    it('submits the choice once, not while a request runs', async () => {
        const wrapper = mountDialog()
        await wrapper.find('form').trigger('submit')
        expect(wrapper.emitted('submit')).toHaveLength(1)
        await wrapper.setProps({ submitting: true })
        expect(wrapper.find('button[type="submit"]').attributes('disabled')).toBeDefined()
    })

    it('cannot add without a sprint to add to', () => {
        const wrapper = mountDialog({ options: [] })
        expect(wrapper.text()).toContain('No sprints available yet')
        expect(wrapper.find('button[type="submit"]').attributes('disabled')).toBeDefined()
    })
})
