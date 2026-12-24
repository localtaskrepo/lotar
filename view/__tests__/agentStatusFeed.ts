import type { StatusFeed, StatusGate, StatusMachine } from '../api/agentTypes'

const off: StatusGate = { enabled: false, holds: false }

/** An `/api/status` answer with nothing going on, for the Agents page's sections. */
export const statusFeed = (extra: Partial<StatusFeed> = {}, machine: Partial<StatusMachine> = {}): StatusFeed => ({
    version: 5,
    instance: { name: 'lotar', url: 'http://127.0.0.1:8080' },
    generated_at: '2026-12-19T10:00:00Z',
    running: [],
    queue: { count: 0, held: false, entries: [] },
    waiting: [],
    waiting_count: {},
    jobs_24h: { profiles: {}, runs_by_ticket: {}, failed_jobs: [] },
    hosts: [],
    machine: { load: off, memory: off, disk: off, ...machine },
    providers: [],
    questions_24h: {},
    stall: null,
    odd: [],
    ...extra,
})
