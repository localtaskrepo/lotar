import { config, mount, RouterLinkStub, type DOMWrapper } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { AgentQueueOverview, StatusMachine } from '../api/agentTypes'
import AgentQueueState from '../features/agents/AgentQueueState.vue'
import { registerAgentsFeature } from './agentsFeature'

registerAgentsFeature()

config.global.stubs.RouterLink = RouterLinkStub

// DEV-1326: the Agents page says why work waits, per folder, as `lotar agent queue` does.

const idle = (extra: Partial<AgentQueueOverview> = {}): AgentQueueOverview => ({
    worker_state: 'idle',
    pending: [],
    waiting_for_prerequisites: [],
    ...extra,
})

const texts = (wrapper: Pick<DOMWrapper<Element>, 'findAll'>, selector: string) =>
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
                {
                    reason: 'network',
                    provider: 'claude',
                    message: 'ENOTFOUND',
                    since: '2026-12-10T07:30:00Z',
                    next_try_at: '2099-12-01T16:00:00Z',
                    job_id: 'job-4',
                    ticket_id: 'STD-4',
                },
                {
                    reason: 'runner',
                    runner: 't3',
                    message: 'no server',
                    since: '2026-12-10T07:30:00Z',
                    next_try_at: '2099-12-01T16:00:00Z',
                    job_id: 'job-5',
                    ticket_id: 'STD-5',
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
        expect(kinds).toEqual(['worker', 'memory-error', 'disk', 'provider', 'pause', 'pause', 'pause'])
        expect(there.get('[data-testid="agent-provider-hold"]').text()).toContain('claude usage held until')
        const pauses = texts(there, '[data-kind="pause"]')
        expect(pauses[0]).toContain('commit signing fails (STD-3: gpg failed to sign the data)')
        expect(pauses[1]).toContain("the claude API can't be reached (STD-4: ENOTFOUND)")
        expect(pauses[2]).toContain("the t3 runner's server doesn't run (STD-5: no server)")
        expect(there.get('[data-kind="disk"] time').attributes('datetime')).toBe('2026-12-10T09:00:00Z')

        // DEV-1360: the first line sums it up: the workers and how much holds work back for each reason.
        const line = wrapper.get('[data-testid="agent-queue-state-line"]')
        expect(line.text()).toContain('Workers: 1 active, 1 stopped')
        expect(line.get('[data-testid="agent-queue-state-line-slots"]').text()).toBe('2 of 4 slots')
        expect(texts(wrapper, '[data-testid="agent-queue-state-reason"]')).toEqual([
            'Memory gate 1',
            'Load supervisor 1',
            'Job paused 1',
            'Check lock 1',
            'Waiting for a queue worker 1',
            'Memory reading failed 1',
            'Disk gate 1',
            'Provider hold 1',
            'Queue paused 3',
        ])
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
        expect(wrapper.get('[data-testid="agent-queue-state-line"]').text()).toBe(
            'Worker idle0 runningNothing holds work back',
        )
    })

    it('names the hold the current reading would put on the next job while no check saved one (DEV-1513)', () => {
        const cpu = 'load average 60.0 over 5 minutes, CPU 95% busy'
        const machine: StatusMachine = {
            load: { enabled: true, value: 70, limit: 14, holds: true, detail: cpu },
            memory: { enabled: true, value: 12, limit: 20, holds: true, detail: 'macOS reports memory pressure warn' },
            disk: { enabled: true, value: 3, limit: 10, holds: true, detail: '3.0 GB free, limit 10 GB' },
        }
        const wrapper = mount(AgentQueueState, {
            props: { queue: idle(), stats: { running: 0, queued: 0 }, queues: null, machine },
        })
        expect(texts(wrapper, '[data-testid="agent-queue-state-item"]')).toEqual([
            'Memory gate would hold the next job: macOS reports memory pressure warn',
            `Memory gate would hold the next job: ${cpu}`,
            'Disk gate would hold the next job: 3.0 GB free, limit 10 GB',
        ])
        const [line] = texts(wrapper, '[data-testid="agent-queue-state-line"]')
        expect(line).not.toContain('Nothing holds work back')
        expect(line).toContain('Memory gate 2')
        expect(line).toContain('Disk gate 1')

        // A saved hold wins: the reading adds nothing to it.
        const saved = mount(AgentQueueState, {
            props: {
                queue: idle({
                    memory_hold: { reason: 'macOS reports memory pressure warn', since: '2026-12-10T10:00:00Z' },
                    disk_hold: { reason: '3.0 GB free, limit 10 GB', since: '2026-12-10T10:00:00Z' },
                }),
                stats: null,
                queues: null,
                machine,
            },
        })
        expect(
            texts(saved, '[data-testid="agent-queue-state-item"]').filter((text) => text.includes('would hold')),
        ).toEqual([])

        // A reading within its limits holds nothing.
        const clear = mount(AgentQueueState, {
            props: {
                queue: idle(),
                stats: null,
                queues: null,
                machine: {
                    load: { enabled: true, value: 2, limit: 14, holds: false },
                    memory: { enabled: true, value: 60, limit: 20, holds: false },
                    disk: { enabled: false, holds: false },
                },
            },
        })
        expect(clear.text()).toContain('Nothing holds work back.')
    })

    it('counts the waiting entries per reason on the first line (DEV-1360)', () => {
        const entry = (ticket_id: string, waits_for: string) => ({
            ticket_id,
            agent: 'fix',
            queued_at: '2026-12-10T10:00:00Z',
            attempts: 0,
            kind: 'fix',
            pinned: false,
            starting: false,
            waits_for,
        })
        const wrapper = mount(AgentQueueState, {
            props: {
                queue: idle({
                    worker_state: 'active',
                    reason: 'waiting for a free slot (2 running, the load supervisor allows 2 now)',
                    pending: [
                        entry('DEV-1', 'waiting for a free slot (2 running, the load supervisor allows 2 now)'),
                        entry('DEV-2', 'waiting for a free slot (2 running, the load supervisor allows 2 now)'),
                        entry('DEV-3', 'waits for [DEV-1](/task/DEV-1): its job runs'),
                    ],
                }),
                stats: { running: 2, queued: 3 },
                queues: null,
            },
        })
        expect(texts(wrapper, '[data-testid="agent-queue-state-reason"]')).toEqual([
            'Waiting for a free slot 2',
            'Waits for DEV-1 1',
        ])
        expect(wrapper.get('[data-testid="agent-queue-state-line"]').text()).toContain('Worker active')
    })

    // A folder's own queue reason with nothing pending still shows on the first line.
    it('puts a folder reason without pending entries on the first line, with the slots', () => {
        const wrapper = mount(AgentQueueState, {
            props: {
                queue: idle(),
                stats: null,
                queues: {
                    '.': {
                        queue: idle({ worker_state: 'active', reason: 'waiting for a free slot (3 of 3 running)' }),
                        queue_stats: { running: 3, queued: 0, max_parallel: 3 },
                    },
                },
            },
        })
        const line = wrapper.get('[data-testid="agent-queue-state-line"]')
        expect(line.get('[data-testid="agent-queue-state-line-slots"]').text()).toBe('3 of 3 slots')
        expect(line.text()).not.toContain('Nothing holds work back')
        expect(texts(wrapper, '[data-testid="agent-queue-state-reason"]')).toEqual(['Waiting for a free slot 1'])
    })

    // DEV-1508: every folder of a hub reports the one global limit; the first line counts it once.
    it('counts the global job limit once across folders', () => {
        const wrapper = mount(AgentQueueState, {
            props: {
                queue: idle(),
                stats: null,
                queues: {
                    standards: { queue: idle(), queue_stats: { running: 1, queued: 0, max_parallel: 3 } },
                    '.': { queue: idle(), queue_stats: { running: 2, queued: 0, max_parallel: 3 } },
                },
            },
        })
        const line = wrapper.get('[data-testid="agent-queue-state-line"]')
        expect(line.get('[data-testid="agent-queue-state-line-slots"]').text()).toBe('3 of 3 slots')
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

    it('lists and counts a hold every folder shares once, and keeps each provider and folder hold (DEV-1576)', () => {
        vi.useFakeTimers({ toFake: ['Date'] })
        vi.setSystemTime(new Date('2026-12-10T10:10:00Z'))
        const held = (since: string) =>
            idle({
                disk_hold: { reason: '3.0 GB free, limit 10 GB', since },
                provider_holds: [
                    { provider: 'claude', since, until: '2099-12-01T16:00:00Z' },
                    { provider: 'codex', since, until: '2099-12-01T16:00:00Z' },
                ],
            })
        const stats = { running: 0, queued: 0, max_parallel: 4 }
        const wrapper = mount(AgentQueueState, {
            props: {
                queue: idle(),
                stats,
                queues: {
                    '.': { queue: held('2026-12-10T10:00:00Z'), queue_stats: stats },
                    standards: { queue: held('2026-12-10T09:00:00Z'), queue_stats: stats },
                    website: { queue: idle(), queue_stats: stats },
                },
            },
        })
        const items = texts(wrapper, '.queue-state__item')
        expect(items).toHaveLength(3)
        expect(items.every((item) => item.includes('in 2 folders'))).toBe(true)
        expect(items.filter((item) => item.includes('claude usage held'))).toHaveLength(1)
        expect(items.filter((item) => item.includes('codex usage held'))).toHaveLength(1)
        const folders = texts(wrapper, '[data-testid="agent-queue-state-folder"]')
        expect(folders[1]).toContain('Only the shared holds listed above.')
        expect(folders[2]).toContain('Nothing holds work back.')
        // The earliest folder's start counts.
        expect(items.find((item) => item.includes('3.0 GB free'))).toMatch(/1 ?h/)
        const [line] = texts(wrapper, '[data-testid="agent-queue-state-line"]')
        expect(line).toContain('Provider hold 2')
        expect(line).toContain('Disk gate 1')
    })
})
