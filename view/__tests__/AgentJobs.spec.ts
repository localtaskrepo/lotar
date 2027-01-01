import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createRouter, createWebHistory } from 'vue-router'
import type {
    AgentJob,
    AgentJobCancelAllResponse,
    AgentJobListQuery,
    AgentJobLogEntry,
    AgentJobLogsResponse,
    AgentQueuedTicket,
    StatusOdd,
} from '../api/agentTypes'
import AgentJobs from '../features/agents/AgentJobs.vue'
import { statusFeed } from './agentStatusFeed'

const sseCalls: Array<{
    params: Record<string, string>
    handlers: Map<string, Set<(ev: { data: string }) => void>>
    lifecycle: Map<string, Set<() => void>>
    opts: { onReconnect?: () => void }
    close: ReturnType<typeof vi.fn>
}> = []

vi.mock('../api/client', () => ({
    api: {
        listAgentJobs: vi.fn(),
        getAgentJobLogs: vi.fn(),
        cancelAgentJob: vi.fn(),
        cancelAllAgentJobs: vi.fn(),
        sendAgentJobMessage: vi.fn(),
        answerAgentJob: vi.fn(),
        listAgentProfiles: vi.fn(),
        getTask: vi.fn(),
        runAgentJob: vi.fn(),
        addAgentProfile: vi.fn(),
        getAgentJobT3Thread: vi.fn(),
        moveAgentQueueEntry: vi.fn(),
        getAgentJobInputs: vi.fn(),
        getAgentJob: vi.fn(),
        agentUsage: vi.fn(),
        providerUsage: vi.fn(async () => ({ readings: [] })),
        status: vi.fn(),
    },
}))

vi.mock('../composables/useSse', () => ({
    useSse: (_path: string, params: Record<string, string>, opts: { onReconnect?: () => void } = {}) => {
        const handlers = new Map<string, Set<(ev: { data: string }) => void>>()
        const lifecycle = new Map<string, Set<() => void>>()
        const close = vi.fn()
        sseCalls.push({ params, handlers, lifecycle, opts, close })
        return {
            es: {
                addEventListener: vi.fn((event: string, handler: () => void) => {
                    if (!lifecycle.has(event)) lifecycle.set(event, new Set())
                    lifecycle.get(event)!.add(handler)
                }),
                removeEventListener: vi.fn((event: string, handler: () => void) => {
                    lifecycle.get(event)?.delete(handler)
                }),
            } as unknown as EventSource,
            on: vi.fn((event: string, handler: (ev: { data: string }) => void) => {
                if (event === 'open') {
                    if (!lifecycle.has(event)) lifecycle.set(event, new Set())
                    lifecycle.get(event)!.add(handler as unknown as () => void)
                    // An EventSource opens on its own: the first open starts the page's first load.
                    queueMicrotask(() => (handler as unknown as () => void)())
                    return
                }
                if (!handlers.has(event)) handlers.set(event, new Set())
                handlers.get(event)!.add(handler)
            }),
            off: vi.fn((event: string, handler: (ev: { data: string }) => void) => {
                if (event === 'open') lifecycle.get(event)?.delete(handler as unknown as () => void)
                handlers.get(event)?.delete(handler)
            }),
            close,
        }
    },
}))

import { api } from '../api/client'
import { registerAgentsFeature } from './agentsFeature'

registerAgentsFeature()

const stubs = {
    UiInput: {
        template: '<input :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />',
        props: ['modelValue'],
        emits: ['update:modelValue'],
    },
    UiSelect: {
        template:
            '<select :value="modelValue" @change="$emit(\'update:modelValue\', $event.target.value)"><slot /></select>',
        props: ['modelValue'],
        emits: ['update:modelValue'],
    },
    UiButton: {
        props: ['type'],
        // Declare the click emit so a trigger('click') fires the parent
        // handler exactly once, matching the real component's native
        // fallthrough behavior (no fallthrough + emit double fire).
        emits: ['click'],
        template: '<button :type="type || \'button\'" @click="$emit(\'click\')"><slot /></button>',
    },
    UiCard: { template: '<section><slot /></section>' },
    UiEmptyState: { template: '<div><slot /></div>' },
    ReloadButton: { template: '<button type="button" @click="$emit(\'click\')">Reload</button>', props: ['loading'] },
    // Render <Teleport> content in place so wrapper.find can reach the dialog.
    teleport: true,
}

function deferred<T>() {
    let resolve!: (value: T) => void
    let reject!: (reason?: unknown) => void
    const promise = new Promise<T>((res, rej) => {
        resolve = res
        reject = rej
    })
    return { promise, resolve, reject }
}

function job(id: string, overrides: Partial<AgentJob> = {}): AgentJob {
    return {
        id,
        ticket_id: 'DEV-1',
        runner: 'cli',
        agent: 'reviewer',
        status: 'running',
        created_at: `2026-10-08T10:00:0${id.length % 10}.000Z`,
        started_at: '2026-10-08T10:00:01.000Z',
        finished_at: null,
        exit_code: null,
        last_message: null,
        summary: null,
        session_id: null,
        worktree_path: null,
        worktree_branch: null,
        ...overrides,
    }
}

const runningJob = job('job-running', { created_at: '2026-10-08T10:00:01.000Z' })
const queuedJob = job('job-queued', { status: 'queued', started_at: null, created_at: '2026-10-08T10:00:02.000Z' })
const completedJob = job('job-done', {
    status: 'completed',
    finished_at: '2026-10-08T10:00:03.000Z',
    created_at: '2026-10-08T09:00:00.000Z',
})

function currentSse() {
    return sseCalls[sseCalls.length - 1]!
}

function emitSse(kind: string, payload: unknown) {
    const ev = { data: JSON.stringify(payload) }
    currentSse()
        .handlers.get(kind)
        ?.forEach((handler) => handler(ev))
}

/** Simulate the EventSource opening again (a reconnect); the mock opens it once on its own. */
function openSse() {
    currentSse()
        .lifecycle.get('open')
        ?.forEach((handler) => handler())
}

const ACTIVE_STATUSES = ['running', 'starting', 'queued', 'pending']

/** What the server answers for a list query over these jobs: the active ones, a history tab, or a ticket's jobs. */
function respond(list: AgentJob[], query: AgentJobListQuery = {}, extra: Record<string, unknown> = {}) {
    let jobs = list
    if (query.active) jobs = jobs.filter((candidate) => ACTIVE_STATUSES.includes(candidate.status))
    else if (query.status) jobs = jobs.filter((candidate) => query.status!.split(',').includes(candidate.status))
    if (query.ticket_id) jobs = jobs.filter((candidate) => candidate.ticket_id === query.ticket_id)
    // Newest first, as the server lists them.
    jobs = [...jobs].sort((a, b) => b.created_at.localeCompare(a.created_at))
    return { jobs, ...extra }
}

/** Serve these jobs to every list request. */
function serve(list: AgentJob[], extra: Record<string, unknown> = {}) {
    ;(api.listAgentJobs as any).mockImplementation(async (query?: AgentJobListQuery) => respond(list, query, extra))
}

/** The queries of the history's list requests, apart from the running jobs' and a ticket's chain. */
function historyQueries(): AgentJobListQuery[] {
    return (api.listAgentJobs as any).mock.calls
        .map((call: [AgentJobListQuery]) => call[0])
        .filter(
            (query: AgentJobListQuery) => !query.active && (query.limit === 50 || query.limit === 500) && query.status,
        )
}

const lastHistoryQuery = () => {
    const queries = historyQueries()
    return queries[queries.length - 1]
}

/** The job rows of a section: running, queued or history. */
function rowIds(wrapper: ReturnType<typeof mount>, testid: string) {
    return wrapper.findAll(`[data-testid="${testid}"]`).map((row) => row.attributes('data-job-id'))
}

function rowFor(wrapper: ReturnType<typeof mount>, marker: string) {
    const row = wrapper
        .findAll(
            '[data-testid="agent-running-job"], [data-testid="agent-queued-job"], [data-testid="agent-history-job"]',
        )
        .find((candidate) => candidate.attributes('data-job-id') === marker || candidate.text().includes(marker))
    expect(row, `job row ${marker}`).toBeTruthy()
    return row!
}

function drawer(wrapper: ReturnType<typeof mount>) {
    return wrapper.find('[data-testid="agent-job-detail"]')
}

/** Open the drawer of the job a row names. */
async function openJob(wrapper: ReturnType<typeof mount>, marker: string) {
    await rowFor(wrapper, marker).trigger('click')
    await flushPromises()
    return drawer(wrapper)
}

async function closeDrawer(wrapper: ReturnType<typeof mount>) {
    await drawer(wrapper).get('[data-detail-close]').trigger('click')
    await flushPromises()
}

async function mountAgentJobs() {
    // Attached mounting lets the shared modal primitive activate its dialog stack,
    // focus management and Escape handling the way a real document would.
    const wrapper = mount(AgentJobs, { attachTo: document.body, global: { stubs } })
    await flushPromises()
    return wrapper
}

function stopAllButton(wrapper: ReturnType<typeof mount>) {
    const button = wrapper.findAll('button').find((candidate) => candidate.text() === 'Stop all')
    expect(button, 'Stop all button').toBeTruthy()
    return button!
}

function dialog(wrapper: ReturnType<typeof mount>) {
    return wrapper.find('[role="dialog"]')
}

function dialogButton(wrapper: ReturnType<typeof mount>, label: string) {
    const button = dialog(wrapper)
        .findAll('button')
        .find((candidate) => candidate.text().includes(label))
    expect(button, `dialog button ${label}`).toBeTruthy()
    return button!
}

async function openStopAllDialog(wrapper: ReturnType<typeof mount>) {
    await stopAllButton(wrapper).trigger('click')
    await flushPromises()
}

/** Dispatch Escape in a way that reaches whichever element the modal primitive listens on. */
async function pressEscape(wrapper: ReturnType<typeof mount>) {
    const target = dialog(wrapper)
    if (target.exists()) {
        await target.trigger('keydown', { key: 'Escape' })
    }
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await flushPromises()
}

/** Open these sections, which start collapsed. */
const openFolds = (...ids: string[]) => ids.forEach((id) => localStorage.setItem(`lotar.agents.open.${id}`, 'true'))

beforeEach(() => {
    sseCalls.splice(0)
    vi.clearAllMocks()
    localStorage.clear()
    openFolds('queue', 'prerequisites', 'history', 'hosts', 'waits', 'profiles')
    serve([runningJob, queuedJob, completedJob], {
        queue_stats: { running: 1, queued: 1, max_parallel: 2 },
        status_counts: { running: 1, queued: 1, completed: 1 },
        tickets: { 'DEV-1': { title: 'Ship the parser', status: 'InProgress', assignee: '@reviewer' } },
    })
    ;(api.agentUsage as any).mockResolvedValue({ rows: [] })
    ;(api.status as any).mockResolvedValue(statusFeed())
    ;(api.getAgentJobInputs as any).mockReturnValue(new Promise(() => {}))
    ;(api.getAgentJobLogs as any).mockResolvedValue({ job: runningJob, events: [] })
    ;(api.listAgentProfiles as any).mockResolvedValue({
        profiles: [
            { name: 'implement', runner: 'claude', model: 'sonnet', effort: 'high', permissions: 'workspace' },
            { name: 'reviewer', runner: 'codex', permissions: 'read-only' },
        ],
    })
    ;(api.getTask as any).mockResolvedValue({
        id: 'DEV-1',
        title: 'Ship the parser',
        status: 'InProgress',
        assignee: '@reviewer',
    })
    ;(api.cancelAgentJob as any).mockResolvedValue({ cancelled: true, job: { ...runningJob, status: 'cancelled' } })
    ;(api.cancelAllAgentJobs as any).mockResolvedValue({
        cancelled: 2,
        jobs: [
            { ...runningJob, status: 'cancelled', finished_at: '2026-10-08T10:01:00.000Z' },
            { ...queuedJob, status: 'cancelled', finished_at: '2026-10-08T10:01:00.000Z' },
            completedJob,
        ],
    } satisfies AgentJobCancelAllResponse)
})

afterEach(() => {
    vi.restoreAllMocks()
})

describe('AgentJobs stop-all confirmation', () => {
    it('reads the history and the running jobs once each when the page opens, after the event stream opened', async () => {
        const wrapper = await mountAgentJobs()
        try {
            expect(api.listAgentJobs).toHaveBeenCalledTimes(2)
            expect(api.listAgentJobs).toHaveBeenCalledWith(
                expect.objectContaining({
                    limit: 50,
                    tickets: true,
                    order: 'failed_first',
                    status: 'failed,cancelled,paused,completed',
                }),
            )
            expect(api.listAgentJobs).toHaveBeenCalledWith({ active: true, limit: 200, tickets: true })
        } finally {
            wrapper.unmount()
        }
    })

    it('settles the initial loading state when stream-open reconciliation supersedes its request', async () => {
        const initial = deferred<{ jobs: AgentJob[] }>()
        const reconcile = deferred<{ jobs: AgentJob[] }>()
        const history = [initial, reconcile]
        ;(api.listAgentJobs as any).mockImplementation((query: AgentJobListQuery) =>
            query.active ? Promise.resolve({ jobs: [] }) : history.shift()!.promise,
        )
        const wrapper = await mountAgentJobs()
        try {
            expect(wrapper.text()).toContain('Loading jobs')
            openSse()
            reconcile.resolve({ jobs: [] })
            await flushPromises()
            expect(wrapper.text()).not.toContain('Loading jobs')
            initial.resolve({ jobs: [completedJob] })
            await flushPromises()
            expect(wrapper.findAll('.job-row')).toHaveLength(0)
        } finally {
            wrapper.unmount()
        }
    })

    it('reports a superseding initial reconciliation failure instead of a permanent loader or false empty success', async () => {
        const initial = deferred<{ jobs: AgentJob[] }>()
        const reconcile = deferred<{ jobs: AgentJob[] }>()
        const history = [initial, reconcile]
        ;(api.listAgentJobs as any).mockImplementation((query: AgentJobListQuery) =>
            query.active ? Promise.resolve({ jobs: [] }) : history.shift()!.promise,
        )
        const wrapper = await mountAgentJobs()
        try {
            openSse()
            reconcile.reject(new Error('queue unavailable'))
            await flushPromises()
            expect(wrapper.text()).toContain('queue unavailable')
            expect(wrapper.text()).not.toContain('Loading jobs')
            initial.resolve({ jobs: [] })
            await flushPromises()
            expect(wrapper.text()).toContain('queue unavailable')
        } finally {
            wrapper.unmount()
        }
    })

    it('opens an explicit confirmation dialog instead of calling the API immediately', async () => {
        const wrapper = await mountAgentJobs()

        await openStopAllDialog(wrapper)

        expect(dialog(wrapper).exists()).toBe(true)
        expect(wrapper.find('.ui-modal__overlay').exists()).toBe(true)
        expect(wrapper.text()).toContain('Stop all queued and running agent jobs?')
        expect(api.cancelAllAgentJobs).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('binds the dialog name to the visible heading and description', async () => {
        const wrapper = await mountAgentJobs()
        await openStopAllDialog(wrapper)

        const dialogEl = dialog(wrapper)
        const labelledBy = dialogEl.attributes('aria-labelledby')
        expect(labelledBy).toBeTruthy()
        const heading = wrapper.find('.stop-all-dialog__title')
        expect(heading.attributes('id')).toBe(labelledBy)
        expect(heading.text()).toBe('Stop all agent jobs')
        const describedBy = dialogEl.attributes('aria-describedby')
        expect(describedBy).toBeTruthy()
        expect(wrapper.find('.stop-all-dialog__message').attributes('id')).toBe(describedBy)
        expect(dialogEl.attributes('aria-label')).toBe('Stop all agent jobs')
        wrapper.unmount()
    })

    it('marks the safe Cancel action as the initial focus target', async () => {
        const wrapper = await mountAgentJobs()
        await openStopAllDialog(wrapper)

        expect(dialogButton(wrapper, 'Cancel').attributes('data-autofocus')).toBeDefined()
        wrapper.unmount()
    })

    it('never calls the API when dismissed via Cancel, backdrop, or Escape', async () => {
        const wrapper = await mountAgentJobs()

        await openStopAllDialog(wrapper)
        await dialogButton(wrapper, 'Cancel').trigger('click')
        await flushPromises()
        expect(dialog(wrapper).exists()).toBe(false)

        await openStopAllDialog(wrapper)
        await wrapper.find('.ui-modal__overlay').trigger('click')
        await flushPromises()
        expect(dialog(wrapper).exists()).toBe(false)

        await openStopAllDialog(wrapper)
        await pressEscape(wrapper)
        expect(dialog(wrapper).exists()).toBe(false)

        expect(api.cancelAllAgentJobs).not.toHaveBeenCalled()
        wrapper.unmount()
    })

    it('confirms exactly once with a double-click guard and refreshes state', async () => {
        const stop = deferred<AgentJobCancelAllResponse>()
        ;(api.cancelAllAgentJobs as any).mockReturnValue(stop.promise)
        const wrapper = await mountAgentJobs()

        await openStopAllDialog(wrapper)
        await dialogButton(wrapper, 'Stop all').trigger('click')
        // The button relabels to "Stopping…" while busy; a second click must not re-fire.
        await dialogButton(wrapper, 'Stopping').trigger('click')
        await flushPromises()
        expect(api.cancelAllAgentJobs).toHaveBeenCalledTimes(1)

        stop.resolve({
            cancelled: 2,
            jobs: [{ ...runningJob, status: 'cancelled' }, { ...queuedJob, status: 'cancelled' }, completedJob],
        })
        await flushPromises()

        expect(dialog(wrapper).exists()).toBe(false)
        // The stopped jobs join the history and the running jobs and the queue are read again.
        expect(wrapper.get('[data-testid="agent-history"]').text()).toContain('✕ Stopped')
        expect(api.listAgentJobs).toHaveBeenCalledTimes(3)
        wrapper.unmount()
    })

    it('locks dismissal and controls while the stop-all request is in flight', async () => {
        const stop = deferred<AgentJobCancelAllResponse>()
        ;(api.cancelAllAgentJobs as any).mockReturnValue(stop.promise)
        const wrapper = await mountAgentJobs()

        await openStopAllDialog(wrapper)
        await dialogButton(wrapper, 'Stop all').trigger('click')
        await flushPromises()

        expect(dialog(wrapper).exists()).toBe(true)
        expect(dialogButton(wrapper, 'Stopping').attributes('disabled')).toBeDefined()
        expect(dialogButton(wrapper, 'Cancel').attributes('disabled')).toBeDefined()

        await pressEscape(wrapper)
        await wrapper.find('.ui-modal__overlay').trigger('click')
        await flushPromises()
        expect(dialog(wrapper).exists()).toBe(true)
        expect(api.cancelAllAgentJobs).toHaveBeenCalledTimes(1)

        stop.resolve({
            cancelled: 2,
            jobs: [{ ...runningJob, status: 'cancelled' }, { ...queuedJob, status: 'cancelled' }, completedJob],
        })
        await flushPromises()
        expect(dialog(wrapper).exists()).toBe(false)
        wrapper.unmount()
    })

    it('keeps the dialog open and reports errors instead of losing context', async () => {
        const wrapper = await mountAgentJobs()

        await openStopAllDialog(wrapper)
        ;(api.cancelAllAgentJobs as any).mockRejectedValueOnce(new Error('queue unreachable'))
        await dialogButton(wrapper, 'Stop all').trigger('click')
        await flushPromises()

        expect(dialog(wrapper).exists()).toBe(true)
        expect(wrapper.find('[data-testid="stop-all-dialog-error"]').text()).toContain('queue unreachable')

        // Dismissal still works after a failure and never fires extra requests.
        await dialogButton(wrapper, 'Cancel').trigger('click')
        await flushPromises()
        expect(dialog(wrapper).exists()).toBe(false)
        expect(api.cancelAllAgentJobs).toHaveBeenCalledTimes(1)
        wrapper.unmount()
    })

    it('revalidates cancelable jobs before mutating and closes without an API call', async () => {
        const wrapper = await mountAgentJobs()

        await openStopAllDialog(wrapper)
        // Both active jobs finish while the dialog is open.
        emitSse('agent_job_completed', {
            id: 'job-running',
            ticket_id: 'DEV-1',
            status: 'completed',
            finished_at: '2026-10-08T10:02:00.000Z',
        })
        emitSse('agent_job_cancelled', {
            id: 'job-queued',
            ticket_id: 'DEV-1',
            status: 'cancelled',
            finished_at: '2026-10-08T10:02:00.000Z',
        })
        await flushPromises()
        expect(stopAllButton(wrapper).attributes('disabled')).toBeDefined()

        await dialogButton(wrapper, 'Stop all').trigger('click')
        await flushPromises()

        expect(api.cancelAllAgentJobs).not.toHaveBeenCalled()
        expect(dialog(wrapper).exists()).toBe(false)
        wrapper.unmount()
    })

    describe('with no active job (DEV-2543)', () => {
        const waiting = {
            ticket_id: 'DEV-7',
            agent: 'fix',
            kind: 'fix',
            priority: 'High',
            pinned: false,
            starting: false,
            queued_at: '2026-10-08T09:00:00.000Z',
            attempts: 0,
            waits_for: 'waiting for memory',
        } satisfies AgentQueuedTicket
        const serveQueue = (pending: AgentQueuedTicket[]) =>
            serve([completedJob], { queue: { worker_state: 'active', pending, waiting_for_prerequisites: [] } })

        it('stops the jobs that only wait in the queue and reads the queue again', async () => {
            serveQueue([waiting])
            ;(api.cancelAllAgentJobs as any).mockImplementation(async () => {
                serveQueue([])
                return { cancelled: 1, jobs: [] } satisfies AgentJobCancelAllResponse
            })
            const wrapper = await mountAgentJobs()
            try {
                expect(stopAllButton(wrapper).attributes('disabled')).toBeUndefined()
                await openStopAllDialog(wrapper)
                await dialogButton(wrapper, 'Stop all').trigger('click')
                await flushPromises()

                expect(api.cancelAllAgentJobs).toHaveBeenCalledTimes(1)
                expect(dialog(wrapper).exists()).toBe(false)
                expect(wrapper.findAll('[data-testid="agent-queue-entry"]')).toHaveLength(0)
                expect(stopAllButton(wrapper).attributes('disabled')).toBeDefined()
            } finally {
                wrapper.unmount()
            }
        })

        it('stays disabled when nothing waits in the queue either', async () => {
            serveQueue([])
            const wrapper = await mountAgentJobs()
            try {
                expect(stopAllButton(wrapper).attributes('disabled')).toBeDefined()
            } finally {
                wrapper.unmount()
            }
        })
    })

    it('keeps single-job cancel immediate without any confirmation dialog', async () => {
        const wrapper = await mountAgentJobs()

        const detail = await openJob(wrapper, 'job-running')
        const stop = detail.findAll('button').find((candidate) => candidate.text() === 'Stop')!
        await stop.trigger('click')
        await flushPromises()

        expect(api.cancelAgentJob).toHaveBeenCalledWith('job-running')
        expect(wrapper.find('.stop-all-dialog').exists()).toBe(false)
        expect(api.cancelAllAgentJobs).not.toHaveBeenCalled()
        wrapper.unmount()
    })
})

describe('AgentJobs running and queue states (DEV-1577)', () => {
    const section = (wrapper: ReturnType<typeof mount>, testid: string) => wrapper.get(`[data-testid="${testid}"]`)
    const SECTIONS = ['agent-running', 'agent-queue']

    /** Answer the running jobs' and queue's reads one after the other with these (an Error fails it, the last one repeats); the history answers at once. */
    function serveActive(...answers: Array<Error | { jobs: AgentJob[] } | Promise<{ jobs: AgentJob[] }>>) {
        ;(api.listAgentJobs as any).mockImplementation(async (query: AgentJobListQuery) => {
            if (!query.active) return { jobs: [] }
            const answer = answers.length > 1 ? answers.shift()! : answers[0]!
            if (answer instanceof Error) throw answer
            return answer
        })
    }

    it('says Loading until the first reply, and that nothing runs or waits only after an empty one', async () => {
        const first = deferred<{ jobs: AgentJob[] }>()
        serveActive(first.promise)
        const wrapper = await mountAgentJobs()
        try {
            for (const testid of SECTIONS) {
                expect(section(wrapper, testid).text()).toContain('Loading…')
                expect(section(wrapper, testid).text()).not.toMatch(/Nothing|\d/)
            }
            first.resolve({ jobs: [] })
            await flushPromises()
            expect(section(wrapper, 'agent-running').text()).toContain('Nothing is running.')
            expect(section(wrapper, 'agent-queue').text()).toContain('0 waiting')
            expect(section(wrapper, 'agent-queue').text()).toContain('Nothing waits.')
            expect(wrapper.text()).not.toContain('Loading…')
        } finally {
            wrapper.unmount()
        }
    })

    it('shows a failed first read with a retry in both sections, never as empty', async () => {
        const retried = deferred<{ jobs: AgentJob[] }>()
        serveActive(new Error('hub unreachable'), retried.promise)
        const wrapper = await mountAgentJobs()
        try {
            for (const testid of SECTIONS) {
                expect(section(wrapper, testid).get('[role="alert"]').text()).toContain('hub unreachable')
                expect(section(wrapper, testid).text()).not.toMatch(/Nothing|Loading|\d/)
            }
            await section(wrapper, 'agent-queue').get('[data-testid="agent-retry"]').trigger('click')
            retried.resolve({ jobs: [runningJob, queuedJob] })
            await flushPromises()
            expect(wrapper.findAll('[data-testid="agent-running-job"]')).toHaveLength(1)
            expect(section(wrapper, 'agent-queue').text()).toContain('1 waiting')
            for (const testid of SECTIONS) expect(section(wrapper, testid).find('[role="alert"]').exists()).toBe(false)
        } finally {
            wrapper.unmount()
        }
    })

    it('shows no history counts until the first reply, nor after a failed read', async () => {
        const first = deferred<{ jobs: AgentJob[]; status_counts: Record<string, number> }>()
        let history: () => Promise<unknown> = () => first.promise
        ;(api.listAgentJobs as any).mockImplementation(async (query: AgentJobListQuery) =>
            query.active ? { jobs: [] } : history(),
        )
        const wrapper = await mountAgentJobs()
        const tabs = () => wrapper.get('.filter-tabs').text().replace(/\s+/g, ' ')
        try {
            expect(section(wrapper, 'agent-history').text()).toContain('Loading jobs…')
            expect(tabs()).not.toMatch(/\d/)
            // A live event can't start a count either: the rest is still unknown.
            openSse()
            emitSse('agent_job_completed', { ...runningJob, id: 'job-early', status: 'completed' })
            await flushPromises()
            expect(tabs()).not.toMatch(/\d/)

            first.reject(new Error('hub unreachable'))
            await flushPromises()
            expect(wrapper.get('[data-testid="agent-history-error"]').text()).toContain('hub unreachable')
            expect(tabs()).not.toMatch(/\d/)

            history = async () => ({ jobs: [], status_counts: {} })
            await wrapper.get('[data-testid="agent-history-error"] button').trigger('click')
            await flushPromises()
            expect(tabs()).toMatch(/All ?0 ?Failed ?0 ?Completed ?0/)
        } finally {
            wrapper.unmount()
        }
    })

    it('keeps the lists when a background read fails, and says so when a reload fails', async () => {
        serveActive({ jobs: [runningJob, queuedJob] }, new Error('blip'), new Error('hub unreachable'))
        const wrapper = await mountAgentJobs()
        try {
            openSse()
            await flushPromises()
            expect(wrapper.text()).not.toContain('blip')
            await wrapper
                .findAll('button')
                .find((button) => button.text() === 'Reload')!
                .trigger('click')
            await flushPromises()
            for (const testid of SECTIONS) {
                expect(section(wrapper, testid).get('[role="alert"]').text()).toContain('hub unreachable')
                expect(section(wrapper, testid).findAll('[data-job-id]')).toHaveLength(1)
            }
        } finally {
            wrapper.unmount()
        }
    })
})

describe('AgentJobs live synchronization', () => {
    it('a stale list response cannot drop a job added by a live event', async () => {
        // Reproduces the CI failure shape: a list request is slow, the job
        // starts and is delivered over SSE during the flight, and only
        // afterwards does the (older, pre-job) server snapshot resolve.
        // The event is newer than the snapshot, so the job must survive.
        const wrapper = await mountAgentJobs()
        const list = deferred<{ jobs: AgentJob[]; queue_stats: unknown }>()
        ;(api.listAgentJobs as any).mockReturnValue(list.promise)

        const reload = wrapper.findAll('button').find((candidate) => candidate.text() === 'Reload')!
        await reload.trigger('click')
        await flushPromises()

        emitSse('agent_job_started', {
            id: 'job-live',
            ticket_id: 'DEV-1',
            agent: 'live-marker',
            status: 'running',
        })
        await flushPromises()

        // The snapshot predates the job entirely.
        list.resolve({ jobs: [], queue_stats: null })
        await flushPromises()

        expect(rowIds(wrapper, 'agent-running-job')).toEqual(['job-live'])
        expect(wrapper.text()).toContain('live-marker')
        wrapper.unmount()
    })

    it('reconciles with a fresh list when the stream opens after events were missed', async () => {
        // Reproduces the CI failure shape where agent_job_started fired
        // before the EventSource finished connecting and was lost: the page
        // must not trust its pre-open snapshot once the stream is open.
        const lateJob = job('job-late', {
            agent: 'late-marker',
            created_at: '2026-10-08T10:09:00.000Z',
        })
        serve([], { queue_stats: null })
        const wrapper = await mountAgentJobs()
        expect(wrapper.findAll('.job-row').length).toBe(0)

        serve([lateJob], { queue_stats: { running: 1, queued: 0, max_parallel: 2 } })
        openSse()
        await flushPromises()

        expect(api.listAgentJobs).toHaveBeenCalledTimes(4)
        expect(rowIds(wrapper, 'agent-running-job')).toEqual(['job-late'])
        expect(wrapper.text()).toContain('late-marker')
        wrapper.unmount()
    })
})

describe('AgentJobs log sequence join', () => {
    const logJobA = job('job-logs-a', { agent: 'logs-alpha', created_at: '2026-10-08T10:20:01.000Z' })
    const logJobB = job('job-logs-b', { agent: 'logs-beta', created_at: '2026-10-08T10:20:02.000Z' })

    function listJobs(...jobs: AgentJob[]) {
        serve(jobs, { queue_stats: { running: jobs.length, queued: 0, max_parallel: 2 } })
    }

    /** Open the job's drawer, or close it when it shows that job. */
    async function clickLogsToggle(wrapper: ReturnType<typeof mount>, marker: string) {
        const id = rowFor(wrapper, marker).attributes('data-job-id')
        const open = drawer(wrapper)
        if (open.exists() && open.attributes('data-job-id') === id) await closeDrawer(wrapper)
        else await openJob(wrapper, marker)
    }

    function logEntry(kind: string, sequence: number, at: string, message?: string): AgentJobLogEntry {
        return { kind, at, sequence, message: message ?? null }
    }

    /** Emit a broadcast-kind SSE event carrying the required sequence and server at. */
    function emitLiveSse(kind: string, payload: Record<string, unknown>) {
        emitSse(kind, { id: 'job-logs-a', ticket_id: 'DEV-1', ...payload })
    }

    function logPanel(wrapper: ReturnType<typeof mount>) {
        return drawer(wrapper).get('section[aria-label="Log"]')
    }

    function panelText(wrapper: ReturnType<typeof mount>) {
        return logPanel(wrapper).text()
    }

    function occurrences(text: string, needle: string) {
        return text.split(needle).length - 1
    }

    it('keeps the Instructions panel opened while the logs load open once the log arrives (DEV-888)', async () => {
        listJobs(logJobA)
        const logs = deferred<AgentJobLogsResponse>()
        ;(api.getAgentJobLogs as any).mockReturnValue(logs.promise)
        ;(api.getAgentJobInputs as any).mockReturnValue(new Promise(() => {}))
        const wrapper = await mountAgentJobs()
        try {
            await clickLogsToggle(wrapper, 'logs-alpha')
            expect(panelText(wrapper)).toContain('Loading logs')
            const panel = logPanel(wrapper)
            const placeholder = panel.findAll('button').find((candidate) => candidate.text() === 'Instructions')
            expect(placeholder, 'Instructions button while loading').toBeTruthy()
            await placeholder!.trigger('click')
            await flushPromises()

            logs.resolve({ job: logJobA, events: [logEntry('agent_job_started', 1, '2026-10-08T10:20:01.100Z')] })
            await flushPromises()

            const after = logPanel(wrapper)
            expect(after.find('.job-log').exists()).toBe(true)
            const toggle = after.get('.job-log__instructions')
            expect(toggle.text()).toBe('Hide instructions')
            expect(toggle.attributes('aria-expanded')).toBe('true')
            expect(after.find('.job-log__instructions-panel').isVisible()).toBe(true)
        } finally {
            wrapper.unmount()
        }
    })

    it('shows the T3 Code thread row only for a t3 job (DEV-849)', async () => {
        const t3Job = job('job-logs-t3', { agent: 'logs-t3', runner: 't3', created_at: '2026-10-08T10:20:03.000Z' })
        listJobs(logJobA, t3Job)
        ;(api.getAgentJobLogs as any).mockImplementation((id: string) =>
            Promise.resolve({ job: id === t3Job.id ? t3Job : logJobA, events: [] }),
        )
        ;(api.getAgentJobT3Thread as any).mockResolvedValue({
            thread: {
                thread_id: 'thread-1',
                link: 'https://t3.example.com/threads/env-1/thread-1',
                environment_id: 'env-1',
                state: 'running',
                t3_status: 'running',
                checked_at: '2026-10-08T10:20:04.000Z',
            },
        })
        const wrapper = await mountAgentJobs()
        try {
            await clickLogsToggle(wrapper, 'logs-alpha')
            expect(drawer(wrapper).find('[data-testid="agent-t3-thread"]').exists()).toBe(false)
            await clickLogsToggle(wrapper, 'logs-alpha')
            await clickLogsToggle(wrapper, 'logs-t3')

            const row = drawer(wrapper).get('[data-testid="agent-t3-thread"]')
            expect(row.get('[data-testid="agent-t3-thread-state"]').text()).toBe('Running')
            expect(row.get('a').attributes('href')).toBe('https://t3.example.com/threads/env-1/thread-1')
            // The Teleport stub remounts the drawer's content as the modal renders, so
            // only which job is asked about is checked here.
            expect(api.getAgentJobT3Thread).toHaveBeenCalled()
            expect(new Set((api.getAgentJobT3Thread as any).mock.calls.map((call: [string]) => call[0]))).toEqual(
                new Set(['job-logs-t3']),
            )
        } finally {
            wrapper.unmount()
        }
    })

    it('fetches persisted history on open even when live events already initialized a partial cache', async () => {
        // Reproduces the smoke failure shape: broadcast events initialized a
        // partial live cache, but the phase-one progress was persisted before
        // the stream joined and was never delivered. Opening the logs must
        // still load the server history while the job is running.
        listJobs(logJobA)
        ;(api.getAgentJobLogs as any).mockResolvedValue({
            job: logJobA,
            events: [
                logEntry('agent_job_started', 1, '2026-10-08T10:20:01.100Z'),
                logEntry('agent_job_init', 2, '2026-10-08T10:20:01.150Z', 'runner ready'),
                logEntry('agent_job_progress', 3, '2026-10-08T10:20:01.300Z', 'phase one complete'),
            ],
        } satisfies AgentJobLogsResponse)
        const wrapper = await mountAgentJobs()
        try {
            emitLiveSse('agent_job_started', { status: 'running', sequence: 1, at: '2026-10-08T10:20:01.100Z' })
            emitLiveSse('agent_job_progress', {
                status: 'running',
                message: 'phase one complete',
                sequence: 3,
                at: '2026-10-08T10:20:01.300Z',
            })
            await flushPromises()

            await clickLogsToggle(wrapper, 'logs-alpha')

            expect(api.getAgentJobLogs).toHaveBeenCalledWith('job-logs-a')
            expect(panelText(wrapper)).toContain('phase one complete')
            expect(panelText(wrapper)).toContain('runner ready')
            expect(drawer(wrapper).get('[data-testid="agent-job-detail-status"]').text()).toBe('running')
        } finally {
            wrapper.unmount()
        }
    })

    it('shows a takeover and a stall live in an open log, with their own labels (DEV-1013)', async () => {
        listJobs(logJobA)
        ;(api.getAgentJobLogs as any).mockResolvedValue({
            job: logJobA,
            events: [logEntry('agent_job_started', 1, '2026-10-08T10:20:01.100Z')],
        } satisfies AgentJobLogsResponse)
        const wrapper = await mountAgentJobs()
        try {
            await clickLogsToggle(wrapper, 'logs-alpha')
            emitLiveSse('agent_job_orphaned', {
                status: 'running',
                message: 'Owner exited; taken over',
                sequence: 2,
                at: '2026-10-08T10:20:02.000Z',
            })
            emitLiveSse('agent_job_stalled', {
                status: 'running',
                message: 'No output for 10m',
                sequence: 3,
                at: '2026-10-08T10:20:03.000Z',
            })
            await flushPromises()

            const text = panelText(wrapper)
            expect(text).toContain('Taken over')
            expect(text).toContain('Owner exited; taken over')
            expect(text).toContain('Stalled')
            expect(text).toContain('No output for 10m')
            expect(text).not.toMatch(/\borphaned\b|\bstalled\b/)
        } finally {
            wrapper.unmount()
        }
    })

    it('merges a snapshot with REST-only init/result entries interleaved with the live tail without duplicates', async () => {
        // agent_job_init and agent_job_result are persisted but never
        // broadcast, so the live tail is non-contiguous with the snapshot.
        // A watched job completing (result between last progress and
        // completed) must reopen without duplicated rows.
        listJobs(logJobA)
        ;(api.getAgentJobLogs as any).mockResolvedValue({
            job: { ...logJobA, status: 'completed', finished_at: '2026-10-08T10:20:02.000Z' },
            events: [
                logEntry('agent_job_started', 1, '2026-10-08T10:20:01.100Z'),
                logEntry('agent_job_init', 2, '2026-10-08T10:20:01.150Z', 'runner ready'),
                logEntry('agent_job_progress', 3, '2026-10-08T10:20:01.200Z', 'phase one chunk'),
                logEntry('agent_job_result', 4, '2026-10-08T10:20:01.900Z', 'result summary'),
                logEntry('agent_job_completed', 5, '2026-10-08T10:20:02.000Z', 'done summary'),
            ],
        } satisfies AgentJobLogsResponse)
        const wrapper = await mountAgentJobs()
        try {
            emitLiveSse('agent_job_started', { status: 'running', sequence: 1, at: '2026-10-08T10:20:01.100Z' })
            emitLiveSse('agent_job_progress', {
                status: 'running',
                message: 'phase one chunk',
                sequence: 3,
                at: '2026-10-08T10:20:01.200Z',
            })
            emitLiveSse('agent_job_completed', {
                status: 'completed',
                finished_at: '2026-10-08T10:20:02.000Z',
                message: 'done summary',
                sequence: 5,
                at: '2026-10-08T10:20:02.000Z',
            })
            await flushPromises()

            await clickLogsToggle(wrapper, 'logs-alpha')

            const text = panelText(wrapper)
            expect(occurrences(text, 'Job started')).toBe(1)
            expect(occurrences(text, 'runner ready')).toBe(1)
            expect(occurrences(text, 'phase one chunk')).toBe(1)
            expect(occurrences(text, 'result summary')).toBe(1)
            expect(occurrences(text, 'done summary')).toBe(1)
        } finally {
            wrapper.unmount()
        }
    })

    it('keeps a genuinely repeated identical chunk with a new sequence instead of matching the older instance', async () => {
        // Identical repeated deltas are distinct events: the snapshot holds
        // an older identical chunk, a new one arrives during the fetch
        // flight, and both must survive (content joins matched the older
        // instance and dropped the new chunk).
        listJobs(logJobA)
        const logs = deferred<AgentJobLogsResponse>()
        ;(api.getAgentJobLogs as any).mockReturnValue(logs.promise)
        const wrapper = await mountAgentJobs()
        try {
            emitLiveSse('agent_job_started', { status: 'running', sequence: 1, at: '2026-10-08T10:20:01.100Z' })
            await clickLogsToggle(wrapper, 'logs-alpha')
            expect(panelText(wrapper)).toContain('Loading logs')

            emitLiveSse('agent_job_progress', {
                status: 'running',
                message: 'repeated chunk',
                sequence: 7,
                at: '2026-10-08T10:20:03.000Z',
            })
            await flushPromises()

            logs.resolve({
                job: logJobA,
                events: [
                    logEntry('agent_job_started', 1, '2026-10-08T10:20:01.100Z'),
                    logEntry('agent_job_init', 2, '2026-10-08T10:20:01.150Z', 'runner ready'),
                    logEntry('agent_job_progress', 5, '2026-10-08T10:20:02.000Z', 'repeated chunk'),
                ],
            })
            await flushPromises()

            const text = panelText(wrapper)
            expect(occurrences(text, 'repeated chunk')).toBe(2)
            expect(occurrences(text, 'runner ready')).toBe(1)
            expect(occurrences(text, 'Job started')).toBe(1)
        } finally {
            wrapper.unmount()
        }
    })

    it('ignores delayed SSE events the snapshot already covered and appends only newer sequences', async () => {
        listJobs(logJobA)
        const logs = deferred<AgentJobLogsResponse>()
        ;(api.getAgentJobLogs as any).mockReturnValue(logs.promise)
        const wrapper = await mountAgentJobs()
        try {
            emitLiveSse('agent_job_started', { status: 'running', sequence: 1, at: '2026-10-08T10:20:01.100Z' })
            await clickLogsToggle(wrapper, 'logs-alpha')

            logs.resolve({
                job: { ...logJobA, status: 'completed', finished_at: '2026-10-08T10:20:01.400Z' },
                events: [
                    logEntry('agent_job_started', 1, '2026-10-08T10:20:01.100Z'),
                    logEntry('agent_job_init', 2, '2026-10-08T10:20:01.150Z', 'runner ready'),
                    logEntry('agent_job_progress', 3, '2026-10-08T10:20:01.200Z', 'old chunk'),
                    logEntry('agent_job_completed', 4, '2026-10-08T10:20:01.400Z', 'done summary'),
                ],
            })
            await flushPromises()

            // The debounced broadcast of an event the snapshot already
            // covered arrives late; it must not append a duplicate.
            emitLiveSse('agent_job_progress', {
                status: 'running',
                message: 'old chunk',
                sequence: 3,
                at: '2026-10-08T10:20:01.200Z',
            })
            await flushPromises()
            expect(occurrences(panelText(wrapper), 'old chunk')).toBe(1)
            expect(occurrences(panelText(wrapper), 'done summary')).toBe(1)

            // A genuinely newer event still appends exactly once.
            emitLiveSse('agent_job_progress', {
                status: 'running',
                message: 'fresh chunk',
                sequence: 6,
                at: '2026-10-08T10:20:04.000Z',
            })
            await flushPromises()
            expect(occurrences(panelText(wrapper), 'fresh chunk')).toBe(1)
            expect(occurrences(panelText(wrapper), 'runner ready')).toBe(1)
            expect(occurrences(panelText(wrapper), 'Job started')).toBe(1)
        } finally {
            wrapper.unmount()
        }
    })

    it('orders the merged log by numeric sequence, not timestamps', async () => {
        listJobs(logJobA)
        ;(api.getAgentJobLogs as any).mockResolvedValue({
            job: logJobA,
            events: [
                logEntry('agent_job_message', 30, '2026-10-08T09:00:00.000Z', 'ord-thirty'),
                logEntry('agent_job_started', 10, '2026-10-08T12:00:00.000Z'),
            ],
        } satisfies AgentJobLogsResponse)
        const wrapper = await mountAgentJobs()
        try {
            emitLiveSse('agent_job_message', {
                status: 'running',
                message: 'ord-twenty',
                sequence: 20,
                at: '2026-10-08T11:00:00.000Z',
            })
            await flushPromises()

            await clickLogsToggle(wrapper, 'logs-alpha')

            const rows = logPanel(wrapper).findAll('.log-row')
            expect(rows.map((row) => row.text())).toEqual([
                expect.stringContaining('Job started'),
                expect.stringContaining('ord-twenty'),
                expect.stringContaining('ord-thirty'),
            ])
        } finally {
            wrapper.unmount()
        }
    })

    it('joins the 200-event snapshot suffix with the 1000-entry live buffer without duplicates or resurrection', async () => {
        listJobs(logJobA)
        const logs = deferred<AgentJobLogsResponse>()
        ;(api.getAgentJobLogs as any).mockReturnValue(logs.promise)
        const wrapper = await mountAgentJobs()
        try {
            // Fill the live buffer past its retention cap: sequences 1..1005
            // arrive, so the head (1..5) is trimmed and only 6..1005 remain.
            for (let sequence = 1; sequence <= 1005; sequence++) {
                emitLiveSse('agent_job_progress', {
                    status: 'running',
                    message: `bulk-${sequence}`,
                    sequence,
                    at: '2026-10-08T10:20:00.000Z',
                })
            }
            await flushPromises()

            // A stale delayed event below the live watermark must not be
            // recorded; if it were, it would union into the merged rows.
            emitLiveSse('agent_job_message', {
                status: 'running',
                message: 'stale resurrect',
                sequence: 2,
                at: '2026-10-08T10:20:00.000Z',
            })
            await flushPromises()

            // The server snapshot is capped to the newest 200 events.
            const snapshot = Array.from({ length: 200 }, (_, i) => {
                const sequence = 806 + i
                return logEntry('agent_job_progress', sequence, '2026-10-08T10:20:00.000Z', `bulk-${sequence}`)
            })
            await clickLogsToggle(wrapper, 'logs-alpha')
            logs.resolve({ job: logJobA, events: snapshot })
            await flushPromises()

            const text = panelText(wrapper)
            // Every overlapped sequence appears exactly once.
            const messages = logPanel(wrapper)
                .findAll('.log-message')
                .map((row) => row.text())
            expect(messages.filter((message) => message === 'bulk-900')).toHaveLength(1)
            expect(text).toContain('bulk-1005')
            // Retention boundary: the oldest retained live entry survives,
            // the trimmed head and the stale resurrection do not come back.
            expect(text).toContain('bulk-6')
            expect(messages).not.toContain('bulk-5')
            expect(text).not.toContain('stale resurrect')

            // After the merge, snapshot-covered sequences stay ignored and
            // only sequences beyond the watermark append.
            emitLiveSse('agent_job_progress', {
                status: 'running',
                message: 'stale-late',
                sequence: 900,
                at: '2026-10-08T10:20:00.000Z',
            })
            emitLiveSse('agent_job_progress', {
                status: 'running',
                message: 'tail chunk',
                sequence: 1006,
                at: '2026-10-08T10:21:00.000Z',
            })
            await flushPromises()
            expect(panelText(wrapper)).not.toContain('stale-late')
            expect(panelText(wrapper)).toContain('tail chunk')
        } finally {
            wrapper.unmount()
        }
    })

    it('accepts queued SSE entries older than the snapshot window instead of dropping them', async () => {
        // The API snapshot only captures the newest 200 events; broadcasts
        // still queued in the SSE debounce can be older than that window
        // and were never seen by this client. They must be rendered in order
        // immediately, not rejected for being
        // below the snapshot's newest sequence.
        listJobs(logJobA)
        const first = deferred<AgentJobLogsResponse>()
        const second = deferred<AgentJobLogsResponse>()
        ;(api.getAgentJobLogs as any).mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)
        const wrapper = await mountAgentJobs()
        try {
            // Delivered live before the fetch: 200..249.
            for (let sequence = 200; sequence <= 249; sequence++) {
                emitLiveSse('agent_job_progress', {
                    status: 'running',
                    message: `gap-${sequence}`,
                    sequence,
                    at: '2026-10-08T10:20:00.000Z',
                })
            }
            await clickLogsToggle(wrapper, 'logs-alpha')

            // The snapshot window only covers the newest 200 events.
            const windowed = (kind: string, message: string) =>
                Array.from({ length: 200 }, (_, i) =>
                    logEntry(kind, 301 + i, '2026-10-08T10:20:01.000Z', `${message}-${301 + i}`),
                )
            first.resolve({ job: logJobA, events: windowed('agent_job_progress', 'snap') })
            await flushPromises()
            expect(panelText(wrapper)).toContain('snap-450')
            expect(panelText(wrapper)).toContain('gap-249')

            // The debounce now delivers 250..300, older than the snapshot
            // window and never seen: render the backfill immediately, and the
            // list (which already ends at snap-500) stays sequence-ordered.
            for (let sequence = 250; sequence <= 300; sequence++) {
                emitLiveSse('agent_job_progress', {
                    status: 'running',
                    message: `gap-${sequence}`,
                    sequence,
                    at: '2026-10-08T10:20:00.500Z',
                })
            }
            await flushPromises()
            expect(panelText(wrapper)).toContain('gap-250')
            expect(panelText(wrapper)).toContain('gap-300')
            expect(panelText(wrapper).indexOf('gap-250')).toBeLessThan(panelText(wrapper).indexOf('snap-450'))

            // The next merge replays the buffered backfill in order.
            await clickLogsToggle(wrapper, 'logs-alpha')
            await clickLogsToggle(wrapper, 'logs-alpha')
            second.resolve({ job: logJobA, events: windowed('agent_job_progress', 'snap') })
            await flushPromises()
            const text = panelText(wrapper)
            expect(text).toContain('gap-250')
            expect(text).toContain('gap-300')
            expect(text.indexOf('gap-250')).toBeLessThan(text.indexOf('snap-450'))
            expect(occurrences(text, 'snap-450')).toBe(1)
        } finally {
            wrapper.unmount()
        }
    })

    it('does not stack pending log requests for repeated toggles and refetches on a later open', async () => {
        listJobs(logJobA)
        const first = deferred<AgentJobLogsResponse>()
        const second = deferred<AgentJobLogsResponse>()
        ;(api.getAgentJobLogs as any).mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)
        const wrapper = await mountAgentJobs()
        try {
            emitLiveSse('agent_job_started', { status: 'running', sequence: 1, at: '2026-10-08T10:20:01.100Z' })
            await clickLogsToggle(wrapper, 'logs-alpha')
            expect(api.getAgentJobLogs).toHaveBeenCalledTimes(1)

            // Close and reopen while the first request is still pending: the
            // in-flight snapshot must satisfy the reopen, not a second request.
            await clickLogsToggle(wrapper, 'logs-alpha')
            await clickLogsToggle(wrapper, 'logs-alpha')
            expect(api.getAgentJobLogs).toHaveBeenCalledTimes(1)

            first.resolve({
                job: logJobA,
                events: [logEntry('agent_job_started', 1, '2026-10-08T10:20:01.100Z')],
            })
            await flushPromises()
            expect(panelText(wrapper)).toContain('Job started')

            // A later open fetches a fresh snapshot again.
            await clickLogsToggle(wrapper, 'logs-alpha')
            await clickLogsToggle(wrapper, 'logs-alpha')
            expect(api.getAgentJobLogs).toHaveBeenCalledTimes(2)
            second.resolve({
                job: logJobA,
                events: [
                    logEntry('agent_job_started', 1, '2026-10-08T10:20:01.100Z'),
                    logEntry('agent_job_progress', 9, '2026-10-08T10:20:05.000Z', 'later chunk'),
                ],
            })
            await flushPromises()
            expect(panelText(wrapper)).toContain('later chunk')
        } finally {
            wrapper.unmount()
        }
    })

    it('fetches log snapshots per job independently', async () => {
        listJobs(logJobA, logJobB)
        const alpha = deferred<AgentJobLogsResponse>()
        const beta = deferred<AgentJobLogsResponse>()
        ;(api.getAgentJobLogs as any).mockImplementation((id: string) =>
            id === 'job-logs-a' ? alpha.promise : beta.promise,
        )
        const wrapper = await mountAgentJobs()
        try {
            emitSse('agent_job_started', {
                id: 'job-logs-a',
                ticket_id: 'DEV-1',
                status: 'running',
                sequence: 1,
                at: '2026-10-08T10:20:01.100Z',
            })
            emitSse('agent_job_started', {
                id: 'job-logs-b',
                ticket_id: 'DEV-1',
                status: 'running',
                sequence: 1,
                at: '2026-10-08T10:20:02.100Z',
            })
            await openJob(wrapper, 'logs-alpha')
            await openJob(wrapper, 'logs-beta')
            expect(api.getAgentJobLogs).toHaveBeenCalledWith('job-logs-a')
            expect(api.getAgentJobLogs).toHaveBeenCalledWith('job-logs-b')
            expect(api.getAgentJobLogs).toHaveBeenCalledTimes(2)

            // Beta's snapshot resolves first; alpha stays pending without
            // blocking its sibling.
            beta.resolve({
                job: logJobB,
                events: [logEntry('agent_job_progress', 4, '2026-10-08T10:20:03.000Z', 'beta history')],
            })
            await flushPromises()
            expect(panelText(wrapper)).toContain('beta history')
            await openJob(wrapper, 'logs-alpha')
            expect(panelText(wrapper)).toContain('Loading logs')
            expect(api.getAgentJobLogs).toHaveBeenCalledTimes(2)

            alpha.resolve({
                job: logJobA,
                events: [logEntry('agent_job_progress', 7, '2026-10-08T10:20:04.000Z', 'alpha history')],
            })
            await flushPromises()
            expect(panelText(wrapper)).toContain('alpha history')
            expect(panelText(wrapper)).not.toContain('beta history')
        } finally {
            wrapper.unmount()
        }
    })
})

describe('AgentJobs page context and actions', () => {
    // DEV-1380: a ticket read due after a job event doesn't outlive the page (it reached the next test).
    // Fake timers: no wall-clock wait, so the file stays out of the serial `wall-clock` group (DEV-785).
    it('drops the ticket read a job event scheduled when the page closes', async () => {
        const wrapper = await mountAgentJobs()
        vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
        try {
            emitSse('agent_job_completed', { id: 'job-running', ticket_id: 'DEV-1', status: 'completed' })
            wrapper.unmount()
            vi.advanceTimersByTime(600)
            await flushPromises()
            expect(api.getTask).not.toHaveBeenCalled()
        } finally {
            vi.useRealTimers()
        }
    })

    it('shows each job in its section with its ticket, and the ticket status and assignee in the drawer', async () => {
        const wrapper = await mountAgentJobs()
        try {
            // DEV-1325: the job list names the tickets; no request per ticket.
            expect(api.getTask).not.toHaveBeenCalled()
            expect(rowIds(wrapper, 'agent-running-job')).toEqual(['job-running'])
            expect(rowIds(wrapper, 'agent-queued-job')).toEqual(['job-queued'])
            expect(rowIds(wrapper, 'agent-history-job')).toEqual(['job-done'])
            expect(wrapper.get('[data-testid="agent-running-job"]').text()).toContain('Ship the parser')
            expect(wrapper.get('[data-testid="agent-history-job"]').text()).toContain('✓ Done')

            const detail = await openJob(wrapper, 'job-running')
            expect(detail.get('[data-testid="agent-job-detail-ticket"]').text()).toBe('InProgress · @reviewer')
            expect(detail.get('.job-detail__title').text()).toBe('Ship the parser')
            // The chain is the ticket's jobs, oldest first, the shown one marked.
            const steps = detail.findAll('.job-chain__step')
            expect(steps).toHaveLength(3)
            expect(steps[1]!.attributes('aria-current')).toBe('true')
            expect(api.listAgentJobs).toHaveBeenCalledWith({ ticket_id: 'DEV-1', limit: 50 })
        } finally {
            wrapper.unmount()
        }
    })

    it('shows the related tickets of the job ticket with their title and status', async () => {
        ;(api.getTask as any).mockImplementation(async (id: string) =>
            id === 'DEV-1'
                ? {
                      id,
                      title: 'Ship the parser',
                      status: 'InProgress',
                      relationships: { depends_on: ['DEV-2'], related: ['DEV-404'] },
                  }
                : id === 'DEV-2'
                  ? { id, title: 'Lexer', status: 'Done' }
                  : Promise.reject(new Error('not found')),
        )
        const wrapper = await mountAgentJobs()
        try {
            const detail = await openJob(wrapper, 'job-running')
            const rows = detail
                .findAll('.related-row')
                .map((row) => row.findAll('span, button').map((part) => part.text()))
            expect(rows).toEqual([
                ['Depends on', 'DEV-2', 'Lexer', 'Done'],
                ['Related', 'DEV-404', '', 'not found'],
            ])
        } finally {
            wrapper.unmount()
        }
    })

    it("says so in the drawer when the ticket or its jobs can't be read", async () => {
        const wrapper = await mountAgentJobs()
        try {
            ;(api.getTask as any).mockRejectedValue(new Error('ticket gone'))
            ;(api.listAgentJobs as any).mockImplementation(async (query: AgentJobListQuery) =>
                query.ticket_id ? Promise.reject(new Error('jobs unreadable')) : respond([], query),
            )
            const detail = await openJob(wrapper, 'job-running')
            expect(detail.get('[data-testid="agent-job-detail-chain"]').text()).toContain(
                "Couldn't read the ticket's jobs: jobs unreadable",
            )
            expect(detail.get('[data-testid="agent-job-detail-related"]').text()).toContain(
                "Couldn't read the ticket: ticket gone",
            )
        } finally {
            wrapper.unmount()
        }
    })

    it('switches the drawer to a step of the chain and closes it for the ticket panel', async () => {
        const wrapper = await mountAgentJobs()
        try {
            const detail = await openJob(wrapper, 'job-running')
            await detail.findAll('.job-chain__step')[0]!.trigger('click')
            await flushPromises()
            expect(drawer(wrapper).attributes('data-job-id')).toBe('job-done')
            expect(api.getAgentJobLogs).toHaveBeenLastCalledWith('job-done')

            await drawer(wrapper).get('[data-testid="agent-job-detail-open-ticket"]').trigger('click')
            await flushPromises()
            expect(drawer(wrapper).exists()).toBe(false)
        } finally {
            wrapper.unmount()
        }
    })

    it("keeps a queued job's age current while nothing runs", async () => {
        vi.useFakeTimers({ toFake: ['Date', 'setInterval', 'clearInterval'] })
        vi.setSystemTime(new Date('2026-10-08T10:00:02.000Z'))
        serve([queuedJob])
        const wrapper = await mountAgentJobs()
        const age = () => wrapper.get('[data-testid="agent-queued-job"] .queue-row__waits').text()
        try {
            expect(age()).toBe('Queued in this server now')
            vi.advanceTimersByTime(10_000)
            await flushPromises()
            expect(age()).toBe('Queued in this server 10 seconds ago')
        } finally {
            wrapper.unmount()
            vi.useRealTimers()
        }
    })

    it('lists the configured profiles with their run settings, jobs, failures and cost', async () => {
        ;(api.agentUsage as any).mockResolvedValue({
            rows: [
                { key: 'reviewer', jobs: 4, failed: 1, cancelled: 0, cost_usd: 1.5 },
                { key: 'retired', jobs: 2, failed: 0, cancelled: 0, cost_usd: 0 },
                { key: '(none)', jobs: 9, failed: 0, cancelled: 0 },
            ],
        })
        const wrapper = await mountAgentJobs()
        try {
            expect(api.agentUsage).toHaveBeenCalledWith(expect.objectContaining({ group: 'profile' }))
            const rows = wrapper.findAll('[data-testid="agent-profile-row"]')
            expect(rows.map((row) => row.attributes('data-profile'))).toEqual(['reviewer', 'retired', 'implement'])
            expect(rows[0]!.text()).toContain('codex · read-only')
            expect(rows[0]!.text()).toContain('25%')
            expect(rows[0]!.text()).toContain('$1.50')
            expect(rows[2]!.text()).toContain('claude · sonnet, high effort')
            // A profile no longer configured has no Run button.
            expect(rows[1]!.find('button').exists()).toBe(false)

            await rows[2]!.get('button[aria-label="Run @implement"]').trigger('click')
            await flushPromises()
            const dialog = wrapper.get('[data-testid="agent-run-dialog"]')
            expect(dialog.find('#agent-run-agent').attributes('data-value')).toBe('@implement')
        } finally {
            wrapper.unmount()
        }
    })

    it("says so when the profiles' usage can't be read", async () => {
        ;(api.agentUsage as any).mockRejectedValue(new Error('usage unreadable'))
        const wrapper = await mountAgentJobs()
        try {
            expect(wrapper.get('[data-testid="agent-profiles"]').text()).toContain(
                "Couldn't read the usage history: usage unreadable",
            )
            expect(wrapper.findAll('[data-testid="agent-profile-row"]')).toHaveLength(2)
        } finally {
            wrapper.unmount()
        }
    })

    it('starts a run from the dialog, prefilled from the job', async () => {
        const started = job('job-new', { agent: 'reviewer', created_at: '2026-10-08T11:00:00.000Z' })
        ;(api.runAgentJob as any).mockResolvedValue({ job: started })
        const wrapper = await mountAgentJobs()
        try {
            const detail = await openJob(wrapper, 'job-running')
            const runAgain = detail.findAll('button').find((button) => button.text() === 'Run again')!
            await runAgain.trigger('click')
            await flushPromises()
            expect(drawer(wrapper).exists()).toBe(false)
            const dialog = wrapper.find('[data-testid="agent-run-dialog"]')
            expect(dialog.exists()).toBe(true)
            expect((dialog.find('#agent-run-ticket').element as HTMLInputElement).value).toBe('DEV-1')
            expect(dialog.find('#agent-run-agent').attributes('data-value')).toBe('@reviewer')

            await dialog.find('#agent-run-effort').setValue('low')
            await dialog.trigger('submit')
            await flushPromises()

            expect(api.runAgentJob).toHaveBeenCalledWith(
                expect.objectContaining({ ticket_id: 'DEV-1', agent: 'reviewer', effort: 'low' }),
            )
            expect((api.runAgentJob as any).mock.calls[0][0]).not.toHaveProperty('model')
            expect(wrapper.find('[data-testid="agent-run-dialog"]').exists()).toBe(false)
            expect(rowIds(wrapper, 'agent-running-job')).toEqual(['job-running', 'job-new'])
        } finally {
            wrapper.unmount()
        }
    })

    it('keeps the dialog open with the error when the server refuses the run', async () => {
        ;(api.runAgentJob as any).mockRejectedValue(new Error("Ticket 'DEV-9' not found"))
        const wrapper = await mountAgentJobs()
        try {
            await wrapper.find('[data-testid="agent-run-open"]').trigger('click')
            await flushPromises()
            const dialog = wrapper.find('[data-testid="agent-run-dialog"]')
            await dialog.find('#agent-run-ticket').setValue('DEV-9')
            await dialog.trigger('submit')
            await flushPromises()
            expect(wrapper.find('[data-testid="agent-run-dialog"]').text()).toContain("Ticket 'DEV-9' not found")
        } finally {
            wrapper.unmount()
        }
    })

    it('shows each tool call as its own labelled row', async () => {
        serve([runningJob])
        ;(api.getAgentJobLogs as any).mockResolvedValue({
            job: runningJob,
            events: [
                { kind: 'agent_job_progress', sequence: 1, at: '2026-10-08T10:00:01.000Z', message: 'Bash: npm test' },
                { kind: 'agent_job_progress', sequence: 2, at: '2026-10-08T10:00:02.000Z', message: 'Read: src/a.rs' },
                { kind: 'agent_job_message', sequence: 3, at: '2026-10-08T10:00:03.000Z', message: 'All green.' },
                { kind: 'agent_job_result', sequence: 4, at: '2026-10-08T10:00:04.000Z', message: null },
            ],
        })
        const wrapper = await mountAgentJobs()
        try {
            const detail = await openJob(wrapper, 'job-running')
            // Old "Tool: …" lines between two messages fold into one row, each call inside it.
            const group = detail.get('details.log-group--tools')
            expect(group.get('.log-group__text').text()).toBe('2 tool calls')
            expect(group.findAll('.tool-call__what').map((what) => what.text())).toEqual([
                'Bash: npm test',
                'Read: src/a.rs',
            ])
            expect(detail.get('.log-list').text()).toContain('All green.')
        } finally {
            wrapper.unmount()
        }
    })

    it('keeps the row line when a tool finishes, as the server does', async () => {
        const wrapper = await mountAgentJobs()
        try {
            const tool = (status: string, message: string, sequence: number) =>
                emitSse('agent_job_tool', {
                    id: 'job-tool',
                    ticket_id: 'DEV-1',
                    status: 'running',
                    sequence,
                    message,
                    tool: { id: 't1', title: message, status },
                })
            const line = () => wrapper.get('[data-job-id="job-tool"] .running-row__last').text()

            tool('running', 'Bash: npm test', 1)
            await flushPromises()
            expect(line()).toBe('Bash: npm test')

            tool('completed', 'Terminal', 2)
            await flushPromises()
            expect(line()).toBe('Bash: npm test')

            tool('failed', 'Bash: npm test failed', 3)
            await flushPromises()
            expect(line()).toBe('Bash: npm test failed')
        } finally {
            wrapper.unmount()
        }
    })

    it('keeps the row line through a takeover and a stall, as the server does (DEV-1013)', async () => {
        const wrapper = await mountAgentJobs()
        try {
            const emit = (kind: string, message: string, sequence: number) =>
                emitSse(kind, { id: 'job-warn', ticket_id: 'DEV-1', status: 'running', sequence, message })
            const line = () => wrapper.get('[data-job-id="job-warn"] .running-row__last').text()

            emit('agent_job_progress', 'Running checks', 1)
            await flushPromises()
            expect(line()).toBe('Running checks')

            emit('agent_job_orphaned', 'Owner exited; taken over', 2)
            emit('agent_job_stalled', 'No output for 10m', 3)
            await flushPromises()
            expect(drawer(wrapper).exists()).toBe(false)
            expect(line()).toBe('Running checks')
        } finally {
            wrapper.unmount()
        }
    })

    // DEV-1325: the server filters, counts and pages; the page sends what is chosen.
    it('asks the server for the jobs the search, agent, ticket and tab leave', async () => {
        const all = [
            job('job-a', { ticket_id: 'DEV-1', agent: 'review', status: 'completed', last_message: 'Parser reviewed' }),
            job('job-b', {
                ticket_id: 'DEV-2',
                agent: 'fix',
                status: 'completed',
                created_at: '2026-10-08T10:00:05.000Z',
            }),
            job('job-c', {
                ticket_id: 'DEV-2',
                agent: 'fix',
                status: 'failed',
                created_at: '2026-10-08T10:00:06.000Z',
            }),
        ]
        ;(api.listAgentJobs as any).mockImplementation(async (query: AgentJobListQuery) => {
            if (query.active) return { jobs: [], queue_stats: null }
            const matching = all.filter(
                (candidate) =>
                    (!query.q || (candidate.last_message ?? '').toLowerCase().includes(query.q)) &&
                    (!query.agent || candidate.agent === query.agent) &&
                    (!query.ticket_id || candidate.ticket_id === query.ticket_id),
            )
            const status_counts: Record<string, number> = {}
            for (const candidate of matching)
                status_counts[candidate.status] = (status_counts[candidate.status] ?? 0) + 1
            const listed = matching.filter(
                (candidate) => !query.status || query.status.split(',').includes(candidate.status),
            )
            return { jobs: listed, status_counts, agents: ['fix', 'review'] }
        })
        const typed = () => new Promise((resolve) => setTimeout(resolve, 350)).then(flushPromises)
        const wrapper = await mountAgentJobs()
        try {
            const history = () => rowIds(wrapper, 'agent-history-job')
            // All shows the failed jobs first, then the newest.
            expect(history()).toEqual(['job-c', 'job-b', 'job-a'])
            expect(lastHistoryQuery()).toEqual(expect.objectContaining({ limit: 50, order: 'failed_first' }))
            const agents = wrapper.findAll('select[aria-label="Agent"] option').map((option) => option.text())
            expect(agents).toEqual(['All agents', '@fix', '@review'])

            await wrapper.get('input[aria-label="Search jobs"]').setValue('reviewed')
            await typed()
            expect(lastHistoryQuery()).toEqual(expect.objectContaining({ q: 'reviewed', limit: 50 }))
            expect(history()).toEqual(['job-a'])
            expect(wrapper.findAll('.filter-tab')[0]?.text()).toBe('All 1')

            await wrapper.get('button.link-button').trigger('click')
            await typed()
            await wrapper.get('select[aria-label="Agent"]').setValue('fix')
            await flushPromises()
            expect(history()).toEqual(['job-c', 'job-b'])

            const failedTab = wrapper.findAll('.filter-tab').find((tab) => tab.text().startsWith('Failed'))!
            expect(failedTab.text()).toBe('Failed 1')
            await failedTab.trigger('click')
            await flushPromises()
            expect(lastHistoryQuery()).toEqual(expect.objectContaining({ agent: 'fix', status: 'failed,cancelled' }))
            expect(lastHistoryQuery()).not.toHaveProperty('order', 'failed_first')
            expect(history()).toEqual(['job-c'])

            // A job an event starts is in Running, not in the history, nor in its counts.
            emitSse('agent_job_started', { id: 'job-new', ticket_id: 'DEV-3', agent: 'fix', status: 'running' })
            await flushPromises()
            expect(history()).toEqual(['job-c'])
            expect(rowIds(wrapper, 'agent-running-job')).toEqual(['job-new'])
            expect(failedTab.text()).toBe('Failed 1')

            await wrapper.findAll('.filter-tab')[0]!.trigger('click')
            await wrapper.get('select[aria-label="Agent"]').setValue('')
            // A ticket turns the history into its trace (DEV-1360): its jobs and its sub-tickets', oldest first.
            await wrapper.get('input[aria-label="Ticket"]').setValue('dev-2')
            await typed()
            expect(lastHistoryQuery()).toEqual(
                expect.objectContaining({
                    ticket_id: 'DEV-2',
                    children: true,
                    threads: true,
                    limit: 500,
                    order: 'oldest_first',
                }),
            )
            expect(wrapper.get('[data-testid="agent-history"] h2').text()).toContain(
                'Jobs on DEV-2 and its sub-tickets',
            )
            expect(rowIds(wrapper, 'agent-trace-job')).toEqual(['job-b', 'job-c'])
            await wrapper.get('[data-testid="agent-trace-children"]').setValue(false)
            await flushPromises()
            expect(lastHistoryQuery()).toEqual(expect.objectContaining({ ticket_id: 'DEV-2', children: undefined }))
        } finally {
            wrapper.unmount()
        }
    })

    // DEV-1360: the filters come from and go to the URL; a ticket's trace links each job's T3 Code thread.
    it('reads the filters from the URL and shows a ticket trace with its threads', async () => {
        window.history.replaceState(
            null,
            '',
            '/agents?ticket=DEV-1&provider=t3&model=claude-opus-5-5&range=7d&status=failed',
        )
        const epic = job('job-1', {
            ticket_id: 'DEV-1',
            agent: 'fix',
            runner: 't3',
            model: 'claude-opus-5-5',
            status: 'failed',
            created_at: '2026-10-08T09:00:00.000Z',
            started_at: '2026-10-08T09:00:00.000Z',
            finished_at: '2026-10-08T09:12:00.000Z',
            usage: { cost_usd: 1.5, provider: 't3' },
        })
        const child = job('job-2', {
            ticket_id: 'DEV-2',
            agent: 'review',
            runner: 'codex',
            model: 'gpt-5.5',
            status: 'cancelled',
            created_at: '2026-10-08T10:00:00.000Z',
        })
        ;(api.listAgentJobs as any).mockImplementation(async (query: AgentJobListQuery) => {
            if (query.active) return { jobs: [], queue_stats: null }
            return {
                jobs: [child, epic],
                status_counts: { failed: 1, cancelled: 1 },
                agents: ['fix', 'review'],
                projects: ['DEV'],
                providers: ['codex', 't3'],
                models: ['claude-opus-5-5', 'gpt-5.5'],
                thread_links: { 'job-1': 'https://app.t3.codes/threads/example/thread-1' },
            }
        })
        const before = Date.now()
        const wrapper = await mountAgentJobs()
        try {
            const query = lastHistoryQuery()!
            expect(query).toEqual(
                expect.objectContaining({
                    ticket_id: 'DEV-1',
                    children: true,
                    threads: true,
                    provider: 't3',
                    model: 'claude-opus-5-5',
                    status: 'failed,cancelled',
                    limit: 500,
                }),
            )
            const since = Date.parse(query.since!)
            expect(before - since).toBeGreaterThanOrEqual(7 * 86_400_000 - 1000)
            expect(before - since).toBeLessThan(7 * 86_400_000 + 60_000)
            expect((wrapper.get('select[aria-label="Provider"]').element as HTMLSelectElement).value).toBe('t3')
            expect(wrapper.find('select[aria-label="Project"]').exists()).toBe(false)

            expect(rowIds(wrapper, 'agent-trace-job')).toEqual(['job-1', 'job-2'])
            const first = wrapper.get('[data-testid="agent-trace-job"]')
            expect(first.text()).toContain('@fix')
            expect(first.text()).toContain('claude-opus-5-5')
            expect(first.text()).toContain('12m')
            expect(first.text()).toContain('$1.50')
            expect(first.get('[data-testid="agent-trace-thread"]').attributes('href')).toBe(
                'https://app.t3.codes/threads/example/thread-1',
            )
            const second = wrapper.findAll('[data-testid="agent-trace-job"]')[1]!
            expect(second.find('[data-testid="agent-trace-thread"]').exists()).toBe(false)
            await second.get('[data-testid="agent-trace-log"]').trigger('click')
            await flushPromises()
            expect(api.getAgentJobLogs).toHaveBeenCalledWith('job-2')
            expect(wrapper.get('[data-testid="agent-history"]').text()).toContain('oldest first · 2 jobs · $1.50')
        } finally {
            wrapper.unmount()
            window.history.replaceState(null, '', '/')
        }
    })

    it('follows a link to another ticket on the open page, keeps a filter the URL sets visible, and retries a failed read', async () => {
        window.history.replaceState(null, '', '/agents?ticket=DEV-1&provider=t3')
        const router = createRouter({
            history: createWebHistory(),
            routes: [{ path: '/:path(.*)*', component: { render: () => null } }],
        })
        await router.push('/agents?ticket=DEV-1&provider=t3')
        let fail = false
        ;(api.listAgentJobs as any).mockImplementation(async (query: AgentJobListQuery) => {
            if (query.active) return { jobs: [], queue_stats: null }
            if (fail) throw new Error('Cannot read ticket DEV-9 for its trace')
            return {
                jobs: [job('job-1', { ticket_id: query.ticket_id, status: 'completed' })],
                status_counts: { completed: 1 },
                providers: ['t3'],
            }
        })
        const wrapper = mount(AgentJobs, { attachTo: document.body, global: { stubs, plugins: [router] } })
        try {
            await flushPromises()
            expect(lastHistoryQuery()).toEqual(expect.objectContaining({ ticket_id: 'DEV-1', provider: 't3' }))
            // One provider to pick from, but the URL set it: the select stays so it can be cleared.
            const provider = wrapper.get('select[aria-label="Provider"]')
            expect((provider.element as HTMLSelectElement).value).toBe('t3')

            const reads = historyQueries().length
            await router.push('/agents?ticket=DEV-9')
            await flushPromises()
            expect(historyQueries()).toHaveLength(reads + 1)
            expect(lastHistoryQuery()).toEqual(expect.objectContaining({ ticket_id: 'DEV-9', provider: undefined }))
            expect((wrapper.get('input[aria-label="Ticket"]').element as HTMLInputElement).value).toBe('DEV-9')
            expect(wrapper.find('select[aria-label="Provider"]').exists()).toBe(false)

            fail = true
            await router.push('/agents?ticket=DEV-8')
            await flushPromises()
            const error = wrapper.get('[data-testid="agent-history-error"]')
            expect(error.text()).toContain('Cannot read ticket DEV-9 for its trace')
            expect(wrapper.find('[data-testid="agent-trace-job"]').exists()).toBe(false)
            fail = false
            await error
                .findAll('button')
                .find((button) => button.text() === 'Retry')!
                .trigger('click')
            await flushPromises()
            expect(wrapper.find('[data-testid="agent-history-error"]').exists()).toBe(false)
            expect(rowIds(wrapper, 'agent-trace-job')).toEqual(['job-1'])
        } finally {
            window.history.replaceState(null, '', '/')
            wrapper.unmount()
        }
    })

    // DEV-1360: the server knows a trace's sub-tickets; a child's first job reads the open trace again.
    it("reads an open trace again when a sub-ticket's first job starts", async () => {
        window.history.replaceState(null, '', '/agents?ticket=DEV-1')
        const epic = job('job-1', { ticket_id: 'DEV-1', status: 'completed', created_at: '2026-10-08T09:00:00.000Z' })
        const first = job('job-2', { ticket_id: 'DEV-2', status: 'running', created_at: '2026-10-08T10:00:00.000Z' })
        let childJobs: AgentJob[] = []
        ;(api.listAgentJobs as any).mockImplementation(async (query: AgentJobListQuery) => {
            if (query.active) return { jobs: childJobs, queue_stats: null }
            return { jobs: [epic, ...childJobs], status_counts: { completed: 1 } }
        })
        const wrapper = await mountAgentJobs()
        try {
            expect(rowIds(wrapper, 'agent-trace-job')).toEqual(['job-1'])
            const reads = historyQueries().length
            childJobs = [first]
            emitSse('agent_job_started', { id: 'job-2', ticket_id: 'DEV-2', status: 'running' })
            await new Promise((resolve) => setTimeout(resolve, 600))
            await flushPromises()
            expect(historyQueries()).toHaveLength(reads + 1)
            expect(rowIds(wrapper, 'agent-trace-job')).toEqual(['job-1', 'job-2'])
            // A job on a ticket the trace lists already is merged in place, without another read.
            emitSse('agent_job_completed', { id: 'job-2', ticket_id: 'DEV-2', status: 'completed' })
            await new Promise((resolve) => setTimeout(resolve, 600))
            await flushPromises()
            expect(historyQueries()).toHaveLength(reads + 1)
        } finally {
            window.history.replaceState(null, '', '/')
            wrapper.unmount()
        }
    })

    it('puts a job that fails while All is shown with the failures', async () => {
        const done = job('job-ok', { status: 'completed', created_at: '2026-10-08T09:00:00.000Z' })
        serve([runningJob, done], { status_counts: { running: 1, completed: 1 } })
        const wrapper = await mountAgentJobs()
        try {
            emitSse('agent_job_failed', { id: 'job-running', ticket_id: 'DEV-1', status: 'failed', exit_code: 1 })
            await flushPromises()
            expect(rowIds(wrapper, 'agent-running-job')).toEqual([])
            expect(rowIds(wrapper, 'agent-history-job')).toEqual(['job-running', 'job-ok'])
            const tabs = wrapper.findAll('.filter-tab').map((tab) => tab.text())
            expect(tabs).toEqual(['All 2', 'Failed 1', 'Completed 1'])
        } finally {
            wrapper.unmount()
        }
    })

    it('loads older jobs page by page', async () => {
        const newer = job('job-newer', { status: 'completed', created_at: '2026-10-08T10:00:09.000Z' })
        const older = job('job-older', {
            ticket_id: 'DEV-5',
            status: 'completed',
            created_at: '2026-10-07T10:00:00.000Z',
        })
        ;(api.listAgentJobs as any).mockImplementation(async (query: AgentJobListQuery) =>
            query.active
                ? { jobs: [] }
                : query.before
                  ? {
                        jobs: [older],
                        status_counts: { completed: 2 },
                        tickets: { 'DEV-5': { title: 'Old', status: 'Done' } },
                    }
                  : {
                        jobs: [newer],
                        status_counts: { completed: 2 },
                        next_before: '1|2026-10-08T10:00:09.000Z|job-newer',
                    },
        )
        const wrapper = await mountAgentJobs()
        try {
            expect(rowIds(wrapper, 'agent-history-job')).toEqual(['job-newer'])
            expect(wrapper.get('.history-footer').text()).toContain('1 of 2')
            await wrapper.get('[data-testid="agent-jobs-load-more"]').trigger('click')
            await flushPromises()
            expect(api.listAgentJobs).toHaveBeenLastCalledWith(
                expect.objectContaining({ limit: 50, before: '1|2026-10-08T10:00:09.000Z|job-newer' }),
            )
            expect(rowIds(wrapper, 'agent-history-job')).toEqual(['job-newer', 'job-older'])
            expect(wrapper.find('[data-testid="agent-jobs-load-more"]').exists()).toBe(false)
            expect(wrapper.get('[data-job-id="job-older"]').text()).toContain('Old')
        } finally {
            wrapper.unmount()
        }
    })

    it('opens the drawer of a linked job past the first page', async () => {
        window.history.replaceState(null, '', '/agents?job=job-old')
        const old = job('job-old', { ticket_id: 'DEV-9', status: 'completed' })
        ;(api.getAgentJob as any).mockResolvedValue({ job: old })
        serve([runningJob])
        ;(api.getAgentJobLogs as any).mockResolvedValue({
            job: old,
            events: [{ kind: 'agent_job_message', sequence: 1, at: '2026-10-08T10:00:01.000Z', message: 'Old run.' }],
        })
        const wrapper = await mountAgentJobs()
        try {
            expect(api.getAgentJob).toHaveBeenCalledWith('job-old')
            expect(drawer(wrapper).attributes('data-job-id')).toBe('job-old')
            expect(drawer(wrapper).get('.log-list').text()).toContain('Old run.')
        } finally {
            window.history.replaceState(null, '', '/')
            wrapper.unmount()
        }
    })

    it("says so when a linked job can't be read", async () => {
        window.history.replaceState(null, '', '/agents?job=job-gone')
        ;(api.getAgentJob as any).mockRejectedValue(new Error('no such job'))
        const wrapper = await mountAgentJobs()
        try {
            expect(wrapper.get('[role="alert"]').text()).toBe("Couldn't open job job-gone: no such job")
            expect(drawer(wrapper).exists()).toBe(false)
        } finally {
            window.history.replaceState(null, '', '/')
            wrapper.unmount()
        }
    })

    it('opens the log of the job its link names', async () => {
        window.history.replaceState(null, '', '/agents?job=job-linked')
        serve([job('job-linked')])
        ;(api.getAgentJobLogs as any).mockResolvedValue({
            job: job('job-linked'),
            events: [{ kind: 'agent_job_message', sequence: 1, at: '2026-10-08T10:00:01.000Z', message: 'Linked.' }],
        })
        const wrapper = await mountAgentJobs()
        try {
            expect(api.getAgentJob).not.toHaveBeenCalled()
            expect(drawer(wrapper).get('.log-list').text()).toContain('Linked.')
        } finally {
            window.history.replaceState(null, '', '/')
            wrapper.unmount()
        }
    })

    it('keeps the job link while the drawer is open and drops it when the drawer closes (DEV-1343)', async () => {
        window.history.replaceState(null, '', '/agents?job=job-linked&tab=all#top')
        const router = createRouter({
            history: createWebHistory(),
            routes: [{ path: '/:path(.*)*', component: { render: () => null } }],
        })
        await router.push(window.location.pathname + window.location.search + window.location.hash)
        const linked = job('job-linked', { created_at: '2026-10-08T10:00:05.000Z' })
        const other = job('job-other', { created_at: '2026-10-08T10:00:04.000Z' })
        ;(api.listAgentJobs as any).mockResolvedValue({ jobs: [linked, other], queue_stats: null })
        ;(api.getAgentJobLogs as any).mockResolvedValue({ job: linked, events: [] })
        const wrapper = mount(AgentJobs, { attachTo: document.body, global: { stubs, plugins: [router] } })
        try {
            await flushPromises()
            expect(drawer(wrapper).attributes('data-job-id')).toBe('job-linked')
            await openJob(wrapper, 'job-other')
            expect(drawer(wrapper).attributes('data-job-id')).toBe('job-other')
            expect(window.location.search).toBe('?job=job-linked&tab=all')

            await closeDrawer(wrapper)
            expect(drawer(wrapper).exists()).toBe(false)
            expect(window.location.pathname + window.location.search + window.location.hash).toBe('/agents?tab=all#top')
            expect(router.currentRoute.value.query).toEqual({ tab: 'all' })
        } finally {
            window.history.replaceState(null, '', '/')
            wrapper.unmount()
        }
    })

    it('offers the message box for running agent sessions, not for commands', async () => {
        const commandJob = job('job-command', { runner: 'command', created_at: '2026-10-08T10:00:05.000Z' })
        const claudeJob = job('job-claude', { runner: 'claude', created_at: '2026-10-08T10:00:06.000Z' })
        serve([commandJob, claudeJob])
        const wrapper = await mountAgentJobs()
        try {
            expect((await openJob(wrapper, 'job-command')).find('.job-message').exists()).toBe(false)
            expect((await openJob(wrapper, 'job-claude')).find('.job-message').exists()).toBe(true)
        } finally {
            wrapper.unmount()
        }
    })

    it("shows the agent's question and answers it with the chosen option", async () => {
        const asking = job('job-asking', {
            runner: 'claude',
            question: {
                request: 'req-1',
                title: 'Edit notes.md',
                options: [
                    { id: 'allow', name: 'Allow', kind: 'allow_once' },
                    { id: 'reject', name: 'Reject', kind: 'reject_once' },
                ],
            },
        })
        serve([asking])
        ;(api.answerAgentJob as any).mockResolvedValue({ accepted: true, job: { ...asking, question: null } })
        const wrapper = await mountAgentJobs()
        try {
            expect(rowFor(wrapper, 'job-asking').text()).toContain('Asks: Edit notes.md')
            const question = (await openJob(wrapper, 'job-asking')).find('.job-question')
            expect(question.text()).toContain('The agent asks: Edit notes.md')
            const reject = question.findAll('button').find((button) => button.text() === 'Reject')
            await reject!.trigger('click')
            await flushPromises()
            expect(api.answerAgentJob).toHaveBeenCalledWith({ id: 'job-asking', request: 'req-1', option: 'reject' })
            expect(wrapper.find('.job-question').exists()).toBe(false)
            expect(rowFor(wrapper, 'job-asking').text()).not.toContain('Asks:')
        } finally {
            wrapper.unmount()
        }
    })
})

describe('AgentJobs setup when no agents exist', () => {
    it('explains agents and adds the first profile to the default project', async () => {
        ;(api.listAgentProfiles as any)
            .mockResolvedValueOnce({ profiles: [], installed_runners: ['codex'], project: 'APP' })
            .mockResolvedValueOnce({
                profiles: [{ name: 'implement', runner: 'codex', permissions: 'workspace' }],
                installed_runners: ['codex'],
                project: 'APP',
            })
        ;(api.addAgentProfile as any).mockResolvedValue({ updated: true, warnings: [], info: [], errors: [] })
        const wrapper = await mountAgentJobs()
        try {
            const panel = wrapper.find('[data-testid="agent-setup"]')
            expect(panel.exists()).toBe(true)
            expect(panel.text()).toContain('Set up an agent')
            expect(panel.text()).toContain('.tasks/APP/config.yml')
            expect((panel.find('#agent-setup-runner').element as HTMLSelectElement).value).toBe('codex')
            expect(panel.find('#agent-setup-runner').text()).toContain('Claude Code (not found)')

            await panel.find('form').trigger('submit')
            await flushPromises()

            expect(api.addAgentProfile).toHaveBeenCalledWith({ name: 'implement', runner: 'codex', project: 'APP' })
            expect(wrapper.find('[data-testid="agent-setup"]').exists()).toBe(false)
            expect(wrapper.get('[data-testid="agent-profile-row"]').attributes('data-profile')).toBe('implement')
        } finally {
            wrapper.unmount()
        }
    })

    it('warns when no supported CLI is installed and can add to all projects', async () => {
        ;(api.listAgentProfiles as any).mockResolvedValue({ profiles: [], installed_runners: [], project: 'APP' })
        ;(api.addAgentProfile as any).mockResolvedValue({
            updated: false,
            warnings: [],
            info: [],
            errors: ["An agent named 'implement' already exists"],
        })
        const wrapper = await mountAgentJobs()
        try {
            const panel = wrapper.find('[data-testid="agent-setup"]')
            expect(panel.text()).toContain('None of these CLIs was found')
            await panel.find('#agent-setup-scope').setValue('global')
            await panel.find('form').trigger('submit')
            await flushPromises()
            expect(api.addAgentProfile).toHaveBeenCalledWith({ name: 'implement', runner: 'claude', global: true })
            expect(wrapper.find('[data-testid="agent-setup"]').text()).toContain('already exists')
        } finally {
            wrapper.unmount()
        }
    })
})

describe('AgentJobs queue of every process (DEV-771)', () => {
    it('lists the waiting tickets in queue order with what they wait for', async () => {
        serve([runningJob, queuedJob], {
            queue_stats: { running: 2, queued: 4, max_parallel: 2 },
            status_counts: { running: 1, queued: 1 },
            queue: {
                worker_state: 'active',
                reason: 'waiting for a free slot (2 of the global agent.worktree.max_parallel_jobs 2 running)',
                pending: [
                    {
                        ticket_id: 'DEV-7',
                        agent: 'fix',
                        kind: 'fix',
                        priority: 'High',
                        pinned: false,
                        starting: false,
                        queued_at: '2026-10-08T09:00:00.000Z',
                        attempts: 0,
                        waits_for:
                            'waiting for a free slot (2 of the global agent.worktree.max_parallel_jobs 2 running)',
                    },
                    {
                        ticket_id: 'DEV-3',
                        agent: '',
                        runner: 'codex',
                        kind: 'run',
                        priority: 'Medium',
                        pinned: false,
                        starting: false,
                        queued_at: '2026-10-08T09:05:00.000Z',
                        attempts: 0,
                        waits_for: "waiting for its ticket's running job job-9",
                    },
                    {
                        ticket_id: 'DEV-4',
                        agent: 'review',
                        kind: 'review',
                        priority: 'Low',
                        pinned: false,
                        starting: false,
                        queued_at: '2026-10-08T09:06:00.000Z',
                        attempts: 0,
                        waits_for: 'waiting for a queue worker; start one with `lotar agent queue resume`',
                    },
                ],
                waiting_for_prerequisites: [
                    { ticket_id: 'DEV-8', agent: 'implement', parked_at: '2026-10-08T08:00:00.000Z', status: 'Todo' },
                ],
            },
        })
        const wrapper = await mountAgentJobs()
        try {
            // DEV-865: 1 queued job and 3 waiting tickets; the job waiting for prerequisites doesn't count.
            expect(wrapper.get('[data-testid="agent-queue"] [data-testid="agent-card-note"]').text()).toBe(
                '4 waiting · next to start',
            )
            expect(rowIds(wrapper, 'agent-queued-job')).toEqual(['job-queued'])
            const entries = wrapper.findAll('[data-testid="agent-queue-entry"]')
            expect(entries.map((entry) => entry.find('.queue-row__id').text())).toEqual(['DEV-7', 'DEV-3', 'DEV-4'])
            expect(entries[0]!.text()).toContain('@fix')
            expect(entries[0]!.text()).toContain('Queued')
            expect(entries[0]!.text()).toContain('Waiting for a free slot (2 of the global')
            expect(entries[1]!.text()).toContain('codex')
            expect(entries[1]!.text()).toContain("Waiting for its ticket's running job job-9")
            expect(entries[2]!.text()).not.toContain('`')
            expect(entries[2]!.find('.queue-row__waits code').text()).toBe('lotar agent queue resume')
            const parked = wrapper.findAll('[data-testid="agent-queue-parked"]')
            expect(parked).toHaveLength(1)
            expect(parked[0]!.text()).toContain('DEV-8')
            expect(wrapper.get('[data-testid="agent-queue-parked-group"] h2').text()).toMatch(
                /^Waiting for prerequisites\s+1$/,
            )
        } finally {
            wrapper.unmount()
        }
    })

    it('counts the waiting tickets, not the ones held back for prerequisites (DEV-798)', async () => {
        const entry = (ticket_id: string) => ({
            ticket_id,
            agent: 'fix',
            queued_at: '2026-10-08T09:00:00.000Z',
            attempts: 0,
            waits_for: 'waiting for a free slot',
        })
        serve([], {
            queue_stats: { running: 0, queued: 3, max_parallel: 2 },
            queue: {
                worker_state: 'active',
                reason: null,
                pending: [entry('DEV-7'), entry('DEV-3'), entry('DEV-4')],
                waiting_for_prerequisites: [
                    { ticket_id: 'DEV-8', agent: 'implement', parked_at: '2026-10-08T08:00:00.000Z', status: 'Todo' },
                ],
            },
        })
        const wrapper = await mountAgentJobs()
        try {
            expect(wrapper.get('[data-testid="agent-queue"] [data-testid="agent-card-note"]').text()).toBe(
                '3 waiting · next to start',
            )
            expect(wrapper.get('[data-testid="agent-running"]').text()).toContain('Nothing is running.')
        } finally {
            wrapper.unmount()
        }
    })

    it('shows the queue count of the stats, which also counts entries that are starting (DEV-1576)', async () => {
        serve([], {
            queue_stats: { running: 0, queued: 5, max_parallel: 2 },
            queue: { worker_state: 'active', reason: null, pending: [], waiting_for_prerequisites: [] },
        })
        const wrapper = await mountAgentJobs()
        try {
            expect(wrapper.get('[data-testid="agent-queue"] [data-testid="agent-card-note"]').text()).toContain(
                '5 waiting',
            )
        } finally {
            wrapper.unmount()
        }
    })

    it('says when nothing waits', async () => {
        serve([completedJob], { queue: { worker_state: 'active', pending: [], waiting_for_prerequisites: [] } })
        const wrapper = await mountAgentJobs()
        try {
            expect(wrapper.get('[data-testid="agent-queue"] [data-testid="agent-card-note"]').text()).toBe('0 waiting')
            expect(wrapper.get('[data-testid="agent-queue"]').text()).toContain('Nothing waits.')
            expect(wrapper.find('[data-testid="agent-queue-parked-group"]').exists()).toBe(false)
        } finally {
            wrapper.unmount()
        }
    })
})

describe('AgentJobs queue order and moves (DEV-786)', () => {
    const entry = (ticket_id: string, kind: string, priority: string, extra: Partial<AgentQueuedTicket> = {}) =>
        ({
            ticket_id,
            agent: kind,
            kind,
            priority,
            queued_at: '2026-10-08T09:00:00.000Z',
            attempts: 0,
            pinned: false,
            starting: false,
            waits_for: 'waiting for a free slot',
            ...extra,
        }) satisfies AgentQueuedTicket
    const pending = [
        entry('DEV-14', 'merge', 'High', { starting: true, waits_for: 'starting' }),
        entry('DEV-15', 'fix', 'High'),
        entry('DEV-13', 'review', 'Medium'),
        entry('DEV-11', 'fix', 'Low'),
    ]
    const overview = (list: AgentQueuedTicket[]) => ({
        worker_state: 'active' as const,
        pending: list,
        waiting_for_prerequisites: [],
    })
    const row = (wrapper: ReturnType<typeof mount>, ticket: string) =>
        wrapper.get(`[data-testid="agent-queue-entry"][data-ticket-id="${ticket}"]`)
    const order = (wrapper: ReturnType<typeof mount>) =>
        wrapper.findAll('[data-testid="agent-queue-entry"]').map((item) => item.find('.queue-row__id').text())

    beforeEach(() => {
        serve([], { queue_stats: { running: 0, queued: 4, max_parallel: 1 }, queue: overview(pending) })
    })

    it('shows each entry with its place, kind and priority, and which moves it allows', async () => {
        const wrapper = await mountAgentJobs()
        try {
            expect(order(wrapper)).toEqual(['DEV-14', 'DEV-15', 'DEV-13', 'DEV-11'])
            const review = row(wrapper, 'DEV-13')
            expect(review.find('.queue-row__place').text()).toBe('3')
            expect(review.find('.queue-kind').text()).toBe('review')
            expect(review.find('.queue-row__priority').text()).toBe('Medium')
            // An entry being started can't be moved.
            expect(row(wrapper, 'DEV-14').find('.queue-row__actions').exists()).toBe(false)
            // The first movable entry can't go up, the last can't go down.
            const first = row(wrapper, 'DEV-15')
            expect(first.get('[data-testid="agent-queue-move-up"]').attributes('disabled')).toBeDefined()
            expect(first.get('[data-testid="agent-queue-move-down"]').attributes('disabled')).toBeUndefined()
            expect(
                row(wrapper, 'DEV-11').get('[data-testid="agent-queue-move-last"]').attributes('disabled'),
            ).toBeDefined()
        } finally {
            wrapper.unmount()
        }
    })

    it('moves an entry to the top and shows the queue the server answers', async () => {
        const moved = { ...pending[3]!, pinned: true }
        ;(api.moveAgentQueueEntry as any).mockResolvedValue({
            entry: moved,
            position: 2,
            total: 4,
            queue: overview([pending[0]!, moved, pending[1]!, pending[2]!]),
        })
        const wrapper = await mountAgentJobs()
        try {
            await row(wrapper, 'DEV-11').get('[data-testid="agent-queue-move-first"]').trigger('click')
            await flushPromises()

            expect(api.moveAgentQueueEntry).toHaveBeenCalledWith({ ticket_id: 'DEV-11', agent: 'fix', to: 'first' })
            expect(order(wrapper)).toEqual(['DEV-14', 'DEV-11', 'DEV-15', 'DEV-13'])
            expect(row(wrapper, 'DEV-11').text()).toContain('Kept in place')
        } finally {
            wrapper.unmount()
        }
    })

    it('shows a failed move and keeps the list', async () => {
        ;(api.moveAgentQueueEntry as any).mockRejectedValue(new Error("DEV-13's job is starting; it can't be moved"))
        const wrapper = await mountAgentJobs()
        try {
            await row(wrapper, 'DEV-13').get('[data-testid="agent-queue-move-up"]').trigger('click')
            await flushPromises()

            expect(wrapper.get('[data-testid="agent-queue"] [role="alert"]').text()).toContain(
                "Couldn't move DEV-13: DEV-13's job is starting",
            )
            expect(order(wrapper)).toEqual(['DEV-14', 'DEV-15', 'DEV-13', 'DEV-11'])
        } finally {
            wrapper.unmount()
        }
    })
})

describe('AgentJobs runaway work (DEV-1478)', () => {
    const odd: StatusOdd[] = [
        {
            kind: 'profile_loop',
            profile: 'fix',
            count: 12,
            usual: 1.5,
            text: 'fix: 12 runs in the last hour, usually 1.5',
            url: 'http://localhost/agents?agent=fix',
        },
        {
            kind: 'ticket_jobs',
            ticket_id: 'DEV-7',
            count: 6,
            text: 'DEV-7: 6 jobs in 24\u00a0h',
            url: 'http://localhost/agents?ticket=DEV-7',
        },
    ]

    const repeats = (wrapper: ReturnType<typeof mount>) =>
        wrapper.findAll('[data-testid="agent-issue"][data-kind="repeats"]')

    it('lists a looping profile and a runaway ticket in Issues, each opening its jobs in the history', async () => {
        localStorage.clear()
        ;(api.status as any).mockResolvedValue(statusFeed({ odd }))
        const wrapper = await mountAgentJobs()
        try {
            const entries = repeats(wrapper)
            expect(entries.map((entry) => entry.get('.issue__text').text())).toEqual(odd.map((entry) => entry.text))
            expect(entries[0]!.text()).toContain('Repeats')
            expect(wrapper.find('.filter-tabs').exists()).toBe(false)

            ;(api.listAgentJobs as any).mockClear()
            await entries[1]!.get('[data-testid="agent-issue-link"]').trigger('click')
            await flushPromises()
            expect(wrapper.find('.filter-tabs').exists()).toBe(true)
            expect(
                (api.listAgentJobs as any).mock.calls.some(
                    ([query]: [AgentJobListQuery]) => query.ticket_id === 'DEV-7',
                ),
            ).toBe(true)

            ;(api.listAgentJobs as any).mockClear()
            await entries[0]!.get('[data-testid="agent-issue-link"]').trigger('click')
            await flushPromises()
            expect(
                (api.listAgentJobs as any).mock.calls.some(
                    ([query]: [AgentJobListQuery]) => query.agent === 'fix' && !query.ticket_id,
                ),
            ).toBe(true)
        } finally {
            wrapper.unmount()
        }
    })

    // DEV-1485: the 15 s queue poll rereads the status feed, so this machine's gates stay current on an idle page.
    it("rereads the Hosts section's gates with the queue poll while the page is visible", async () => {
        const load = (value: number) => ({
            ...statusFeed(),
            machine: {
                load: { enabled: true, holds: false, value, limit: 8 },
                memory: { enabled: false, holds: false },
                disk: { enabled: false, holds: false },
            },
        })
        const loadText = () =>
            wrapper
                .get('[data-testid="agent-host-gate"][data-gate="load"] [data-testid="agent-host-gate-value"]')
                .text()
        const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible')
        vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
        ;(api.status as any).mockResolvedValue(load(2))
        const wrapper = await mountAgentJobs()
        try {
            expect(loadText()).toBe('2 of 8')

            ;(api.status as any).mockResolvedValue(load(5))
            vi.advanceTimersByTime(15_000)
            await flushPromises()
            expect(loadText()).toBe('5 of 8')

            // A failed poll read keeps the last reading and shows no error; the next tick reads again.
            ;(api.status as any).mockRejectedValueOnce(new Error('GET /api/status failed: 500'))
            vi.advanceTimersByTime(15_000)
            await flushPromises()
            expect(loadText()).toBe('5 of 8')
            expect(wrapper.find('[data-testid="agent-hosts"] [role="alert"]').exists()).toBe(false)

            // A hidden page reads nothing.
            visibility.mockReturnValue('hidden')
            ;(api.status as any).mockClear()
            vi.advanceTimersByTime(15_000)
            await flushPromises()
            expect(api.status).not.toHaveBeenCalled()

            visibility.mockReturnValue('visible')
            ;(api.status as any).mockResolvedValue(load(3))
            vi.advanceTimersByTime(15_000)
            await flushPromises()
            expect(api.status).toHaveBeenCalledTimes(1)
            expect(loadText()).toBe('3 of 8')
        } finally {
            wrapper.unmount()
            vi.useRealTimers()
            visibility.mockRestore()
        }
    })

    // DEV-1486: a failed read drops its issues and says so; the other sections keep their last readings.
    it('drops the entries when a later status read fails, and lists them again after the next', async () => {
        const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible')
        vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
        ;(api.status as any).mockResolvedValue(statusFeed({ odd }))
        const wrapper = await mountAgentJobs()
        try {
            expect(repeats(wrapper)).toHaveLength(2)

            ;(api.status as any).mockRejectedValueOnce(new Error('GET /api/status failed: 500'))
            vi.advanceTimersByTime(15_000)
            await flushPromises()
            expect(repeats(wrapper)).toHaveLength(0)
            expect(wrapper.get('[data-testid="agent-issues"]').text()).not.toContain('No issues')
            expect(wrapper.find('[data-testid="agent-running"] [role="alert"]').exists()).toBe(false)

            vi.advanceTimersByTime(15_000)
            await flushPromises()
            expect(repeats(wrapper)).toHaveLength(2)
        } finally {
            wrapper.unmount()
            vi.useRealTimers()
            visibility.mockRestore()
        }
    })
})

describe('AgentJobs sections (DEV-1613)', () => {
    const FOLDS = ['agent-history', 'agent-hosts', 'agent-waits', 'agent-usage-fold', 'agent-profiles']
    const fold = (wrapper: ReturnType<typeof mount>, testid: string) => wrapper.get(`[data-testid="${testid}"]`)
    const isOpen = (wrapper: ReturnType<typeof mount>, testid: string) =>
        fold(wrapper, testid).get('[data-testid="agent-fold-toggle"]').attributes('aria-expanded') === 'true'
    const toggle = (wrapper: ReturnType<typeof mount>, testid: string) =>
        fold(wrapper, testid).get('[data-testid="agent-fold-toggle"]').trigger('click')
    const failedJob = {
        ticket_id: 'DEV-5',
        profile: 'fix',
        finished_at: '2026-10-08T09:00:00.000Z',
        job_url: 'http://localhost/agents?job=job-failed',
    }

    beforeEach(() => localStorage.clear())

    it('starts with the lower sections collapsed, their counts in the header, and keeps what is opened', async () => {
        let wrapper = await mountAgentJobs()
        try {
            expect(FOLDS.filter((testid) => isOpen(wrapper, testid))).toEqual([])
            expect(fold(wrapper, 'agent-history').get('[data-testid="agent-fold-note"]').text()).toBe('1')
            expect(fold(wrapper, 'agent-hosts').get('[data-testid="agent-fold-note"]').text()).toBe('1')
            await toggle(wrapper, 'agent-hosts')
            wrapper.unmount()

            wrapper = await mountAgentJobs()
            expect(FOLDS.filter((testid) => isOpen(wrapper, testid))).toEqual(['agent-hosts'])
        } finally {
            wrapper.unmount()
        }
    })

    it('leaves the other sections working when one request fails', async () => {
        ;(api.status as any).mockRejectedValue(new Error('status broke'))
        const wrapper = await mountAgentJobs()
        try {
            expect(fold(wrapper, 'agent-running').findAll('[data-job-id]')).toHaveLength(1)
            expect(fold(wrapper, 'agent-running').find('[role="alert"]').exists()).toBe(false)
            expect(fold(wrapper, 'agent-queue').text()).toContain('1 waiting')
            for (const testid of ['agent-issues', 'agent-performance'])
                expect(fold(wrapper, testid).get('[role="alert"]').text()).toContain('status broke')
            expect(fold(wrapper, 'agent-issues').text()).not.toContain('No issues')
            expect(fold(wrapper, 'agent-hosts').text()).not.toMatch(/\d/)

            ;(api.status as any).mockResolvedValue(statusFeed())
            await fold(wrapper, 'agent-issues').get('[data-testid="agent-retry"]').trigger('click')
            await flushPromises()
            expect(fold(wrapper, 'agent-issues').text()).toContain('No issues')
            expect(fold(wrapper, 'agent-performance').find('[role="alert"]').exists()).toBe(false)
        } finally {
            wrapper.unmount()
        }
    })

    it('shows every running job, and the queue in start order with the rest behind Show all', async () => {
        const running = Array.from({ length: 14 }, (_, index) => ({ ...runningJob, id: `job-run-${index}` }))
        const pending = Array.from({ length: 9 }, (_, index) => ({
            ticket_id: `DEV-${20 + index}`,
            agent: 'fix',
            kind: 'fix',
            priority: 'High',
            queued_at: '2026-10-08T09:00:00.000Z',
            attempts: 0,
            pinned: false,
            starting: false,
            waits_for: 'waiting for a free slot',
        }))
        serve(running, {
            queue_stats: { running: 14, queued: 9, max_parallel: 14 },
            queue: { worker_state: 'active', pending, waiting_for_prerequisites: [] },
        })
        const wrapper = await mountAgentJobs()
        const entries = () =>
            wrapper.findAll('[data-testid="agent-queue-entry"]').map((entry) => entry.attributes('data-ticket-id'))
        try {
            expect(wrapper.findAll('[data-testid="agent-running-job"]')).toHaveLength(14)
            expect(entries()).toEqual(['DEV-20', 'DEV-21', 'DEV-22', 'DEV-23'])
            expect(wrapper.find('[data-testid="agent-queue-move-first"]').exists()).toBe(false)
            const all = wrapper.get('[data-testid="agent-queue-toggle"]')
            expect(all.text()).toBe('Show all 9')
            await all.trigger('click')
            expect(entries()).toHaveLength(9)
            expect(wrapper.findAll('[data-testid="agent-queue-move-first"]')).toHaveLength(9)
        } finally {
            wrapper.unmount()
        }
    })

    it('opens a collapsed section from an issue without keeping it open', async () => {
        const load = { enabled: true, holds: true, value: 9, limit: 8, detail: 'load 9 is over 8' }
        ;(api.status as any).mockResolvedValue(statusFeed({}, { load }))
        const wrapper = await mountAgentJobs()
        try {
            const issue = wrapper.get('[data-testid="agent-issue"][data-kind="host"]')
            await issue.get('[data-testid="agent-issue-link"]').trigger('click')
            await flushPromises()
            expect(isOpen(wrapper, 'agent-hosts')).toBe(true)
            expect(document.activeElement).toBe(
                fold(wrapper, 'agent-hosts').get('[data-testid="agent-fold-toggle"]').element,
            )
            expect(localStorage.getItem('lotar.agents.open.hosts')).toBeNull()
        } finally {
            wrapper.unmount()
        }
    })

    it('opens the drawer of a failed job from its issue', async () => {
        ;(api.status as any).mockResolvedValue(
            statusFeed({ jobs_24h: { profiles: {}, runs_by_ticket: {}, failed_jobs: [failedJob] } }),
        )
        const job = { ...completedJob, id: 'job-failed', ticket_id: 'DEV-5', status: 'failed' }
        ;(api.getAgentJob as any).mockResolvedValue({ job })
        ;(api.getAgentJobLogs as any).mockResolvedValue({ job, events: [] })
        const wrapper = await mountAgentJobs()
        try {
            await wrapper.get('[data-kind="failed"] [data-testid="agent-issue-link"]').trigger('click')
            await flushPromises()
            expect(drawer(wrapper).text()).toContain('DEV-5')
        } finally {
            wrapper.unmount()
        }
    })
    it('opens the history for a link to an ended job, whatever was kept, and keeps nothing', async () => {
        localStorage.setItem('lotar.agents.open.history', 'false')
        window.history.replaceState(null, '', `/agents?job=${completedJob.id}`)
        const wrapper = await mountAgentJobs()
        try {
            expect(drawer(wrapper).exists()).toBe(true)
            expect(isOpen(wrapper, 'agent-history')).toBe(true)
            expect(localStorage.getItem('lotar.agents.open.history')).toBe('false')
        } finally {
            wrapper.unmount()
            window.history.replaceState(null, '', '/')
        }
    })
})
