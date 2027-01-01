import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import FollowBell from '../components/FollowBell.vue'
import { toasts } from '../components/toast'

const api = vi.hoisted(() => ({ pushFollowState: vi.fn(), pushFollow: vi.fn() }))
vi.mock('../api/client', () => ({ api }))

describe('FollowBell (DEV-2529)', () => {
    beforeEach(() => {
        toasts.value = []
        api.pushFollowState.mockReset().mockResolvedValue({ following: false, devices: false })
        api.pushFollow.mockReset()
    })

    it('follows and unfollows, and says when no device would hear about it', async () => {
        const wrapper = mount(FollowBell, { props: { taskId: 'DEMO-1' } })
        await flushPromises()
        const bell = () => wrapper.get('button')
        expect(bell().attributes('aria-pressed')).toBe('false')

        api.pushFollow.mockResolvedValue({ following: true, devices: false })
        await bell().trigger('click')
        await flushPromises()
        expect(api.pushFollow).toHaveBeenCalledWith({ id: 'DEMO-1', following: true })
        expect(bell().attributes('aria-pressed')).toBe('true')
        expect(toasts.value.map((toast) => toast.message)).toEqual([
            'Following. Turn on notifications in Preferences to hear about it.',
        ])

        api.pushFollow.mockResolvedValue({ following: false, devices: true })
        await bell().trigger('click')
        await flushPromises()
        expect(bell().attributes('aria-pressed')).toBe('false')
        expect(toasts.value).toHaveLength(1)
    })

    it('is not there when the server cannot tell', async () => {
        api.pushFollowState.mockRejectedValue(new Error('Not found'))
        const wrapper = mount(FollowBell, { props: { taskId: 'DEMO-1' } })
        await flushPromises()
        expect(wrapper.find('button').exists()).toBe(false)
    })
})
