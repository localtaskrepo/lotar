import { mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, h, onMounted } from 'vue'

const events = vi.hoisted(() => ({
    handlers: new Map<string, () => void>(),
    reconnect: undefined as (() => void) | undefined,
    es: undefined as EventTarget | undefined,
    opened: 0,
    closed: 0,
}))

vi.mock('../composables/useSse', () => ({
    useSse: (_path: string, _params: unknown, opts: { onReconnect?: () => void } = {}) => {
        events.opened += 1
        events.reconnect = opts.onReconnect
        return {
            es: events.es,
            on: (kind: string, handler: () => void) => events.handlers.set(kind, handler),
            off: vi.fn(),
            close: () => {
                events.closed += 1
            },
        }
    },
}))

const releaseList = vi.hoisted(() => vi.fn())
vi.mock('../api/client', () => ({ api: { releaseList } }))

import { useReleases } from '../composables/useReleases'

const Consumer = defineComponent({
    setup() {
        const { releases } = useReleases()
        return () => h('span', releases.value.map((release) => release.version).join(','))
    },
})

function release(id: number, version: string) {
    return { id, version, display_name: version, state: 'planned', task_count: 0, done_count: 0, open_count: 0 }
}

describe('useReleases (DEV-464)', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        events.handlers.clear()
        events.opened = 0
        events.closed = 0
        releaseList.mockReset()
    })

    afterEach(() => {
        vi.useRealTimers()
    })

    it('reloads the shared list on a release_changed event while a page shows it', async () => {
        releaseList.mockResolvedValueOnce({ releases: [release(1, '0.1.0')] })
        const first = mount(Consumer)
        const second = mount(Consumer)
        await vi.runAllTimersAsync()
        expect(first.text()).toBe('0.1.0')
        expect(events.opened).toBe(1)

        releaseList.mockResolvedValueOnce({ releases: [release(1, '0.1.0'), release(2, '0.2.0')] })
        events.handlers.get('release_changed')?.()
        await vi.runAllTimersAsync()
        expect(first.text()).toBe('0.1.0,0.2.0')
        expect(second.text()).toBe('0.1.0,0.2.0')

        first.unmount()
        expect(events.closed).toBe(0)
        second.unmount()
        expect(events.closed).toBe(1)
    })

    it('reloads when a page opens the stream again, on a reconnect and when ready, so a release created while no page listened shows (DEV-799)', async () => {
        // The shared list is already loaded by the test above, and no page listens.
        releaseList.mockResolvedValueOnce({ releases: [release(1, '0.1.0')] })
        const consumer = mount(Consumer)
        await vi.runAllTimersAsync()
        expect(releaseList).toHaveBeenCalledTimes(1)
        expect(consumer.text()).toBe('0.1.0')

        releaseList.mockResolvedValueOnce({ releases: [release(1, '0.1.0'), release(2, '0.2.0')] })
        events.reconnect?.()
        await vi.runAllTimersAsync()
        expect(consumer.text()).toBe('0.1.0,0.2.0')

        releaseList.mockResolvedValueOnce({ releases: [release(3, '0.3.0')] })
        events.handlers.get('ready')?.()
        await vi.runAllTimersAsync()
        expect(consumer.text()).toBe('0.3.0')
        expect(releaseList).toHaveBeenCalledTimes(3)
        consumer.unmount()
    })

    it('asks once when a page opens: after the stream opened, also when the page forces a reload (DEV-1359)', async () => {
        const es = Object.assign(new EventTarget(), { readyState: 0 })
        events.es = es
        try {
            releaseList.mockResolvedValue({ releases: [release(4, '0.4.0')] })
            const Page = defineComponent({
                setup() {
                    const { releases, refresh } = useReleases()
                    onMounted(() => void refresh(true))
                    return () => h('span', releases.value.map((item) => item.version).join(','))
                },
            })
            const page = mount(Page)
            await vi.advanceTimersByTimeAsync(100)
            expect(releaseList).not.toHaveBeenCalled()

            es.readyState = 1
            es.dispatchEvent(new Event('open'))
            await vi.runAllTimersAsync()
            expect(releaseList).toHaveBeenCalledTimes(1)
            expect(page.text()).toBe('0.4.0')
            page.unmount()
        } finally {
            events.es = undefined
            releaseList.mockReset()
        }
    })

    it("loads without the stream when it doesn't open within a second", async () => {
        const es = Object.assign(new EventTarget(), { readyState: 0 })
        events.es = es
        try {
            releaseList.mockResolvedValue({ releases: [release(5, '0.5.0')] })
            const consumer = mount(Consumer)
            await vi.advanceTimersByTimeAsync(999)
            expect(releaseList).not.toHaveBeenCalled()
            await vi.advanceTimersByTimeAsync(1)
            expect(releaseList).toHaveBeenCalledTimes(1)
            consumer.unmount()
        } finally {
            events.es = undefined
        }
    })
})
