import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ProviderUsageReading } from '../api/agentTypes'
import AgentUsagePanel from '../features/agents/AgentUsagePanel.vue'

const handlers = new Map<string, () => void>()
let reconnect: (() => void) | undefined
let kinds: string | undefined

vi.mock('../api/client', () => ({ api: { providerUsage: vi.fn() } }))
vi.mock('../composables/useSse', () => ({
    useSse: (_path: string, params: Record<string, string>, opts: { onReconnect?: () => void } = {}) => {
        kinds = params.kinds
        reconnect = opts.onReconnect
        return {
            on: (event: string, handler: () => void) => handlers.set(event, handler),
            off: (event: string) => handlers.delete(event),
            close: vi.fn(),
        }
    },
}))

import { api } from '../api/client'

const providerUsage = vi.mocked(api.providerUsage)

const reading = (over: Partial<ProviderUsageReading>): ProviderUsageReading => ({
    provider: 'claude',
    account: null,
    window: 'seven_day',
    status: 'allowed',
    used_percent: 40,
    resets_at: new Date(Date.now() + 3 * 86_400_000).toISOString(),
    read_at: new Date().toISOString(),
    job_id: null,
    ...over,
})

describe('AgentUsagePanel', () => {
    beforeEach(() => {
        vi.useFakeTimers({ toFake: ['setTimeout', 'setInterval', 'clearTimeout', 'clearInterval'] })
        handlers.clear()
        providerUsage.mockReset()
    })
    afterEach(() => vi.useRealTimers())

    it('is hidden while there are no readings', async () => {
        providerUsage.mockResolvedValue({ readings: [] })
        const wrapper = mount(AgentUsagePanel)
        await flushPromises()
        expect(wrapper.find('[data-testid="agent-usage"]').exists()).toBe(false)
    })

    it('shows the windows and the out line, and refetches once on a burst of usage_changed', async () => {
        providerUsage.mockResolvedValue({ readings: [reading({})] })
        const wrapper = mount(AgentUsagePanel)
        await flushPromises()
        expect(wrapper.findAll('[data-testid="agent-usage-row"]').map((row) => row.text())).toEqual([
            expect.stringMatching(/^Claude\s*week\s*60% left\s*ok\s*resets /),
        ])
        expect(wrapper.find('[role="meter"]').attributes('aria-valuenow')).toBe('60')
        expect(kinds).toBe('usage_changed')

        providerUsage.mockResolvedValue({
            readings: [
                reading({ status: 'rejected', used_percent: 100 }),
                reading({ window: 'five_hour', used_percent: null }),
            ],
        })
        handlers.get('usage_changed')!()
        handlers.get('usage_changed')!()
        await vi.advanceTimersByTimeAsync(300)
        await flushPromises()
        expect(providerUsage).toHaveBeenCalledTimes(2)
        expect(wrapper.find('[data-testid="agent-usage-out"]').text()).toMatch(/^Claude out until .* · weekly window$/)
        const rows = wrapper.findAll('[data-testid="agent-usage-row"]').map((row) => row.text())
        expect(rows[0]).toMatch(/^Claude\s*5 hours\s*not read/)
        expect(rows[1]).toMatch(/0% left\s*out/)
    })

    it('shows an old reading as stale with its age (DEV-1576)', async () => {
        const read_at = new Date(Date.now() - 9.5 * 3_600_000).toISOString()
        providerUsage.mockResolvedValue({
            readings: [reading({ read_at }), reading({ provider: 'codex', status: 'allowed_warning' })],
        })
        const wrapper = mount(AgentUsagePanel)
        await flushPromises()
        const [old, fresh] = wrapper.findAll('[data-testid="agent-usage-row"]')
        expect(old!.attributes('data-stale')).toBeDefined()
        expect(old!.text()).toMatch(/60% left\s*stale\s*read 9 h ago · resets /)
        expect(fresh!.attributes('data-stale')).toBeUndefined()
        expect(fresh!.text()).toMatch(/warning\s*resets /)
    })

    it('shows an old reading whose reset has passed as stale with its age (DEV-1576)', async () => {
        const read_at = new Date(Date.now() - 19 * 86_400_000).toISOString()
        const resets_at = new Date(Date.now() - 18.9 * 86_400_000).toISOString()
        const recent = new Date(Date.now() - 3_600_000).toISOString()
        providerUsage.mockResolvedValue({
            readings: [
                reading({ window: 'five_hour', read_at, resets_at }),
                reading({ provider: 'codex', read_at: recent, resets_at: recent }),
            ],
        })
        const wrapper = mount(AgentUsagePanel)
        await flushPromises()
        const [old, fresh] = wrapper.findAll('[data-testid="agent-usage-row"]')
        expect(old!.attributes('data-stale')).toBeDefined()
        expect(old!.text()).toMatch(/not read\s*stale\s*last read 19 days ago, before the .* reset$/)
        expect(old!.find('[role="img"]').attributes('aria-label')).toBe('Claude 5 hours: not read (stale)')
        expect(fresh!.attributes('data-stale')).toBeUndefined()
        expect(fresh!.text()).toMatch(/not read\s*last reading before .* reset$/)
    })

    it('starts a group per login, also when their folders end alike', async () => {
        providerUsage.mockResolvedValue({
            readings: [
                reading({ account: '/Users/example/work/.claude' }),
                reading({ account: '/Users/example/home/.claude' }),
                reading({ account: '/Users/example/home/.claude', window: 'five_hour' }),
            ],
        })
        const wrapper = mount(AgentUsagePanel)
        await flushPromises()
        const firsts = wrapper.findAll('.usage-row--first .usage-row__provider').map((cell) => cell.text())
        expect(firsts).toEqual(['Claude (home/.claude)', 'Claude (work/.claude)'])
    })

    it('refetches when the stream reconnects', async () => {
        providerUsage.mockResolvedValue({ readings: [reading({})] })
        mount(AgentUsagePanel)
        await flushPromises()
        reconnect?.()
        await vi.advanceTimersByTimeAsync(300)
        expect(providerUsage).toHaveBeenCalledTimes(2)
    })

    it('shows a failed read and keeps the last readings', async () => {
        providerUsage.mockResolvedValueOnce({ readings: [reading({})] })
        const wrapper = mount(AgentUsagePanel)
        await flushPromises()
        providerUsage.mockRejectedValueOnce(new Error('usage.json is not a usage file'))
        handlers.get('usage_changed')!()
        await vi.advanceTimersByTimeAsync(300)
        await flushPromises()
        expect(wrapper.find('[role="alert"]').text()).toBe("Couldn't read usage: usage.json is not a usage file")
        expect(wrapper.findAll('[data-testid="agent-usage-row"]')).toHaveLength(1)
    })
})
