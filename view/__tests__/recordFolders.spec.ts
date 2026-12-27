import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'
import { api } from '../api/client'
import type { ReleaseListItem, SprintListItem } from '../api/types'
import { useReleaseFilterOptions } from '../composables/useReleases'
import {
    canHoldTask,
    folderOfTasks,
    projectsOfRecord,
    recordId,
    recordProjects,
    recordsForTicket,
    recordsInFolder,
    setRecordFolders,
    taskRecordKey,
} from '../utils/recordFolders'
import { normalizeTaskRecord } from '../utils/sprintPlanning'

const OWN = '/own/.tasks'
const SERVED = '/served/.tasks'
const FOLDERS = [
    { folder: OWN, projects: ['FIRST'] },
    { folder: SERVED, projects: ['SECOND', 'THIRD'], missing_sprints: [9] },
]

const fetchMock = vi.fn()
/** What the server answers next, and the requests it got as `METHOD path body`. */
const answer = (data: unknown) =>
    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({ data }), { status: 200 }))
const lastRequest = () => {
    const [url, init] = fetchMock.mock.lastCall as [string, RequestInit | undefined]
    const { pathname, searchParams } = new URL(url, 'http://localhost')
    return {
        path: pathname,
        query: Object.fromEntries(searchParams),
        body: typeof init?.body === 'string' ? JSON.parse(init.body) : undefined,
    }
}

beforeEach(() => {
    fetchMock.mockReset()
    vi.stubGlobal('fetch', fetchMock)
})
afterEach(() => {
    vi.unstubAllGlobals()
    setRecordFolders(undefined)
})

describe('records of several folders (DEV-1575)', () => {
    async function listSprints(): Promise<[SprintListItem, SprintListItem]> {
        answer({
            sprints: [
                { id: 1, label: 'own', folder: OWN },
                { id: 1, label: 'served', folder: SERVED },
            ],
            folders: FOLDERS,
            missing_sprints: [9],
        })
        const response = await api.sprintList()
        expect(response.missing_sprints!.map((key) => [recordId(key), projectsOfRecord(key)])).toEqual([
            [9, ['SECOND', 'THIRD']],
        ])
        return response.sprints as [SprintListItem, SprintListItem]
    }

    it('tells equal IDs apart and names each folder in its requests', async () => {
        const [own, served] = await listSprints()
        expect(own.id).toBe(1)
        expect(served.id).not.toBe(1)
        expect(recordId(served.id)).toBe(1)

        answer({ sprint: { id: 1, folder: SERVED } })
        const updated = await api.sprintUpdate({ sprint: served.id, goal: 'Ship' })
        expect(updated.sprint.id).toBe(served.id)
        expect(lastRequest()).toEqual({
            path: '/api/sprints/update',
            query: { folder: SERVED },
            body: { sprint: 1, goal: 'Ship' },
        })

        answer({ sprint: { id: 1 } })
        expect((await api.sprintSummary(served.id)).sprint.id).toBe(served.id)
        expect(lastRequest().query).toEqual({ sprint: '1', folder: SERVED })

        // A release move names both releases by the folder's own IDs (DEV-2200).
        const from = taskRecordKey('SECOND-3', 2)
        answer({ modified: ['SECOND-3'] })
        await api.releaseMove({ release: served.id, from, tasks: ['SECOND-3'] })
        expect(lastRequest()).toEqual({
            path: '/api/releases/move',
            query: { folder: SERVED },
            body: { release: 1, from: 2, tasks: ['SECOND-3'] },
        })

        // Without a sprint, the ticket's folder has the order.
        answer({ tasks: [] })
        await api.reorderTasks({ task: 'SECOND-3', before: 'SECOND-1' })
        expect(lastRequest().query).toEqual({ folder: SERVED })
    })

    it("finds a ticket's sprints and releases in its own folder", async () => {
        const [own, served] = await listSprints()
        expect(taskRecordKey('FIRST-1', 1)).toBe(own.id)
        expect(taskRecordKey('THIRD-1', 1)).toBe(served.id)
        expect(taskRecordKey('THIRD-1', served.id)).toBe(served.id)
        expect(canHoldTask(served.id, 'SECOND-1')).toBe(true)
        expect(canHoldTask(served.id, 'FIRST-1')).toBe(false)
        expect(folderOfTasks(['SECOND-1', 'THIRD-1'])).toBe(SERVED)
        expect(folderOfTasks(['SECOND-1', 'FIRST-1'])).toBeNull()
        expect(recordsInFolder([own, served], SERVED)).toEqual([served])
        expect(recordsForTicket([own, served], 'SECOND')).toEqual([{ ...served, id: 1 }])

        const task = { id: 'SECOND-1', title: '', sprints: [1], sprint_order: { 1: 2 } }
        const record = normalizeTaskRecord(task as unknown as Parameters<typeof normalizeTaskRecord>[0])
        expect(record.sprints).toEqual([served.id])
        expect(record.sprint_order).toEqual({ [served.id]: 2 })
    })

    it('keeps the keys when a later list names the folders in another order', async () => {
        const [, served] = await listSprints()
        setRecordFolders([...FOLDERS].reverse())
        expect(taskRecordKey('SECOND-1', 1)).toBe(served.id)
    })

    it('offers a version that several folders have once', () => {
        const releases = ref([
            { id: 1, version: '1.0.0', display_name: '1.0.0 (Own)' },
            { id: 2, version: '1.0.0', display_name: '1.0.0 (Served)' },
        ] as ReleaseListItem[])
        const options = useReleaseFilterOptions(releases).value
        expect(options.map(({ version }) => version)).toEqual(['1.0.0'])
        expect(options[0]?.label).toContain('Own')
        expect(options[0]?.label).toContain('Served')
    })

    it('leaves a server with one folder as it was', async () => {
        answer({ sprints: [{ id: 1 }, { id: 2 }], missing_sprints: [9] })
        const { sprints, missing_sprints } = await api.sprintList()
        expect([sprints.map(({ id }) => id), missing_sprints]).toEqual([[1, 2], [9]])
        expect(recordProjects()).toEqual([])
        expect(folderOfTasks(['FIRST-1', 'SECOND-1'])).toBeUndefined()
        expect(canHoldTask(2, 'FIRST-1')).toBe(true)

        answer({ sprint: { id: 2 } })
        await api.sprintUpdate({ sprint: 2, goal: 'Ship' })
        expect(lastRequest()).toEqual({ path: '/api/sprints/update', query: {}, body: { sprint: 2, goal: 'Ship' } })
    })
})
