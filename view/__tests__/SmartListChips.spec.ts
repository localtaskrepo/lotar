import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import SmartListChips from '../components/SmartListChips.vue'

describe('SmartListChips', () => {
    it('does not render a Review chip even when review-like statuses exist', () => {
        const wrapper = mount(SmartListChips, {
            props: {
                value: {},
                statuses: ['Todo', 'InProgress', 'NeedsReview', 'Done'],
                priorities: [],
            },
        })

        const buttons = wrapper.findAll('button')
        const reviewBtn = buttons.find((btn) => btn.text().trim() === 'Review')
        expect(reviewBtn).toBeUndefined()
    })

    it('DEV-1292: Agent working toggles agent:running,queued', async () => {
        const wrapper = mount(SmartListChips, { props: { value: { status: 'Todo' } } })
        const chip = () => wrapper.findAll('button').find((btn) => btn.text().trim() === 'Agent working')!
        await chip().trigger('click')
        expect(wrapper.emitted('update:value')?.slice(-1)[0]).toEqual([{ status: 'Todo', agent: 'running,queued' }])
        await wrapper.setProps({ value: { status: 'Todo', agent: 'waiting' } })
        await chip().trigger('click')
        expect(wrapper.emitted('update:value')?.slice(-1)[0]).toEqual([{ status: 'Todo' }])
    })
})
