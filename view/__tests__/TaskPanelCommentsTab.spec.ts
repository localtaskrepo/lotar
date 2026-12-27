import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import type { TaskComment } from '../api/types'
import TaskPanelCommentsTab from '../components/task-panel/TaskPanelCommentsTab.vue'

function mountTab(comments: TaskComment[], extra: Record<string, unknown> = {}) {
    return mount(TaskPanelCommentsTab, {
        props: {
            mode: 'edit',
            task: { comments },
            newComment: '',
            submitting: false,
            editingCommentIndex: null,
            editingCommentText: '',
            editingCommentSubmitting: false,
            formatDate: (input: string) => input,
            setEditingTextarea: () => {},
            ...extra,
        },
        global: { stubs: { MarkdownContent: { props: ['source'], template: '<p>{{ source }}</p>' } } },
    })
}

describe('TaskPanelCommentsTab (DEV-327)', () => {
    it('shows the author next to the date, and comments without one as before', () => {
        const wrapper = mountTab([
            { date: '2026-11-12', author: 'claude', text: 'new' },
            { date: '2026-01-01', text: 'old' },
        ])
        const metas = wrapper.findAll('.task-panel__comment-meta').map((meta) => meta.text())
        expect(wrapper.findAll('.task-panel__comment-edit')).toHaveLength(0)
        expect(metas).toEqual(['claude · 2026-11-12', '2026-01-01'])
    })

    it('shows a hand-off report under its text and offers a Hand-off type chip (DEV-490)', () => {
        const wrapper = mount(TaskPanelCommentsTab, {
            props: {
                mode: 'edit',
                task: {
                    comments: [
                        { date: '2026-11-12', author: 'claude', text: 'note' },
                        {
                            date: '2026-11-13',
                            author: 'claude',
                            text: 'done',
                            report: { checks: [{ command: 'npm test', result: 'passed' }] },
                        },
                    ],
                },
                newComment: '',
                submitting: false,
                editingCommentIndex: null,
                editingCommentText: '',
                editingCommentSubmitting: false,
                formatDate: (input: string) => input,
                setEditingTextarea: () => {},
            },
            global: { stubs: { MarkdownContent: { props: ['source'], template: '<p>{{ source }}</p>' } } },
        })
        expect(wrapper.findAll('[data-testid="comment-report"]')).toHaveLength(1)
        const chips = wrapper.findAll('.task-panel__activity-filter-chip').map((chip) => chip.text())
        expect(chips).toEqual(expect.arrayContaining(['Comment', 'Hand-off']))
    })
})

describe('TaskPanelCommentsTab (DEV-491)', () => {
    it('mutes only the comments automation wrote', () => {
        const wrapper = mountTab([
            { date: '2026-11-13', author: 'automation', text: 'Agent job failed' },
            { date: '2026-11-13', author: 'claude', text: 'Fixed it' },
            { date: '2026-11-13', text: 'old' },
            {
                date: '2026-11-14',
                author: 'automation',
                text: 'Which?',
                question: { options: [{ key: 'yes', label: 'Yes' }] },
            },
        ])
        const muted = wrapper
            .findAll('.task-panel__comment')
            .map((comment) => comment.classes('task-panel__comment--automation'))
        expect(muted).toEqual([true, false, false, false])
    })
})

describe('TaskPanelCommentsTab (DEV-809)', () => {
    const question: TaskComment = {
        date: '2026-11-20',
        author: 'claude',
        text: 'Ship it?',
        question: { options: [{ key: 'y', label: 'Yes' }] },
    }

    it('offers Delete on comments, Withdraw on an open question, and emits the stored index', async () => {
        const wrapper = mountTab([
            { date: '2026-11-19', author: 'claude', text: 'gone', deleted_at: '2026-11-21' },
            { date: '2026-11-19', author: 'claude', text: 'note' },
            question,
        ])
        const buttons = wrapper.findAll('[data-testid="comment-delete"]')
        expect(buttons.map((button) => button.text())).toEqual(['Delete', 'Withdraw'])
        await buttons[1]!.trigger('click')
        expect(wrapper.emitted('delete')).toEqual([[2]])
    })

    it('hides deleted comments behind a toggle that lists them with Restore', async () => {
        const wrapper = mountTab([
            { date: '2026-11-19', author: 'claude', text: 'gone', deleted_at: '2026-11-21' },
            { date: '2026-11-19', author: 'claude', text: 'note' },
        ])
        expect(wrapper.text()).not.toContain('gone')
        const toggle = wrapper.get('[data-testid="comments-deleted-toggle"]')
        expect(toggle.text()).toBe('Show 1 deleted')
        await toggle.trigger('click')
        expect(wrapper.get('[data-testid="comment-deleted"]').text()).toContain('gone')
        await wrapper.get('[data-testid="comment-restore"]').trigger('click')
        expect(wrapper.emitted('restore')).toEqual([[0]])
    })

    it('deletes an answer through its question', async () => {
        const wrapper = mountTab([
            question,
            { date: '2026-11-21', author: 'mallox', text: 'Answer: y', answer: { to: question.date, choice: ['y'] } },
        ])
        await wrapper.get('[data-testid="answer-delete"]').trigger('click')
        expect(wrapper.emitted('delete')).toEqual([[1]])
    })

    it('names each button after its comment, by the number `lotar show` prints (DEV-2076)', async () => {
        const answered = { ...question, date: '2026-11-22' }
        const wrapper = mountTab([
            { date: '2026-11-19', author: 'claude', text: 'gone', deleted_at: '2026-11-21' },
            { date: '2026-11-19', text: 'gone too', deleted_at: '2026-11-21' },
            { date: '2026-11-19', author: 'claude', text: 'one' },
            { date: '2026-11-19', author: 'claude', text: 'two' },
            question,
            answered,
            { date: '2026-11-23', author: 'mallox', text: 'Answer: y', answer: { to: answered.date, choice: ['y'] } },
        ])
        await wrapper.get('[data-testid="comments-deleted-toggle"]').trigger('click')
        const buttons = wrapper.findAll(
            '.task-panel__comment-actions button, [data-testid="answer-delete"], [data-testid="comment-restore"]',
        )
        const names = buttons.map((button) => button.attributes('aria-label'))
        expect(names).toEqual([
            'Edit comment 3 by claude',
            'Delete comment 3 by claude',
            'Edit comment 4 by claude',
            'Delete comment 4 by claude',
            'Edit question 5 by claude',
            'Withdraw question 5 by claude',
            'Edit question 6 by claude',
            'Delete question 6 by claude',
            'Delete answer 7 by mallox',
            'Restore comment 1 by claude',
            'Restore comment 2',
        ])
        for (const button of buttons) expect(button.attributes('aria-label')).toContain(button.text())

        await wrapper.setProps({ editingCommentIndex: 2, editingCommentText: 'one' })
        expect(wrapper.get('.task-panel__comment-edit').attributes('aria-label')).toBe('Text of comment 3 by claude')
    })
})

describe('TaskPanelCommentsTab (DEV-1055)', () => {
    it('announces the question count politely, and the new count after an answer', async () => {
        const first: TaskComment = {
            date: '2026-12-01',
            text: 'One?',
            question: { options: [{ key: 'y', label: 'Yes' }] },
        }
        const second: TaskComment = {
            date: '2026-12-02',
            text: 'Two?',
            question: { options: [{ key: 'y', label: 'Yes' }] },
        }
        const wrapper = mountTab([first, second])
        const line = wrapper.get('[data-testid="question-progress"]')
        expect(line.attributes('aria-live')).toBe('polite')
        expect(line.attributes('role')).toBe('status')
        expect(line.text()).toBe('0 of 2 questions answered')
        await wrapper.setProps({
            task: {
                comments: [
                    first,
                    second,
                    { date: '2026-12-03', text: 'Answer: y', answer: { to: first.date, choice: ['y'] } },
                ],
            },
        })
        expect(wrapper.get('[data-testid="question-progress"]').text()).toBe('1 of 2 questions answered')
    })
})

describe('TaskPanelCommentsTab (DEV-1442)', () => {
    it("resolves attachment: links in every comment against the ticket's attachments", () => {
        const wrapper = mount(TaskPanelCommentsTab, {
            props: {
                mode: 'edit',
                task: {
                    id: 'DEV-7',
                    comments: [
                        { date: '2026-12-17', author: 'claude', text: '![after](attachment:after.abc.png)' },
                        {
                            date: '2026-12-17T01',
                            author: 'claude',
                            text: 'Which?',
                            question: { options: [{ key: 'a', label: 'A' }] },
                        },
                    ],
                },
                newComment: '',
                submitting: false,
                editingCommentIndex: null,
                editingCommentText: '',
                editingCommentSubmitting: false,
                formatDate: (input: string) => input,
                setEditingTextarea: () => {},
            },
            global: {
                stubs: {
                    MarkdownContent: {
                        props: ['source', 'attachmentTaskId'],
                        template: '<p class="md" :data-task="attachmentTaskId">{{ source }}</p>',
                    },
                },
            },
        })
        const tasks = wrapper.findAll('.md').map((md) => md.attributes('data-task'))
        expect(tasks.length).toBeGreaterThan(1)
        expect(tasks.every((task) => task === 'DEV-7')).toBe(true)
    })
})

describe('TaskPanelCommentsTab of an archived or deleted task (DEV-2180)', () => {
    const question = (date: string, text: string): TaskComment => ({
        date,
        author: 'claude',
        text,
        question: { options: [{ key: 'y', label: 'Yes' }] },
    })
    const comments: TaskComment[] = [
        { date: '2026-01-01', author: 'claude', text: 'a comment' },
        question('2026-01-02', 'open?'),
        question('2026-01-03', 'answered?'),
        { date: '2026-01-04', author: 'mallox', text: '', answer: { to: '2026-01-03', choice: ['y'] } },
        { date: '2026-01-05', author: 'claude', text: 'gone', deleted_at: '2026-01-06' },
    ]

    it('reads everything and offers no edit, also for a comment that was being edited', async () => {
        const wrapper = mountTab(comments, { readOnly: true, editingCommentIndex: 0, editingCommentText: 'draft' })
        await wrapper.get('[data-testid="comments-deleted-toggle"]').trigger('click')
        expect(wrapper.text()).toContain('a comment')
        expect(wrapper.get('[data-testid="comment-deleted"]').text()).toContain('gone')

        const enabled = wrapper
            .findAll('button:not(:disabled), textarea:not(:disabled), input:not(:disabled)')
            .filter((control) => !control.element.closest('.task-panel__activity-filter'))
            .map((control) => control.attributes('aria-label') || control.text())
        expect(enabled).toEqual(['Refresh comments', 'Hide 1 deleted'])

        await wrapper.setProps({ readOnly: false })
        expect(wrapper.get<HTMLTextAreaElement>('.task-panel__comment-edit').element.value).toBe('draft')
        expect(wrapper.find('[data-testid="answer-delete"]').exists()).toBe(true)
        expect(wrapper.find('[data-testid="comment-restore"]').exists()).toBe(true)
    })
})
