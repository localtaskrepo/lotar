import { config, mount, RouterLinkStub, type VueWrapper } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import AgentHostsCard from '../features/agents/AgentHostsCard.vue'
import { hostsNote } from '../features/agents/agentStatus'
import { statusFeed as feed } from './agentStatusFeed'

config.global.stubs.RouterLink = RouterLinkStub

// DEV-1477: the Agents page's Hosts section, this machine's gates and each agent host from `/api/status`.

const job = (id: string, ticket: string, profile: string, startedAt: string) => ({
    job_id: id,
    ticket_id: ticket,
    title: `Work on ${ticket}`,
    profile,
    runner: 'claude',
    started_at: startedAt,
    job_url: `http://127.0.0.1:8080/agents?job=${id}`,
    ticket_url: `http://127.0.0.1:8080/task/${ticket}`,
})

const text = (wrapper: VueWrapper | ReturnType<VueWrapper['find']>) => wrapper.text().replace(/\s+/g, ' ').trim()

const host = (wrapper: VueWrapper, name: string) => wrapper.find(`[data-testid="agent-host"][data-host="${name}"]`)

const gate = (wrapper: VueWrapper, key: string) => wrapper.find(`[data-testid="agent-host-gate"][data-gate="${key}"]`)

describe('AgentHostsCard', () => {
    afterEach(() => {
        vi.useRealTimers()
    })

    it('shows this machine only, with its jobs and gates switched off, when no agent host is set up', () => {
        const wrapper = mount(AgentHostsCard, {
            props: {
                feed: feed({ running: [job('job-1', 'DEV-1', 'fix', '2026-12-19T09:48:00Z')] }),
                error: '',
                loading: false,
            },
        })
        const hosts = wrapper.findAll('[data-testid="agent-host"]')
        expect(hosts.map((item) => item.attributes('data-host'))).toEqual(['this-machine'])
        expect(hostsNote(wrapper.props('feed')!)).toBe('1')
        const mac = host(wrapper, 'this-machine')
        expect(mac.classes()).not.toContain('host--warn')
        expect(mac.text()).toContain('✓ Runs jobs')
        expect(text(mac.find('[data-testid="agent-host-job"]'))).toBe('DEV-1')
        expect(mac.find('.host__job-meta').text()).toBe('@fix · 12m 00s')
        for (const key of ['load', 'memory', 'disk']) {
            expect(text(gate(wrapper, key).find('[data-testid="agent-host-gate-value"]'))).toBe('off')
        }
        expect(wrapper.find('[data-testid="agent-host-allowance"]').exists()).toBe(false)
    })

    it('reads each gate against its limit and says which one holds new jobs', () => {
        const wrapper = mount(AgentHostsCard, {
            props: {
                feed: feed(
                    {},
                    {
                        load: {
                            enabled: true,
                            value: 17.6,
                            limit: 16,
                            holds: true,
                            detail: 'load 17.6 over 16 for 5 min',
                        },
                        memory: { enabled: true, value: 62, limit: 30, holds: false, detail: 'pressure normal' },
                        disk: { enabled: true, limit: 20, holds: false, error: 'df failed' },
                        allowance: { jobs: 1, why: 'halved: load high', adjusted_at: '2026-12-19T09:55:00Z' },
                    },
                ),
                error: '',
                loading: false,
            },
        })
        const mac = host(wrapper, 'this-machine')
        expect(mac.classes()).toContain('host--warn')
        expect(mac.text()).toContain('Holds new jobs')
        expect(hostsNote(wrapper.props('feed')!)).toBe('1 · 1 needs a look')

        const load = gate(wrapper, 'load')
        expect(text(load.find('[data-testid="agent-host-gate-value"]'))).toBe('17.6 of 16 · holds')
        expect(load.find('.gate__detail').text()).toBe('load 17.6 over 16 for 5 min')
        expect(load.find('.gate__fill').classes()).toContain('gate__fill--hot')

        const memory = gate(wrapper, 'memory')
        expect(text(memory.find('[data-testid="agent-host-gate-value"]'))).toBe('62% free · min 30%')
        expect(memory.find('.gate__fill').classes()).not.toContain('gate__fill--hot')

        const disk = gate(wrapper, 'disk')
        expect(text(disk.find('[data-testid="agent-host-gate-value"]'))).toBe("can't be read")
        expect(disk.find('.gate__detail').text()).toBe('df failed')
        expect(disk.find('.gate__fill').exists()).toBe(false)

        expect(text(wrapper.find('[data-testid="agent-host-allowance"]'))).toBe(
            'The load supervisor allows 1 job now: halved: load high',
        )
    })

    it('lists agent hosts by name: reachable, unreachable with when last seen, and not checked yet', () => {
        vi.useFakeTimers({ toFake: ['Date'] })
        vi.setSystemTime(new Date('2026-12-19T10:00:00Z'))
        const wrapper = mount(AgentHostsCard, {
            props: {
                feed: feed({
                    running: [
                        job('job-1', 'DEV-1', 'fix', '2026-12-19T09:30:00Z'),
                        job('job-2', 'DEV-2', 'review', '2026-12-19T09:59:00Z'),
                    ],
                    hosts: [
                        {
                            name: 'studio',
                            hours: '08:00-20:00',
                            timezone: 'Europe/Berlin',
                            on_demand: false,
                            within_hours: true,
                            reachable: false,
                            last_seen_at: '2026-12-19T09:40:00Z',
                            running_job_ids: [],
                        },
                        {
                            name: 'mini',
                            hours: null,
                            timezone: null,
                            on_demand: false,
                            within_hours: true,
                            reachable: true,
                            last_seen_at: '2026-12-19T09:59:00Z',
                            running_job_ids: ['job-1'],
                        },
                        {
                            name: 'nyx',
                            hours: '22:00-06:00',
                            timezone: null,
                            on_demand: false,
                            within_hours: false,
                            reachable: null,
                            running_job_ids: [],
                        },
                    ],
                }),
                error: '',
                loading: false,
            },
        })
        const names = wrapper.findAll('[data-testid="agent-host"]').map((item) => item.attributes('data-host'))
        expect(names).toEqual(['this-machine', 'mini', 'nyx', 'studio'])
        expect(hostsNote(wrapper.props('feed')!)).toBe('4 · 1 needs a look')

        // A job on an agent host shows there, not on this machine.
        expect(
            host(wrapper, 'this-machine')
                .findAll('[data-testid="agent-host-job"]')
                .map((item) => item.text()),
        ).toEqual(['DEV-2'])
        const mini = host(wrapper, 'mini')
        expect(mini.text()).toContain('✓ Reachable')
        expect(mini.text()).toContain('Within hours')
        expect(text(mini.find('[data-testid="agent-host-meta"]'))).toBe('Always within hours')
        expect(mini.findAll('[data-testid="agent-host-job"]').map((item) => item.text())).toEqual(['DEV-1'])
        expect(mini.text()).toContain('Gates are read on this machine only.')

        const studio = host(wrapper, 'studio')
        expect(studio.classes()).toContain('host--warn')
        expect(studio.text()).toContain('Unreachable')
        expect(text(studio.find('[data-testid="agent-host-meta"]'))).toBe(
            'Last seen 20 minutes ago · Hours 08:00-20:00 Europe/Berlin',
        )
        expect(studio.text()).toContain('No jobs running.')

        const nyx = host(wrapper, 'nyx')
        expect(nyx.classes()).not.toContain('host--warn')
        expect(nyx.text()).toContain('Not checked yet')
        expect(nyx.text()).toContain('Outside hours')
        expect(text(nyx.find('[data-testid="agent-host-meta"]'))).toBe('Hours 22:00-06:00')
    })

    it('says an unreachable host was not seen since the server started', () => {
        const wrapper = mount(AgentHostsCard, {
            props: {
                feed: feed({
                    hosts: [
                        {
                            name: 'studio',
                            hours: null,
                            timezone: null,
                            on_demand: false,
                            within_hours: true,
                            reachable: false,
                            running_job_ids: [],
                        },
                    ],
                }),
                error: '',
                loading: false,
            },
        })
        expect(text(host(wrapper, 'studio').find('[data-testid="agent-host-meta"]'))).toBe(
            'Not seen since the server started · Always within hours',
        )
    })

    it('shows a host that is switched on only when needed as off, without a warning (DEV-2575)', () => {
        const builder = {
            name: 'builder',
            hours: null,
            timezone: null,
            within_hours: true,
            reachable: false,
            running_job_ids: [],
        }
        const wrapper = mount(AgentHostsCard, {
            props: {
                feed: feed({ hosts: [{ ...builder, on_demand: true }] }),
                error: '',
                loading: false,
            },
        })
        expect(hostsNote(wrapper.props('feed')!)).toBe('2')
        const card = host(wrapper, 'builder')
        expect(card.classes()).not.toContain('host--warn')
        expect(card.findAll('.pill').map((pill) => pill.text())).toEqual(['Off', 'Within hours'])
        expect(text(card.find('[data-testid="agent-host-meta"]'))).toBe(
            'Switched on when needed · Not seen since the server started · Always within hours',
        )
        // The same host without `wake` needs a look.
        expect(hostsNote(feed({ hosts: [{ ...builder, on_demand: false }] }))).toBe('2 · 1 needs a look')
    })

    it('opens a job in the drawer on a plain click and keeps the link for a modified one', async () => {
        const wrapper = mount(AgentHostsCard, {
            props: {
                feed: feed({ running: [job('job-1', 'DEV-1', 'fix', '2026-12-19T09:48:00Z')] }),
                error: '',
                loading: false,
            },
        })
        const link = wrapper.find('[data-testid="agent-host-job"]')
        expect(link.attributes('href')).toBe('/agents?job=job-1')
        expect(link.attributes('aria-label')).toBe('Open the job on DEV-1 (@fix)')
        await link.trigger('click', { metaKey: true })
        expect(wrapper.emitted('openJob')).toBeUndefined()
        await link.trigger('click')
        expect(wrapper.emitted('openJob')).toEqual([['job-1']])
    })

    it('shows a failed load with Retry', async () => {
        const wrapper = mount(AgentHostsCard, { props: { feed: null, error: 'status broke', loading: false } })
        expect(text(wrapper.find('[data-testid="agent-read-error"]'))).toContain(
            "Couldn't read the hosts: status broke",
        )
        expect(wrapper.find('[data-testid="agent-host"]').exists()).toBe(false)
        expect(wrapper.text()).not.toContain('Loading…')
        await wrapper.find('[data-testid="agent-retry"]').trigger('click')
        expect(wrapper.emitted('retry')).toHaveLength(1)
    })
})
