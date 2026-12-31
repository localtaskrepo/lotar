import { mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'

let failures = 0

describe('LazyMarkdownContent (DEV-2495)', () => {
    let LazyMarkdownContent: (typeof import('../components/LazyMarkdownContent.vue'))['default']

    beforeEach(async () => {
        // A fresh module graph per test, so each one starts with nothing loaded.
        vi.resetModules()
        vi.doMock('../components/MarkdownContent.vue', () => {
            if (failures > 0) {
                failures -= 1
                throw new Error('Failed to fetch dynamically imported module')
            }
            return {
                __esModule: true,
                default: {
                    props: ['source', 'attachmentTaskId', 'fileBase'],
                    template: '<div data-testid="rendered">{{ source }}|{{ attachmentTaskId }}|{{ fileBase }}</div>',
                },
            }
        })
        LazyMarkdownContent = (await import('../components/LazyMarkdownContent.vue')).default
    })

    it('renders the text once the renderer has loaded, and at once the next time', async () => {
        failures = 0
        const props = { source: '**hi**', attachmentTaskId: 'A-1', fileBase: 'docs' }
        const wrapper = mount(LazyMarkdownContent, { props, attrs: { class: 'mine' } })
        expect(wrapper.find('[role="status"]').exists()).toBe(true)
        await vi.waitFor(() => expect(wrapper.get('[data-testid="rendered"]').text()).toBe('**hi**|A-1|docs'))
        expect(wrapper.get('[data-testid="rendered"]').classes()).toContain('mine')
        expect(mount(LazyMarkdownContent, { props }).find('[data-testid="rendered"]').exists()).toBe(true)
    })

    it('shows the plain text and a retry when the download fails', async () => {
        failures = 1
        const wrapper = mount(LazyMarkdownContent, { props: { source: 'Ship **it**?' } })
        await vi.waitFor(() => expect(wrapper.find('[role="alert"]').exists()).toBe(true))
        expect(wrapper.text()).toContain('Ship **it**?')
        await wrapper.get('button').trigger('click')
        await vi.waitFor(() => expect(wrapper.find('[data-testid="rendered"]').exists()).toBe(true))
        expect(wrapper.find('[role="alert"]').exists()).toBe(false)
    })
})
