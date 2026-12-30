import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import { reactive } from 'vue'
import TaskPanelSummarySection from '../components/task-panel/TaskPanelSummarySection.vue'
import type { TaskPanelFormState } from '../composables/task-panel/useTaskPanelPersistence'

function section(values: Pick<TaskPanelFormState, 'status' | 'task_type' | 'priority'>) {
    const form = reactive<TaskPanelFormState>({
        id: 'A-1',
        title: 'A-1',
        project: 'A',
        reporter: '',
        assignee: '',
        due_date: '',
        effort: '',
        description: '',
        tags: [],
        sprints: [],
        releases: [],
        ...values,
    })
    const wrapper = mount(TaskPanelSummarySection, {
        props: {
            form,
            mode: 'edit',
            projects: [{ prefix: 'A' }],
            projectLabel: (project) => project.prefix,
            types: ['Feature', 'Bug'],
            statuses: ['Todo', 'InProgress'],
            priorities: ['Low', 'High'],
        },
    })
    const select = (label: string) => wrapper.get<HTMLSelectElement>(`select[aria-label="${label}"]`)
    return { form, wrapper, select }
}

describe('TaskPanelSummarySection', () => {
    it('shows the configured option for a value stored in other letter case, without editing it (DEV-2386)', () => {
        const stored = { status: 'inprogress', task_type: 'bug', priority: 'HIGH' }
        const { form, wrapper, select } = section(stored)

        expect(select('Status').element.value).toBe('InProgress')
        expect(select('Type').element.value).toBe('Bug')
        expect(select('Priority').element.value).toBe('High')
        expect(form).toMatchObject(stored)
        expect(wrapper.emitted('updateStatus')).toBeUndefined()
        expect(wrapper.emitted('fieldBlur')).toBeUndefined()
    })

    it('puts a picked option into the form before it asks for the save', async () => {
        const { form, wrapper, select } = section({ status: 'inprogress', task_type: 'bug', priority: 'HIGH' })

        await select('Status').setValue('Todo')
        await select('Type').setValue('Feature')
        await select('Priority').setValue('Low')

        expect(form).toMatchObject({ status: 'Todo', task_type: 'Feature', priority: 'Low' })
        expect(wrapper.emitted('updateStatus')).toEqual([['Todo']])
        expect(wrapper.emitted('fieldBlur')).toEqual([['task_type'], ['priority']])
    })
})
