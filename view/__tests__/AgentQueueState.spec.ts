import { mount, type DOMWrapper } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { AgentQueueOverview } from '../api/types'
import AgentQueueState from '../components/AgentQueueState.vue'

// DEV-1326: the Agents page says why work waits, per folder, as `lotar agent queue` does.

const idle = (extra: Partial<AgentQueueOverview> = {}): AgentQueueOverview => ({
    worker_state: 'idle',
    pending: [],
    waiting_for_prerequisites: [],
    ...extra,
})

const texts = (wrapper: DOMWrapper<Element>, selector: string) =>
    wrapper.findAll(selector).map((item) => item.text().replace(/\s+/g, ' '))

describe('AgentQueueState', () => {
    afterEach(() => {
        vi.useRealTimers()
    })

    it('shows one row per folder, with each folder its own holds and the machine state on the own folder', () => {
        // The holds below read "since N min ago" only while they are recent: pin the clock.
        vi.useFakeTimers({ toFake: ['Date'] })
        vi.setSystemTime(new Date('2026-12-10T10:10:00Z'))
        const own = idle({
            worker_state: 'active',
            memory_hold: { reason: 'macOS reports memory pressure warn', since: '2026-12-10T10:00:00Z' },
            load_allowance: {
                jobs: 2,
                why: 'halved: macOS reports memory pressure warn',
                adjusted_at: '2026-12-10T10:05:00Z',
                overloaded_since: '2026-12-10T10:00:00Z',
            },
            load_paused: [
                { job_id: 'job-9', ticket_id: 'DEV-9', since: '2026-12-10T10:04:00Z', why: 'load high for 5 min' },
            ],
            check_lock: { held_by: 'the merge of DEV-7 (pid 42), since 10:01 UTC', next: 'the check `npm test`' },
        })
        const other = idle({
            worker_state: 'stopped',
            reason: 'waiting for a queue worker',
            disk_hold: { reason: '3.0 GB free, limit 10 GB', since: '2026-12-10T09:00:00Z' },
            provider_holds: [{ provider: 'claude', since: '2026-12-10T08:00:00Z', until: '2099-12-01T16:00:00Z' }],
            pauses: [
                {
                    reason: 'usage',
                    provider: 'claude',
                    message: '',
                    since: '2026-12-10T08:00:00Z',
                    next_try_at: '2099-12-01T16:00:00Z',
                },
                {
                    reason: 'signing',
                    message: 'gpg failed to sign the data',
                    since: '2026-12-10T07:00:00Z',
                    next_try_at: '2099-12-01T16:00:00Z',
                    job_id: 'job-3',
                    ticket_id: 'STD-3',
                },
            ],
            memory_error: 'vm_stat failed',
        })
        const wrapper = mount(AgentQueueState, {
            props: {
                queue: idle(),
                stats: null,
                queues: {
                    standards: { queue: other, queue_stats: { running: 0, queued: 1, max_parallel: 0 } },
                    '.': { queue: own, queue_stats: { running: 2, queued: 0, max_parallel: 4 } },
                },
            },
        })

        const folders = wrapper.findAll('[data-testid="agent-queue-state-folder"]')
        expect(folders.map((folder) => folder.attributes('data-repo'))).toEqual(['.', 'standards'])
        const here = folders[0]!
        const there = folders[1]!
        expect(here.text()).toContain('This folder')
        expect(here.text()).toContain('Worker active')
        expect(here.get('[data-testid="agent-queue-state-slots"]').text()).toBe(
            '2 of max_parallel 4 running · the load supervisor allows 2 now',
        )
        expect(texts(here, '[data-kind]').map((text) => text.replace(/ since [^,]+ ago$/, ''))).toEqual([
            'Memory gate macOS reports memory pressure warn',
            'Load supervisor halved: macOS reports memory pressure warn',
            'Job paused DEV-9 by the load supervisor: load high for 5 min',
            'Check lock held by the merge of DEV-7 (pid 42), since 10:01 UTC; next in line: the check `npm test`',
        ])
        expect(here.find('[data-kind="memory"] time').attributes('datetime')).toBe('2026-12-10T10:00:00Z')

        expect(there.get('[data-testid="agent-queue-state-slots"]').text()).toBe('0 running, max_parallel 0 (paused)')
        const kinds = there.findAll('[data-kind]').map((item) => item.attributes('data-kind'))
        expect(kinds).toEqual(['worker', 'memory-error', 'disk', 'provider', 'pause'])
        expect(there.get('[data-testid="agent-provider-hold"]').text()).toContain('claude usage held until')
        expect(there.get('[data-kind="pause"]').text()).toContain(
            'commit signing fails (STD-3: gpg failed to sign the data)',
        )
        expect(there.get('[data-kind="disk"] time').attributes('datetime')).toBe('2026-12-10T09:00:00Z')
    })

    it('shows the single queue as one row and says when nothing holds work back', () => {
        const wrapper = mount(AgentQueueState, {
            props: { queue: idle(), stats: { running: 0, queued: 0 }, queues: null },
        })
        const folders = wrapper.findAll('[data-testid="agent-queue-state-folder"]')
        expect(folders).toHaveLength(1)
        const text = folders[0]!.text()
        expect(text).not.toContain('This folder')
        expect(text).toContain('0 running, no max_parallel')
        expect(text).toContain('Nothing holds work back.')
    })

    // DEV-1328: with a worker running, the reason no item explains is on the card.
    it("shows an active worker's reason when no item covers it, and Markdown in the reason", () => {
        const slot = "waiting for a free slot (2 of DEV's agent.worktree.max_parallel_jobs 2 running)"
        const wrapper = mount(AgentQueueState, {
            props: {
                queue: idle(),
                stats: null,
                queues: {
                    '.': {
                        queue: idle({ worker_state: 'active', reason: slot }),
                        queue_stats: { running: 2, queued: 1, max_parallel: 4 },
                    },
                    gated: {
                        queue: idle({
                            worker_state: 'active',
                            reason: 'waiting for memory: macOS reports memory pressure warn',
                            memory_hold: {
                                reason: 'macOS reports memory pressure warn',
                                since: '2026-12-10T10:00:00Z',
                            },
                        }),
                        queue_stats: { running: 0, queued: 0 },
                    },
                    stopped: {
                        queue: idle({
                            worker_state: 'stopped',
                            reason: 'no worker process runs; start one with `lotar agent queue resume`',
                        }),
                        queue_stats: { running: 0, queued: 0 },
                    },
                },
            },
        })
        const [here, gated, stopped] = wrapper.findAll('[data-testid="agent-queue-state-folder"]')
        expect(texts(here!, '[data-kind]')).toEqual([`Queue ${slot}`])
        expect(here!.text()).not.toContain('Nothing holds work back.')
        expect(gated!.findAll('[data-kind]').map((item) => item.attributes('data-kind'))).toEqual(['memory'])
        expect(stopped!.get('[data-kind="worker"] code').text()).toBe('lotar agent queue resume')
        expect(stopped!.text()).not.toContain('`')
    })
})
