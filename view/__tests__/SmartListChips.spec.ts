import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import SmartListChips from '../components/SmartListChips.vue'
import { registerAgentsFeature } from './agentsFeature'

registerAgentsFeature()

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
        await wrapper.setProps({ value: { status: 'Todo', agent: 'queued, running' } })
        expect(chip().classes()).toContain('primary')
        await chip().trigger('click')
        expect(wrapper.emitted('update:value')?.slice(-1)[0]).toEqual([{ status: 'Todo' }])
    })

    it('DEV-1301: Agent working is inactive for other agent: values and switches them to running,queued', async () => {
        for (const agent of ['paused', 'running', 'waiting', 'running,queued,paused']) {
            const wrapper = mount(SmartListChips, { props: { value: { status: 'Todo', agent } } })
            const chip = wrapper.findAll('button').find((btn) => btn.text().trim() === 'Agent working')!
            expect(chip.classes()).not.toContain('primary')
            await chip.trigger('click')
            expect(wrapper.emitted('update:value')?.slice(-1)[0]).toEqual([{ status: 'Todo', agent: 'running,queued' }])
        }
    })
})
