import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'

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

const waitingForYou = vi.hoisted(() => vi.fn())
vi.mock('../api/client', () => ({ api: { waitingForYou } }))

const push = vi.hoisted(() => vi.fn())
const route = vi.hoisted(() => ({ path: '/' }))
vi.mock('vue-router', () => ({ useRouter: () => ({ push }), useRoute: () => route }))

/** The badge keeps the last count for the page: each test starts a fresh page. */
async function load() {
    const [component, filters] = await Promise.all([
        import('../components/WaitingForYou.vue'),
        import('../composables/useFilterCommands'),
    ])
    return { WaitingForYou: component.default, registerFilterBar: filters.registerFilterBar }
}

/** Lets the mounted read settle. */
async function settle() {
    await flushPromises()
    await nextTick()
}

/** Sample config: the statuses come from issue.waiting_states, never from the code. */
const STATUSES = ['NeedsAnswer', 'Blocked']
/** has:waiting applies each project's own list on the server (DEV-1488). */
const BOARD = '/boards?assignee=%40me&has=waiting'

async function send(data: unknown) {
    events.handlers.get('waiting_for_you')?.(new MessageEvent('waiting_for_you', { data: JSON.stringify(data) }))
    await nextTick()
}

describe('WaitingForYou (DEV-1480)', () => {
    beforeEach(() => {
        vi.resetModules()
        localStorage.clear()
        vi.stubGlobal('EventSource', function EventSource() {})
        waitingForYou.mockReset()
        // The read answers nothing by default: the stream decides.
        waitingForYou.mockReturnValue(new Promise(() => {}))
        events.handlers.clear()
        events.closed = 0
        push.mockReset()
        route.path = '/'
    })

    afterEach(() => {
        vi.unstubAllGlobals()
    })

    it('shows nothing while no waiting status is configured', async () => {
        const { WaitingForYou } = await load()
        const wrapper = mount(WaitingForYou)
        expect(wrapper.find('a').exists()).toBe(false)
        await send({ assignee: 'mallox', count: 0, statuses: [] })
        expect(wrapper.find('a').exists()).toBe(false)
        wrapper.unmount()
    })

    it('shows the count the event stream sends and links to the board of my waiting tickets', async () => {
        const { WaitingForYou } = await load()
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
        const { WaitingForYou } = await load()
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
        const { WaitingForYou } = await load()
        const first = mount(WaitingForYou)
        await send({ count: 4, statuses: STATUSES })
        first.unmount()

        const later = mount(WaitingForYou)
        expect(later.get('.waiting-for-you__count').text()).toBe('4')
        later.unmount()
    })

    it("sets the open board's filter, which a URL change alone would not", async () => {
        route.path = '/boards'
        const { WaitingForYou, registerFilterBar } = await load()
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
        expect(calls).toEqual(['clear', "project ''", 'apply {"assignee":"@me","has":"waiting"}'])
        unregister()
        wrapper.unmount()
    })

    describe('without the event stream (DEV-1487)', () => {
        it('reads nothing while the stream answers', async () => {
            vi.useFakeTimers()
            try {
                const { WaitingForYou } = await load()
                const wrapper = mount(WaitingForYou)
                await send({ count: 1, statuses: STATUSES })
                vi.advanceTimersByTime(10_000)
                events.handlers.get('error')?.(new MessageEvent('error'))
                expect(waitingForYou).not.toHaveBeenCalled()
                wrapper.unmount()
            } finally {
                vi.useRealTimers()
            }
        })

        it('shows the control and its board link from the REST read when the stream fails', async () => {
            waitingForYou.mockResolvedValue({ assignee: 'mallox', count: 2, statuses: STATUSES })
            const { WaitingForYou } = await load()
            const wrapper = mount(WaitingForYou)
            expect(waitingForYou).not.toHaveBeenCalled()
            events.handlers.get('error')?.(new MessageEvent('error'))
            events.handlers.get('error')?.(new MessageEvent('error'))
            await settle()
            expect(waitingForYou).toHaveBeenCalledTimes(1)
            expect(wrapper.get('a').attributes('href')).toBe(BOARD)
            expect(wrapper.get('.waiting-for-you__count').text()).toBe('2')
            wrapper.unmount()
        })

        it('reads the count when the stream sends none within 3 seconds', async () => {
            vi.useFakeTimers()
            try {
                waitingForYou.mockResolvedValue({ assignee: 'mallox', count: 2, statuses: STATUSES })
                const { WaitingForYou } = await load()
                const wrapper = mount(WaitingForYou)
                vi.advanceTimersByTime(2999)
                expect(waitingForYou).not.toHaveBeenCalled()
                vi.advanceTimersByTime(1)
                expect(waitingForYou).toHaveBeenCalledTimes(1)
                await settle()
                expect(wrapper.get('.waiting-for-you__count').text()).toBe('2')
                wrapper.unmount()
            } finally {
                vi.useRealTimers()
            }
        })

        it('shows the control without EventSource (stream unavailable)', async () => {
            vi.stubGlobal('EventSource', undefined)
            waitingForYou.mockResolvedValue({ count: 0, statuses: STATUSES })
            const { WaitingForYou } = await load()
            const wrapper = mount(WaitingForYou)
            await settle()
            expect(events.handlers.size).toBe(0)
            expect(wrapper.get('a').attributes('href')).toBe(BOARD)
            expect(wrapper.find('.waiting-for-you__count').exists()).toBe(false)
            wrapper.unmount()
        })

        it('places the control at once from the kept statuses, with no number until a count comes', async () => {
            localStorage.setItem('lotar.waitingForYou.statuses', JSON.stringify(STATUSES))
            const { WaitingForYou } = await load()
            const wrapper = mount(WaitingForYou)
            const link = wrapper.get('a')
            expect(link.attributes('href')).toBe(BOARD)
            expect(link.attributes('aria-label')).toBe('Waiting for you')
            expect(wrapper.find('.waiting-for-you__count').exists()).toBe(false)

            // The configuration changed since: the count's statuses win and are kept.
            await send({ count: 1, statuses: ['Blocked'] })
            expect(link.attributes('href')).toBe(BOARD)
            expect(JSON.parse(localStorage.getItem('lotar.waitingForYou.statuses') ?? '')).toEqual(['Blocked'])
            await send({ count: 0, statuses: [] })
            expect(wrapper.find('a').exists()).toBe(false)
            wrapper.unmount()
        })

        it('keeps the kept statuses when the read fails and the stream is down', async () => {
            localStorage.setItem('lotar.waitingForYou.statuses', JSON.stringify(STATUSES))
            waitingForYou.mockRejectedValue(new Error('offline'))
            const { WaitingForYou } = await load()
            const wrapper = mount(WaitingForYou)
            events.handlers.get('error')?.(new MessageEvent('error'))
            await settle()
            expect(wrapper.get('a').attributes('href')).toBe(BOARD)
            expect(wrapper.find('.waiting-for-you__count').exists()).toBe(false)
            wrapper.unmount()
        })

        it('shows nothing when the read fails on a first visit and no event comes', async () => {
            waitingForYou.mockRejectedValue(new Error('offline'))
            const { WaitingForYou } = await load()
            const wrapper = mount(WaitingForYou)
            events.handlers.get('error')?.(new MessageEvent('error'))
            await settle()
            expect(wrapper.find('a').exists()).toBe(false)
            wrapper.unmount()
        })

        it('lets an event that came first win over a slower read', async () => {
            let answer: (value: unknown) => void = () => {}
            waitingForYou.mockReturnValue(new Promise((resolve) => (answer = resolve)))
            const { WaitingForYou } = await load()
            const wrapper = mount(WaitingForYou)
            events.handlers.get('error')?.(new MessageEvent('error'))
            await send({ count: 5, statuses: STATUSES })
            answer({ count: 1, statuses: STATUSES })
            await settle()
            expect(wrapper.get('.waiting-for-you__count').text()).toBe('5')
            wrapper.unmount()
        })
    })
})
