import { mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import ChildProgressCount from '../components/ChildProgressCount.vue'
import TaskPanelChildrenSection from '../components/task-panel/TaskPanelChildrenSection.vue'

const navigateTask = vi.fn()
vi.mock('../composables/useTaskPanelController', () => ({
    useTaskPanelController: () => ({ navigateTask }),
}))

const progress = {
    done: 1,
    total: 2,
    children: [
        { id: 'SHOP-3', title: 'Payment form', status: 'Done', done: true },
        { id: 'SHOP-4', title: 'Address lookup', status: 'InProgress', done: false },
    ],
}

describe('TaskPanelChildrenSection (DEV-1061)', () => {
    it('lists each child with its status and title, and how many are done', () => {
        const wrapper = mount(TaskPanelChildrenSection, { props: { progress } })
        expect(wrapper.get('[data-testid="task-panel-children-count"]').text()).toBe('1 of 2 done')
        const rows = wrapper.findAll('.task-panel-children__row')
        expect(rows.map((row) => row.findAll('span').map((span) => span.text()))).toEqual([
            ['SHOP-3', 'Done', 'Payment form'],
            ['SHOP-4', 'InProgress', 'Address lookup'],
        ])
        expect(rows[0]!.classes()).toContain('task-panel-children__row--done')
    })

    it('opens a child in the panel on click', async () => {
        const wrapper = mount(TaskPanelChildrenSection, { props: { progress } })
        await wrapper.findAll('.task-panel-children__row')[1]!.trigger('click')
        expect(navigateTask).toHaveBeenCalledWith('SHOP-4')
    })
})

describe('ChildProgressCount (DEV-1061)', () => {
    it('shows done of total and names it', () => {
        const wrapper = mount(ChildProgressCount, { props: { progress } })
        expect(wrapper.text()).toBe('1/2')
        expect(wrapper.attributes('title')).toBe('1 of 2 children done')
    })

    it('renders nothing without children', () => {
        expect(mount(ChildProgressCount, { props: { progress: undefined } }).html()).toBe('<!--v-if-->')
    })
})
