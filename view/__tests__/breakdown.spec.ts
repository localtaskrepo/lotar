import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import type { TaskDTO } from '../api/types'
import UiHoverList from '../components/UiHoverList.vue'
import { countRows, statusCounts, taskStatusRows } from '../utils/breakdown'

const part = (key: string, count: number) => ({ key, label: key, count })
const task = (status: string, done = false) => ({ status, done }) as unknown as TaskDTO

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

    it('says how many list entries it leaves out', () => {
        const items = Array.from({ length: 5 }, (_, index) => ({ key: `${index}`, text: `file ${index}` }))
        const lines = (limit?: number) =>
            mount(UiHoverList, { props: { items, ...(limit ? { limit } : {}) } })
                .findAll('li')
                .map((line) => line.text())
        expect(lines()).toHaveLength(5)
        expect(lines(3)).toEqual(['file 0', 'file 1', 'file 2', '+2 more'])
    })
})
