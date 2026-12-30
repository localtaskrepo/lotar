import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TaskDTO } from '../api/types'
import { baseTask, boardQueryHandles, configStore, route, showConfigMock, taskMap, taskVersion } from './boardHarness'
// After the harness: its mocks must be registered before these load.
import Board from '../pages/Board.vue'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'

describe('Board swimlanes ignore letter case (DEV-2369)', () => {
    let wrapper: VueWrapper | undefined
    // The page asks for the screen width once and then listens, so the tests switch it.
    let setNarrow: (matches: boolean) => void = () => undefined

    beforeAll(() => {
        vi.stubGlobal('matchMedia', (query: string) => ({
            matches: false,
            media: query,
            addEventListener: (_type: string, listener: (event: { matches: boolean }) => void) => {
                setNarrow = (matches) => listener({ matches })
            },
            removeEventListener: () => undefined,
        }))
    })
    afterAll(() => {
        vi.unstubAllGlobals()
    })

    beforeEach(() => {
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        boardQueryHandles.clear()
        configStore.statuses.value = ['Todo', 'Doing', 'Done']
        configStore.priorities.value = ['Low', 'High', 'Örs']
        configStore.types.value = ['Feature', 'Bug']
        showConfigMock.mockReset().mockResolvedValue({})
        invalidateCompletionPolicies()
        localStorage.clear()
    })
    afterEach(() => {
        wrapper?.unmount()
        wrapper = undefined
        configStore.priorities.value = ['low', 'med', 'high']
        configStore.types.value = ['task']
        configStore.customFields.value = []
        configStore.versionFields.value = []
        setNarrow(false)
    })

    /** The board grouped by `mode`; the tickets were changed in the order given, unless they say when. */
    async function board(mode: string, overrides: Partial<TaskDTO>[]) {
        const tasks = overrides.map((fields, index) =>
            baseTask({ id: `ACME-${index + 1}`, modified: `2026-01-02T10:00:0${index}Z`, ...fields }),
        )
        taskMap.value = new Map(tasks.map((task) => [task.id, task]))
        localStorage.setItem('lotar.boardGroupBy::ACME', mode)
        wrapper = mount(Board)
        await flushPromises()
        return wrapper
    }
    const lanes = () =>
        wrapper!
            .findAll('.swimlane-header')
            .map((lane) => `${lane.find('.swimlane-label').text()} ${lane.find('.swimlane-count').text()}`)

    it.each([
        ['priority', 'priority', ['High', 'high', 'HIGH', 'low'], ['High 3', 'Low 1']],
        ['type', 'task_type', ['bug', 'Bug', 'BUG', 'feature'], ['Feature 1', 'Bug 3']],
        ['priority', 'priority', ['örs', 'Örs', 'ÖRS'], ['Örs 3']],
    ] as const)('names a %s lane as the configured list spells it', async (mode, field, values, expected) => {
        await board(
            mode,
            values.map((value) => ({ [field]: value })),
        )
        expect(lanes()).toEqual(expected)
    })

    it.each([
        ['priority', (value: string) => ({ priority: value })],
        ['assignee', (value: string) => ({ assignee: value })],
        ['field:component', (value: string) => ({ custom_fields: { component: value } })],
    ] as const)('names an unlisted %s as the ticket changed last does, in any sort order', async (mode, fields) => {
        configStore.customFields.value = ['component']
        const tasks = [
            { ...fields('örsa'), title: 'B', modified: '2026-01-02T10:00:00Z' },
            { ...fields('Örsa'), title: 'C', modified: '2026-01-04T10:00:00Z' },
            { ...fields('ÖRSA'), title: 'A', status: 'Doing', modified: '2026-01-03T10:00:00Z' },
        ]
        await board(mode, tasks)
        expect(lanes()).toEqual(['Örsa 3'])
        for (const sort of ['title', 'modified', 'id']) {
            await wrapper!.find('[data-testid="board-sortby"]').setValue(sort)
            expect(lanes()).toEqual(['Örsa 3'])
        }
    })

    it('keeps an agent apart from a person of the same name', async () => {
        await board('assignee', [{ assignee: '@fix' }, { assignee: 'Fix' }, { assignee: 'fix' }])
        expect(lanes()).toEqual(['@fix 1', 'fix 2'])
    })

    it('shows a ticket that lists both spellings once', async () => {
        configStore.customFields.value = ['component']
        await board('field:component', [{ custom_fields: { component: ['UI', 'ui', 'API'] } }])
        expect(lanes()).toEqual(['API 1', 'UI 1'])
        expect(wrapper!.findAll('article.task')).toHaveLength(2)
    })

    it('keeps the values of a version field apart', async () => {
        configStore.customFields.value = ['fixed_in']
        configStore.versionFields.value = ['fixed_in']
        await board('field:fixed_in', [
            { custom_fields: { fixed_in: '1.0.0-RC' } },
            { custom_fields: { fixed_in: '1.0.0-rc' } },
        ])
        expect(lanes()).toHaveLength(2)
        await wrapper!.findAll('.swimlane-header')[0]!.trigger('click')
        expect(wrapper!.findAll('.swimlane-header.collapsed')).toHaveLength(1)
    })

    it.each([false, true])('collapses the merged lane and keeps it collapsed (compact: %s)', async (compact) => {
        setNarrow(compact)
        // Saved by an earlier version, under one of the stored spellings.
        localStorage.setItem('lotar.boardCollapsed::ACME::priority', '["high"]')
        const tasks = [{ priority: 'High' }, { priority: 'high' }]
        await board('priority', tasks)
        expect(wrapper!.find('.board-compact').exists()).toBe(compact)
        expect(lanes()).toEqual(['High 2'])
        expect(wrapper!.findAll('article.task')).toHaveLength(0)

        await wrapper!.find('.swimlane-header').trigger('click')
        expect(wrapper!.findAll('article.task')).toHaveLength(2)

        await wrapper!.find('.swimlane-header').trigger('click')
        wrapper!.unmount()
        await board('priority', tasks)
        expect(wrapper!.findAll('.swimlane-header.collapsed')).toHaveLength(1)
        expect(wrapper!.findAll('article.task')).toHaveLength(0)
    })
})
