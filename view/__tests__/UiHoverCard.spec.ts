import { mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { h, nextTick } from 'vue'
import UiHoverCard from '../components/UiHoverCard.vue'

function rect(left: number, top: number, width: number, height: number): DOMRect {
    return new DOMRect(left, top, width, height)
}

describe('UiHoverCard (DEV-1606)', () => {
    let triggerRect = rect(100, 50, 20, 20)
    let cardRect = rect(0, 0, 200, 100)

    beforeEach(() => {
        vi.useFakeTimers()
        vi.stubGlobal('innerWidth', 390)
        vi.stubGlobal('innerHeight', 600)
        triggerRect = rect(300, 50, 20, 20)
        cardRect = rect(0, 0, 200, 100)
        vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
            return this.classList.contains('ui-hover-card') ? cardRect : triggerRect
        })
    })
    afterEach(() => {
        vi.useRealTimers()
        vi.unstubAllGlobals()
        vi.restoreAllMocks()
    })

    const card = () => document.querySelector<HTMLElement>('.ui-hover-card')
    function mountCard() {
        return mount(UiHoverCard, {
            attachTo: document.body,
            slots: {
                default: ({ describedBy }: { describedBy?: string }) =>
                    h('button', { 'aria-describedby': describedBy }, '5'),
                card: () => 'Details',
            },
        })
    }
    async function openCard(wrapper: ReturnType<typeof mountCard>, event = 'mouseenter') {
        await wrapper.trigger(event)
        await nextTick()
    }

    it('opens on hover, describes its trigger, and closes once the pointer left both', async () => {
        const wrapper = mountCard()
        expect(card()).toBeNull()
        await openCard(wrapper)
        expect(card()?.textContent).toBe('Details')
        expect(wrapper.get('button').attributes('aria-describedby')).toBe(card()!.id)

        await wrapper.trigger('mouseleave')
        card()!.dispatchEvent(new MouseEvent('mouseenter'))
        await vi.advanceTimersByTimeAsync(500)
        expect(card()).not.toBeNull()

        card()!.dispatchEvent(new MouseEvent('mouseleave'))
        await vi.advanceTimersByTimeAsync(500)
        expect(card()).toBeNull()
        wrapper.unmount()
    })

    it('opens on focus and closes on blur, Escape or a press elsewhere', async () => {
        const wrapper = mountCard()
        await openCard(wrapper, 'focusin')
        expect(card()).not.toBeNull()
        await wrapper.trigger('focusout')
        await vi.advanceTimersByTimeAsync(500)
        expect(card()).toBeNull()

        await openCard(wrapper, 'focusin')
        document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
        await nextTick()
        expect(card()).toBeNull()

        await openCard(wrapper)
        document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }))
        await nextTick()
        expect(card()).toBeNull()
        wrapper.unmount()
    })

    it.each([
        { name: 'below, right edges aligned', trigger: [300, 50], card: [200, 100], left: 120, top: 78 },
        { name: 'inside the left edge', trigger: [40, 50], card: [200, 100], left: 8, top: 78 },
        { name: 'inside the right edge', trigger: [385, 50], card: [200, 100], left: 182, top: 78 },
        { name: 'above when there is no room below', trigger: [300, 560], card: [200, 100], left: 120, top: 452 },
        {
            name: 'at the top when it is taller than the window',
            trigger: [300, 50],
            card: [200, 900],
            left: 120,
            top: 8,
        },
    ])('stays $name', async ({ trigger, card: size, left, top }) => {
        triggerRect = rect(trigger[0]!, trigger[1]!, 20, 20)
        cardRect = rect(0, 0, size[0]!, size[1]!)
        const wrapper = mountCard()
        await openCard(wrapper)
        expect([card()!.style.left, card()!.style.top]).toEqual([`${left}px`, `${top}px`])
        wrapper.unmount()
    })
})
