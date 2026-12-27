import { describe, expect, it, vi } from 'vitest'
import type { TaskDTO, TaskListFilter, TaskListResponse } from '../api/types'
import { loadSprintPageTasks } from '../utils/sprintTaskLoading'

// A fake /api/tasks/list over `all`: project, status, sprints, `-status=X` and `-has=sprint` exclusions, modified
// order, paging.
// `rejectExclusionsIn` refuses status exclusions in that project, as the server does for a status it doesn't enable.
function fakeList(all: TaskDTO[], opts: { rejectExclusionsIn?: string } = {}) {
    return vi.fn(async (filter: TaskListFilter): Promise<TaskListResponse> => {
        const query = filter.query ?? ''
        const excluded = [...query.matchAll(/-status=(\S+)/g)].map((match) => match[1])
        if (excluded.length && filter.project === opts.rejectExclusionsIn) throw new Error('Status not enabled')
        let rows = all.filter((task) => !excluded.includes(task.status))
        if (filter.project) rows = rows.filter((task) => task.id.startsWith(`${filter.project}-`))
        if (/(^|\s)-has=sprint(\s|$)/.test(query)) rows = rows.filter((task) => !task.sprints.length)
        if (filter.status?.length) rows = rows.filter((task) => filter.status?.includes(task.status))
        if (Array.isArray(filter.sprints) && filter.sprints.length) {
            const wanted = filter.sprints
            rows = rows.filter((task) => task.sprints.some((id) => wanted.includes(id)))
        }
        if (filter.sort_by === 'modified') rows = [...rows].sort((a, b) => b.modified.localeCompare(a.modified))
        const offset = Number(filter.offset ?? 0)
        const limit = Number(filter.limit ?? 50)
        return { total: rows.length, limit, offset, tasks: rows.slice(offset, offset + limit) }
    })
}

function task(n: number, status: string, sprints: number[] = [], project = 'STD'): TaskDTO {
    const modified = new Date(Date.UTC(2026, 0, 1) + n * 60_000).toISOString()
    return { id: `${project}-${n}`, status, sprints, modified } as unknown as TaskDTO
}

const stdDone = new Map([['STD', ['Done', 'WontDo']]])
const doneRequests = (list: ReturnType<typeof fakeList>) =>
    list.mock.calls.map(([filter]) => filter).filter((filter) => filter.sort_by === 'modified')

// 5 open, 300 done in no sprint, 20 done in sprint 1 and newer than all of them.
const workspace = [
    ...Array.from({ length: 5 }, (_, i) => task(i + 1, 'Todo')),
    ...Array.from({ length: 300 }, (_, i) => task(i + 100, 'Done')),
    ...Array.from({ length: 20 }, (_, i) => task(i + 1000, i % 2 ? 'WontDo' : 'Done', [1])),
]

describe('loadSprintPageTasks (DEV-1367)', () => {
    it('loads open and sprint tickets in full and the 100 newest done backlog tickets', async () => {
        const list = fakeList(workspace)
        const result = await loadSprintPageTasks(
            list,
            { project: 'STD' },
            { doneLabels: stdDone, sprintIds: [1], recentLimit: 100 },
        )
        const ids = new Set(result.tasks.map((item) => item.id))
        expect(ids.size).toBe(result.tasks.length)
        for (const id of ['STD-1', 'STD-5', 'STD-1000', 'STD-1019']) expect(ids.has(id)).toBe(true)
        // The newer sprint tickets take no backlog slot: the 100 newest done backlog tickets all load.
        expect(ids.has('STD-399')).toBe(true)
        expect(ids.has('STD-300')).toBe(true)
        expect(ids.has('STD-299')).toBe(false)
        expect(result.tasks).toHaveLength(5 + 20 + 100)
        expect(result.unloaded).toBe(200)
        expect(list.mock.calls.every(([filter]) => filter.project === 'STD' && Number(filter.limit) <= 1000)).toBe(true)
        expect(list.mock.calls.some(([filter]) => filter.query === '-status=Done -status=WontDo')).toBe(true)
        // The done request asks only for done backlog tickets, and only for the 100 it shows.
        expect(doneRequests(list)).toEqual([
            expect.objectContaining({ status: ['Done', 'WontDo'], query: '-has=sprint', limit: 100, offset: 0 }),
        ])
    })

    it('fetches no more than the limit when many done tickets sit in sprints', async () => {
        const all = [
            ...Array.from({ length: 300 }, (_, i) => task(i + 1000, 'Done')),
            ...Array.from({ length: 300 }, (_, i) => task(i + 1, 'Done', [1])),
            ...Array.from({ length: 100 }, (_, i) => task(i + 5000, 'Done', [99])),
        ]
        const list = fakeList(all)
        const result = await loadSprintPageTasks(list, {}, { doneLabels: stdDone, sprintIds: [1], recentLimit: 100 })
        expect(doneRequests(list).map((filter) => filter.limit)).toEqual([100])
        // Tickets in a missing sprint 99 are no backlog rows: the 100 slots go to the newest done backlog tickets.
        const backlog = result.tasks.filter((item) => !item.sprints.length)
        expect(backlog).toHaveLength(100)
        expect(backlog.every((item) => Number(item.id.split('-')[1]) >= 1200)).toBe(true)
        expect(result.unloaded).toBe(200)
    })

    it("selects each project's done tickets by its own done statuses", async () => {
        // WontDo is done in STD and open in OPS: OPS's WontDo tickets load as open, STD's count as done backlog.
        const all = [
            ...Array.from({ length: 150 }, (_, i) => task(i + 1, 'Done', [], 'STD')),
            ...Array.from({ length: 27 }, (_, i) => task(i + 400, 'WontDo', [], 'STD')),
            ...Array.from({ length: 150 }, (_, i) => task(i + 200, 'Done', [], 'OPS')),
            ...Array.from({ length: 30 }, (_, i) => task(i + 1, 'WontDo', [], 'OPS')),
        ]
        const list = fakeList(all)
        const doneLabels = new Map([
            ['STD', ['Done', 'WontDo']],
            ['OPS', ['Done']],
        ])
        const result = await loadSprintPageTasks(list, {}, { doneLabels, sprintIds: [], recentLimit: 100 })
        const ids = new Set(result.tasks.map((item) => item.id))
        for (let i = 1; i <= 30; i += 1) expect(ids.has(`OPS-${i}`)).toBe(true)
        // The 27 STD WontDo tickets are the newest done ones, then 73 Done ones; nothing done loads beyond the 100.
        for (let i = 400; i < 427; i += 1) expect(ids.has(`STD-${i}`)).toBe(true)
        expect(result.tasks).toHaveLength(30 + 100)
        expect(result.unloaded).toBe(150 + 27 + 150 - 100)
        expect(doneRequests(list).map((filter) => [filter.project, filter.status])).toEqual([
            ['STD', ['Done', 'WontDo']],
            ['OPS', ['Done']],
        ])
    })

    it("narrows the done request to the user's done statuses and skips it for open ones or a sprint filter", async () => {
        const list = fakeList(workspace)
        const wontDo = await loadSprintPageTasks(
            list,
            { status: ['WontDo'] },
            { doneLabels: stdDone, sprintIds: [1], recentLimit: 100 },
        )
        expect(doneRequests(list)[0]?.status).toEqual(['WontDo'])
        expect(wontDo.tasks.every((item) => item.status === 'WontDo')).toBe(true)
        expect(wontDo.unloaded).toBe(0)

        list.mockClear()
        const todo = await loadSprintPageTasks(
            list,
            { status: ['Todo'] },
            { doneLabels: stdDone, sprintIds: [1], recentLimit: 100 },
        )
        expect(doneRequests(list)).toEqual([])
        expect(todo.tasks).toHaveLength(5)

        list.mockClear()
        const sprint = await loadSprintPageTasks(
            list,
            { sprints: [1] },
            { doneLabels: stdDone, sprintIds: [1, 2], recentLimit: 100 },
        )
        expect(doneRequests(list)).toEqual([])
        expect(list.mock.calls.every(([filter]) => (filter.sprints as number[])[0] === 1)).toBe(true)
        expect(sprint.tasks).toHaveLength(20)
    })

    it('throws when the done request fails', async () => {
        const list = fakeList(workspace)
        const failing = vi.fn(async (filter: TaskListFilter) => {
            if (filter.sort_by === 'modified') throw new Error('503')
            return list(filter)
        })
        await expect(
            loadSprintPageTasks(failing, {}, { doneLabels: stdDone, sprintIds: [1], recentLimit: 100 }),
        ).rejects.toThrow('503')
    })

    it('loads older done tickets as the limit grows, down to none left', async () => {
        const list = fakeList(workspace)
        const result = await loadSprintPageTasks(list, {}, { doneLabels: stdDone, sprintIds: [1], recentLimit: 400 })
        expect(result.tasks).toHaveLength(workspace.length)
        expect(result.unloaded).toBe(0)
    })

    it('loads everything when the done statuses are unknown', async () => {
        const list = fakeList(workspace)
        const result = await loadSprintPageTasks(list, {}, { doneLabels: new Map(), sprintIds: [1], recentLimit: 100 })
        expect(result.tasks).toHaveLength(workspace.length)
        expect(result.unloaded).toBe(0)
        expect(list.mock.calls.every(([filter]) => !filter.query && !filter.sort_by)).toBe(true)
    })

    it("loads only that project in full when the server rejects a project's open request", async () => {
        // QIS names a done status it doesn't enable, so its exclusion query fails; STD still loads its newest done.
        const all = [
            ...workspace.filter((item) => !item.sprints.length),
            ...Array.from({ length: 40 }, (_, i) => task(i + 1, i % 2 ? 'Done' : 'Todo', [], 'QIS')),
        ]
        const list = fakeList(all, { rejectExclusionsIn: 'QIS' })
        const doneLabels = new Map([
            ['STD', ['Done']],
            ['QIS', ['Done', 'Superseded']],
        ])
        const result = await loadSprintPageTasks(list, {}, { doneLabels, sprintIds: [], recentLimit: 100 })
        const ids = result.tasks.map((item) => item.id)
        expect(ids.filter((id) => id.startsWith('QIS-'))).toHaveLength(40)
        expect(ids.filter((id) => id.startsWith('STD-'))).toHaveLength(5 + 100)
        expect(result.unloaded).toBe(200)
        expect(list.mock.calls.some(([filter]) => !filter.project)).toBe(false)
    })

    it('keeps the user filter in every request and adds its own terms to its query', async () => {
        const list = fakeList(workspace)
        await loadSprintPageTasks(
            list,
            { query: 'has:tag', tags: ['x'] },
            { doneLabels: new Map([['STD', ['Done']]]), sprintIds: [], recentLimit: 100 },
        )
        expect(
            list.mock.calls.every(([filter]) => filter.tags?.[0] === 'x' && filter.query?.startsWith('has:tag')),
        ).toBe(true)
        expect(list.mock.calls.some(([filter]) => filter.query === 'has:tag -status=Done')).toBe(true)
        expect(list.mock.calls.some(([filter]) => filter.query === 'has:tag -has=sprint')).toBe(true)
    })

    it('reads empty pages without tasks, as servers before DEV-2138 send them', async () => {
        const list = vi.fn(async () => ({ total: 0, limit: 50, offset: 0 }) as TaskListResponse)
        const result = await loadSprintPageTasks(
            list,
            { project: 'STD' },
            { doneLabels: stdDone, sprintIds: [1], recentLimit: 100 },
        )
        expect(result).toMatchObject({ tasks: [], unloaded: 0 })
    })
})
