import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import { api } from '../api/client'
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

    it('links a child in another repo to its own LoTaR, and says why one is unresolved (DEV-1063)', async () => {
        navigateTask.mockClear()
        const wrapper = mount(TaskPanelChildrenSection, {
            props: {
                progress: {
                    done: 1,
                    total: 2,
                    children: [
                        {
                            id: 'lotar:DEV-1',
                            title: 'Release',
                            status: 'Done',
                            done: true,
                            url: 'https://lotar.example/task/DEV-1',
                        },
                        {
                            id: 'gone:DEV-2',
                            title: '',
                            status: '',
                            done: false,
                            unresolved: "repo 'gone' is not registered",
                        },
                    ],
                },
            },
        })
        const [linked, unresolved] = wrapper.findAll('.task-panel-children__row')
        expect(linked!.element.tagName).toBe('A')
        expect(linked!.attributes('href')).toBe('https://lotar.example/task/DEV-1')
        expect(linked!.attributes('target')).toBe('_blank')
        await linked!.trigger('click')
        expect(navigateTask).not.toHaveBeenCalled()
        expect(unresolved!.element.tagName).toBe('SPAN')
        expect(unresolved!.findAll('span').map((span) => span.text())).toEqual([
            'gone:DEV-2',
            'unresolved',
            "repo 'gone' is not registered",
        ])
        expect(unresolved!.classes()).toContain('task-panel-children__row--unresolved')
    })
})

const ROW = '<div @click="rowClick"><ChildProgressCount :progress="progress" /></div>'

describe('ChildProgressCount (DEV-1061)', () => {
    it('shows done of total and names it', () => {
        const wrapper = mount(ChildProgressCount, { props: { progress, taskId: 'DEV-1' } })
        expect(wrapper.text()).toBe('1/2')
        expect(wrapper.get('button').attributes('aria-label')).toBe('DEV-1: 1 of 2 children done')
        expect(wrapper.attributes('title')).toBeUndefined()
    })

    it('lists the children per status and the open ones on hover, and leaves the row alone (DEV-1609)', async () => {
        const rowClick = vi.fn()
        const wrapper = mount(
            { components: { ChildProgressCount }, setup: () => ({ progress, rowClick }), template: ROW },
            { attachTo: document.body },
        )
        const count = wrapper.getComponent(ChildProgressCount)
        await count.get('button').trigger('click')
        expect(rowClick).not.toHaveBeenCalled()
        await count.trigger('mouseenter')
        await flushPromises()
        const openChild = progress.children.find((child) => !child.done)!
        const doneChild = progress.children.find((child) => child.done)!
        const card = document.querySelector('.ui-hover-card')!
        const rows = [...card.querySelectorAll('[data-part]')].map((row) => row.textContent)
        expect(rows).toEqual([`${openChild.status}1`, `${doneChild.status}1`, 'Total2'])
        const items = [...card.querySelectorAll('li')].map((item) => item.textContent)
        expect(items).toEqual([`${openChild.id}${openChild.title}${openChild.status}`])
        wrapper.unmount()
    })

    it("names a status as the child's own project does, without a request (DEV-2377)", async () => {
        const showConfig = vi.spyOn(api, 'showConfig')
        const children = ['inprogress', 'inprogress', 'Todo'].map((status, index) => ({
            id: `API-${index + 1}`,
            title: `Child ${index + 1}`,
            status,
            ...(status === 'inprogress' ? { configured_status: 'InProgress' } : {}),
            done: false,
        }))
        const wrapper = mount(ChildProgressCount, {
            props: { progress: { done: 0, total: 3, children }, taskId: 'SHOP-1' },
            attachTo: document.body,
        })
        await flushPromises()
        await wrapper.trigger('mouseenter')
        await flushPromises()
        const rows = [...document.querySelectorAll('.ui-hover-card [data-part]')].map((row) => row.textContent)
        expect(rows).toEqual(['InProgress2', 'Todo1', 'Total3'])
        expect(showConfig).not.toHaveBeenCalled()
        wrapper.unmount()
        showConfig.mockRestore()
    })

    it('keeps the browser hover text inside a link or when the children are not all known (DEV-1609)', () => {
        const inLink = mount(ChildProgressCount, { props: { progress, plain: true } })
        const partly = mount(ChildProgressCount, { props: { progress: { ...progress, total: 3 } } })
        for (const wrapper of [inLink, partly]) expect(wrapper.find('button').exists()).toBe(false)
        expect(inLink.attributes('title')).toBe('1 of 2 children done')
        expect(partly.attributes('title')).toBe('1 of 3 children done')
    })

    it('renders nothing without children', () => {
        expect(mount(ChildProgressCount, { props: { progress: undefined } }).html()).toBe('<!--v-if-->')
    })
})
