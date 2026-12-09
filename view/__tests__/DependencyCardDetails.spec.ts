import { mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import type { RelationshipNode, TaskDTO } from '../api/types'
import DependencyCardDetails from '../components/DependencyCardDetails.vue'

vi.mock('../api/client', () => ({ api: { showConfig: vi.fn(async () => ({})) } }))

const yesterday = (() => {
    const d = new Date()
    d.setDate(d.getDate() - 1)
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
})()

function cardNode(task: Partial<TaskDTO>, isDone = false): RelationshipNode {
    return {
        id: 'DEV-7',
        title: 'Card',
        status: task.status ?? 'Todo',
        state: 'active',
        project: 'DEV',
        is_done: isDone,
        matches_filter: true,
        task: { id: 'DEV-7', title: 'Card', status: 'Todo', tags: [], due_date: yesterday, ...task } as TaskDTO,
    }
}

const dueLine = (node: RelationshipNode) =>
    mount(DependencyCardDetails, { props: { node, fields: { due_date: true } } }).find('.is-overdue')

describe('DependencyCardDetails overdue', () => {
    it('is overdue when the shared predicate says so', () => {
        const node = cardNode({ task_state: { is_done: false, due_bucket: 'overdue', calendar_day: yesterday } })
        expect(dueLine(node).exists()).toBe(true)
    })

    it('follows the server due bucket, not the browser day', () => {
        const node = cardNode({ task_state: { is_done: false, due_bucket: 'today', calendar_day: yesterday } })
        expect(dueLine(node).exists()).toBe(false)
    })

    it('is not overdue when the task status is one of its done states', () => {
        const node = cardNode({
            status: 'Shipped',
            task_state: { done_states: ['Shipped'], is_done: false, due_bucket: 'overdue', calendar_day: yesterday },
        })
        expect(dueLine(node).exists()).toBe(false)
    })
})
