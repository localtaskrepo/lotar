import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import type { TaskDTO } from '../api/types'
import UiHoverList from '../components/UiHoverList.vue'
import { countRows, statusCounts, taskStatusRows } from '../utils/breakdown'

const part = (key: string, count: number) => ({ key, label: key, count })
const task = (status: string, configured?: string) =>
    ({ id: 'SHOP-1', status, task_state: { configured_status: configured } }) as unknown as TaskDTO
const lines = (rows: ReadonlyArray<{ label: string; value?: string | number; count?: number }> | null) =>
    rows?.map((row) => `${row.label} ${row.value ?? row.count}`)

describe('hover card breakdowns (DEV-1609)', () => {
    it('lists the filled parts and their total', () => {
        const rows = countRows([part('Todo', 2), part('Doing', 0), part('Done', 1)], 3)
        expect(rows?.map(({ label, value, part: kind }) => [label, value, kind])).toEqual([
            ['Todo', 2, 'status'],
            ['Done', 1, 'status'],
            ['Total', 3, 'total'],
        ])
    })

    it('leaves a number plain when one part covers it or the parts do not add up', () => {
        expect(countRows([part('Todo', 3), part('Done', 0)], 3)).toBeNull()
        expect(countRows([part('Todo', 2), part('Done', 2)], 3)).toBeNull()
        expect(countRows([], 0)).toBeNull()
    })

    it('counts statuses with the largest open one first and done ones last', () => {
        const counts = statusCounts([
            { status: 'Done', done: true },
            { status: 'Done', done: true },
            { status: 'Doing', done: false },
            { status: 'Todo', done: false },
            { status: 'Todo', done: false },
            { status: ' ', done: false },
        ])
        expect(counts.map(({ label, count }) => `${label} ${count}`)).toEqual([
            'Todo 2',
            '(none) 1',
            'Doing 1',
            'Done 2',
        ])
    })

    it('reads the statuses of loaded tasks', () => {
        expect(taskStatusRows([task('Todo'), task('Todo')])).toBeNull()
        expect(taskStatusRows([task('Todo'), task('Doing')])?.map((row) => row.label)).toEqual([
            'Doing',
            'Todo',
            'Total',
        ])
    })

    it('counts spellings that differ only in letter case as one status, as configured (DEV-2377)', () => {
        const stored = task('inprogress', 'InProgress')
        const tasks = [stored, stored, task('INPROGRESS', 'InProgress'), task('Todo'), task('In Progress')]
        expect(lines(taskStatusRows(tasks))).toEqual(['InProgress 3', 'In Progress 1', 'Todo 1', 'Total 5'])
        expect(taskStatusRows([task('todo', 'Todo'), task('Todo')])).toBeNull()
    })

    it('takes the spelling most tickets have when their projects differ (DEV-2377)', () => {
        const mixed = [task('DOING'), task('doing', 'Doing'), task('doing', 'Doing'), task('örs', 'Örs')]
        for (const tasks of [mixed, [...mixed].reverse()])
            expect(lines(taskStatusRows(tasks))).toEqual(['Doing 3', 'Örs 1', 'Total 4'])
    })

    it('keeps the most used stored spelling of a status no project lists (DEV-2377)', () => {
        const tasks = [task('LATER'), task('Later'), task('Later'), task('Todo')]
        for (const list of [tasks, [...tasks].reverse()])
            expect(lines(taskStatusRows(list))).toEqual(['Later 3', 'Todo 1', 'Total 4'])
    })

    it('ignores the configured spelling of a status the page changed since (DEV-2377)', () => {
        const rows = taskStatusRows([task('Done', 'InProgress'), task('Todo')])
        expect(lines(rows)).toEqual(['Done 1', 'Todo 1', 'Total 2'])
    })

    it('keeps an unresolved child apart from a status of that name (DEV-2377)', () => {
        const counts = statusCounts([
            { status: 'unresolved', done: false, unresolved: 'no such repo' },
            { status: 'Unresolved', done: true },
        ])
        expect(lines(counts)).toEqual(['unresolved 1', 'Unresolved 1'])
    })

    it('says how many list entries it leaves out', () => {
        const items = Array.from({ length: 5 }, (_, index) => ({ key: `${index}`, text: `file ${index}` }))
        const shown = (limit?: number) =>
            mount(UiHoverList, { props: { items, ...(limit ? { limit } : {}) } })
                .findAll('li')
                .map((line) => line.text())
        expect(shown()).toHaveLength(5)
        expect(shown(3)).toEqual(['file 0', 'file 1', 'file 2', '+2 more'])
    })
})
