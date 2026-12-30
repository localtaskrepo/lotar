import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick } from 'vue'
import {
    baseTask,
    boardHandleFor,
    boardQueryHandles,
    configStore,
    route,
    setStatusMock,
    showConfigMock,
    taskMap,
    taskVersion,
    tasksStore,
} from './boardHarness'
// After the harness: its mocks must be registered before these load.
import Board from '../pages/Board.vue'
import { invalidateCompletionPolicies } from '../composables/useCompletionPolicy'
import { showToast } from '../components/toast'

describe('Board semantic swimlane order (DEV-87)', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        boardQueryHandles.clear()
        configStore.statuses.value = ['Todo', 'Doing', 'Done']
        configStore.priorities.value = ['low', 'med', 'high']
        configStore.types.value = ['task']
        configStore.refresh.mockReset().mockResolvedValue(undefined)
        showConfigMock.mockReset().mockResolvedValue({})
        invalidateCompletionPolicies()
        localStorage.clear()
    })
    afterEach(() => {
        configStore.priorities.value = ['low', 'med', 'high']
        configStore.types.value = ['task']
        vi.useRealTimers()
    })

    it.each(['priority', 'type'] as const)(
        'uses configured %s order, then unknown values and missing last, including Other',
        async (mode) => {
            const configured = mode === 'priority' ? ['Later', 'Normal', 'Urgent'] : ['Feature', 'Bug', 'Chore']
            const expected = mode === 'priority' ? [...configured].reverse() : configured
            const source = mode === 'priority' ? configStore.priorities : configStore.types
            source.value = ['Unused', ...configured]
            const field = mode === 'priority' ? 'priority' : 'task_type'
            const tasks = [...configured, 'Zulu', 'Alpha', ''].map((label, index) =>
                baseTask({
                    id: `ACME-${index + 1}`,
                    [field]: label,
                    status: index === 1 ? 'Legacy' : 'Todo',
                }),
            )
            tasks.push(baseTask({ id: 'BETA-1', [field]: 'Foreign' }))
            taskMap.value = new Map(tasks.map((task) => [task.id, task]))
            const wrapper = mount(Board)
            try {
                await flushPromises()
                await wrapper.find('[data-testid="board-groupby"]').setValue(mode)
                const labels = () => wrapper.findAll('.swimlane-label').map((label) => label.text())
                expect(labels()).toEqual([...expected, 'Alpha', 'Zulu', '(none)'])
                expect(wrapper.findAll('.swimlane-count').map((count) => count.text())).toEqual(Array(6).fill('1'))
                expect(wrapper.findAll('article.task')).toHaveLength(6)
                expect(wrapper.findAll('[data-column-kind="other"] article.task')).toHaveLength(1)

                expect(wrapper.find('.swimlane-count button').exists()).toBe(false) // one status each
                await wrapper.findAll('.swimlane-header')[0]!.trigger('click')
                source.value = [...configured].reverse()
                await nextTick()
                const reordered = mode === 'priority' ? configured : [...configured].reverse()
                expect(labels()).toEqual(reordered.concat(['Alpha', 'Zulu', '(none)']))
                expect(wrapper.find('.swimlane-header.collapsed .swimlane-label').text()).toBe(expected[0])
                expect(wrapper.findAll('article.task')).toHaveLength(5)
            } finally {
                wrapper.unmount()
            }
        },
    )

    it('keeps assignees alphabetical and missing values last', async () => {
        const tasks = ['zoe', 'amy', '', 'ben'].map((assignee, index) =>
            baseTask({ id: `ACME-${index + 1}`, assignee }),
        )
        taskMap.value = new Map(tasks.map((task) => [task.id, task]))
        const wrapper = mount(Board)
        try {
            await flushPromises()
            await wrapper.find('[data-testid="board-groupby"]').setValue('assignee')
            expect(wrapper.findAll('.swimlane-label').map((label) => label.text())).toEqual([
                'amy',
                'ben',
                'zoe',
                '(none)',
            ])
        } finally {
            wrapper.unmount()
        }
    })

    it('matches backend case and separators for the order, and names lanes as the first listed spelling (DEV-2369)', async () => {
        configStore.priorities.value = ['\u00e4', 'Very High', 'Zed', '\u00c4', 'Low', 'very-high']
        const tasks = ['VERY_HIGH', 'low', '\u00c4', '\u00e4', 'Zed'].map((priority, index) =>
            baseTask({ id: `ACME-${index + 1}`, priority }),
        )
        taskMap.value = new Map(tasks.map((task) => [task.id, task]))
        const wrapper = mount(Board)
        try {
            await flushPromises()
            await wrapper.find('[data-testid="board-groupby"]').setValue('priority')
            expect(wrapper.findAll('.swimlane-label').map((label) => label.text())).toEqual([
                'Low',
                'Zed',
                'VERY_HIGH',
                '\u00e4',
            ])
        } finally {
            wrapper.unmount()
        }
    })

    it('falls back to alphabetical order when the configuration has no values', async () => {
        configStore.priorities.value = []
        const tasks = ['Medium', '', 'High', 'Low'].map((priority, index) =>
            baseTask({ id: `ACME-${index + 1}`, priority }),
        )
        taskMap.value = new Map(tasks.map((task) => [task.id, task]))
        const wrapper = mount(Board)
        try {
            await flushPromises()
            await wrapper.find('[data-testid="board-groupby"]').setValue('priority')
            expect(wrapper.findAll('.swimlane-label').map((label) => label.text())).toEqual([
                'High',
                'Low',
                'Medium',
                '(none)',
            ])
        } finally {
            wrapper.unmount()
        }
    })

    it('puts default Critical and High lanes above Medium and Low', async () => {
        configStore.priorities.value = ['Low', 'Medium', 'High', 'Critical']
        const tasks = ['Low', 'High', 'Critical', 'Medium'].map((priority, index) =>
            baseTask({ id: `ACME-${index + 1}`, priority }),
        )
        taskMap.value = new Map(tasks.map((task) => [task.id, task]))
        const wrapper = mount(Board)
        try {
            await flushPromises()
            await wrapper.find('[data-testid="board-groupby"]').setValue('priority')
            expect(wrapper.findAll('.swimlane-label').map((label) => label.text())).toEqual([
                'Critical',
                'High',
                'Medium',
                'Low',
            ])
        } finally {
            wrapper.unmount()
        }
    })

    it('orders only the active query members, not unrelated cached groups', async () => {
        configStore.priorities.value = ['High', 'Medium', 'Low']
        const tasks = [
            baseTask({ id: 'ACME-1', priority: 'High' }),
            baseTask({ id: 'ACME-2', priority: 'Medium', status: 'Legacy' }),
        ]
        taskMap.value = new Map(tasks.map((task) => [task.id, task]))
        boardHandleFor({ project: 'ACME' }, new Set(['ACME-2']))
        const wrapper = mount(Board)
        try {
            await flushPromises()
            await wrapper.find('[data-testid="board-groupby"]').setValue('priority')
            expect(wrapper.findAll('.swimlane-label').map((label) => label.text())).toEqual(['Medium'])
            expect(wrapper.find('.swimlane-count').text()).toBe('1')
            expect(wrapper.findAll('article.task')).toHaveLength(1)
        } finally {
            wrapper.unmount()
        }
    })
})

describe('Board no-op drop guards (DEV-102)', () => {
    beforeEach(() => {
        vi.useFakeTimers()
        vi.setSystemTime(new Date('2026-01-05T12:00:00'))
        route.state.query = { project: 'ACME' }
        taskMap.value = new Map()
        taskVersion.value = 0
        boardQueryHandles.clear()
        configStore.statuses.value = ['Todo', 'Doing', 'Done']
        configStore.priorities.value = ['low', 'med', 'high']
        configStore.types.value = ['task']
        showConfigMock.mockReset().mockResolvedValue({})
        setStatusMock.mockClear()
        vi.mocked(showToast).mockClear()
        invalidateCompletionPolicies()
        localStorage.clear()
    })
    afterEach(() => {
        configStore.priorities.value = ['low', 'med', 'high']
        configStore.types.value = ['task']
        vi.useRealTimers()
    })

    async function mountSettled() {
        const wrapper = mount(Board)
        await flushPromises()
        setStatusMock.mockClear()
        tasksStore.upsert.mockClear()
        boardHandleFor({ project: 'ACME' }).refresh.mockClear()
        vi.mocked(showToast).mockClear()
        return wrapper
    }

    it('drops on the current column without any request, optimistic write, toast, or refresh', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'Todo' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = await mountSettled()
        try {
            const card = wrapper.findAll('article.card.task').find((c) => c.text().includes('ACME-1'))!
            await card.trigger('dragstart')
            await wrapper.find('.column[data-column-kind="status"][data-status="Todo"]').trigger('drop')
            await flushPromises()

            expect(setStatusMock).not.toHaveBeenCalled()
            expect(tasksStore.upsert).not.toHaveBeenCalled()
            expect(boardHandleFor({ project: 'ACME' }).refresh).not.toHaveBeenCalled()
            expect(showToast).not.toHaveBeenCalled()
        } finally {
            wrapper.unmount()
        }
    })

    it('treats a case-variant of the configured label as the same effective status', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'todo' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = await mountSettled()
        try {
            // The task renders inside the configured "Todo" column.
            const todoColumn = wrapper.find('.column[data-column-kind="status"][data-status="Todo"]')
            expect(todoColumn.find('article.card.task').text()).toContain('ACME-1')

            const card = todoColumn.find('article.card.task')
            await card.trigger('dragstart')
            await todoColumn.trigger('drop')
            await flushPromises()

            expect(setStatusMock).not.toHaveBeenCalled()
            expect(tasksStore.upsert).not.toHaveBeenCalled()
        } finally {
            wrapper.unmount()
        }
    })

    it('keeps distinct raw statuses sharing a bucket a real server-judged write', async () => {
        configStore.statuses.value = ['Todo', 'Doing', 'Done', '__other__']
        // "Other" normalizes onto the configured "__other__" bucket but is a
        // distinct raw value: the drop must still write "__other__".
        const tasks = [baseTask({ id: 'ACME-1', status: 'Other' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = await mountSettled()
        try {
            const configured = wrapper.find('.column[data-column-kind="status"][data-status="__other__"]')
            expect(configured.find('article.card.task').text()).toContain('ACME-1')

            const card = configured.find('article.card.task')
            await card.trigger('dragstart')
            await configured.trigger('drop')
            await flushPromises()

            expect(setStatusMock).toHaveBeenCalledExactlyOnceWith('ACME-1', '__other__')
        } finally {
            wrapper.unmount()
        }
    })

    it('posts exactly one status change for a genuine cross-column drop and reconciles', async () => {
        const tasks = [baseTask({ id: 'ACME-1', status: 'Todo' })]
        taskMap.value = new Map(tasks.map((t) => [t.id, t]))
        taskVersion.value++

        const wrapper = await mountSettled()
        try {
            const card = wrapper.findAll('article.card.task').find((c) => c.text().includes('ACME-1'))!
            await card.trigger('dragstart')
            await wrapper.find('.column[data-column-kind="status"][data-status="Doing"]').trigger('drop')
            await flushPromises()

            expect(setStatusMock).toHaveBeenCalledExactlyOnceWith('ACME-1', 'Doing')
            expect(tasksStore.upsert).toHaveBeenCalledTimes(1)
            expect(boardHandleFor({ project: 'ACME' }).refresh).toHaveBeenCalled()
            expect(showToast).toHaveBeenCalled()
        } finally {
            wrapper.unmount()
        }
    })
})
