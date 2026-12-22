import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import AgentActivityIndicator from '../features/agents/AgentActivityIndicator.vue'
import { applyAgentJobEvent, STREAM_GRACE_MS } from '../features/agents/useAgentActivity'
import { api } from '../api/client'
import type { AgentJobTool } from '../api/agentTypes'

// DEV-249: tasks an agent is working on show an indicator that says what the
// agent last reported.

const handlers = vi.hoisted(() => new Map<string, (event: MessageEvent) => void>())

vi.mock('../api/client', () => ({
    api: {
        // A known project, so markdown would link its ticket IDs (DEV-1380).
        listProjects: vi.fn(async () => ({ projects: [{ prefix: 'DEV', name: 'Development' }], total: 1 })),
        listAgentJobs: vi.fn(async () => ({
            jobs: [
                {
                    id: 'job-1',
                    ticket_id: 'DEV-1',
                    runner: 'claude',
                    agent: 'Implementer',
                    status: 'running',
                    created_at: '',
                    last_message: 'Reading the tests',
                },
                { id: 'job-2', ticket_id: 'DEV-2', runner: 'codex', status: 'queued', created_at: '' },
                { id: 'job-3', ticket_id: 'DEV-3', runner: 'codex', status: 'completed', created_at: '' },
                {
                    id: 'job-8',
                    ticket_id: 'DEV-8',
                    runner: 'claude',
                    agent: 'fix',
                    status: 'running',
                    created_at: '',
                    last_message: 'Run git push? (Allow, Deny)',
                    question: { request: '', title: 'Run git push? (Allow, Deny)', options: [] },
                },
                {
                    id: 'job-9',
                    ticket_id: 'DEV-9',
                    runner: 't3',
                    agent: 'fix',
                    status: 'running',
                    created_at: '',
                    started_at: new Date(Date.now() - 12 * 60_000).toISOString(),
                    model: 'claude-opus',
                    last_message: 'Running npm test',
                },
                {
                    id: 'job-10',
                    ticket_id: 'DEV-10',
                    runner: 'claude',
                    agent: 'fix',
                    status: 'running',
                    created_at: '',
                },
                // A job lotar marked stalled, with what it said last and when.
                {
                    id: 'job-16',
                    ticket_id: 'DEV-16',
                    runner: 'claude',
                    agent: 'fix',
                    status: 'running',
                    created_at: '',
                    last_message: 'Waiting for npm',
                    last_message_at: new Date(Date.now() - 20 * 60_000).toISOString(),
                    stalled_since: new Date(Date.now() - 5 * 60_000).toISOString(),
                },
            ],
            queue: {
                worker_state: 'active',
                pending: [
                    // DEV-9 has a running fix job: this review entry shows beside it.
                    {
                        ticket_id: 'DEV-9',
                        agent: 'review',
                        queued_at: '',
                        attempts: 0,
                        kind: 'review',
                        pinned: false,
                        starting: false,
                        waits_for: "waiting for its ticket's running job job-9",
                        provider: 'codex',
                        model: 'gpt-5',
                    },
                    // A worker starts DEV-2's queued job: the job stands for this entry.
                    {
                        ticket_id: 'DEV-2',
                        agent: '',
                        runner: 'codex',
                        queued_at: '',
                        attempts: 0,
                        kind: 'run',
                        pinned: false,
                        starting: true,
                        waits_for: 'starting',
                    },
                    {
                        ticket_id: 'DEV-11',
                        agent: 'fix',
                        runner: 'codex',
                        queued_at: new Date(Date.now() - 3 * 60_000).toISOString(),
                        attempts: 0,
                        kind: 'fix',
                        pinned: false,
                        starting: false,
                        waits_for:
                            'waiting for a free slot (1 of the global agent.worktree.max_parallel_jobs 1 running)',
                    },
                    {
                        ticket_id: 'DEV-12',
                        agent: 'fix',
                        queued_at: '',
                        attempts: 1,
                        not_before: new Date(Date.now() + 3_600_000).toISOString(),
                        kind: 'fix',
                        pinned: true,
                        starting: false,
                        waits_for: "waiting for a provider's usage limit to reset at 2030-01-01 10:00",
                        held_until: new Date(Date.now() + 3_600_000).toISOString(),
                    },
                    // A second entry of DEV-12, queued: the paused one wins the badge, both show.
                    {
                        ticket_id: 'DEV-12',
                        agent: 'merge',
                        queued_at: '',
                        attempts: 0,
                        kind: 'merge',
                        pinned: false,
                        starting: false,
                        waits_for:
                            'waiting for a free slot (1 of the global agent.worktree.max_parallel_jobs 1 running)',
                    },
                    {
                        ticket_id: 'DEV-13',
                        agent: 'fix',
                        queued_at: '',
                        attempts: 1,
                        kind: 'fix',
                        pinned: true,
                        starting: false,
                        waits_for:
                            'waiting for the paused queue: signing failed since 09:00; one held job tries again at 10:00',
                        held_until: '2030-01-01T10:00:00Z',
                    },
                    // The signing pause DEV-15's job opened holds DEV-14's entry too, not DEV-15's own
                    // retry, which doesn't commit: the queue says so per entry.
                    {
                        ticket_id: 'DEV-14',
                        agent: 'fix',
                        queued_at: '',
                        attempts: 0,
                        kind: 'fix',
                        pinned: false,
                        starting: false,
                        waits_for:
                            'waiting for the paused queue: signing failed since 09:00; one held job tries again at 10:00',
                        held_until: '2030-01-01T10:00:00Z',
                    },
                    {
                        ticket_id: 'DEV-15',
                        agent: 'review',
                        queued_at: '',
                        attempts: 0,
                        kind: 'review',
                        pinned: false,
                        starting: false,
                        waits_for:
                            'waiting for a free slot (1 of the global agent.worktree.max_parallel_jobs 1 running)',
                    },
                    // DEV-1380: a wait text with a code span, as the queue-worker hint has.
                    {
                        ticket_id: 'DEV-17',
                        agent: 'fix',
                        queued_at: '',
                        attempts: 0,
                        kind: 'fix',
                        pinned: false,
                        starting: false,
                        waits_for: 'waiting for a queue worker: start one with `lotar agent worker`',
                    },
                    // DEV-1380: a plain wait text that names a ticket keeps it as text.
                    {
                        ticket_id: 'DEV-18',
                        agent: 'fix',
                        queued_at: '',
                        attempts: 0,
                        kind: 'fix',
                        pinned: false,
                        starting: false,
                        waits_for: "waiting for the machine's check lock: the merge of DEV-1 starts before it",
                    },
                ],
                waiting_for_prerequisites: [],
                pauses: [
                    {
                        reason: 'signing',
                        message: 'Signing failed',
                        since: '',
                        next_try_at: '2030-01-01T10:00:00Z',
                        ticket_id: 'DEV-15',
                    },
                ],
                load_paused: [{ job_id: 'job-10', ticket_id: 'DEV-10', since: '', why: 'memory' }],
            },
        })),
    },
}))

vi.mock('../composables/useSse', () => ({
    useSse: () => ({
        on: (kind: string, handler: (event: MessageEvent) => void) => handlers.set(kind, handler),
        off: vi.fn(),
        close: vi.fn(),
    }),
}))

describe('AgentActivityIndicator', () => {
    // The shared stream closes a second after the last indicator leaves.
    beforeEach(() => {
        vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    })
    afterEach(() => {
        vi.runAllTimers()
        vi.useRealTimers()
    })

    it('shows running and queued jobs and follows live job events', async () => {
        const one = mount(AgentActivityIndicator, { props: { taskId: 'DEV-1', label: true } })
        const two = mount(AgentActivityIndicator, { props: { taskId: 'DEV-2' } })
        const three = mount(AgentActivityIndicator, { props: { taskId: 'DEV-3' } })
        await flushPromises()
        // DEV-1325: only the running and queued jobs, not the whole history.
        expect(api.listAgentJobs).toHaveBeenCalledWith({ active: true })

        const running = one.get('[data-testid="agent-activity"]')
        expect(running.attributes('aria-label')).toBe('Implementer is working on this: Reading the tests')
        expect(running.text()).toContain('Working')
        expect(two.get('[data-testid="agent-activity"]').attributes('aria-label')).toBe(
            'codex is queued to work on this task',
        )
        expect(three.find('[data-testid="agent-activity"]').exists()).toBe(false)

        // Progress updates the text; a finished job removes the indicator.
        handlers.get('agent_job_progress')!(
            new MessageEvent('agent_job_progress', {
                data: JSON.stringify({ id: 'job-1', message: 'Running checks' }),
            }),
        )
        await flushPromises()
        expect(one.get('[data-testid="agent-activity"]').attributes('aria-label')).toContain('Running checks')

        applyAgentJobEvent('agent_job_started', { id: 'job-4', ticket_id: 'DEV-3', runner: 'gemini' })
        await flushPromises()
        expect(three.get('[data-testid="agent-activity"]').attributes('aria-label')).toBe(
            'gemini is working on this task',
        )

        applyAgentJobEvent('agent_job_completed', { id: 'job-1' })
        await flushPromises()
        expect(one.find('[data-testid="agent-activity"]').exists()).toBe(false)

        // A takeover or a stall (DEV-1013) shows as a warning next to the
        // progress text, until the job's next event.
        const pill = mount(AgentActivityIndicator, { props: { taskId: 'DEV-3', label: true } })
        await flushPromises()
        handlers.get('agent_job_progress')!(
            new MessageEvent('agent_job_progress', {
                data: JSON.stringify({ id: 'job-4', message: 'Running checks' }),
            }),
        )
        for (const [kind, label, text] of [
            ['agent_job_orphaned', 'Taken over', 'Owner exited'],
            ['agent_job_stalled', 'Stalled', 'No output for 10m'],
        ] as const) {
            handlers.get(kind)!(
                new MessageEvent(kind, {
                    data: JSON.stringify({ id: 'job-4', ticket_id: 'DEV-3', status: 'running', message: text }),
                }),
            )
            await flushPromises()
            const shown = pill.get('[data-testid="agent-activity"]')
            expect(shown.text()).toBe(label)
            expect(shown.classes()).toContain('agent-activity--asks')
            expect(shown.attributes('aria-label')).toBe(`gemini is working on this: Running checks\n${label}: ${text}`)
        }
        handlers.get('agent_job_message')!(
            new MessageEvent('agent_job_message', {
                data: JSON.stringify({ id: 'job-4', message: 'Back at it' }),
            }),
        )
        await flushPromises()
        expect(pill.get('[data-testid="agent-activity"]').text()).toBe('Working')
        expect(pill.get('[data-testid="agent-activity"]').attributes('aria-label')).toBe(
            'gemini is working on this: Back at it',
        )
        pill.unmount()

        // A job that pauses the queue (DEV-604) has ended too.
        handlers.get('agent_job_paused')!(
            new MessageEvent('agent_job_paused', { data: JSON.stringify({ id: 'job-4' }) }),
        )
        await flushPromises()
        expect(three.find('[data-testid="agent-activity"]').exists()).toBe(false)

        one.unmount()
        two.unmount()
        three.unmount()
    })

    // DEV-765: jobs of other processes reach the stream from their logs.
    it('shows a question, skips events seen already and drops a job whose event says it ended', async () => {
        const card = mount(AgentActivityIndicator, { props: { taskId: 'DEV-7', label: true } })
        await flushPromises()
        const pill = () => card.find('[data-testid="agent-activity"]')

        applyAgentJobEvent('agent_job_started', { id: 'job-7', ticket_id: 'DEV-7', agent: 'fix', sequence: 1 })
        handlers.get('agent_job_question')!(
            new MessageEvent('agent_job_question', {
                data: JSON.stringify({
                    id: 'job-7',
                    ticket_id: 'DEV-7',
                    status: 'running',
                    sequence: 2,
                    message: 'Run git push? (Allow, Deny)',
                }),
            }),
        )
        await flushPromises()
        expect(pill().text()).toContain('Asks')
        expect(pill().attributes('aria-label')).toBe('fix asks: Run git push? (Allow, Deny)')

        // The same event again, or an older one, changes nothing.
        applyAgentJobEvent('agent_job_progress', { id: 'job-7', ticket_id: 'DEV-7', sequence: 2, message: 'old' })
        await flushPromises()
        expect(pill().attributes('aria-label')).toBe('fix asks: Run git push? (Allow, Deny)')

        // The agent's next event says it went on.
        applyAgentJobEvent('agent_job_progress', {
            id: 'job-7',
            ticket_id: 'DEV-7',
            sequence: 3,
            message: 'Bash: git push',
        })
        await flushPromises()
        expect(pill().text()).toContain('Working')
        expect(pill().attributes('aria-label')).toBe('fix is working on this: Bash: git push')

        // A note logged after the end carries the ended status.
        applyAgentJobEvent('agent_job_progress', {
            id: 'job-7',
            ticket_id: 'DEV-7',
            status: 'completed',
            sequence: 4,
            message: 'Moved',
        })
        await flushPromises()
        expect(pill().exists()).toBe(false)
        card.unmount()
    })

    it('keeps the line when a tool finishes, as the server does', async () => {
        const card = mount(AgentActivityIndicator, { props: { taskId: 'DEV-8', label: true } })
        await flushPromises()
        const title = () => card.find('[data-testid="agent-activity"]').attributes('aria-label')
        const tool = (status: AgentJobTool['status'], message: string, sequence: number) =>
            applyAgentJobEvent('agent_job_tool', {
                id: 'job-8',
                ticket_id: 'DEV-8',
                agent: 'fix',
                sequence,
                message,
                tool: { id: 'tool-1', title: message, status },
            })

        tool('running', 'Bash: npm test', 1)
        await flushPromises()
        expect(title()).toBe('fix is working on this: Bash: npm test')

        tool('completed', 'Terminal', 2)
        await flushPromises()
        expect(title()).toBe('fix is working on this: Bash: npm test')

        // A thought doesn't change it either.
        applyAgentJobEvent('agent_job_thought', { id: 'job-8', ticket_id: 'DEV-8', sequence: 3, message: 'Hmm' })
        await flushPromises()
        expect(title()).toBe('fix is working on this: Bash: npm test')

        tool('failed', 'Bash: npm test failed', 4)
        await flushPromises()
        expect(title()).toBe('fix is working on this: Bash: npm test failed')
        card.unmount()
    })

    // DEV-782: after a reload, a job of another process that waits on a question asks, as it does live.
    it('shows the question a listed job waits on', async () => {
        const card = mount(AgentActivityIndicator, { props: { taskId: 'DEV-8', label: true } })
        await flushPromises()
        const pill = card.get('[data-testid="agent-activity"]')
        expect(pill.text()).toContain('Asks')
        expect(pill.attributes('aria-label')).toBe('fix asks: Run git push? (Allow, Deny)')
        card.unmount()
    })

    // DEV-1365: a list that re-renders its rows unmounts every indicator and
    // mounts new ones in one go; that keeps the stream instead of reconnecting
    // and reloading the jobs once per live task update.
    it('keeps the job stream across a re-render of every indicator', async () => {
        const first = mount(AgentActivityIndicator, { props: { taskId: 'DEV-1' } })
        await flushPromises()
        vi.mocked(api.listAgentJobs).mockClear()

        // The old rows fade out (200 ms) before the new ones mount.
        first.unmount()
        vi.advanceTimersByTime(300)
        const second = mount(AgentActivityIndicator, { props: { taskId: 'DEV-1' } })
        vi.advanceTimersByTime(STREAM_GRACE_MS)
        await flushPromises()
        expect(api.listAgentJobs).not.toHaveBeenCalled()
        expect(second.find('[data-testid="agent-activity"]').exists()).toBe(true)

        // Once the last indicator is gone for good, the next one reconnects.
        second.unmount()
        vi.advanceTimersByTime(STREAM_GRACE_MS)
        const third = mount(AgentActivityIndicator, { props: { taskId: 'DEV-1' } })
        await flushPromises()
        expect(api.listAgentJobs).toHaveBeenCalledTimes(1)
        third.unmount()
    })

    // An earlier indicator's timer must not close the stream while a later one
    // is between unmount and remount: the grace starts when the last one leaves.
    it('times the grace from the last indicator that leaves', async () => {
        const first = mount(AgentActivityIndicator, { props: { taskId: 'DEV-1' } })
        const second = mount(AgentActivityIndicator, { props: { taskId: 'DEV-2' } })
        await flushPromises()
        vi.mocked(api.listAgentJobs).mockClear()

        first.unmount()
        vi.advanceTimersByTime(STREAM_GRACE_MS - 200)
        second.unmount()
        vi.advanceTimersByTime(400)
        const third = mount(AgentActivityIndicator, { props: { taskId: 'DEV-2' } })
        vi.advanceTimersByTime(STREAM_GRACE_MS)
        await flushPromises()
        expect(api.listAgentJobs).not.toHaveBeenCalled()
        expect(third.find('[data-testid="agent-activity"]').exists()).toBe(true)
        third.unmount()
    })

    // DEV-1362: queue entries and paused jobs show too, each in its own look, and the badge opens what the agent does.
    it('shows queued and paused entries apart from running jobs', async () => {
        const badge = (taskId: string) => mount(AgentActivityIndicator, { props: { taskId, label: true } })
        const running = badge('DEV-9')
        const queued = badge('DEV-11')
        const waitingForReset = badge('DEV-12')
        const pausedQueue = badge('DEV-13')
        const heldByOther = badge('DEV-14')
        const pauseOpener = badge('DEV-15')
        const loadPaused = badge('DEV-10')
        await flushPromises()
        const pill = (wrapper: ReturnType<typeof badge>) => wrapper.get('[data-testid="agent-activity"]')
        expect(pill(running).attributes('data-status')).toBe('running')
        expect(pill(running).attributes('aria-label')).toBe(
            'fix is working on this: Running npm test\nreview is queued to work on this task',
        )
        expect(pill(queued).attributes('data-status')).toBe('queued')
        expect(pill(queued).text()).toBe('Queued')
        expect(pill(pauseOpener).attributes('data-status')).toBe('queued')
        for (const paused of [waitingForReset, pausedQueue, heldByOther, loadPaused]) {
            expect(pill(paused).attributes('data-status')).toBe('paused')
            expect(pill(paused).text()).toBe('Paused')
            expect(pill(paused).classes()).toContain('agent-activity--paused')
        }
        // Every entry of a ticket shows; only one a job stands for doesn't.
        expect(pill(waitingForReset).attributes('aria-label')).toBe(
            'fix is paused on this task\nmerge is queued to work on this task',
        )
        const startingJob = badge('DEV-2')
        await flushPromises()
        expect(pill(startingJob).attributes('aria-label')).toBe('codex is queued to work on this task')
        for (const wrapper of [
            running,
            queued,
            waitingForReset,
            pausedQueue,
            heldByOther,
            pauseOpener,
            loadPaused,
            startingJob,
        ]) {
            wrapper.unmount()
        }
    })

    // DEV-1362: a queue entry says the provider and model its job would run on, from the shared response.
    it('shows the provider and model of a queue entry', async () => {
        const card = mount(AgentActivityIndicator, { props: { taskId: 'DEV-9', label: true }, attachTo: document.body })
        await flushPromises()
        await card.get('[data-testid="agent-activity"]').trigger('click')
        const sections = [...document.querySelectorAll('[data-testid="agent-activity-popover"] section')]
        expect(sections.map((section) => section.getAttribute('data-status'))).toEqual(['running', 'queued'])
        expect(sections[1]?.textContent).toContain('codex · gpt-5')
        card.unmount()
    })

    // DEV-1380: the wait text is markdown, as on the Agents page; a running job shows none.
    it("renders a queue entry's wait text as markdown", async () => {
        const card = mount(AgentActivityIndicator, {
            props: { taskId: 'DEV-17', label: true },
            attachTo: document.body,
        })
        await flushPromises()
        await card.get('[data-testid="agent-activity"]').trigger('click')
        const waits = document.querySelector('[data-testid="agent-activity-popover"] .agent-activity-pop__waits')
        // The muted style is scoped to the popover: it sits on a wrapper the popover renders itself.
        expect(waits?.parentElement?.tagName).toBe('SECTION')
        expect(waits?.querySelector('.markdown-content')).not.toBeNull()
        expect(waits?.textContent.trim()).toBe('Waiting for a queue worker: start one with lotar agent worker')
        expect(waits?.querySelector('code')?.textContent).toBe('lotar agent worker')
        expect(waits?.textContent).not.toContain('`')
        card.unmount()

        const both = mount(AgentActivityIndicator, { props: { taskId: 'DEV-9', label: true }, attachTo: document.body })
        await flushPromises()
        await both.get('[data-testid="agent-activity"]').trigger('click')
        const sections = [...document.querySelectorAll('[data-testid="agent-activity-popover"] section')]
        expect(
            sections.map((section) => section.querySelector('.agent-activity-pop__waits')?.textContent.trim()),
        ).toEqual([undefined, "Waiting for its ticket's running job job-9"])
        both.unmount()
    })

    // DEV-1380: markdown formatting only; a ticket ID in a wait text gets no link.
    it('keeps a ticket ID in a wait text as plain text', async () => {
        const card = mount(AgentActivityIndicator, {
            props: { taskId: 'DEV-18', label: true },
            attachTo: document.body,
        })
        await flushPromises()
        await card.get('[data-testid="agent-activity"]').trigger('click')
        const waits = document.querySelector('[data-testid="agent-activity-popover"] .agent-activity-pop__waits')
        expect(waits?.textContent.trim()).toBe(
            "Waiting for the machine's check lock: the merge of DEV-1 starts before it",
        )
        expect(waits?.querySelector('a')).toBeNull()
        card.unmount()
    })

    // DEV-1362: an event that reaches the stream while a reload runs is newer than its answer.
    it('keeps a live end or start over a reload that was already under way', async () => {
        const listed = vi.mocked(api.listAgentJobs).getMockImplementation()!
        let answer: () => void = () => {}
        const gate = new Promise<void>((resolve) => (answer = resolve))
        const card = mount(AgentActivityIndicator, { props: { taskId: 'DEV-9', label: true } })
        const fresh = mount(AgentActivityIndicator, { props: { taskId: 'DEV-77', label: true } })
        await flushPromises()
        expect(card.find('[data-testid="agent-activity"]').exists()).toBe(true)

        vi.mocked(api.listAgentJobs).mockImplementationOnce(async (...args) => {
            await gate
            return listed(...args)
        })
        handlers.get('open')!(new MessageEvent('open'))
        applyAgentJobEvent('agent_job_completed', { id: 'job-9', ticket_id: 'DEV-9', sequence: 100 })
        applyAgentJobEvent('agent_job_started', { id: 'job-77', ticket_id: 'DEV-77', agent: 'fix', sequence: 1 })
        await flushPromises()
        expect(card.find('[data-testid="agent-activity"]').attributes('data-status')).toBe('queued')
        answer()
        await flushPromises()
        // The review entry stays queued; the finished fix job doesn't come back.
        expect(card.get('[data-testid="agent-activity"]').attributes('aria-label')).toBe(
            'review is queued to work on this task',
        )
        expect(fresh.get('[data-testid="agent-activity"]').attributes('data-status')).toBe('running')

        // The next reload starts after the end: the server's answer counts again.
        handlers.get('open')!(new MessageEvent('open'))
        await flushPromises()
        expect(card.get('[data-testid="agent-activity"]').attributes('data-status')).toBe('running')
        card.unmount()
        fresh.unmount()
    })

    it('opens the job on a tap without opening the card under it', async () => {
        const onCard = vi.fn()
        const host = mount(
            {
                components: { AgentActivityIndicator },
                template:
                    '<div @click="onCard" @keydown="onCard"><AgentActivityIndicator task-id="DEV-9" label /></div>',
                setup: () => ({ onCard }),
            },
            { attachTo: document.body },
        )
        await flushPromises()
        const pill = host.get('[data-testid="agent-activity"]')
        expect(pill.element.tagName).toBe('BUTTON')
        await pill.trigger('click')
        await flushPromises()
        expect(onCard).not.toHaveBeenCalled()
        expect(pill.attributes('aria-expanded')).toBe('true')
        const popover = document.querySelector('[data-testid="agent-activity-popover"]')
        expect(popover?.textContent).toContain('fix · Working 12m')
        expect(popover?.textContent).toContain('t3 · claude-opus')
        expect(popover?.textContent).toContain('Running npm test')
        expect(popover?.querySelector('a')?.getAttribute('href')).toBe('/agents?job=job-9')
        await pill.trigger('keydown', { key: 'Enter' })
        expect(onCard).not.toHaveBeenCalled()

        // A press outside closes it.
        document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }))
        await flushPromises()
        expect(document.querySelector('[data-testid="agent-activity-popover"]')).toBeNull()

        // A queue entry has no job yet: its link goes to the Agents page, with what it waits for.
        const entry = mount(AgentActivityIndicator, {
            props: { taskId: 'DEV-11', label: true },
            attachTo: document.body,
        })
        await flushPromises()
        await entry.get('[data-testid="agent-activity"]').trigger('click')
        const shown = document.querySelector('[data-testid="agent-activity-popover"]')
        expect(shown?.textContent).toContain('fix · Queued 3m')
        expect(shown?.textContent).toContain('Waiting for a free slot (1 of the global')
        expect(shown?.textContent).not.toMatch(/waits for/i)
        expect(shown?.querySelector('a')?.getAttribute('href')).toBe('/agents')
        entry.unmount()
        host.unmount()
    })

    it('reloads once for a burst of queue changes', async () => {
        const card = mount(AgentActivityIndicator, { props: { taskId: 'DEV-11' } })
        await flushPromises()
        const calls = vi.mocked(api.listAgentJobs).mock.calls.length
        for (let i = 0; i < 5; i++) handlers.get('agent_queue_changed')!(new MessageEvent('agent_queue_changed'))
        await vi.advanceTimersByTimeAsync(1_000)
        expect(vi.mocked(api.listAgentJobs).mock.calls.length).toBe(calls + 1)
        card.unmount()
    })

    // DEV-1362: an answer without a job list (a stubbed or empty response) keeps the badges as they were.
    it('keeps the badges over a reload that answers nothing', async () => {
        const card = mount(AgentActivityIndicator, { props: { taskId: 'DEV-1' } })
        await flushPromises()
        expect(card.find('[data-testid="agent-activity"]').exists()).toBe(true)
        vi.mocked(api.listAgentJobs).mockResolvedValueOnce(null as never)
        handlers.get('agent_queue_changed')!(new MessageEvent('agent_queue_changed'))
        await vi.advanceTimersByTimeAsync(1_000)
        await flushPromises()
        expect(card.find('[data-testid="agent-activity"]').exists()).toBe(true)
        card.unmount()
    })

    it('keeps a listed stall and the last activity through reloads, and times activity by the event', async () => {
        const card = mount(AgentActivityIndicator, {
            props: { taskId: 'DEV-16', label: true },
            attachTo: document.body,
        })
        await flushPromises()
        const pill = card.get('[data-testid="agent-activity"]')
        expect(pill.text()).toBe('Stalled')
        await pill.trigger('click')
        const popover = () => document.querySelector('[data-testid="agent-activity-popover"]')?.textContent ?? ''
        expect(popover()).toContain('Waiting for npm')
        expect(popover()).toContain('Last activity 20 minutes ago')
        await pill.trigger('click')

        // A live event newer than the list: its message and time survive a reload.
        const at = new Date(Date.now() - 60_000).toISOString()
        applyAgentJobEvent('agent_job_progress', {
            id: 'job-16',
            ticket_id: 'DEV-16',
            message: 'npm done',
            sequence: 5,
            at,
        })
        await flushPromises()
        expect(pill.text()).toBe('Working')
        handlers.get('open')!(new MessageEvent('open'))
        await flushPromises()
        await pill.trigger('click')
        expect(popover()).toContain('npm done')
        expect(popover()).toContain('Last activity 1 minute ago')

        // A tool's completion leaves the message, and so its time.
        applyAgentJobEvent('agent_job_tool', {
            id: 'job-16',
            ticket_id: 'DEV-16',
            message: 'Terminal',
            sequence: 6,
            at: new Date().toISOString(),
            tool: { id: 'tool-1', title: 'Terminal', status: 'completed' },
        })
        await flushPromises()
        expect(popover()).toContain('npm done')
        expect(popover()).toContain('Last activity 1 minute ago')
        card.unmount()
    })

    it('moves keyboard focus into the popover links and back, and Escape closes only the popover', async () => {
        const onDialog = vi.fn()
        const host = mount(
            {
                components: { AgentActivityIndicator },
                template: '<div @keydown.esc="onDialog"><AgentActivityIndicator task-id="DEV-9" label /></div>',
                setup: () => ({ onDialog }),
            },
            { attachTo: document.body },
        )
        await flushPromises()
        const pill = host.get('[data-testid="agent-activity"]')
        await pill.trigger('click')
        const link = () => document.querySelector<HTMLElement>('[data-testid="agent-activity-popover"] a')
        await pill.trigger('keydown', { key: 'Tab' })
        expect(document.activeElement).toBe(link())
        link()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
        await flushPromises()
        expect(link()).toBeNull()
        expect(document.activeElement).toBe(pill.element)
        expect(onDialog).not.toHaveBeenCalled()
        host.unmount()
    })

    // DEV-1362: scrolling an unrelated container (e.g. the table behind a task panel) keeps the popover open;
    // scrolling an ancestor that actually moves the badge closes it.
    it('ignores scroll events on unrelated containers and closes when an ancestor scrolls', async () => {
        const host = mount(
            {
                components: { AgentActivityIndicator },
                template:
                    '<div><div class="background-scroll"></div><div class="badge-scroll"><AgentActivityIndicator task-id="DEV-9" label /></div></div>',
            },
            { attachTo: document.body },
        )
        await flushPromises()
        const pill = host.get('[data-testid="agent-activity"]')
        await pill.trigger('click')
        await flushPromises()
        expect(document.querySelector('[data-testid="agent-activity-popover"]')).not.toBeNull()

        host.get('.background-scroll').element.dispatchEvent(new Event('scroll'))
        await flushPromises()
        expect(document.querySelector('[data-testid="agent-activity-popover"]')).not.toBeNull()

        host.get('.badge-scroll').element.dispatchEvent(new Event('scroll'))
        await flushPromises()
        expect(document.querySelector('[data-testid="agent-activity-popover"]')).toBeNull()
        host.unmount()
    })
})
