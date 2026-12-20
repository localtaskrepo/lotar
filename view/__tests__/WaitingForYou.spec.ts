import { mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import { registerFilterBar } from '../composables/useFilterCommands'

const events = vi.hoisted(() => ({
    handlers: new Map<string, (event: MessageEvent) => void>(),
    closed: 0,
}))

vi.mock('../composables/useSse', () => ({
    useSse: () => ({
        es: undefined,
        on: (kind: string, handler: (event: MessageEvent) => void) => events.handlers.set(kind, handler),
        off: vi.fn(),
        close: () => {
            events.closed += 1
        },
    }),
}))

const push = vi.hoisted(() => vi.fn())
const route = vi.hoisted(() => ({ path: '/' }))
vi.mock('vue-router', () => ({ useRouter: () => ({ push }), useRoute: () => route }))

import WaitingForYou from '../components/WaitingForYou.vue'

/** Sample config: the statuses come from issue.waiting_states, never from the code. */
const STATUSES = ['NeedsAnswer', 'Blocked']
const BOARD = '/boards?assignee=%40me&status=NeedsAnswer%2CBlocked'

async function send(data: unknown) {
    events.handlers.get('waiting_for_you')?.(new MessageEvent('waiting_for_you', { data: JSON.stringify(data) }))
    await nextTick()
}

describe('WaitingForYou (DEV-1480)', () => {
    beforeEach(() => {
        vi.stubGlobal('EventSource', function EventSource() {})
        events.handlers.clear()
        events.closed = 0
        push.mockReset()
        route.path = '/'
    })

    afterEach(() => {
        vi.unstubAllGlobals()
    })

    it('shows nothing while no waiting status is configured', async () => {
        const wrapper = mount(WaitingForYou)
        expect(wrapper.find('a').exists()).toBe(false)
        await send({ assignee: 'mallox', count: 0, statuses: [] })
        expect(wrapper.find('a').exists()).toBe(false)
        wrapper.unmount()
    })

    it('shows the count the event stream sends and links to the board of my waiting tickets', async () => {
        const wrapper = mount(WaitingForYou)
        await send({ assignee: 'mallox', count: 3, statuses: STATUSES })

        const link = wrapper.get('a')
        expect(link.attributes('href')).toBe(BOARD)
        expect(link.attributes('aria-label')).toBe('Waiting for you: 3 tickets')
        expect(wrapper.get('.waiting-for-you__count').text()).toBe('3')

        await send({ assignee: 'mallox', count: 1, statuses: STATUSES })
        expect(link.attributes('aria-label')).toBe('Waiting for you: 1 ticket')

        await send({ assignee: 'mallox', count: 120, statuses: STATUSES })
        expect(wrapper.get('.waiting-for-you__count').text()).toBe('99+')

        await link.trigger('click')
        expect(push).toHaveBeenCalledWith(BOARD)

        wrapper.unmount()
        expect(events.closed).toBe(1)
    })

    it('shows no number at zero and keeps the last count on a malformed event', async () => {
        const wrapper = mount(WaitingForYou)
        await send({ count: 0, statuses: STATUSES })
        expect(wrapper.find('.waiting-for-you__count').exists()).toBe(false)
        expect(wrapper.get('a').attributes('aria-label')).toBe('Waiting for you: none')

        await send({ count: 2, statuses: STATUSES })
        events.handlers.get('waiting_for_you')?.(new MessageEvent('waiting_for_you', { data: '{' }))
        await send({ count: 'many', statuses: STATUSES })
        await send({ count: 5 })
        expect(wrapper.get('.waiting-for-you__count').text()).toBe('2')
        wrapper.unmount()
    })

    it('starts a badge mounted later from the last count, as the stream sends it once per connection', async () => {
        const first = mount(WaitingForYou)
        await send({ count: 4, statuses: STATUSES })
        first.unmount()

        const later = mount(WaitingForYou)
        expect(later.get('.waiting-for-you__count').text()).toBe('4')
        later.unmount()
    })

    it("sets the open board's filter, which a URL change alone would not", async () => {
        route.path = '/boards'
        const calls: string[] = []
        const unregister = registerFilterBar({
            apply: (filters) => calls.push(`apply ${JSON.stringify(filters)}`),
            clear: () => calls.push('clear'),
            setProject: (prefix) => calls.push(`project '${prefix}'`),
            projects: () => [],
            currentProject: () => 'ATLS',
        })
        const wrapper = mount(WaitingForYou)
        await send({ count: 1, statuses: STATUSES })

        await wrapper.get('a').trigger('click')
        await nextTick()
        expect(push).not.toHaveBeenCalled()
        expect(calls).toEqual(['clear', "project ''", 'apply {"assignee":"@me","status":"NeedsAnswer,Blocked"}'])
        unregister()
        wrapper.unmount()
    })
})
