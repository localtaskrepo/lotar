import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'

import QuestionPrompt from '../components/QuestionPrompt.vue'

const options = [
    { key: 'a', label: 'Alpha' },
    { key: 'b', label: 'Beta' },
]

describe('QuestionPrompt', () => {
    it('does not paint the recommended option of a multi-select as chosen', async () => {
        const wrapper = mount(QuestionPrompt, {
            props: { prompt: 'Which?', spec: { options, multiple: true, recommended: 'a' } },
        })
        const alpha = wrapper.get('[data-option="a"]')
        expect(alpha.classes()).not.toContain('primary')
        expect(alpha.attributes('aria-pressed')).toBe('false')
        expect(alpha.text()).toContain('recommended')

        await alpha.trigger('click')
        expect(alpha.classes()).toContain('primary')
        await alpha.trigger('click')
        expect(alpha.classes()).not.toContain('primary')
    })

    it('highlights the recommended option of a single choice', () => {
        const wrapper = mount(QuestionPrompt, {
            props: { prompt: 'Which?', spec: { options, recommended: 'a' } },
        })
        expect(wrapper.get('[data-option="a"]').classes()).toContain('primary')
        expect(wrapper.get('[data-option="b"]').classes()).not.toContain('primary')
    })
})
