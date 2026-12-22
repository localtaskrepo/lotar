import { mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent } from 'vue'

vi.mock('../api/client', () => ({
    api: {
        sprintList: vi.fn(),
    },
}))

describe('useSprints', () => {
    beforeEach(async () => {
        vi.resetModules()
        vi.clearAllMocks()
    })

    async function mountHarness() {
        const exposed: any = {}
        const { useSprints } = await import('../composables/useSprints')
        const Comp = defineComponent({
            setup() {
                const api = useSprints()
                Object.assign(exposed, api)
                return () => null
            },
        })
        const wrapper = mount(Comp)
        return { wrapper, exposed }
    }

    it('loads sprint summaries and exposes active defaults', async () => {
        const { api } = await import('../api/client')
        ;(api.sprintList as any).mockResolvedValue({
            status: 'ok',
            count: 1,
            sprints: [
                {
                    id: 5,
                    label: 'Iteration 5',
                    display_name: 'Iteration 5',
                    state: 'active',
                    planned_start: '2025-10-01T09:00:00Z',
                    planned_end: null,
                    actual_start: '2025-10-01T09:00:00Z',
                    actual_end: null,
                    computed_end: null,
                    warnings: [],
                },
            ],
        })
        const { wrapper, exposed } = await mountHarness()
        await exposed.refresh(true)
        expect(exposed.sprints.value).toHaveLength(1)
        expect(exposed.sprints.value[0].id).toBe(5)
        expect(exposed.active.value[0].id).toBe(5)
        expect(exposed.defaultSprintId.value).toBe(5)
        wrapper.unmount()
    })

    it('normalizes missing warnings to an empty array', async () => {
        const { api } = await import('../api/client')
        ;(api.sprintList as any).mockResolvedValue({
            status: 'ok',
            count: 1,
            sprints: [
                {
                    id: 2,
                    label: 'Iteration 2',
                    display_name: 'Iteration 2',
                    state: 'pending',
                },
            ],
        })
        const { wrapper, exposed } = await mountHarness()
        await exposed.refresh(true)
        expect(exposed.sprints.value[0].warnings).toEqual([])
        wrapper.unmount()
    })

    it('propagates errors when the API fails', async () => {
        const { api } = await import('../api/client')
        ;(api.sprintList as any)
            .mockResolvedValueOnce({ status: 'ok', count: 0, sprints: [] })
            .mockRejectedValueOnce(new Error('boom'))
        const { wrapper, exposed } = await mountHarness()
        await expect(exposed.refresh(true)).rejects.toThrow('boom')
        wrapper.unmount()
    })

    it('keeps the error until a retry has loaded, and ignores an older load that fails after a newer one (DEV-1547)', async () => {
        const { api } = await import('../api/client')
        const sprint = { id: 1, label: 'One', display_name: 'One', state: 'active' }
        const pending: { resolve: (value: unknown) => void; reject: (error: Error) => void }[] = []
        ;(api.sprintList as any).mockImplementation(
            () => new Promise((resolve, reject) => pending.push({ resolve, reject })),
        )
        const { exposed } = await mountHarness()
        pending[0]!.reject(new Error('boom'))
        await vi.waitFor(() => expect(exposed.error.value).toBe('boom'))

        const older = exposed.refresh(true)
        const newer = exposed.refresh(true)
        expect(exposed.error.value).toBe('boom')
        pending[2]!.resolve({ status: 'ok', count: 1, sprints: [sprint] })
        await newer
        expect(exposed.error.value).toBeNull()

        pending[1]!.reject(new Error('too late'))
        await expect(older).rejects.toThrow('too late')
        expect(exposed.error.value).toBeNull()
        expect(exposed.sprints.value).toHaveLength(1)
    })

    it('reuses a list a page just loaded when another asks for a recent one, and asks again once it is old (DEV-1359)', async () => {
        vi.useFakeTimers()
        try {
            const { api } = await import('../api/client')
            ;(api.sprintList as any).mockResolvedValue({ status: 'ok', count: 0, sprints: [] })
            const { exposed } = await mountHarness()
            await exposed.refresh('recent')
            await vi.advanceTimersByTimeAsync(0)
            expect(api.sprintList).toHaveBeenCalledTimes(1)

            await exposed.refresh('recent')
            expect(api.sprintList).toHaveBeenCalledTimes(1)

            vi.advanceTimersByTime(2_000)
            await exposed.refresh('recent')
            expect(api.sprintList).toHaveBeenCalledTimes(2)

            await exposed.refresh(true)
            expect(api.sprintList).toHaveBeenCalledTimes(3)
        } finally {
            vi.useRealTimers()
        }
    })
})
