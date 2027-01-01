import { mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import type { AgentQueuedTicket, AgentQueueOverview, QueueStall, StatusFeed } from '../api/agentTypes'
import { agentIssues, type AgentIssue } from '../features/agents/agentIssues'
import AgentIssues, { type IssueSource } from '../features/agents/AgentIssues.vue'
import { statusFeed } from './agentStatusFeed'

const NOW = Date.parse('2026-12-19T10:00:00Z')

const entry = (ticket_id: string, extra: Partial<AgentQueuedTicket> = {}): AgentQueuedTicket => ({
    ticket_id,
    agent: 'fix',
    kind: 'fix',
    priority: 'High',
    queued_at: '2026-12-19T09:00:00Z',
    attempts: 0,
    pinned: false,
    starting: false,
    waits_for: 'waiting for a free slot',
    ...extra,
})
const overview = (extra: Partial<AgentQueueOverview> = {}): AgentQueueOverview => ({
    worker_state: 'active',
    pending: [],
    waiting_for_prerequisites: [],
    ...extra,
})
const stall: QueueStall = {
    since: '2026-12-19T09:35:00Z',
    minutes: 25,
    running: 1,
    threshold: 2,
    queued: 4,
    waits: [{ waits_for: 'a free slot', count: 4 }],
    holds: [],
    checked_at: '2026-12-19T10:00:00Z',
}
const failedJob = (ticket_id: string, finished_at: string) => ({
    ticket_id,
    profile: 'fix',
    finished_at,
    job_url: `http://127.0.0.1:8080/agents?job=job-${ticket_id}`,
})
const merges = (perHour: number[]): StatusFeed['jobs_24h'] => ({
    profiles: {
        merge: { runs_per_hour: perHour, failed: 0 } as StatusFeed['jobs_24h']['profiles'][string],
    },
    runs_by_ticket: {},
    failed_jobs: [],
})
const list = (sources: Partial<Parameters<typeof agentIssues>[0]>) =>
    agentIssues({ queue: overview(), stall: null, feed: statusFeed(), now: NOW, ...sources })
const texts = (issues: AgentIssue[]) => issues.map((issue) => issue.text)

describe('agentIssues (DEV-1613)', () => {
    it('lists every kind, worst first', () => {
        const issues = list({
            stall,
            queue: overview({
                provider_holds: [
                    {
                        provider: 'codex',
                        since: '2026-12-19T08:00:00Z',
                        until: '2026-12-19T12:00:00Z',
                        reason: 'limit',
                    },
                ],
                pauses: [
                    {
                        reason: 'signing',
                        message: 'no key',
                        since: '2026-12-19T09:00:00Z',
                        next_try_at: '2026-12-19T10:05:00Z',
                        ticket_id: 'DEV-3',
                        job_id: 'job-sign',
                    },
                ],
                pending: [entry('DEV-5', { agent: 'merge', kind: 'merge' })],
            }),
            feed: statusFeed({
                jobs_24h: { ...merges([0, 4]), failed_jobs: [failedJob('DEV-6', '2026-12-19T09:00:00Z')] },
                hosts: [
                    {
                        name: 'builder',
                        hours: null,
                        timezone: null,
                        on_demand: false,
                        within_hours: true,
                        reachable: false,
                        running_job_ids: [],
                    },
                ],
                odd: [{ kind: 'ticket_jobs', ticket_id: 'DEV-7', count: 6, text: 'DEV-7: 6 jobs', url: '/agents' }],
            }),
        })
        expect(issues.map((issue) => issue.kind)).toEqual([
            'stall',
            'hold',
            'paused',
            'failed',
            'slow',
            'host',
            'repeats',
        ])
        expect(issues.map((issue) => issue.target.to)).toEqual([
            'waits',
            'waits',
            'job',
            'job',
            'queue',
            'hosts',
            'odd',
        ])
        expect(new Set(issues.map((issue) => issue.key)).size).toBe(issues.length)
    })

    it('lists an unreachable host, not one that is off until needed (DEV-2575)', () => {
        const off = (name: string, on_demand: boolean) => ({
            name,
            hours: null,
            timezone: null,
            on_demand,
            within_hours: true,
            reachable: false,
            running_job_ids: [],
        })
        const feed = statusFeed({ hosts: [off('builder', true), off('studio', false)] })
        expect(texts(list({ feed }))).toEqual(['studio is unreachable'])
    })

    it('says how long the queue stalled, whichever source reports it, and once', () => {
        const both = list({ stall, feed: statusFeed({ stall }) })
        expect(texts(both)).toEqual(['The queue stalled for 25 min'])
        expect(both[0]!.detail).toBe('4 jobs could start, 1 running (fewer than 2). Waiting: 4 for a free slot.')
        expect(texts(list({ feed: statusFeed({ stall }) }))).toEqual(['The queue stalled for 25 min'])
    })

    it("names a provider hold once: a usage pause is the hold's", () => {
        const issues = list({
            queue: overview({
                provider_holds: [
                    { provider: 'codex', since: '2026-12-19T08:00:00Z', until: '2026-12-19T12:00:00Z' },
                    {
                        provider: 'codex',
                        function: 'review',
                        since: '2026-12-19T08:00:00Z',
                        until: '2026-12-19T12:00:00Z',
                    },
                ],
                pauses: [
                    {
                        reason: 'usage',
                        provider: 'codex',
                        message: 'limit',
                        since: '2026-12-19T08:00:00Z',
                        next_try_at: '2026-12-19T12:00:00Z',
                    },
                ],
                pending: [entry('DEV-1', { provider: 'codex', held_until: '2026-12-19T12:00:00Z' }), entry('DEV-2')],
            }),
        })
        expect(issues).toHaveLength(2)
        expect(issues[0]!.text).toMatch(/^Codex is out until /)
        expect(issues[0]!.detail).toBe('1 job waits')
        expect(issues[1]!.text).toMatch(/^Codex jobs of quota function review are held until /)
        expect(issues[1]!.detail).toBeUndefined()
    })

    it('lists failed jobs newest first, with why when the page knows it', () => {
        const issues = list({
            feed: statusFeed({
                jobs_24h: {
                    profiles: {},
                    runs_by_ticket: {},
                    failed_jobs: [
                        failedJob('DEV-1', '2026-12-19T01:00:00Z'),
                        failedJob('DEV-2', '2026-12-19T09:00:00Z'),
                    ],
                },
            }),
            failureOf: (id) => (id === 'job-DEV-1' ? 'Tests failed' : ''),
        })
        expect(issues.map((issue) => [issue.target, issue.detail])).toEqual([
            [{ to: 'job', id: 'job-DEV-2', href: failedJob('DEV-2', '').job_url }, undefined],
            [{ to: 'job', id: 'job-DEV-1', href: failedJob('DEV-1', '').job_url }, 'Tests failed'],
        ])
    })

    it('calls merges slow only while some wait and fewer than two ran in the last hour', () => {
        const queue = overview({ pending: [entry('DEV-5', { agent: 'merge', kind: 'merge' })] })
        expect(texts(list({ queue, feed: statusFeed({ jobs_24h: merges([1, 9]) }) }))).toEqual([
            'Merges: 1 in the last hour',
        ])
        expect(list({ queue, feed: statusFeed({ jobs_24h: merges([2]) }) })).toEqual([])
        expect(list({ feed: statusFeed({ jobs_24h: merges([0]) }) })).toEqual([])
    })

    it("lists this machine once, from the current reading or the queue's own hold", () => {
        const load = { enabled: true, holds: true, value: 9, limit: 8, detail: 'load 9 is over 8' }
        const queue = overview({ memory_hold: { reason: 'load was 10', since: '2026-12-19T09:00:00Z' } })
        const both = list({ queue, feed: statusFeed({}, { load }) })
        expect(both.map((issue) => [issue.text, issue.detail])).toEqual([
            ['This machine holds new jobs', 'load 9 is over 8'],
        ])
        expect(list({ queue }).map((issue) => issue.detail)).toEqual(['load was 10'])
    })

    it('lists what it can when a source is missing', () => {
        expect(list({ queue: null, feed: null })).toEqual([])
        expect(texts(list({ queue: null, feed: statusFeed({ stall }) }))).toHaveLength(1)
        expect(texts(list({ feed: null, stall }))).toHaveLength(1)
    })
})

describe('AgentIssues', () => {
    const issue = (index: number): AgentIssue => ({
        key: `failed:${index}`,
        kind: 'failed',
        word: 'Failed',
        severe: true,
        text: `DEV-${index} failed`,
        link: 'Open job',
        target: { to: 'job', id: `job-${index}` },
    })
    const source = (extra: Partial<IssueSource> = {}): IssueSource => ({
        what: 'the queue',
        state: 'read',
        error: '',
        loading: false,
        retry: () => {},
        ...extra,
    })
    const mountIssues = (issues: AgentIssue[], sources: IssueSource[]) =>
        mount(AgentIssues, { props: { issues, sources } })
    const rows = (wrapper: ReturnType<typeof mountIssues>) => wrapper.findAll('[data-testid="agent-issue"]')

    it('says "No issues" and shows a count only once every source answered', async () => {
        const wrapper = mountIssues([], [source(), source({ what: 'the hosts', state: 'reading' })])
        expect(wrapper.text()).toBe('IssuesLoading…')
        await wrapper.setProps({ issues: [issue(1)] })
        expect(wrapper.find('[data-testid="agent-card-note"]').exists()).toBe(false)
        expect(wrapper.text()).toContain('Still reading the hosts…')
        await wrapper.setProps({ issues: [], sources: [source(), source({ what: 'the hosts' })] })
        expect(wrapper.get('[data-testid="agent-card-note"]').text()).toBe('0')
        expect(wrapper.text()).toContain('No issues')
    })

    it('names a source it could not read, with a retry, next to the issues it has', async () => {
        const retry = vi.fn()
        const wrapper = mountIssues([issue(1)], [source({ state: 'failed', error: 'hub unreachable', retry })])
        expect(wrapper.get('[role="alert"]').text()).toContain("Couldn't read the queue: hub unreachable")
        expect(rows(wrapper)).toHaveLength(1)
        expect(wrapper.find('[data-testid="agent-card-note"]').exists()).toBe(false)
        await wrapper.get('[data-testid="agent-retry"]').trigger('click')
        expect(retry).toHaveBeenCalledOnce()
        await wrapper.setProps({ issues: [] })
        expect(wrapper.text()).not.toContain('No issues')
    })

    it('shows the first seven and opens the rest', async () => {
        const all = Array.from({ length: 9 }, (_, index) => issue(index))
        const wrapper = mountIssues(all, [source()])
        expect(rows(wrapper)).toHaveLength(7)
        const toggle = wrapper.get('[data-testid="agent-issues-toggle"]')
        expect(toggle.text()).toBe('Show all 9 issues')
        await toggle.trigger('click')
        expect(rows(wrapper)).toHaveLength(9)
        await rows(wrapper)[8]!.get('[data-testid="agent-issue-link"]').trigger('click')
        expect(wrapper.emitted('open')).toEqual([[{ to: 'job', id: 'job-8' }]])
    })
})
