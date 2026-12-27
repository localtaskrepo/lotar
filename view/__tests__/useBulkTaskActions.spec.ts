import { flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { computed, ref } from 'vue'
import type { ReleaseListItem, TaskDTO } from '../api/types'

const api = vi.hoisted(() => ({
    getTask: vi.fn(),
    updateTask: vi.fn(),
    releaseAdd: vi.fn(),
    releaseRemove: vi.fn(),
}))
vi.mock('../api/client', () => ({ api }))

const toast = vi.hoisted(() => vi.fn())
vi.mock('../components/toast', () => ({ showToast: toast }))

import { useBulkTaskActions } from '../composables/tasks/useBulkTaskActions'
import type { useTaskStore } from '../composables/useTaskStore'
import { setRecordFolders } from '../utils/recordFolders'

const IDS = ['PRJ-1', 'PRJ-2']

function setup(taskIds = IDS) {
    const tasks = ref(taskIds.map((id) => ({ id }) as TaskDTO))
    const upsert = vi.fn()
    let generation = 0
    const refreshReleases = vi.fn(async () => {})
    const refreshTasks = vi.fn(async () => {})
    const actions = useBulkTaskActions({
        store: { upsert } as unknown as ReturnType<typeof useTaskStore>,
        filter: ref({}),
        queryTasks: tasks,
        shownTasks: tasks,
        selectionReady: ref(true),
        members: ref([]),
        configScope: ref(''),
        declaredCustomFields: ref(['product']),
        availableCustomFields: ref(['product']),
        versionFields: ref([]),
        sprints: ref([]),
        activeSprints: ref([]),
        sprintsLoading: ref(false),
        releaseList: ref([{ id: 7, version: '1.0.0', state: 'planned' } as ReleaseListItem]),
        releaseLookup: computed(() => ({ 7: { label: '1.0.0', state: 'planned' } })),
        captureScope: () => {
            const request = generation
            return () => request === generation
        },
        refreshSprints: vi.fn(async () => {}),
        refreshReleases,
        refreshTasks,
    })
    actions.setSelectedIds(taskIds)
    return {
        ...actions,
        upsert,
        refreshReleases,
        refreshTasks,
        /** What the Tasks page does when its filter changes. */
        changeFilter() {
            generation += 1
            actions.resetSelection()
        },
    }
}

function held<T>() {
    let resolve!: (value: T) => void
    const promise = new Promise<T>((done) => (resolve = done))
    return { promise, resolve }
}

beforeEach(() => {
    for (const mock of [...Object.values(api), toast]) mock.mockReset()
    api.getTask.mockImplementation(async (id: string) => ({ id, modified: 'm1', custom_fields: { area: 'ui' } }))
    api.updateTask.mockImplementation(async (id: string) => ({ id }))
})

afterEach(() => setRecordFolders(undefined))

describe('release dialog of the picked tasks (DEV-2117)', () => {
    it('removes the tasks from the release and reloads the lists', async () => {
        api.releaseRemove.mockResolvedValue({ modified: IDS, release_version: '1.0.0' })
        const { handleBulkAction, releaseActions, refreshReleases, refreshTasks } = setup()

        handleBulkAction('release-remove')
        expect(releaseActions.releaseDialogTitle.value).toBe('Remove 2 tasks from release')
        await releaseActions.submitReleaseDialog()

        expect(api.releaseRemove).toHaveBeenCalledExactlyOnceWith({ release: 7, tasks: IDS })
        expect(api.releaseAdd).not.toHaveBeenCalled()
        expect(toast).toHaveBeenCalledExactlyOnceWith('Removed 2 task(s) from 1.0.0')
        expect(refreshReleases).toHaveBeenCalledTimes(1)
        expect(refreshTasks).toHaveBeenCalledTimes(1)
        expect(releaseActions.releaseDialog.open).toBe(false)
    })

    it('stays open with its tasks when the save fails, so it can be tried again', async () => {
        api.releaseAdd.mockRejectedValueOnce(new Error('Server is away'))
        const { handleBulkAction, releaseActions, refreshTasks } = setup()

        handleBulkAction('release-add')
        await releaseActions.submitReleaseDialog()

        expect(toast).toHaveBeenCalledExactlyOnceWith('Server is away')
        expect(refreshTasks).not.toHaveBeenCalled()
        expect(releaseActions.releaseDialog).toMatchObject({ open: true, submitting: false, ids: IDS })
    })

    it('refuses tasks of two project folders', () => {
        setRecordFolders([
            { folder: 'one', projects: ['PRJ'] },
            { folder: 'two', projects: ['OTH'] },
        ])
        const { handleBulkAction, releaseActions } = setup(['PRJ-1', 'OTH-1'])

        handleBulkAction('release-add')

        expect(releaseActions.releaseDialog.open).toBe(false)
        expect(toast).toHaveBeenCalledExactlyOnceWith(
            'A release holds the tasks of one project folder: select tasks of one project',
        )
    })

    it('finishes a running save after a filter change and leaves the next dialog open', async () => {
        const response = held<unknown>()
        api.releaseAdd.mockReturnValueOnce(response.promise)
        const { handleBulkAction, releaseActions, changeFilter, setSelectedIds, refreshTasks } = setup()
        handleBulkAction('release-add')
        const save = releaseActions.submitReleaseDialog()

        changeFilter()
        expect(releaseActions.releaseDialog.open).toBe(false)
        response.resolve({ modified: IDS, release_version: '1.0.0' })
        await save

        expect(toast).toHaveBeenCalledExactlyOnceWith('Added 2 task(s) to 1.0.0')
        expect(refreshTasks).toHaveBeenCalledTimes(1)

        setSelectedIds(['PRJ-2'])
        handleBulkAction('release-remove')
        await flushPromises()
        expect(releaseActions.releaseDialog).toMatchObject({ open: true, submitting: false, ids: ['PRJ-2'] })
    })
})

describe('field dialog of the picked tasks (DEV-2117)', () => {
    it('reads a task again and saves it once more when the first save answers 409', async () => {
        api.getTask
            .mockResolvedValueOnce({ id: 'PRJ-1', modified: 'm1', custom_fields: { area: 'ui' } })
            .mockResolvedValueOnce({ id: 'PRJ-1', modified: 'm2', custom_fields: { area: 'cli' } })
        api.updateTask.mockRejectedValueOnce(Object.assign(new Error('Changed meanwhile'), { status: 409 }))
        const { handleBulkAction, fieldDialog, upsert } = setup(['PRJ-1'])

        handleBulkAction('set-field')
        fieldDialog.fieldDialogValue.value = 'web'
        await fieldDialog.submitFieldDialog()

        expect(api.getTask).toHaveBeenCalledTimes(2)
        expect(api.updateTask.mock.calls).toEqual([
            ['PRJ-1', { custom_fields: { area: 'ui', product: 'web' }, expected_modified: 'm1' }],
            ['PRJ-1', { custom_fields: { area: 'cli', product: 'web' }, expected_modified: 'm2' }],
        ])
        expect(upsert).toHaveBeenCalledExactlyOnceWith({ id: 'PRJ-1' })
        expect(toast).toHaveBeenCalledExactlyOnceWith('Set product to web on 1 task')
        expect(fieldDialog.fieldDialogOpen.value).toBe(false)
    })

    it('finishes a running save after a filter change and leaves the next dialog open', async () => {
        const first = held<unknown>()
        api.updateTask.mockReturnValueOnce(first.promise)
        const { handleBulkAction, fieldDialog, changeFilter, setSelectedIds, upsert } = setup()
        handleBulkAction('set-field')
        fieldDialog.fieldDialogValue.value = 'web'
        const save = fieldDialog.submitFieldDialog()
        await flushPromises()

        changeFilter()
        expect(fieldDialog.fieldDialogOpen.value).toBe(false)
        first.resolve({ id: 'PRJ-1' })
        await save

        expect(api.updateTask.mock.calls.map(([id]) => id)).toEqual(IDS)
        expect(toast).toHaveBeenCalledExactlyOnceWith('Set product to web on 2 tasks')
        // The list shows another filter now: the saved tasks are not put into it.
        expect(upsert).not.toHaveBeenCalled()

        setSelectedIds(['PRJ-2'])
        handleBulkAction('set-field')
        await flushPromises()
        expect(fieldDialog.fieldDialogOpen.value).toBe(true)
        expect(fieldDialog.fieldDialogTitle.value).toBe('Set a field on 1 task')
    })
})
