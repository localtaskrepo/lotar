import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import type { TaskDTO, TaskListFilter } from '../api/types'

// ---------------------------------------------------------------------------
// Mock the API client
// ---------------------------------------------------------------------------
const mockClient = {
    listTasks: vi.fn(),
    getTask: vi.fn(),
    addTask: vi.fn(),
    updateTask: vi.fn(),
    deleteTask: vi.fn(),
    restoreTask: vi.fn(),
}

vi.mock('../api/client', () => ({
    api: mockClient,
}))

// Mock useSse so we can simulate events and capture reconnect hooks
const mockSseHandlers = new Map<string, (ev: MessageEvent) => void>()
const mockSseClose = vi.fn()
const mockSseOptions: Array<{ onReconnect?: () => void }> = []
vi.mock('../composables/useSse', () => ({
    useSse: vi.fn((_path: string, _params: Record<string, unknown>, opts?: { onReconnect?: () => void }) => {
        mockSseOptions.push(opts ?? {})
        return {
            es: {},
            on(event: string, handler: (e: MessageEvent) => void) {
                mockSseHandlers.set(event, handler)
            },
            off(event: string, _handler: (e: MessageEvent) => void) {
                mockSseHandlers.delete(event)
            },
            close: mockSseClose,
        }
    }),
}))

function fireEvent(kind: string, data: Record<string, unknown> | TaskDTO) {
    const handler = mockSseHandlers.get(kind)
    if (handler) {
        handler(new MessageEvent(kind, { data: JSON.stringify(data) }))
    }
}

function makeTask(id: string, overrides: Partial<TaskDTO> = {}): TaskDTO {
    return {
        id,
        title: `Task ${id}`,
        status: 'Todo',
        priority: 'Medium',
        task_type: 'Task',
        created: '2025-01-01T00:00:00Z',
        modified: '2025-01-01T00:00:00Z',
        tags: [],
        relationships: {},
        comments: [],
        references: [],
        sprints: [],
        releases: [],
        history: [],
        custom_fields: {},
        ...overrides,
    }
}

describe('TaskStore', () => {
    let store: Awaited<ReturnType<typeof freshStore>>

    async function freshStore() {
        const mod = await import('../composables/useTaskStore')
        mod._resetTaskStore()
        return mod._createTestTaskStore(mockClient as any)
    }

    beforeEach(async () => {
        vi.clearAllMocks()
        vi.useFakeTimers()
        mockSseHandlers.clear()
        mockSseClose.mockClear()
        mockSseOptions.length = 0
        store = await freshStore()
    })

    afterEach(() => {
        vi.useRealTimers()
        store.disconnectSse()
    })

    /** A query refreshed once with `tasks` as the server's answer. */
    async function loadedQuery(tasks: TaskDTO[], filter: TaskListFilter = {}) {
        const query = store.getQuery(filter)
        mockClient.listTasks.mockResolvedValueOnce({ total: tasks.length, limit: 1000, offset: 0, tasks })
        await query.refresh()
        return query
    }

    // =========================================================================
    // Query refresh
    // =========================================================================

    describe('query refresh', () => {
        it('loads all pages into the map', async () => {
            const t1 = makeTask('P-1')
            const t2 = makeTask('P-2')
            const t3 = makeTask('P-3')
            mockClient.listTasks
                .mockResolvedValueOnce({ total: 3, limit: 2, offset: 0, tasks: [t1, t2] })
                .mockResolvedValueOnce({ total: 3, limit: 2, offset: 2, tasks: [t3] })

            const query = store.getQuery()
            await query.refresh({ pageSize: 2 })

            expect(query.status.value).toBe('ready')
            expect(query.total.value).toBe(3)
            expect(query.tasks.value.map((t) => t.id).sort()).toEqual(['P-1', 'P-2', 'P-3'])
            expect(query.lastSyncAt.value).toBeGreaterThan(0)
        })

        it('reports its progress while pages arrive, with one change notice per page (DEV-1400)', async () => {
            const page = (offset: number, count: number) =>
                Array.from({ length: count }, (_, index) => makeTask(`P-${offset + index + 1}`))
            let answerSecond: (value: unknown) => void = () => {}
            mockClient.listTasks
                .mockResolvedValueOnce({ total: 5, limit: 3, offset: 0, tasks: page(0, 3) })
                .mockReturnValueOnce(new Promise((resolve) => (answerSecond = resolve)))

            const query = store.getQuery()
            expect(query.progress.value).toBeNull()
            const before = store.version.value
            const refreshing = query.refresh({ pageSize: 3 })
            await vi.waitFor(() => expect(query.progress.value).toEqual({ loaded: 3, total: 5 }))
            expect(store.version.value - before).toBe(1)

            answerSecond({ total: 5, limit: 3, offset: 3, tasks: page(3, 2) })
            await refreshing
            expect(query.progress.value).toBeNull()
            expect(query.tasks.value).toHaveLength(5)
        })

        it('loads only the first rowLimit rows of a capped query and keeps the total (DEV-1355)', async () => {
            const page = (offset: number, count: number) =>
                Array.from({ length: count }, (_, index) => makeTask(`P-${offset + index + 1}`, { status: 'Done' }))
            mockClient.listTasks
                .mockResolvedValueOnce({ total: 5000, limit: 2, offset: 0, tasks: page(0, 2) })
                .mockResolvedValueOnce({ total: 5000, limit: 1, offset: 2, tasks: page(2, 1) })

            const capped = store.getQuery({ status: ['Done'] }, { rowLimit: 3 })
            await capped.refresh({ pageSize: 2 })

            expect(mockClient.listTasks).toHaveBeenCalledTimes(2)
            expect(mockClient.listTasks.mock.calls.map(([filter]) => [filter.offset, filter.limit])).toEqual([
                [0, 2],
                [2, 1],
            ])
            expect(capped.tasks.value.map((t) => t.id)).toEqual(['P-1', 'P-2', 'P-3'])
            expect(capped.total.value).toBe(5000)
            // The uncapped query of the same filter is its own entry.
            expect(store.getQuery({ status: ['Done'] }).key).not.toBe(capped.key)
        })

        it('raises a capped query cap through getQuery with the same filter (DEV-1355)', async () => {
            mockClient.listTasks.mockResolvedValue({ total: 500, limit: 100, offset: 0, tasks: [] })
            const capped = store.getQuery({ status: ['Done'] }, { rowLimit: 100 })
            await capped.refresh()
            expect(mockClient.listTasks).toHaveBeenLastCalledWith(expect.objectContaining({ limit: 100, offset: 0 }))
            const raised = store.getQuery({ status: ['Done'] }, { rowLimit: 200 })
            expect(raised.key).toBe(capped.key)
            await capped.refresh()
            expect(mockClient.listTasks).toHaveBeenLastCalledWith(expect.objectContaining({ limit: 200, offset: 0 }))
        })

        it('loadMore fetches only the next rows of a capped query and appends them (DEV-1355)', async () => {
            const page = (offset: number, count: number) =>
                Array.from({ length: count }, (_, index) => makeTask(`P-${offset + index + 1}`, { status: 'Done' }))
            mockClient.listTasks
                .mockResolvedValueOnce({ total: 5, limit: 2, offset: 0, tasks: page(0, 2) })
                .mockResolvedValueOnce({ total: 5, limit: 2, offset: 2, tasks: page(2, 2) })
                .mockResolvedValueOnce({ total: 5, limit: 4, offset: 0, tasks: page(0, 4) })
            const capped = store.getQuery({ status: ['Done'] }, { rowLimit: 2 })
            await capped.refresh()

            // A second call while the first runs shares it.
            await Promise.all([capped.loadMore(2), capped.loadMore(2)])
            expect(mockClient.listTasks).toHaveBeenCalledTimes(2)
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ status: ['Done'], limit: 2, offset: 2 })
            expect(capped.ids.value).toEqual(['P-1', 'P-2', 'P-3', 'P-4'])
            expect(capped.total.value).toBe(5)

            // Later refreshes keep the raised cap.
            await capped.refresh()
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ status: ['Done'], limit: 4, offset: 0 })
        })

        it('loadMore does nothing for an uncapped or fully loaded query (DEV-1355)', async () => {
            mockClient.listTasks.mockResolvedValue({ total: 1, limit: 1000, offset: 0, tasks: [makeTask('P-1')] })
            const open = store.getQuery({ status: ['Todo'] })
            await open.refresh()
            const capped = store.getQuery({ status: ['Done'] }, { rowLimit: 100 })
            await capped.refresh()
            mockClient.listTasks.mockClear()

            await open.loadMore(100)
            await capped.loadMore(100)
            expect(mockClient.listTasks).not.toHaveBeenCalled()
        })

        it('stops on empty batch', async () => {
            mockClient.listTasks.mockResolvedValueOnce({ total: 0, limit: 1000, offset: 0, tasks: [] })

            const query = store.getQuery()
            await query.refresh()

            expect(query.tasks.value).toEqual([])
            expect(query.status.value).toBe('ready')
            expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
        })

        it('reads an empty page without tasks, as servers before DEV-2138 send it', async () => {
            mockClient.listTasks.mockResolvedValueOnce({ total: 0, limit: 1000, offset: 0 })

            const query = store.getQuery()
            await query.refresh()

            expect(query.tasks.value).toEqual([])
            expect(query.status.value).toBe('ready')
        })

        it('passes filter through to API', async () => {
            mockClient.listTasks.mockResolvedValue({ total: 0, limit: 1000, offset: 0, tasks: [] })
            const filter: TaskListFilter = { project: 'ACME', status: ['Todo'] }

            await store.getQuery(filter).refresh()

            expect(mockClient.listTasks).toHaveBeenCalledWith(
                expect.objectContaining({ project: 'ACME', status: ['Todo'], limit: 1000, offset: 0 }),
            )
        })

        it('replaces the query membership without clearing unrelated entities', async () => {
            store.upsert(makeTask('OLD-1'))

            const query = await loadedQuery([makeTask('FRESH-1')])

            expect(query.tasks.value.map((t) => t.id)).toEqual(['FRESH-1'])
            // DEV-65: entities other queries may still present are retained.
            expect(store._map.value.has('OLD-1')).toBe(true)
            expect(store._map.value.has('FRESH-1')).toBe(true)
        })

        it('sets error status on failure', async () => {
            mockClient.listTasks.mockRejectedValue(new Error('Network down'))

            const query = store.getQuery()
            await query.refresh()

            expect(query.status.value).toBe('error')
            expect(query.error.value).toBe('Network down')
        })
    })

    // =========================================================================
    // Order ledger (DEV-57)
    // =========================================================================

    describe('order ledger', () => {
        it('records the server response order across a multi-page full refresh', async () => {
            const t3 = makeTask('P-3')
            const t1 = makeTask('P-1')
            const t2 = makeTask('P-2')
            mockClient.listTasks
                .mockResolvedValueOnce({ total: 3, limit: 2, offset: 0, tasks: [t3, t1] })
                .mockResolvedValueOnce({ total: 3, limit: 2, offset: 2, tasks: [t2] })

            const query = store.getQuery()
            await query.refresh({ pageSize: 2 })

            // Response order, NOT id or map order.
            expect([...query.ranks.value.entries()]).toEqual([
                ['P-3', 0],
                ['P-1', 1],
                ['P-2', 2],
            ])
        })

        it('keeps a ledger per query', async () => {
            const queryA = await loadedQuery([makeTask('A-1'), makeTask('A-2')], { project: 'A' })
            const queryB = await loadedQuery([makeTask('B-9')], { project: 'B' })

            expect(queryB.ranks.value.has('A-1')).toBe(false)
            expect(queryB.ranks.value.has('A-2')).toBe(false)
            expect(queryB.ranks.value.get('B-9')).toBe(0)
            expect(queryA.ranks.value.get('A-2')).toBe(1)
        })

        it('keeps existing ranks stable when SSE updates or deletes tasks', async () => {
            const query = await loadedQuery([makeTask('P-1'), makeTask('P-2')])

            // An SSE update must not move the task in the authority order.
            const updated = makeTask('P-1', { title: 'renamed' })
            store.upsert(updated)
            expect(query.ranks.value.get('P-1')).toBe(0)
            expect(query.tasks.value.map((t) => t.id)).toEqual(['P-1', 'P-2'])

            // Deleting removes the map entry; remaining ranks stay untouched.
            mockClient.deleteTask.mockResolvedValueOnce({ ok: true } as any)
            await store.remove('P-2')
            expect(query.ranks.value.get('P-2')).toBe(1) // historical rank kept
            expect(query.tasks.value.map((t) => t.id)).toEqual(['P-1'])
        })
    })

    // =========================================================================
    // fetchOne
    // =========================================================================

    describe('fetchOne', () => {
        it('fetches and upserts a single task', async () => {
            const task = makeTask('P-42', { title: 'Fetched' })
            mockClient.getTask.mockResolvedValue(task)

            const result = await store.fetchOne('P-42')

            expect(result).toEqual(task)
            expect(store._map.value.get('P-42')?.title).toBe('Fetched')
        })

        it('replaces an old ID of a moved task with the task under its new ID (DEV-183)', async () => {
            store.upsert(makeTask('DEV-12', { title: 'Before the move' }))
            mockClient.getTask.mockResolvedValue(makeTask('WEB-40', { title: 'Moved', moved_from: ['DEV-12'] }))

            const result = await store.fetchOne('DEV-12')

            expect(result?.id).toBe('WEB-40')
            expect(store._map.value.get('WEB-40')?.title).toBe('Moved')
            expect(store._map.value.has('DEV-12')).toBe(false)
        })

        it('evicts + tombstones the task when the fetch fails with 404', async () => {
            store.upsert(makeTask('P-99'))
            const notFound = new Error('GET /api/tasks/get failed: Not found') as Error & { status?: number }
            notFound.status = 404
            mockClient.getTask.mockRejectedValue(notFound)

            const result = await store.fetchOne('P-99')

            expect(result).toBeNull()
            expect(store._map.value.has('P-99')).toBe(false)
            expect(store.fetchOneError.value).toBeNull()
        })

        it('retains the task and surfaces the error on transient fetch failures (503)', async () => {
            store.upsert(makeTask('P-99'))
            const unavailable = new Error('GET /api/tasks/get failed: Service unavailable') as Error & {
                status?: number
            }
            unavailable.status = 503
            mockClient.getTask.mockRejectedValue(unavailable)

            const result = await store.fetchOne('P-99')

            expect(result).toBeNull()
            expect(store._map.value.has('P-99')).toBe(true)
            expect(store.fetchOneError.value).toContain('Service unavailable')
        })
    })

    // =========================================================================
    // Mutations
    // =========================================================================

    describe('mutations', () => {
        it('add() creates via API and inserts into store', async () => {
            const task = makeTask('NEW-1')
            mockClient.addTask.mockResolvedValue(task)

            const result = await store.add({ title: 'New' })

            expect(result).toEqual(task)
            expect(store._map.value.has('NEW-1')).toBe(true)
        })

        it('update() patches via API and updates store', async () => {
            store.upsert(makeTask('P-1', { title: 'Old' }))
            const updated = makeTask('P-1', { title: 'Updated' })
            mockClient.updateTask.mockResolvedValue(updated)

            const result = await store.update('P-1', { title: 'Updated' })

            expect(result.title).toBe('Updated')
            expect(store._map.value.get('P-1')?.title).toBe('Updated')
        })

        it('remove() soft-deletes via API: entity stays as trash, active view drops it', async () => {
            const query = await loadedQuery([makeTask('P-1')])
            mockClient.deleteTask.mockResolvedValue({ deleted: true, hard: false, warnings: [] })

            const response = await store.remove('P-1')

            expect(response.deleted).toBe(true)
            // DEV-92: soft delete keeps the entity (with tombstone stamp) so the
            // Deleted view can render it; an active query hides it.
            expect(store._map.value.has('P-1')).toBe(true)
            expect(store._map.value.get('P-1')?.deleted_at).toBeTruthy()
            expect(query.tasks.value.map((t) => t.id)).toEqual([])
        })

        it('remove({hard:true}) deletes via API and evicts from store', async () => {
            store.upsert(makeTask('P-1'))
            mockClient.deleteTask.mockResolvedValue({ deleted: true, hard: true, warnings: ['kept blob'] })

            const response = await store.remove('P-1', { hard: true })

            expect(response.warnings).toEqual(['kept blob'])
            expect(store._map.value.has('P-1')).toBe(false)
        })

        it('restore() restores via API and re-activates the entity', async () => {
            const query = await loadedQuery([makeTask('P-1')])
            mockClient.deleteTask.mockResolvedValue({ deleted: true, hard: false, warnings: [] })
            await store.remove('P-1')

            const restored = makeTask('P-1')
            mockClient.restoreTask.mockResolvedValue(restored)
            const result = await store.restore('P-1')

            expect(result.id).toBe('P-1')
            expect(store._map.value.get('P-1')?.deleted_at).toBeUndefined()
            expect(query.tasks.value.map((t) => t.id)).toEqual(['P-1'])
        })

        it('upsert() adds without API call', () => {
            store.upsert(makeTask('LOCAL-1'))
            expect(store._map.value.has('LOCAL-1')).toBe(true)
        })

        it('evict() removes without API call', () => {
            store.upsert(makeTask('P-1'))
            store.evict('P-1')
            expect(store._map.value.has('P-1')).toBe(false)
        })

        it('evict() is a no-op for unknown IDs', () => {
            const v = store.version.value
            store.evict('UNKNOWN')
            expect(store.version.value).toBe(v)
        })
    })

    // =========================================================================
    // Version counter
    // =========================================================================

    describe('version counter', () => {
        it('increments on upsert', () => {
            const v = store.version.value
            store.upsert(makeTask('P-1'))
            expect(store.version.value).toBe(v + 1)
        })

        it('increments on evict', () => {
            store.upsert(makeTask('P-1'))
            const v = store.version.value
            store.evict('P-1')
            expect(store.version.value).toBe(v + 1)
        })

        it('query tasks re-evaluate when version bumps', async () => {
            const query = await loadedQuery([makeTask('P-1')])
            expect(query.tasks.value[0]?.title).toBe('Task P-1')
            store.upsert(makeTask('P-1', { title: 'Renamed', modified: '2025-01-02T00:00:00Z' }))
            await nextTick()
            expect(query.tasks.value[0]?.title).toBe('Renamed')
        })
    })

    // =========================================================================
    // SSE Integration
    // =========================================================================

    describe('SSE events', () => {
        beforeEach(() => {
            store.connectSse()
        })

        afterEach(() => {
            store.disconnectSse()
        })

        it('registers handlers for task events on connect', () => {
            expect(mockSseHandlers.has('task_created')).toBe(true)
            expect(mockSseHandlers.has('task_updated')).toBe(true)
            expect(mockSseHandlers.has('task_deleted')).toBe(true)
        })

        it('task_created with full DTO inserts into store', async () => {
            const task = makeTask('SSE-1', { title: 'Via SSE' })
            fireEvent('task_created', task)
            await nextTick()

            expect(store._map.value.has('SSE-1')).toBe(true)
            expect(store._map.value.get('SSE-1')?.title).toBe('Via SSE')
        })

        it('task_updated with full DTO (API-triggered) upserts without fetch', async () => {
            store.upsert(makeTask('P-1', { title: 'Old' }))
            fireEvent('task_updated', makeTask('P-1', { title: 'New via SSE' }))
            await nextTick()

            expect(store._map.value.get('P-1')?.title).toBe('New via SSE')
            expect(mockClient.getTask).not.toHaveBeenCalled()
        })

        it('task_updated with only ID (fswatcher) fetches single task', async () => {
            const fetched = makeTask('P-1', { title: 'From server' })
            mockClient.getTask.mockResolvedValue(fetched)

            store.upsert(makeTask('P-1', { title: 'Stale' }))
            fireEvent('task_updated', { id: 'P-1' })

            // Debounce: 150ms
            expect(mockClient.getTask).not.toHaveBeenCalled()
            vi.advanceTimersByTime(200)
            await vi.waitFor(() =>
                expect(mockClient.getTask).toHaveBeenCalledWith('P-1', undefined, { includeDeleted: false }),
            )
            expect(store._map.value.get('P-1')?.title).toBe('From server')
        })

        it('a child changing refetches its loaded parent for the progress (DEV-1061)', async () => {
            const parent = makeTask('P-1', { relationships: { children: ['P-2'] } })
            mockClient.getTask.mockResolvedValue(parent)
            store.upsert(parent)
            store.upsert(makeTask('P-3'))

            fireEvent('task_updated', makeTask('P-2', { status: 'Done', relationships: { parent: 'P-1' } }))
            vi.advanceTimersByTime(200)

            await vi.waitFor(() =>
                expect(mockClient.getTask).toHaveBeenCalledWith('P-1', undefined, { includeDeleted: false }),
            )
            expect(mockClient.getTask).toHaveBeenCalledTimes(1)
        })

        it('task_updated debounces rapid fswatcher events for the same ID', async () => {
            mockClient.getTask.mockResolvedValue(makeTask('P-1'))

            fireEvent('task_updated', { id: 'P-1' })
            vi.advanceTimersByTime(50)
            fireEvent('task_updated', { id: 'P-1' })
            vi.advanceTimersByTime(50)
            fireEvent('task_updated', { id: 'P-1' })
            vi.advanceTimersByTime(200)

            await vi.waitFor(() => expect(mockClient.getTask).toHaveBeenCalledTimes(1))
        })

        it('skips the single-task fetch for the watcher echo of a full DTO just applied (DEV-274)', async () => {
            mockClient.getTask.mockResolvedValue(makeTask('P-1', { title: 'Fetched' }))
            fireEvent('task_updated', makeTask('P-1', { title: 'Via API' }))
            fireEvent('task_updated', { id: 'P-1' })
            fireEvent('task_updated', { id: 'P-1' })
            await vi.advanceTimersByTimeAsync(500)
            expect(mockClient.getTask).not.toHaveBeenCalled()
            expect(store._map.value.get('P-1')?.title).toBe('Via API')

            // Other ids, and later id-only events, still fetch.
            fireEvent('task_updated', { id: 'P-2' })
            await vi.advanceTimersByTimeAsync(200)
            expect(mockClient.getTask).toHaveBeenCalledWith('P-2', undefined, { includeDeleted: false })
            await vi.advanceTimersByTimeAsync(2000)
            fireEvent('task_updated', { id: 'P-1' })
            await vi.advanceTimersByTimeAsync(200)
            expect(mockClient.getTask).toHaveBeenCalledWith('P-1', undefined, { includeDeleted: false })
        })

        it('a full DTO cancels a strict fetch queued by an earlier id-only event (DEV-274)', async () => {
            mockClient.getTask.mockResolvedValue(makeTask('P-1', { title: 'Fetched' }))
            fireEvent('task_updated', { id: 'P-1' })
            fireEvent('task_updated', makeTask('P-1', { title: 'Via API' }))
            await vi.advanceTimersByTimeAsync(500)
            expect(mockClient.getTask).not.toHaveBeenCalled()
            expect(store._map.value.get('P-1')?.title).toBe('Via API')
        })

        it('task_deleted optimistically tombstones in-place and reconciles via the trash endpoint', async () => {
            const query = await loadedQuery([makeTask('P-1')])
            fireEvent('task_deleted', { id: 'P-1' })
            await nextTick()

            // DEV-92: metadata-only event (soft AND hard deletes look the same):
            // the row leaves active queries immediately as an in-place tombstone…
            expect(store._map.value.has('P-1')).toBe(true)
            expect(store._map.value.get('P-1')?.deleted_at).toBeTruthy()
            expect(query.tasks.value.map((t) => t.id)).toEqual([])

            // …then the debounced reconciliation fetch asks the trash endpoint.
            vi.advanceTimersByTime(200)
            await vi.waitFor(() =>
                expect(mockClient.getTask).toHaveBeenCalledWith('P-1', undefined, { includeDeleted: true }),
            )
        })

        it('task_deleted reconciliation confirms the server stamp for soft deletes', async () => {
            store.upsert(makeTask('P-1'))
            const serverStamp = '2026-10-05T12:00:00Z'
            mockClient.getTask.mockResolvedValue(makeTask('P-1', { deleted_at: serverStamp }))

            fireEvent('task_deleted', { id: 'P-1' })
            vi.advanceTimersByTime(200)
            await vi.waitFor(() => expect(store._map.value.get('P-1')?.deleted_at).toBe(serverStamp))
        })

        it('task_deleted reconciliation evicts when the trash endpoint also 404s (hard delete)', async () => {
            store.upsert(makeTask('P-1'))
            const notFound = new Error('GET /api/tasks/get failed: Not found') as Error & { status?: number }
            notFound.status = 404
            mockClient.getTask.mockRejectedValue(notFound)

            fireEvent('task_deleted', { id: 'P-1' })
            vi.advanceTimersByTime(200)
            await vi.waitFor(() => expect(store._map.value.has('P-1')).toBe(false))
        })

        it('task_deleted replaces the pending strict fetch with a trash reconciliation', async () => {
            mockClient.getTask.mockResolvedValue(makeTask('P-1', { deleted_at: '2026-10-05T12:00:00Z' }))

            fireEvent('task_updated', { id: 'P-1' })
            vi.advanceTimersByTime(50)
            fireEvent('task_deleted', { id: 'P-1' })
            vi.advanceTimersByTime(200)

            await vi.waitFor(() => {
                // Exactly one fetch, and it is the trash-aware reconciliation.
                expect(mockClient.getTask).toHaveBeenCalledTimes(1)
                expect(mockClient.getTask).toHaveBeenCalledWith('P-1', undefined, { includeDeleted: true })
            })
            await vi.waitFor(() => expect(store._map.value.get('P-1')?.deleted_at).toBeTruthy())
        })

        it('task_updated full DTO carrying deleted_at marks the entity deleted (fs soft edit)', async () => {
            const query = await loadedQuery([makeTask('P-1')])
            fireEvent('task_updated', makeTask('P-1', { deleted_at: '2026-10-05T13:00:00Z' }))
            await nextTick()

            expect(store._map.value.get('P-1')?.deleted_at).toBe('2026-10-05T13:00:00Z')
            expect(query.tasks.value.map((t) => t.id)).toEqual([])
        })

        it('disconnectSse cleans up handlers and closes connection', () => {
            store.disconnectSse()

            expect(mockSseClose).toHaveBeenCalled()
            expect(store.sseConnected.value).toBe(false)
            expect(mockSseHandlers.size).toBe(0)
        })

        it('registers handler for task_error events on connect', () => {
            expect(mockSseHandlers.has('task_error')).toBe(true)
        })

        it('task_error invokes registered onTaskError callbacks', () => {
            const spy = vi.fn()
            store.onTaskError(spy)

            fireEvent('task_error', { id: 'P-1', message: 'bad yaml' })

            expect(spy).toHaveBeenCalledWith({ id: 'P-1', message: 'bad yaml' })
        })

        it('onTaskError unsubscribe stops further callbacks', () => {
            const spy = vi.fn()
            const unsub = store.onTaskError(spy)

            fireEvent('task_error', { id: 'P-1', message: 'first' })
            expect(spy).toHaveBeenCalledTimes(1)

            unsub()
            fireEvent('task_error', { id: 'P-2', message: 'second' })
            expect(spy).toHaveBeenCalledTimes(1)
        })

        it('task_error supports multiple listeners', () => {
            const spy1 = vi.fn()
            const spy2 = vi.fn()
            store.onTaskError(spy1)
            store.onTaskError(spy2)

            fireEvent('task_error', { id: 'X-1', message: 'oops' })

            expect(spy1).toHaveBeenCalledWith({ id: 'X-1', message: 'oops' })
            expect(spy2).toHaveBeenCalledWith({ id: 'X-1', message: 'oops' })
        })

        it('task_error ignores malformed payloads', () => {
            const spy = vi.fn()
            store.onTaskError(spy)

            // Missing message field
            fireEvent('task_error', { id: 'P-1' })
            expect(spy).not.toHaveBeenCalled()

            // Missing id field
            fireEvent('task_error', { message: 'oops' })
            expect(spy).not.toHaveBeenCalled()
        })
    })

    // =========================================================================
    // DEV-65: entity/query separation and race guards
    // =========================================================================

    function deferred<T>() {
        let resolve!: (value: T) => void
        let reject!: (reason?: unknown) => void
        const promise = new Promise<T>((res, rej) => {
            resolve = res
            reject = rej
        })
        return { promise, resolve, reject }
    }

    function listResponse(tasks: TaskDTO[], total = tasks.length) {
        return { total, limit: 1000, offset: 0, tasks }
    }
    type TaskListResponseLike = ReturnType<typeof listResponse> & { positions?: Record<string, number> }

    describe('DEV-65 entity/query separation', () => {
        beforeEach(() => {
            store.connectSse()
        })

        afterEach(() => {
            store.disconnectSse()
        })

        it('a refresh replaces only its own query; other queries and entities survive', async () => {
            // FRESH query result (e.g. the row an SSE create made visible)
            const fresh = await loadedQuery([makeTask('FRESH-1')], { project: 'FRESH' })

            // A BASE-scoped refresh completing afterwards must not evict the
            // FRESH entity or membership (the original smoke race).
            const base = await loadedQuery([makeTask('BASE-1')], { project: 'BASE' })

            expect(fresh.tasks.value.map((t) => t.id)).toEqual(['FRESH-1'])
            expect(store._map.value.has('FRESH-1')).toBe(true)
            expect(base.tasks.value.map((t) => t.id)).toEqual(['BASE-1'])
        })

        it('an SSE-inserted foreign entity never joins query membership or inflates counts', async () => {
            const query = await loadedQuery([makeTask('A-1')], { project: 'A' })

            fireEvent('task_created', makeTask('FOREIGN-1'))

            expect(store._map.value.has('FOREIGN-1')).toBe(true)
            expect(query.tasks.value.map((t) => t.id)).toEqual(['A-1'])
            expect(query.total.value).toBe(1)
        })

        it('fetchOne/upsert/add never add query membership', async () => {
            const query = await loadedQuery([makeTask('A-1')])

            mockClient.getTask.mockResolvedValueOnce(makeTask('Z-9'))
            await store.fetchOne('Z-9')
            store.upsert(makeTask('PANEL-1'))
            mockClient.addTask.mockResolvedValueOnce(makeTask('ADDED-1'))
            await store.add({ title: 'x' })

            expect(store._map.value.has('Z-9')).toBe(true)
            expect(store._map.value.has('PANEL-1')).toBe(true)
            expect(store._map.value.has('ADDED-1')).toBe(true)
            expect(query.tasks.value.map((t) => t.id)).toEqual(['A-1'])
        })

        it('a slow older query publishes only to its own entry (late success)', async () => {
            const queryA = store.getQuery({ project: 'A' })
            const queryB = store.getQuery({ project: 'B' })
            const slowA = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => slowA.promise)
            const pendingA = queryA.refresh()

            mockClient.listTasks.mockResolvedValueOnce(listResponse([makeTask('B-1')]))
            await queryB.refresh()
            expect(queryB.tasks.value.map((t) => t.id)).toEqual(['B-1'])
            expect(queryB.status.value).toBe('ready')

            slowA.resolve(listResponse([makeTask('A-1')]))
            await pendingA

            expect(queryB.tasks.value.map((t) => t.id)).toEqual(['B-1'])
            expect(queryB.status.value).toBe('ready')
            expect(queryB.error.value).toBeNull()
            expect(queryA.tasks.value.map((t) => t.id)).toEqual(['A-1'])
        })

        it('a slow older query failure cannot publish an error over a newer ready query', async () => {
            const queryA = store.getQuery({ project: 'A' })
            const queryB = store.getQuery({ project: 'B' })
            const slowA = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => slowA.promise)
            const pendingA = queryA.refresh()

            mockClient.listTasks.mockResolvedValueOnce(listResponse([makeTask('B-1')]))
            await queryB.refresh()

            slowA.reject(new Error('A failed late'))
            await pendingA

            expect(queryA.status.value).toBe('error')
            expect(queryB.status.value).toBe('ready')
            expect(queryB.error.value).toBeNull()
            expect(queryB.tasks.value.map((t) => t.id)).toEqual(['B-1'])
        })

        it('a stale same-key refresh cannot overwrite a newer refresh (success and error)', async () => {
            const query = store.getQuery()
            const first = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => first.promise)
            const pendingFirst = query.refresh()

            const second = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => second.promise)
            const pendingSecond = query.refresh()

            second.resolve(listResponse([makeTask('NEW-1')]))
            await pendingSecond
            expect(query.tasks.value.map((t) => t.id)).toEqual(['NEW-1'])

            first.resolve(listResponse([makeTask('OLD-1')]))
            await pendingFirst
            expect(query.tasks.value.map((t) => t.id)).toEqual(['NEW-1'])

            const third = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => third.promise)
            const pendingThird = query.refresh()
            const fourth = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => fourth.promise)
            const pendingFourth = query.refresh()
            fourth.resolve(listResponse([makeTask('FINAL-1')]))
            await pendingFourth
            third.reject(new Error('stale failure'))
            await pendingThird

            expect(query.status.value).toBe('ready')
            expect(query.error.value).toBeNull()
            expect(query.tasks.value.map((t) => t.id)).toEqual(['FINAL-1'])
        })

        it('a failed query shows no rows and surfaces its error until a retry succeeds', async () => {
            await loadedQuery([makeTask('A-1')], { project: 'A' })

            const queryB = store.getQuery({ project: 'B' })
            mockClient.listTasks.mockRejectedValueOnce(new Error('B exploded'))
            await queryB.refresh()

            expect(queryB.tasks.value).toEqual([])
            expect(queryB.status.value).toBe('error')
            expect(queryB.error.value).toBe('B exploded')

            // Retry succeeds and replaces membership.
            mockClient.listTasks.mockResolvedValueOnce(listResponse([makeTask('B-1')]))
            await queryB.refresh()
            expect(queryB.tasks.value.map((t) => t.id)).toEqual(['B-1'])
            expect(queryB.status.value).toBe('ready')
        })

        it('a stale refresh response cannot overwrite a newer SSE entity', async () => {
            const query = await loadedQuery([makeTask('T-1', { title: 'original', modified: '2025-01-01T00:00:00Z' })])

            const response = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => response.promise)
            const pending = query.refresh()
            // A newer SSE DTO lands while the response is in flight.
            fireEvent('task_updated', makeTask('T-1', { title: 'SSE newer', modified: '2025-01-02T00:00:00Z' }))

            response.resolve(
                listResponse([makeTask('T-1', { title: 'server older', modified: '2025-01-01T00:00:00Z' })]),
            )
            await pending
            expect(store._map.value.get('T-1')?.title).toBe('SSE newer')
        })

        it('a stale fetchOne response cannot overwrite a newer SSE entity', async () => {
            store.upsert(makeTask('T-2', { title: 'old', modified: '2025-01-01T00:00:00Z' }))
            const response = deferred<TaskDTO>()
            mockClient.getTask.mockImplementationOnce(() => response.promise)
            const pending = store.fetchOne('T-2')
            fireEvent('task_updated', makeTask('T-2', { title: 'SSE newer', modified: '2025-01-02T00:00:00Z' }))

            response.resolve(makeTask('T-2', { title: 'server older', modified: '2025-01-01T00:00:00Z' }))
            await pending
            expect(store._map.value.get('T-2')?.title).toBe('SSE newer')
        })

        it('a task deleted during an in-flight refresh is not resurrected by the stale response', async () => {
            const query = store.getQuery({ project: 'A' })
            const response = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => response.promise)
            const pending = query.refresh()

            fireEvent('task_deleted', { id: 'T-1' })

            response.resolve(listResponse([makeTask('T-1')]))
            await pending
            // DEV-92: soft-delete semantics — the entity stays as a trash stub
            // (deletion guard rejected the stale active DTO) and renders nowhere.
            expect(store._map.value.get('T-1')?.deleted_at).toBeTruthy()
            expect(query.tasks.value).toEqual([])
        })

        it('a task deleted during an in-flight fetchOne is not resurrected', async () => {
            const response = deferred<TaskDTO>()
            mockClient.getTask.mockImplementationOnce(() => response.promise)
            const pending = store.fetchOne('T-3')

            fireEvent('task_deleted', { id: 'T-3' })

            response.resolve(makeTask('T-3'))
            await pending
            expect(store._map.value.get('T-3')?.deleted_at).toBeTruthy()
        })

        it('retained queries converge membership via a per-task request after SSE moves, preserving server order', async () => {
            const query = store.getQuery({ status: ['Todo'] })
            query.retain()
            mockClient.listTasks.mockResolvedValueOnce(listResponse([makeTask('T-2'), makeTask('T-1')]))
            await query.refresh()
            expect(query.tasks.value.map((t) => t.id)).toEqual(['T-2', 'T-1'])
            expect([...query.ranks.value.entries()]).toEqual([
                ['T-2', 0],
                ['T-1', 1],
            ])

            // An existing task moves out of the filter; a new matching task appears.
            fireEvent('task_updated', makeTask('T-1', { status: 'Done' }))
            fireEvent('task_created', makeTask('T-3'))

            // DEV-692: one `ids=` request for both changed tasks; T-1 is not answered.
            mockClient.listTasks.mockResolvedValueOnce({
                ...listResponse([makeTask('T-3')], 2),
                positions: { 'T-3': 0 },
            })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => {
                expect(query.tasks.value.map((t) => t.id)).toEqual(['T-3', 'T-2'])
            })
            expect(mockClient.listTasks).toHaveBeenCalledTimes(2)
            expect(query.total.value).toBe(2)
            expect([...query.ranks.value.entries()]).toEqual([
                ['T-3', 0],
                ['T-2', 1],
            ])
            // The moved-out entity is retained for other consumers but is no member.
            expect(store._map.value.has('T-1')).toBe(true)
            expect(query.ids.value).not.toContain('T-1')
            // The per-task request carried the query filter verbatim, without paging.
            const [lastFilter] = mockClient.listTasks.mock.lastCall as [TaskListFilter]
            expect(lastFilter).toEqual({ status: ['Todo'], ids: 'T-1,T-3' })
            query.release()
        })

        it('a windowed query loads only its rows in one request, keyed apart from the full query (DEV-1363)', async () => {
            const full = store.getQuery({ project: 'W' })
            const page = store.getQuery({ project: 'W' }, { window: { offset: 50, limit: 25 } })
            expect(page.key).not.toBe(full.key)
            expect(store.getQuery({ project: 'W' }, { window: { offset: 75, limit: 25 } }).key).not.toBe(page.key)

            mockClient.listTasks.mockResolvedValueOnce({ total: 120, limit: 25, offset: 50, tasks: [makeTask('W-51')] })
            await page.refresh()

            expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
            expect(mockClient.listTasks).toHaveBeenCalledWith({ project: 'W', limit: 25, offset: 50 })
            expect(page.tasks.value.map((t) => t.id)).toEqual(['W-51'])
            expect(page.total.value).toBe(120)
            expect(full.hasSnapshot.value).toBe(false)
        })

        describe('a retained window places SSE changes by `ids=` (DEV-1363)', () => {
            const ids = (page: { tasks: { value: TaskDTO[] } }) => page.tasks.value.map((t) => t.id)
            async function loadWindow(rows: string[], total: number) {
                const page = store.getQuery({ status: ['Todo'] }, { window: { offset: 2, limit: 3 } })
                page.retain()
                mockClient.listTasks.mockResolvedValueOnce(
                    listResponse(
                        rows.map((id) => makeTask(id)),
                        total,
                    ),
                )
                await page.refresh()
                mockClient.listTasks.mockClear()
                return page
            }

            it('a changed row in place asks only for it and the first unchanged row', async () => {
                const page = await loadWindow(['T-3', 'T-4', 'T-5'], 10)
                fireEvent('task_updated', makeTask('T-3', { title: 'renamed' }))
                mockClient.listTasks.mockResolvedValueOnce({
                    ...listResponse([makeTask('T-3', { title: 'renamed' }), makeTask('T-4')], 10),
                    positions: { 'T-3': 2, 'T-4': 3 },
                })
                await vi.advanceTimersByTimeAsync(300)
                await vi.waitFor(() => expect(page.tasks.value[0]?.title).toBe('renamed'))
                expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
                expect(mockClient.listTasks).toHaveBeenCalledWith({ status: ['Todo'], ids: 'T-3,T-4' })
                expect(ids(page)).toEqual(['T-3', 'T-4', 'T-5'])
                page.release()
            })

            it('a row that moves within the page is placed without a reload', async () => {
                const page = await loadWindow(['T-3', 'T-4', 'T-5'], 10)
                fireEvent('task_updated', makeTask('T-3', { title: 'later' }))
                mockClient.listTasks.mockResolvedValueOnce({
                    ...listResponse([makeTask('T-3', { title: 'later' }), makeTask('T-4')], 10),
                    positions: { 'T-3': 4, 'T-4': 2 },
                })
                await vi.advanceTimersByTimeAsync(300)
                await vi.waitFor(() => expect(ids(page)).toEqual(['T-4', 'T-5', 'T-3']))
                expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
                page.release()
            })

            it('a row that leaves the filter reloads the page after a second miss: the next task was never loaded', async () => {
                const page = await loadWindow(['T-3', 'T-4', 'T-5'], 10)
                fireEvent('task_updated', makeTask('T-4', { status: 'Done' }))
                const miss = { ...listResponse([makeTask('T-3')], 9), positions: { 'T-3': 2 } }
                mockClient.listTasks.mockResolvedValueOnce(miss).mockResolvedValueOnce(miss)
                mockClient.listTasks.mockResolvedValueOnce(
                    listResponse(
                        ['T-3', 'T-5', 'T-6'].map((id) => makeTask(id)),
                        9,
                    ),
                )
                await vi.advanceTimersByTimeAsync(300)
                await vi.advanceTimersByTimeAsync(1500)
                await vi.advanceTimersByTimeAsync(1500)
                await vi.waitFor(() => expect(ids(page)).toEqual(['T-3', 'T-5', 'T-6']))
                expect(mockClient.listTasks).toHaveBeenCalledTimes(3)
                expect(mockClient.listTasks).toHaveBeenNthCalledWith(1, { status: ['Todo'], ids: 'T-4,T-3' })
                expect(mockClient.listTasks).toHaveBeenNthCalledWith(2, { status: ['Todo'], ids: 'T-4,T-3' })
                expect(mockClient.listTasks).toHaveBeenLastCalledWith({ status: ['Todo'], limit: 3, offset: 2 })
                expect(page.total.value).toBe(9)
                page.release()
            })

            it('a gap a later change fills is placed by the next `ids=`, without a reload', async () => {
                const page = await loadWindow(['T-3', 'T-4', 'T-5'], 10)
                // T-6 was written before the server answered, its event comes after.
                fireEvent('task_updated', makeTask('T-4', { title: 'first' }))
                mockClient.listTasks.mockResolvedValueOnce({
                    ...listResponse([makeTask('T-4', { title: 'first' }), makeTask('T-3')], 10),
                    positions: { 'T-4': 0, 'T-3': 3 },
                })
                await vi.advanceTimersByTimeAsync(300)
                fireEvent('task_updated', makeTask('T-6', { title: 'second' }))
                mockClient.listTasks.mockResolvedValueOnce({
                    ...listResponse([makeTask('T-6', { title: 'second' }), makeTask('T-4', { title: 'first' })], 10),
                    positions: { 'T-6': 2, 'T-4': 0, 'T-3': 3 },
                })
                await vi.advanceTimersByTimeAsync(1500)
                await vi.waitFor(() => expect(ids(page)).toEqual(['T-6', 'T-3', 'T-5']))
                expect(mockClient.listTasks).toHaveBeenCalledTimes(2)
                expect(mockClient.listTasks).toHaveBeenLastCalledWith({ status: ['Todo'], ids: 'T-4,T-6,T-3' })
                page.release()
            })

            it('a burst whose events trail its writes keeps asking for the new tasks, without a reload (DEV-1548)', async () => {
                const page = await loadWindow(['T-3', 'T-4', 'T-5'], 10)
                const answer = (positions: Record<string, number>) => ({
                    ...listResponse(
                        Object.keys(positions).map((id) => makeTask(id)),
                        10,
                    ),
                    positions,
                })
                // Each answer already counts the next written task, whose event comes after it.
                mockClient.listTasks
                    .mockResolvedValueOnce(answer({ 'T-4': 1, 'T-3': 3 }))
                    .mockResolvedValueOnce(answer({ 'T-6': 1, 'T-4': 2, 'T-3': 4 }))
                    .mockResolvedValueOnce(answer({ 'T-7': 0, 'T-6': 1, 'T-4': 2, 'T-3': 3 }))
                for (const id of ['T-4', 'T-6', 'T-7']) {
                    fireEvent('task_updated', makeTask(id, { title: 'changed' }))
                    await vi.advanceTimersByTimeAsync(1100)
                }
                await vi.waitFor(() => expect(ids(page)).toEqual(['T-4', 'T-3', 'T-5']))
                expect(mockClient.listTasks).toHaveBeenCalledTimes(3)
                expect(mockClient.listTasks).toHaveBeenLastCalledWith({ status: ['Todo'], ids: 'T-4,T-6,T-7,T-3' })
                page.release()
            })

            it('a task that enters before the page reloads it', async () => {
                const page = await loadWindow(['T-3', 'T-4', 'T-5'], 10)
                fireEvent('task_updated', makeTask('T-0', { status: 'Todo' }))
                const miss = {
                    ...listResponse([makeTask('T-0'), makeTask('T-3')], 11),
                    positions: { 'T-0': 0, 'T-3': 3 },
                }
                mockClient.listTasks.mockResolvedValueOnce(miss).mockResolvedValueOnce(miss)
                mockClient.listTasks.mockResolvedValueOnce(
                    listResponse(
                        ['T-2', 'T-3', 'T-4'].map((id) => makeTask(id)),
                        11,
                    ),
                )
                await vi.advanceTimersByTimeAsync(300)
                await vi.advanceTimersByTimeAsync(1500)
                await vi.advanceTimersByTimeAsync(1500)
                await vi.waitFor(() => expect(ids(page)).toEqual(['T-2', 'T-3', 'T-4']))
                expect(mockClient.listTasks).toHaveBeenCalledTimes(3)
                page.release()
            })
        })

        it('released queries are not refreshed by SSE events', async () => {
            const query = store.getQuery({ project: 'LIVE' })
            mockClient.listTasks.mockResolvedValueOnce(listResponse([makeTask('L-1')]))
            await query.refresh()
            query.retain()
            query.release()

            fireEvent('task_created', makeTask('L-2'))
            await vi.advanceTimersByTimeAsync(300)
            expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
        })
        it('local mutations (upsert/add/evict) invalidate retained queries without SSE', async () => {
            const query = store.getQuery({ project: 'LOCAL' })
            query.retain()
            mockClient.listTasks.mockResolvedValue(listResponse([]))
            await query.refresh()
            expect(mockClient.listTasks).toHaveBeenCalledTimes(1)

            store.upsert(makeTask('P-1'))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(2))

            mockClient.addTask.mockResolvedValueOnce(makeTask('P-2'))
            await store.add({ title: 'x' })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(3))

            store.evict('P-1')
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(4))
            query.release()
        })

        it('lets an in-flight refresh publish, then asks once by ID for the tasks that changed during it (DEV-274, DEV-1365)', async () => {
            const query = store.getQuery({ project: 'A' })
            query.retain()
            mockClient.listTasks.mockResolvedValueOnce(listResponse([makeTask('A-1')]))
            await query.refresh()
            expect(query.tasks.value.map((t) => t.id)).toEqual(['A-1'])

            const inFlight = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => inFlight.promise)
            const pending = query.refresh()

            // A burst of events while the refresh runs: none of them may
            // discard it, and together they owe exactly one `ids=` request.
            fireEvent('task_updated', makeTask('A-1', { title: 'moved' }))
            await vi.advanceTimersByTimeAsync(100)
            fireEvent('task_created', makeTask('A-2'))
            await vi.advanceTimersByTimeAsync(300)
            fireEvent('task_updated', { id: 'A-2' })
            expect(mockClient.listTasks).toHaveBeenCalledTimes(2)
            expect(query.status.value).toBe('loading')

            inFlight.resolve(listResponse([makeTask('IN-FLIGHT-1')]))
            await pending
            expect(query.ids.value).toEqual(['IN-FLIGHT-1'])
            expect(query.status.value).toBe('ready')

            mockClient.listTasks.mockResolvedValue({ ...listResponse([makeTask('A-2')], 2), positions: { 'A-2': 1 } })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(query.tasks.value.map((t) => t.id)).toEqual(['IN-FLIGHT-1', 'A-2']))
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ project: 'A', ids: 'A-1,A-2' })
            expect(query.status.value).toBe('ready')
            await vi.advanceTimersByTimeAsync(1000)
            expect(mockClient.listTasks).toHaveBeenCalledTimes(3)
            query.release()
        })

        it('keeps publishing when events arrive faster than a refresh completes (DEV-274, DEV-1365)', async () => {
            const query = store.getQuery({ project: 'BUSY' })
            query.retain()
            const full = deferred<{ total: number; tasks: TaskDTO[] }>()
            const idsRequests: string[] = []
            mockClient.listTasks.mockImplementation((filter: TaskListFilter) => {
                if (!filter.ids) return full.promise
                idsRequests.push(filter.ids)
                return Promise.resolve({ ...listResponse([makeTask('B-1')], 2), positions: { 'B-1': 0 } })
            })
            void query.refresh()

            // The full load takes 1s; an event lands every 100ms for 5s.
            for (let tick = 1; tick <= 50; tick += 1) {
                fireEvent('task_updated', makeTask('B-1', { title: `edit ${tick}` }))
                await vi.advanceTimersByTimeAsync(100)
                if (tick === 10) {
                    full.resolve(listResponse([makeTask('B-10')]))
                    await vi.advanceTimersByTimeAsync(0)
                    expect(query.ids.value).toEqual(['B-10'])
                }
            }
            // One full load; after it, at most one `ids=` request a second.
            const fullLoads = mockClient.listTasks.mock.calls.filter(([filter]) => !(filter as TaskListFilter).ids)
            expect(fullLoads.length).toBe(1)
            expect(idsRequests.length).toBeGreaterThanOrEqual(3)
            expect(idsRequests.length).toBeLessThanOrEqual(5)
            expect(new Set(idsRequests)).toEqual(new Set(['B-1']))
            expect(query.ids.value).toEqual(['B-1', 'B-10'])
            query.release()
        })

        it('releasing the last owner stops pending and in-flight refreshes', async () => {
            const query = store.getQuery({ project: 'SOLO' })
            query.retain()
            mockClient.listTasks.mockResolvedValueOnce(listResponse([makeTask('S-1')]))
            await query.refresh()

            const inFlight = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => inFlight.promise)
            const pending = query.refresh()
            query.release()

            inFlight.resolve(listResponse([makeTask('S-2')]))
            await pending
            expect(query.ids.value).toEqual(['S-1'])
            await vi.advanceTimersByTimeAsync(300)
            expect(mockClient.listTasks).toHaveBeenCalledTimes(2)
        })

        it('an SSE reconnect refreshes retained queries to cover the missed gap', async () => {
            const query = store.getQuery({ project: 'GAP' })
            query.retain()
            mockClient.listTasks.mockResolvedValue(listResponse([]))
            await query.refresh()
            const callsBefore = mockClient.listTasks.mock.calls.length

            const opts = mockSseOptions[mockSseOptions.length - 1]
            expect(typeof opts?.onReconnect).toBe('function')
            opts!.onReconnect!()
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => {
                expect(mockClient.listTasks.mock.calls.length).toBeGreaterThan(callsBefore)
            })
            query.release()
        })
    })

    // =========================================================================
    // DEV-692: list rows and per-task refresh
    // =========================================================================

    describe('DEV-692 list rows and per-task refresh', () => {
        function row(id: string, overrides: Partial<TaskDTO> = {}): TaskDTO {
            const { comments: _c, history: _h, description: _d, ...rest } = makeTask(id, overrides)
            return { ...rest, comment_count: 0, history_count: 0, ...overrides }
        }

        async function retainedQuery(filter: TaskListFilter, ids: string[]) {
            const query = store.getQuery(filter)
            query.retain()
            mockClient.listTasks.mockResolvedValueOnce(listResponse(ids.map((id) => row(id))))
            await query.refresh()
            mockClient.listTasks.mockClear()
            return query
        }

        beforeEach(() => {
            store.connectSse()
        })

        it("a row of the same version keeps the full task's description, comments and history", async () => {
            const comments = [{ date: '2025-01-02T00:00:00Z', text: 'hi' }]
            const history = [{ at: '2025-01-02T00:00:00Z', changes: [] }]
            store.upsert(makeTask('K-1', { description: 'long', comments, history }))
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('K-1', { title: 'Same version' })]))
            await store.getQuery({ project: 'K' }).refresh()
            const entity = store._map.value.get('K-1')!
            expect(entity.title).toBe('Same version')
            expect(entity.description).toBe('long')
            expect(entity.comments).toEqual(comments)
            expect(entity.history).toEqual(history)
        })

        it("a newer row does not keep the older task's details", async () => {
            store.upsert(makeTask('K-2', { description: 'old', comments: [{ date: 'x', text: 'old' }] }))
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('K-2', { modified: '2025-02-01T00:00:00Z' })]))
            await store.getQuery({ project: 'K' }).refresh()
            const entity = store._map.value.get('K-2')!
            expect(entity.modified).toBe('2025-02-01T00:00:00Z')
            expect(entity.description).toBeUndefined()
            expect(entity.comments).toBeUndefined()
        })

        it('a capped query that left rows out reloads its rows on a change, not by ids (DEV-1355)', async () => {
            const done = store.getQuery({ status: ['Done'] }, { rowLimit: 2 })
            done.retain()
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('D-1'), row('D-2')], 40))
            await done.refresh()
            mockClient.listTasks.mockClear()
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('D-9'), row('D-1')], 41))
            fireEvent('task_updated', makeTask('D-9', { status: 'Done', modified: '2025-03-01T00:00:00Z' }))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(done.ids.value).toEqual(['D-9', 'D-1']))
            expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
            expect(mockClient.listTasks).toHaveBeenCalledWith({ status: ['Done'], limit: 2, offset: 0 })
            expect(done.total.value).toBe(41)
        })

        it('a capped query at its cap keeps its first rowLimit rows when ids add one (DEV-1355)', async () => {
            const done = store.getQuery({ status: ['Done'] }, { rowLimit: 2 })
            done.retain()
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('D-1'), row('D-2')], 2))
            await done.refresh()
            mockClient.listTasks.mockClear()
            mockClient.listTasks.mockResolvedValueOnce({ ...listResponse([row('D-9')], 3), positions: { 'D-9': 0 } })
            fireEvent('task_updated', makeTask('D-9', { status: 'Done', modified: '2025-03-01T00:00:00Z' }))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(done.ids.value).toEqual(['D-9', 'D-1']))
            expect(mockClient.listTasks).toHaveBeenCalledWith(expect.objectContaining({ ids: 'D-9' }))
            expect(done.total.value).toBe(3)

            // A row is left out now: the next change reloads the capped rows.
            mockClient.listTasks.mockClear()
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('D-9'), row('D-1')], 3))
            fireEvent('task_updated', makeTask('D-1', { status: 'Done', modified: '2025-03-02T00:00:00Z' }))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(1))
            expect(mockClient.listTasks).toHaveBeenCalledWith({ status: ['Done'], limit: 2, offset: 0 })
        })

        it('an SSE burst asks each mounted list for just the changed tasks, one request per list', async () => {
            const todo = await retainedQuery({ status: ['Todo'] }, ['A-1', 'A-2', 'A-3'])
            const mine = await retainedQuery({ assignee: '@me' }, ['A-2'])
            mockClient.listTasks.mockImplementation((filter: TaskListFilter) =>
                Promise.resolve(
                    filter.status
                        ? { ...listResponse([row('A-3'), row('A-4')], 4), positions: { 'A-3': 0, 'A-4': 2 } }
                        : { ...listResponse([], 0), positions: {} },
                ),
            )
            fireEvent('task_updated', makeTask('A-3', { modified: '2025-03-01T00:00:00Z' }))
            fireEvent('task_created', makeTask('A-4'))
            fireEvent('task_updated', makeTask('A-2', { status: 'Done', modified: '2025-03-01T00:00:00Z' }))
            fireEvent('task_updated', makeTask('A-3', { modified: '2025-03-02T00:00:00Z' }))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mine.ids.value).toEqual([]))
            expect(mockClient.listTasks).toHaveBeenCalledTimes(2)
            expect(mockClient.listTasks).toHaveBeenCalledWith({ status: ['Todo'], ids: 'A-3,A-4,A-2' })
            expect(mockClient.listTasks).toHaveBeenCalledWith({ assignee: '@me', ids: 'A-3,A-4,A-2' })
            expect(mockClient.getTask).not.toHaveBeenCalled()
            // A-3 moved to the top, A-4 joined at its position, A-2 left.
            expect(todo.ids.value).toEqual(['A-3', 'A-1', 'A-4'])
            expect([...todo.ranks.value.entries()]).toEqual([
                ['A-3', 0],
                ['A-1', 1],
                ['A-4', 2],
            ])
            expect(todo.total.value).toBe(4)
            // The SSE DTO stays the entity: the older row did not replace it.
            expect(store._map.value.get('A-3')?.modified).toBe('2025-03-02T00:00:00Z')
            expect(store._map.value.get('A-3')?.comments).toEqual([])
            todo.release()
            mine.release()
        })

        it('DEV-1292: agent job and queue events refresh only the lists filtered by agent state', async () => {
            // Registers after the store connected, as with a slow server.
            const { registerAgentsFeature } = await import('./agentsFeature')
            registerAgentsFeature()
            await nextTick()
            const working = await retainedQuery({ agent: 'running,queued' }, ['J-1'])
            const typed = await retainedQuery({ query: 'tag:ui -agent:running' }, ['J-2'])
            const plain = await retainedQuery({ project: 'J' }, ['J-1', 'J-2'])
            mockClient.listTasks.mockResolvedValue(listResponse([row('J-3')]))
            fireEvent('agent_job_started', { id: 'job-1', ticket_id: 'J-3' })
            fireEvent('agent_queue_changed', { repo: '/tmp' })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(working.ids.value).toEqual(['J-3']))
            expect(typed.ids.value).toEqual(['J-3'])
            expect(plain.ids.value).toEqual(['J-1', 'J-2'])
            expect(mockClient.listTasks).toHaveBeenCalledTimes(2)
            working.release()
            typed.release()
            plain.release()
        })

        it('an id-only watcher event asks lists for the task by ID and sends no tasks/get when a list answers (DEV-1365)', async () => {
            const query = await retainedQuery({ project: 'W' }, ['W-1'])
            mockClient.listTasks.mockResolvedValueOnce({
                ...listResponse([row('W-1', { modified: '2025-04-01T00:00:00Z', title: 'renamed' })]),
                positions: { 'W-1': 0 },
            })
            fireEvent('task_updated', { id: 'W-1' })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(1))
            expect(mockClient.listTasks).toHaveBeenCalledWith({ project: 'W', ids: 'W-1' })
            await vi.waitFor(() => expect(store._map.value.get('W-1')?.title).toBe('renamed'))
            await vi.advanceTimersByTimeAsync(1000)
            expect(mockClient.getTask).not.toHaveBeenCalled()
            query.release()
        })

        it('an id-only watcher event fetches the task when no list returns it (DEV-1365)', async () => {
            const query = await retainedQuery({ project: 'W' }, ['W-1'])
            mockClient.listTasks.mockResolvedValueOnce({ ...listResponse([], 0), positions: {} })
            mockClient.getTask.mockResolvedValueOnce(
                makeTask('W-1', { modified: '2025-04-01T00:00:00Z', status: 'Done' }),
            )
            fireEvent('task_updated', { id: 'W-1' })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(query.ids.value).toEqual([]))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.getTask).toHaveBeenCalledTimes(1))
            await vi.waitFor(() => expect(store._map.value.get('W-1')?.status).toBe('Done'))
            query.release()
        })

        it('an id-only watcher event with no retained list fetches the task once', async () => {
            store.upsert(makeTask('W-5'))
            mockClient.getTask.mockResolvedValueOnce(
                makeTask('W-5', { modified: '2025-04-01T00:00:00Z', title: 'new' }),
            )
            fireEvent('task_updated', { id: 'W-5' })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(store._map.value.get('W-5')?.title).toBe('new'))
            expect(mockClient.getTask).toHaveBeenCalledTimes(1)
            expect(mockClient.listTasks).not.toHaveBeenCalled()
        })

        it('reloads in full with more than 50 pending tasks', async () => {
            const query = await retainedQuery({ project: 'M' }, ['M-1'])
            mockClient.listTasks.mockResolvedValue(listResponse([row('M-1')]))
            for (let index = 0; index < 51; index += 1) fireEvent('task_updated', makeTask(`M-${index + 2}`))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(1))
            expect(mockClient.listTasks).toHaveBeenCalledWith({ project: 'M', limit: 1000, offset: 0 })
            query.release()
        })

        it('reloads in full when the per-task request fails', async () => {
            const query = await retainedQuery({ project: 'F' }, ['F-1'])
            mockClient.listTasks.mockRejectedValueOnce(new Error('offline'))
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('F-1'), row('F-2')]))
            fireEvent('task_created', makeTask('F-2'))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(1))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(query.ids.value).toEqual(['F-1', 'F-2']))
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ project: 'F', limit: 1000, offset: 0 })
            query.release()
        })

        it('asks by ID after a running full reload, and reloads in full when the list was never fully loaded', async () => {
            const query = await retainedQuery({ project: 'R' }, ['R-1'])
            const running = deferred<ReturnType<typeof listResponse>>()
            mockClient.listTasks.mockImplementationOnce(() => running.promise)
            const pending = query.refresh()
            fireEvent('task_created', makeTask('R-2'))
            await vi.advanceTimersByTimeAsync(300)
            expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
            mockClient.listTasks.mockResolvedValueOnce({ ...listResponse([row('R-2')], 2), positions: { 'R-2': 1 } })
            running.resolve(listResponse([row('R-1')]))
            await pending
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(query.ids.value).toEqual(['R-1', 'R-2']))
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ project: 'R', ids: 'R-2' })
            expect(mockClient.listTasks).toHaveBeenCalledTimes(2)

            // A full reload that fails leaves the changed tasks to a full reload.
            const failing = deferred<ReturnType<typeof listResponse>>()
            mockClient.listTasks.mockImplementationOnce(() => failing.promise)
            const failed = query.refresh()
            fireEvent('task_created', makeTask('R-3'))
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('R-1'), row('R-2'), row('R-3')]))
            failing.reject(new Error('offline'))
            await failed
            await vi.advanceTimersByTimeAsync(1100)
            await vi.waitFor(() => expect(query.ids.value).toEqual(['R-1', 'R-2', 'R-3']))
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ project: 'R', limit: 1000, offset: 0 })

            const never = store.getQuery({ project: 'N' })
            never.retain()
            mockClient.listTasks.mockClear()
            mockClient.listTasks.mockResolvedValue(listResponse([]))
            fireEvent('task_created', makeTask('N-1'))
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalled())
            const calls = (mockClient.listTasks.mock.calls as Array<[TaskListFilter]>).filter(
                ([f]) => f.project === 'N',
            )
            expect(calls.map(([filter]) => filter)).toEqual([{ project: 'N', limit: 1000, offset: 0 }])
            never.release()
            query.release()
        })

        it('reconnects and invalidateQueries (the day roll) reload in full', async () => {
            const query = await retainedQuery({ project: 'D' }, ['D-1'])
            mockClient.listTasks.mockResolvedValue(listResponse([row('D-1')]))
            mockSseOptions[mockSseOptions.length - 1]!.onReconnect!()
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(1))
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ project: 'D', limit: 1000, offset: 0 })
            store.invalidateQueries()
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(2))
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ project: 'D', limit: 1000, offset: 0 })
            query.release()
        })

        it('drops a per-task answer when a full reload started meanwhile', async () => {
            const query = await retainedQuery({ project: 'G' }, ['G-1'])
            const ids = deferred<TaskListResponseLike>()
            mockClient.listTasks.mockImplementationOnce(() => ids.promise)
            fireEvent('task_created', makeTask('G-2'))
            await vi.advanceTimersByTimeAsync(300)
            expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('G-1')]))
            await query.refresh()
            ids.resolve({ ...listResponse([row('G-2')], 2), positions: { 'G-2': 0 } })
            await vi.advanceTimersByTimeAsync(0)
            expect(query.ids.value).toEqual(['G-1'])
            query.release()
        })

        it('an id-only watcher event overtaken by a full reload fetches the task when neither returns it (DEV-1365)', async () => {
            const query = await retainedQuery({ project: 'W' }, ['W-1'])
            const ids = deferred<TaskListResponseLike>()
            mockClient.listTasks.mockImplementationOnce(() => ids.promise)
            mockClient.getTask.mockResolvedValueOnce(
                makeTask('W-9', { modified: '2025-04-01T00:00:00Z', title: 'moved' }),
            )
            fireEvent('task_updated', { id: 'W-9' })
            await vi.advanceTimersByTimeAsync(300)
            expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
            mockClient.listTasks.mockResolvedValueOnce(listResponse([row('W-1')]))
            await query.refresh()
            ids.resolve({ ...listResponse([], 0), positions: {} })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.getTask).toHaveBeenCalledTimes(1))
            await vi.waitFor(() => expect(store._map.value.get('W-9')?.title).toBe('moved'))
            query.release()
        })

        it('a second id-only event during an ids= request waits for an answer that covers it (DEV-1365)', async () => {
            const query = await retainedQuery({ project: 'S' }, ['S-1'])
            const first = deferred<TaskListResponseLike>()
            mockClient.listTasks.mockImplementationOnce(() => first.promise)
            fireEvent('task_updated', { id: 'S-1' })
            await vi.advanceTimersByTimeAsync(300)
            expect(mockClient.listTasks).toHaveBeenCalledTimes(1)
            // The ticket changes again (and leaves the filter) while the first request runs.
            fireEvent('task_updated', { id: 'S-1' })
            first.resolve({
                ...listResponse([row('S-1', { modified: '2025-03-01T00:00:00Z', title: 'first' })], 1),
                positions: { 'S-1': 0 },
            })
            await vi.advanceTimersByTimeAsync(0)
            mockClient.listTasks.mockResolvedValueOnce({ ...listResponse([], 0), positions: {} })
            mockClient.getTask.mockResolvedValueOnce(
                makeTask('S-1', { modified: '2025-04-01T00:00:00Z', title: 'second' }),
            )
            await vi.advanceTimersByTimeAsync(1100)
            await vi.waitFor(() => expect(mockClient.listTasks).toHaveBeenCalledTimes(2))
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ project: 'S', ids: 'S-1' })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.getTask).toHaveBeenCalledTimes(1))
            await vi.waitFor(() => expect(store._map.value.get('S-1')?.title).toBe('second'))
            query.release()
        })
    })

    // =========================================================================
    // DEV-92: soft deletion / trash lifecycle
    // =========================================================================

    describe('DEV-92 soft deletion', () => {
        it('a trash DTO in the entity map never renders in active queries and vice versa', async () => {
            const stamp = '2026-10-05T10:00:00Z'
            const active = store.getQuery({ project: 'A' })
            const trash = store.getQuery({ project: 'A', deletion: 'deleted' })
            const all = store.getQuery({ project: 'A', deletion: 'all' })

            // Server sends a mixed batch: the deletion-state filter must hold even
            // before/without membership correction.
            mockClient.listTasks.mockResolvedValueOnce(
                listResponse([makeTask('A-1'), makeTask('A-2', { deleted_at: stamp })]),
            )
            await active.refresh()
            expect(active.tasks.value.map((t) => t.id)).toEqual(['A-1'])

            mockClient.listTasks.mockResolvedValueOnce(
                listResponse([makeTask('A-2', { deleted_at: stamp }), makeTask('A-3')]),
            )
            await trash.refresh()
            expect(trash.tasks.value.map((t) => t.id)).toEqual(['A-2'])

            mockClient.listTasks.mockResolvedValueOnce(
                listResponse([makeTask('A-1'), makeTask('A-2', { deleted_at: stamp })]),
            )
            await all.refresh()
            expect(all.tasks.value.map((t) => t.id)).toEqual(['A-1', 'A-2'])
        })

        it('a stale active response cannot resurrect a soft delete even with a newer modified', async () => {
            const response = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => response.promise)
            const pending = store.getQuery({ project: 'A' }).refresh()

            // Soft-delete mark lands while the response is in flight (deleted_at
            // set, modified UNCHANGED per the backend contract).
            store.upsert(makeTask('T-1', { deleted_at: '2026-10-05T10:00:00Z', modified: '2026-01-01T00:00:00Z' }))

            // Stale active snapshot with a NEWER modified still cannot clear the
            // tombstone — the deletion revision, not modified ordering, decides.
            response.resolve(listResponse([makeTask('T-1', { modified: '2026-02-02T00:00:00Z' })]))
            await pending
            expect(store._map.value.get('T-1')?.deleted_at).toBeTruthy()
        })

        it('a stale trash response cannot re-delete a restored task even with a newer modified', async () => {
            // Seed a deleted entity, then start a trash-list refresh.
            store.upsert(makeTask('T-1', { deleted_at: '2026-10-05T10:00:00Z', modified: '2026-01-01T00:00:00Z' }))
            const response = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => response.promise)
            const pending = store.getQuery({ deletion: 'deleted' }).refresh()

            // Restore lands while the response is in flight (same modified) — via
            // the authoritative lifecycle channel (plain snapshots cannot clear).
            store.upsert(makeTask('T-1', { modified: '2026-01-01T00:00:00Z' }), { restore: true })

            // Stale trash snapshot with a NEWER modified still cannot re-delete.
            response.resolve(
                listResponse([
                    makeTask('T-1', { deleted_at: '2026-10-05T10:00:00Z', modified: '2026-03-03T00:00:00Z' }),
                ]),
            )
            await pending
            expect(store._map.value.get('T-1')?.deleted_at).toBeUndefined()
        })

        it('restore() refreshes retained queries so the task returns to active lists', async () => {
            const query = store.getQuery({ project: 'R' })
            query.retain()
            mockClient.listTasks.mockResolvedValueOnce(listResponse([]))
            await query.refresh()
            expect(mockClient.listTasks.mock.calls.length).toBe(1)

            mockClient.deleteTask.mockResolvedValueOnce({ deleted: true, hard: false, warnings: [] })
            await store.remove('R-1')
            mockClient.restoreTask.mockResolvedValueOnce(makeTask('R-1'))
            await store.restore('R-1')

            mockClient.listTasks.mockResolvedValueOnce({ ...listResponse([makeTask('R-1')]), positions: { 'R-1': 0 } })
            await vi.advanceTimersByTimeAsync(300)
            await vi.waitFor(() => expect(mockClient.listTasks.mock.calls.length).toBe(2))
            // The single debounced per-task request (remove + restore coalesced)
            // asked the retained query for the restored task.
            expect(mockClient.listTasks).toHaveBeenLastCalledWith({ project: 'R', ids: 'R-1' })
            expect(query.ids.value).toEqual(['R-1'])
            expect(store._map.value.get('R-1')?.deleted_at).toBeUndefined()
            query.release()
        })

        it('fetchOne retries the trash endpoint before tombstoning on 404', async () => {
            store.upsert(makeTask('P-9', { deleted_at: '2026-10-05T10:00:00Z' }))
            const notFound = new Error('GET /api/tasks/get failed: Not found') as Error & { status?: number }
            notFound.status = 404
            mockClient.getTask.mockRejectedValueOnce(notFound)
            mockClient.getTask.mockResolvedValueOnce(makeTask('P-9', { deleted_at: '2026-10-05T10:00:00Z' }))

            const result = await store.fetchOne('P-9')

            expect(result?.deleted_at).toBeTruthy()
            expect(store._map.value.has('P-9')).toBe(true)
            expect(mockClient.getTask).toHaveBeenCalledTimes(2)
            expect(mockClient.getTask).toHaveBeenLastCalledWith('P-9', undefined, { includeDeleted: true })
        })

        // -- Causality gap (1): tombstone `>` vs `>=` ---------------------------

        it('a fresh query started after a hard delete hydrates a recreated same-ID task', async () => {
            store.upsert(makeTask('T-1', { title: 'original' }))
            mockClient.deleteTask.mockResolvedValueOnce({ deleted: true, hard: true, warnings: [] })
            await store.remove('T-1', { hard: true })
            expect(store._map.value.has('T-1')).toBe(false)

            // No other clock write in between: the new refresh captures EXACTLY
            // the tombstone clock. Its snapshot is post-delete (recreated task)
            // and must be applied — `>=` would block this hydration forever.
            const query = await loadedQuery([makeTask('T-1', { title: 'replacement' })])

            expect(store._map.value.get('T-1')?.title).toBe('replacement')
            expect(query.tasks.value.map((t) => t.id)).toEqual(['T-1'])
        })

        it('a stale pre-delete response stays blocked after a hard delete', async () => {
            const response = deferred<{ total: number; tasks: TaskDTO[] }>()
            mockClient.listTasks.mockImplementationOnce(() => response.promise)
            const pending = store.getQuery({ project: 'A' }).refresh()

            // Hard tombstone while the response is in flight.
            store.upsert(makeTask('T-1'))
            store.evict('T-1')

            response.resolve(listResponse([makeTask('T-1')]))
            await pending
            expect(store._map.value.has('T-1')).toBe(false)
        })

        // -- Causality gap (2): late 404 vs newer restore/recreate --------------

        function notFoundError() {
            const err = new Error('GET /api/tasks/get failed: Not found') as Error & { status?: number }
            err.status = 404
            return err
        }

        it('a late double-404 cannot evict an entity restored while the fetch was in flight', async () => {
            store.upsert(makeTask('P-1', { deleted_at: '2026-10-05T10:00:00Z', modified: '2026-01-01T00:00:00Z' }))
            const first = deferred<TaskDTO>()
            mockClient.getTask.mockImplementationOnce(() => first.promise)
            mockClient.getTask.mockRejectedValueOnce(notFoundError())
            const pending = store.fetchOne('P-1')

            // Newer restore (same modified) lands while the request is in flight.
            store.upsert(makeTask('P-1', { modified: '2026-01-01T00:00:00Z' }), { restore: true })

            first.reject(notFoundError())
            await pending

            expect(store._map.value.has('P-1')).toBe(true)
            expect(store._map.value.get('P-1')?.deleted_at).toBeUndefined()
        })

        it('a late trash-endpoint 404 cannot evict a newer restored entity', async () => {
            store.upsert(makeTask('P-2', { deleted_at: '2026-10-05T10:00:00Z', modified: '2026-01-01T00:00:00Z' }))
            const late = deferred<TaskDTO>()
            mockClient.getTask.mockImplementationOnce(() => late.promise)
            const pending = store.fetchOne('P-2', { includeDeleted: true })

            store.upsert(makeTask('P-2', { modified: '2026-01-01T00:00:00Z' }), { restore: true })

            late.reject(notFoundError())
            await pending

            expect(store._map.value.has('P-2')).toBe(true)
            expect(store._map.value.get('P-2')?.deleted_at).toBeUndefined()
        })

        // -- Causality gap (3): late mutation responses vs newer lifecycle ------

        it('a pending soft-delete response cannot re-delete a newer restore (same modified)', async () => {
            const query = await loadedQuery([makeTask('P-1', { modified: '2026-01-01T00:00:00Z' })])
            const response = deferred<{ deleted: boolean; hard: boolean; warnings: string[] }>()
            mockClient.deleteTask.mockImplementationOnce(() => response.promise)
            const pending = store.remove('P-1')

            // Another client deletes and restores while our request is in flight
            // (both preserve modified). The final live state is ACTIVE.
            store.upsert(makeTask('P-1', { deleted_at: '2026-10-05T11:00:00Z', modified: '2026-01-01T00:00:00Z' }))
            store.upsert(makeTask('P-1', { modified: '2026-01-01T00:00:00Z' }), { restore: true })

            response.resolve({ deleted: true, hard: false, warnings: [] })
            await pending

            expect(store._map.value.get('P-1')?.deleted_at).toBeUndefined()
            expect(query.tasks.value.map((t) => t.id)).toEqual(['P-1'])
        })

        it('a pending restore response cannot resurrect a newer soft deletion (same modified)', async () => {
            store.upsert(makeTask('P-1', { deleted_at: '2026-10-05T10:00:00Z', modified: '2026-01-01T00:00:00Z' }))
            const response = deferred<TaskDTO>()
            mockClient.restoreTask.mockImplementationOnce(() => response.promise)
            const pending = store.restore('P-1')

            // Restored and re-deleted by a newer live write while in flight.
            store.upsert(makeTask('P-1', { modified: '2026-01-01T00:00:00Z' }), { restore: true })
            store.upsert(makeTask('P-1', { deleted_at: '2026-10-05T12:00:00Z', modified: '2026-01-01T00:00:00Z' }))

            response.resolve(makeTask('P-1', { modified: '2026-01-01T00:00:00Z' }))
            await pending

            expect(store._map.value.get('P-1')?.deleted_at).toBeTruthy()
        })

        it('a late update response cannot resurrect a soft-deleted task (same modified)', async () => {
            store.upsert(makeTask('P-1', { title: 'Old', modified: '2026-01-01T00:00:00Z' }))
            const response = deferred<TaskDTO>()
            mockClient.updateTask.mockImplementationOnce(() => response.promise)
            const pending = store.update('P-1', { title: 'Edit' })

            // Soft delete lands while the update is in flight (modified unchanged).
            store.upsert(
                makeTask('P-1', { title: 'Old', deleted_at: '2026-10-05T10:00:00Z', modified: '2026-01-01T00:00:00Z' }),
            )

            response.resolve(makeTask('P-1', { title: 'Edit', modified: '2026-01-01T00:00:00Z' }))
            await pending

            expect(store._map.value.get('P-1')?.deleted_at).toBeTruthy()
            expect(store._map.value.get('P-1')?.title).toBe('Old')
        })

        it('plain upsert snapshots cannot clear tombstones or resurrect hard-deleted ids', async () => {
            const stamp = '2026-10-05T10:00:00Z'
            store.upsert(makeTask('P-1', { deleted_at: stamp, modified: '2026-01-01T00:00:00Z' }))

            // Stale active snapshot (mutation response from before the delete).
            store.upsert(makeTask('P-1', { modified: '2026-01-01T00:00:00Z' }))
            expect(store._map.value.get('P-1')?.deleted_at).toBeTruthy()

            // Restore-flagged upsert is the authoritative clear.
            store.upsert(makeTask('P-1', { modified: '2026-01-01T00:00:00Z' }), { restore: true })
            expect(store._map.value.get('P-1')?.deleted_at).toBeUndefined()

            // Hard-deleted ids stay gone for plain snapshots (SSE recreation uses
            // the internal live path).
            store.upsert(makeTask('P-2'))
            store.evict('P-2')
            store.upsert(makeTask('P-2'))
            expect(store._map.value.has('P-2')).toBe(false)
        })
    })

    // =========================================================================
    // Singleton behavior
    // =========================================================================

    describe('singleton', () => {
        it('useTaskStore returns the same instance', async () => {
            const mod = await import('../composables/useTaskStore')
            mod._resetTaskStore()
            const a = mod.useTaskStore()
            const b = mod.useTaskStore()
            expect(a).toBe(b)
        })

        it('_resetTaskStore creates a fresh instance', async () => {
            const mod = await import('../composables/useTaskStore')
            const a = mod.useTaskStore()
            a.upsert(makeTask('P-1'))
            mod._resetTaskStore()
            const b = mod.useTaskStore()
            expect(b._map.value.size).toBe(0)
        })
    })
})
