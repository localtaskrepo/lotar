import { mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { api } from '../api/client'
import SmartListChips from '../components/SmartListChips.vue'
import { useConfig } from '../composables/useConfig'
import { registerAgentsFeature } from './agentsFeature'

registerAgentsFeature()

describe('SmartListChips', () => {
    afterEach(() => vi.restoreAllMocks())

    it('does not render a Review chip even when review-like statuses exist', () => {
        const wrapper = mount(SmartListChips, {
            props: { value: {}, blockedStatuses: ['NeedsReview'] },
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

    const blockedChip = (wrapper: VueWrapper) =>
        wrapper.findAll('button').find((btn) => btn.text().trim() === 'Blocked')

    it('DEV-1781: Blocked toggles every status issue.blocked_states lists, whatever its name', async () => {
        const wrapper = mount(SmartListChips, {
            props: { value: { status: 'Todo', assignee: '@me' }, blockedStatuses: ['OnHold', 'Parked'] },
        })
        expect(blockedChip(wrapper)!.classes()).not.toContain('primary')
        await blockedChip(wrapper)!.trigger('click')
        expect(wrapper.emitted('update:value')?.slice(-1)[0]).toEqual([{ status: 'OnHold,Parked', assignee: '@me' }])

        await wrapper.setProps({ value: { status: 'OnHold' } })
        expect(blockedChip(wrapper)!.classes()).not.toContain('primary')
        await wrapper.setProps({ value: { status: 'parked, OnHold', assignee: '@me' } })
        expect(blockedChip(wrapper)!.classes()).toContain('primary')
        await blockedChip(wrapper)!.trigger('click')
        expect(wrapper.emitted('update:value')?.slice(-1)[0]).toEqual([{ assignee: '@me' }])
    })

    it.each([
        ['other status names', { issue_blocked_states: ['OnHold', 'Parked'] }, ['OnHold', 'Parked']],
        ['no blocked_states', {}, []],
        ['blocked_states null', { issue_blocked_states: null }, []],
    ])('DEV-1781: Blocked reads the project config: %s', async (_name, roles, expected) => {
        vi.spyOn(api, 'showConfig').mockResolvedValue({
            issue_states: ['Todo', 'Blocked', 'Unblocked', 'OnHold', 'Parked', 'Done'],
            ...roles,
        })
        const config = useConfig()
        await config.refresh('ACME')
        expect(config.blockedStatuses.value).toEqual(expected)
        const wrapper = mount(SmartListChips, { props: { value: {}, blockedStatuses: config.blockedStatuses.value } })
        expect(!!blockedChip(wrapper)).toBe(expected.length > 0)
    })
})
