import { mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'
import type { TaskDTO } from '../api/types'
import TaskTable from '../components/TaskTable.vue'

const compactLayout = ref(false)
vi.mock('../composables/useCompactLayout', () => ({ useCompactLayout: () => compactLayout }))

const tasks = [
    {
        id: 'PRJ-2',
        title: 'Bravo',
        status: 'open',
        priority: 'med',
        task_type: 'task',
        assignee: 'bob',
        created: '2025-08-19T10:00:00Z',
        modified: '2025-08-20T10:00:00Z',
        tags: ['b'],
        relationships: {},
        comments: [],
        custom_fields: {},
        sprints: [],
        releases: [],
        references: [],
        history: [],
    },
    {
        id: 'PRJ-1',
        title: 'Alpha',
        status: 'in-progress',
        priority: 'low',
        task_type: 'task',
        assignee: 'alice',
        created: '2025-08-20T10:00:00Z',
        modified: '2025-08-21T10:00:00Z',
        tags: ['a'],
        relationships: {},
        comments: [],
        custom_fields: {},
        sprints: [],
        releases: [],
        references: [],
        history: [],
    },
]

describe('TaskTable', () => {
    beforeEach(() => {
        localStorage.clear()
        compactLayout.value = false
    })

    function makeDataTransfer() {
        const store: Record<string, string> = {}
        return {
            effectAllowed: 'move',
            setData: (type: string, value: string) => {
                store[type] = value
            },
            getData: (type: string) => store[type] || '',
        } as any
    }

    it('sorts by title asc then desc when clicking header', async () => {
        const wrapper = mount(TaskTable, { props: { tasks, statuses: ['open', 'in-progress', 'done'] } })
        const headers = wrapper.findAll('th')
        const titleHeader = headers.find((h) => h.text().toLowerCase().includes('title'))!
        const titleButton = titleHeader.find('button.header-button')
        await titleButton.trigger('click') // asc
        await wrapper.vm.$nextTick()
        const firstRow = wrapper.findAll('tr').filter((r) => r.find('td').exists())[0]!
        expect(firstRow.text()).toContain('Alpha')
        await titleButton.trigger('click') // desc
        await wrapper.vm.$nextTick()
        const firstRowDesc = wrapper.findAll('tr').filter((r) => r.find('td').exists())[0]!
        expect(firstRowDesc.text()).toContain('Bravo')
    })

    it('marks a status saved in another letter case as its configured spelling (DEV-2381)', () => {
        const rows: [string, string?][] = [
            ['InProgress'],
            ['inprogress', 'InProgress'],
            ['INPROGRESS', 'InProgress'],
            ['inactive', 'Inactive'],
            ['Todo'],
        ]
        const task_state = { is_done: false, done_states: ['Done'], due_bucket: null, calendar_day: '2026-10-05' }
        const wrapper = mount(TaskTable, {
            props: {
                tasks: rows.map(([status, configured_status], index) => ({
                    ...tasks[0]!,
                    id: `PRJ-${index + 1}`,
                    status,
                    task_state: { ...task_state, configured_status },
                })),
            },
        })
        const kinds = wrapper.findAll('.status').map((mark) => [mark.text(), mark.attributes('data-kind')])
        expect(Object.fromEntries(kinds)).toEqual({
            InProgress: 'active',
            inprogress: 'active',
            INPROGRESS: 'active',
            inactive: 'open',
            Todo: 'open',
        })
    })

    it('reorders columns via drag and drop and persists', async () => {
        const wrapper = mount(TaskTable, { props: { tasks, projectKey: 'PRJ' } })

        const labels = () => wrapper.findAll('button.header-button .header-button__label').map((n) => n.text())

        const before = labels()
        expect(before).toContain('Priority')
        expect(before).toContain('Status')

        const buttons = wrapper.findAll('button.header-button')
        const priorityButton = buttons.find((b) => b.text().includes('Priority'))!
        const statusTh = wrapper.findAll('th').find((th) => th.text().includes('Status'))!

        const dt = makeDataTransfer()
        await priorityButton.trigger('dragstart', { dataTransfer: dt })
        await statusTh.trigger('dragover', { dataTransfer: dt, clientX: 0 })
        await statusTh.trigger('drop', { dataTransfer: dt, clientX: 0 })

        const after = labels()
        expect(after.indexOf('Priority')).toBeLessThan(after.indexOf('Status'))

        const savedOrder = JSON.parse(localStorage.getItem('lotar.taskTable.columnOrder::PRJ') || '[]')
        expect(savedOrder.indexOf('priority')).toBeGreaterThanOrEqual(0)
        expect(savedOrder.indexOf('status')).toBeGreaterThanOrEqual(0)
        expect(savedOrder.indexOf('priority')).toBeLessThan(savedOrder.indexOf('status'))
    })

    it('leaves the columns alone when a link is dragged over and dropped on a header (DEV-2360)', async () => {
        const wrapper = mount(TaskTable, { props: { tasks, projectKey: 'PRJ' } })
        const labels = () => wrapper.findAll('button.header-button .header-button__label').map((n) => n.text())
        const before = labels()
        const statusTh = wrapper.get('th[data-column="status"]')

        const dt = makeDataTransfer()
        dt.setData('text/plain', 'https://example.com/')
        await statusTh.trigger('dragover', { dataTransfer: dt, clientX: 0 })
        expect(wrapper.find('.is-drag-over').exists()).toBe(false)

        await statusTh.trigger('drop', { dataTransfer: dt, clientX: 0 })
        expect(labels()).toEqual(before)
        expect(localStorage.getItem('lotar.taskTable.columnOrder::PRJ')).toBeNull()
    })

    it('uses per-project sort keys', async () => {
        localStorage.clear()
        const w1 = mount(TaskTable, { props: { tasks, projectKey: 'P1' } })
        const headers1 = w1.findAll('th')
        const titleHeader1 = headers1.find((h) => h.text().toLowerCase().includes('title'))!
        await titleHeader1.find('button.header-button').trigger('click') // set P1 sort
        const w2 = mount(TaskTable, { props: { tasks, projectKey: 'P2' } })
        const headers2 = w2.findAll('th')
        const statusHeader2 = headers2.find((h) => h.text().toLowerCase().includes('status'))!
        await statusHeader2.find('button.header-button').trigger('click') // set P2 sort
        const s1 = JSON.parse(localStorage.getItem('lotar.taskTable.sort::P1') || '{}')
        const s2 = JSON.parse(localStorage.getItem('lotar.taskTable.sort::P2') || '{}')
        expect(s1.key).toBe('title')
        expect(s2.key).toBe('status')
    })

    it('renders sprint chips with non-breaking labels', () => {
        const sprintTasks = [
            {
                ...tasks[0],
                sprints: [42],
            },
        ]
        const wrapper = mount(TaskTable, {
            props: {
                tasks: sprintTasks as any,
                sprintLookup: {
                    42: { label: '#42 Ultra Long Sprint Name For Preview', state: 'active' },
                },
                statuses: ['open'],
            },
        })
        const chip = wrapper.find('.sprint-chip')
        expect(chip.exists()).toBe(true)
        expect(chip.text()).toContain('\u00a0')
        expect(chip.attributes('title')).toContain('#42 Ultra Long Sprint Name For Preview')
    })

    it('keeps an open answer and its typed text when a live update reorders or adds rows', async () => {
        const question = {
            date: '2026-01-02T00:00:00Z',
            text: 'Ship it?',
            question: { options: [{ key: 'y', label: 'Yes' }] },
        }
        const [bravo, alpha] = tasks as unknown as TaskDTO[]
        const asked = { ...alpha, comments: undefined, open_question: question } as TaskDTO
        const wrapper = mount(TaskTable, { props: { tasks: [bravo!, asked] } })
        await wrapper.get('[data-testid="open-question-toggle"]').trigger('click')
        await wrapper.get('[data-testid="question-other-input"]').setValue('half-written reply')

        const added = { ...bravo!, id: 'PRJ-3', title: 'Charlie' }
        await wrapper.setProps({ tasks: [added, asked, bravo!] })

        const input = wrapper.find('[data-testid="question-other-input"]')
        expect(input.exists()).toBe(true)
        expect((input.element as HTMLInputElement).value).toBe('half-written reply')
    })

    it('names a hidden sort column in the compact sort bar and flips its direction', async () => {
        compactLayout.value = true
        const wrapper = mount(TaskTable, { props: { tasks, sort: { key: 'effort', dir: 'desc' } } })
        const select = wrapper.get<HTMLSelectElement>('[data-testid="task-table-sort"]')
        const labels = () => select.findAll('option').map((option) => option.text())
        const shown = () => select.element.selectedOptions[0]?.text

        expect(shown()).toBe('Effort')
        await wrapper.get('[data-testid="task-table-sortdir"]').trigger('click')
        expect(wrapper.emitted('update:sort')).toEqual([[{ key: 'effort', dir: 'asc' }]])

        await wrapper.setProps({ sort: { key: 'custom:risk_level', dir: 'asc' } })
        expect(shown()).toBe('Risk level')

        // A visible column is listed once, and the hidden one is gone again.
        await wrapper.setProps({ sort: { key: 'title', dir: 'asc' } })
        expect(shown()).toBe('Title')
        expect(labels().filter((label) => label === 'Title')).toHaveLength(1)
        expect(labels()).not.toContain('Effort')
    })
})
