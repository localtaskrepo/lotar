import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { reactive } from 'vue'
import type { ProviderUsageReading, StatusFeed, StatusMachine } from '../api/agentTypes'
import type { ConfigSource, ResolvedConfigDTO } from '../api/types'
import type { ConfigFormState } from '../composables/useConfigForm'
import ConfigQueueLimits from '../features/agents/ConfigQueueLimits.vue'
import { initialQueueLimits, queueLimitRules } from '../features/agents/queueLimits'
import { provenanceClass, provenanceLabel } from '../utils/provenance'
import { registerAgentsFeature } from './agentsFeature'

// DEV-1595: the Config page's Queue limits card, each limit beside what it is compared with now.

const api = vi.hoisted(() => ({ status: vi.fn(), providerUsage: vi.fn() }))
vi.mock('../api/client', () => ({ api }))

registerAgentsFeature()

const NOW = Date.parse('2026-12-20T12:00:00Z')
const inHours = (hours: number) => new Date(NOW + hours * 3_600_000).toISOString()

const usage = (provider: string, used: number, hours: number): ProviderUsageReading => ({
    provider,
    account: null,
    window: 'seven_day',
    status: 'allowed',
    used_percent: used,
    resets_at: inHours(hours),
    read_at: inHours(0),
    job_id: null,
})

function feed(machine: Partial<StatusMachine> = {}): Partial<StatusFeed> {
    const gate = { enabled: true, holds: false }
    return {
        machine: {
            load: gate,
            memory: { ...gate, value: 55 },
            disk: { ...gate, value: 214 },
            swap_percent: 42,
            load_per_core: 1.8,
            ...machine,
        },
        providers: [
            { provider: 'claude', running: 2, failures: 0 },
            { provider: 'codex', running: 3, failures: 1, held_until: inHours(2) },
        ],
    }
}

const PLANNER = {
    claude: {
        eligible: 'tag:spare',
        start: { tag: 'go' },
        reserve: 5,
        window: 'seven_day',
        first: ['APP-1'],
    },
}

async function open(options: { config?: object; active?: boolean; sources?: Record<string, ConfigSource> } = {}) {
    const effective = { agent_planner: {}, ...options.config } as unknown as ResolvedConfigDTO
    const form = reactive(initialQueueLimits()) as ConfigFormState
    const base = initialQueueLimits() as ConfigFormState
    for (const rule of queueLimitRules) {
        for (const target of [form, base]) rule.populate(target, { effective } as Parameters<typeof rule.populate>[1])
    }
    const wrapper = mount(ConfigQueueLimits, {
        attachTo: document.body,
        props: {
            form,
            active: options.active ?? true,
            errors: {},
            globalEffective: effective,
            sourceFor: (field: string) => options.sources?.[field],
            provenanceLabel,
            provenanceClass,
        },
    })
    await flushPromises()
    const payload = () => {
        const payload: Record<string, string> = {}
        for (const rule of queueLimitRules) {
            rule.build({ current: form, base, payload } as Parameters<typeof rule.build>[0])
        }
        return payload
    }
    return { wrapper, form, payload }
}

const row = (wrapper: VueWrapper, key: string) => wrapper.get(`[data-testid="queue-limit-${key}"]`)
const readings = (wrapper: VueWrapper, key: string) =>
    row(wrapper, key)
        .findAll('.reading')
        .map((item) =>
            item
                .findAll('.reading__name, .reading__value')
                .map((part) => part.text())
                .join(' '),
        )

describe('ConfigQueueLimits', () => {
    beforeEach(() => {
        vi.useFakeTimers({ now: NOW, toFake: ['Date', 'setInterval', 'clearInterval'] })
        api.status.mockReset().mockResolvedValue(feed())
        api.providerUsage
            .mockReset()
            .mockResolvedValue({ readings: [usage('claude', 61, 72), usage('codex', 34, 120)] })
    })
    afterEach(() => {
        document.body.innerHTML = ''
        window.location.hash = ''
        vi.useRealTimers()
    })

    it('shows each limit with its default, source and current readings', async () => {
        const { wrapper } = await open({
            config: { agent_provider_gate: { max_parallel_jobs: 3, max_used_percent: 60, reserve_window_hours: 0 } },
            sources: { agent_provider_gate_max_used_percent: 'global' },
        })
        const used = row(wrapper, 'agent_provider_gate_max_used_percent')
        expect((used.get('input').element as HTMLInputElement).value).toBe('60')
        expect(used.text()).toContain('Default 90')
        expect(used.find('.provenance').exists()).toBe(true)
        expect(row(wrapper, 'agent_provider_gate_max_parallel_jobs').find('.provenance').exists()).toBe(false)

        expect(readings(wrapper, 'agent_provider_gate_max_parallel_jobs')).toEqual([
            'claude 2 of 3',
            'codex 3 of 3 · full',
        ])
        expect(readings(wrapper, 'agent_provider_gate_max_used_percent')).toEqual([
            'claude 61% of 7 days',
            'codex 34% of 7 days',
        ])
        expect(used.findAll('.reading--full')).toHaveLength(1)
        expect(readings(wrapper, 'agent_provider_health_hold')).toEqual(['codex held for 2 hours more'])
        expect(readings(wrapper, 'agent_memory_gate_max_swap_percent')).toEqual(['Now 42%'])
        expect(readings(wrapper, 'agent_memory_gate_max_load_per_core')).toEqual(['Now 1.8'])
        expect(readings(wrapper, 'agent_disk_gate_min_free_gb')).toEqual(['Now 214 GB free'])
        wrapper.unmount()
    })

    it('reads only while its section is shown, then every 30 seconds', async () => {
        const { wrapper } = await open({ active: false })
        expect(api.status).not.toHaveBeenCalled()
        await wrapper.setProps({ active: true })
        expect(api.status).toHaveBeenCalledTimes(1)
        await flushPromises()
        vi.advanceTimersByTime(30_000)
        expect(api.status).toHaveBeenCalledTimes(2)
        await wrapper.setProps({ active: false })
        vi.advanceTimersByTime(60_000)
        expect(api.status).toHaveBeenCalledTimes(2)
        wrapper.unmount()
    })

    it('keeps the limits editable when the readings fail, and retries', async () => {
        api.status.mockRejectedValueOnce(new Error('status broke'))
        const { wrapper, payload } = await open()
        expect(wrapper.get('[data-testid="queue-limits-error"]').text()).toContain('status broke')
        expect(readings(wrapper, 'agent_disk_gate_min_free_gb')).toEqual([])
        await row(wrapper, 'agent_disk_gate_min_free_gb').get('input').setValue('40')
        expect(payload()).toEqual({ agent_disk_gate_min_free_gb: '40' })

        await wrapper.get('[data-testid="queue-limits-error"] button').trigger('click')
        await flushPromises()
        expect(wrapper.find('[data-testid="queue-limits-error"]').exists()).toBe(false)
        expect(readings(wrapper, 'agent_disk_gate_min_free_gb')).toEqual(['Now 214 GB free'])
        wrapper.unmount()
    })

    it('ties an error to its input', async () => {
        const { wrapper } = await open()
        await wrapper.setProps({ errors: { agent_memory_gate_max_swap_percent: 'Too high.' } })
        const field = row(wrapper, 'agent_memory_gate_max_swap_percent')
        const input = field.get('input')
        expect(input.attributes('aria-invalid')).toBe('true')
        expect(input.attributes('aria-describedby')).toContain(field.get('.field-error').attributes('id'))
        await input.trigger('blur')
        expect(wrapper.emitted('validate')).toEqual([['agent_memory_gate_max_swap_percent']])
        wrapper.unmount()
    })

    it('shows the unset memory switch as the system has it, and can go back to unset', async () => {
        const { wrapper, form, payload } = await open()
        const toggle = wrapper.get<HTMLInputElement>('.queue-limits__switch input')
        expect(toggle.element.checked).toBe(true)
        expect(payload()).toEqual({})
        await toggle.setValue(false)
        expect(payload()).toEqual({ agent_memory_gate_enabled: 'false' })
        await wrapper.get('.queue-limits__unset').trigger('click')
        expect(form.queueMemoryEnabled).toBe('inherit')
        expect(payload()).toEqual({})
        wrapper.unmount()
    })

    it('edits planner entries and keeps the settings it does not show', async () => {
        const { wrapper, payload } = await open({ config: { agent_planner: PLANNER } })
        expect(payload()).toEqual({})
        expect(wrapper.get('[data-testid="queue-planner-now"]').text()).toBe(
            'Now: claude 61% used, 34% left to spend before the reset in 3 days.',
        )
        const [entry] = wrapper.findAll('[data-testid="queue-planner-entry"]')
        await entry!.findAll('input')[0]!.setValue('tag:later')
        expect(JSON.parse(payload().agent_planner!)).toEqual({ claude: { ...PLANNER.claude, eligible: 'tag:later' } })

        await wrapper.get('.planner__add').trigger('click')
        await flushPromises()
        const added = wrapper.findAll('[data-testid="queue-planner-entry"]')[1]!
        expect(document.activeElement).toBe(added.get('select').element)
        // Leaving the first field untouched flags it; one still to fill in stays quiet.
        await added.findAll('input')[0]!.trigger('blur')
        expect(wrapper.emitted('validate')).toBeUndefined()
        await added.get('select').trigger('blur')
        expect(wrapper.emitted('validate')).toEqual([['agent_planner']])

        for (const name of ['Remove New planner 2', 'Remove Planner for claude']) {
            await wrapper.get(`button[aria-label="${name}"]`).trigger('click')
        }
        expect(payload()).toEqual({ agent_planner: '' })
        wrapper.unmount()
    })

    it('scrolls to itself when the link names it', async () => {
        const scroll = vi.fn()
        Element.prototype.scrollIntoView = scroll
        const plain = await open()
        expect(scroll).not.toHaveBeenCalled()
        plain.wrapper.unmount()
        window.location.hash = '#queue-limits'
        const linked = await open()
        expect(scroll).toHaveBeenCalledOnce()
        linked.wrapper.unmount()
    })
})
