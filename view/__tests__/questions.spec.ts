import { describe, expect, it } from 'vitest'
import type { TaskComment } from '../api/types'
import {
    answerLabels,
    lastOpenQuestion,
    openQuestions,
    questionProgress,
    questionPrompt,
    relayLabel,
} from '../utils/questions'

const question = (date: string): TaskComment => ({
    date,
    text: 'Rework or close?\n\nOptions:\n- rework: Rework it (recommended)\n- close: Close it',
    question: {
        options: [
            { key: 'rework', label: 'Rework it' },
            { key: 'close', label: 'Close it', set: { status: 'Done' } },
        ],
        recommended: 'rework',
    },
})

describe('question comments (DEV-488)', () => {
    it('finds questions no answer points to, newest last', () => {
        const first = question('2026-11-13T10:00:00Z')
        const second = question('2026-11-13T11:00:00Z')
        const answer: TaskComment = {
            date: '2026-11-13T12:00:00Z',
            text: 'Answer: close',
            answer: { to: second.date, choice: ['close'] },
        }
        expect(openQuestions([first, second, answer])).toEqual([first])
        expect(lastOpenQuestion([first, second])).toBe(second)
        expect(lastOpenQuestion([{ date: 'x', text: 'plain' }])).toBeNull()
        expect(answerLabels(second, answer.answer!)).toEqual(['Close it'])
    })

    it('shows the question without the options the server writes in prose', () => {
        expect(questionPrompt(question('d'))).toBe('Rework or close?')
        expect(questionPrompt({ date: 'd', text: 'No options here' })).toBe('No options here')
    })
})

describe('deleted comments (DEV-809)', () => {
    it('a withdrawn question is not open, and a deleted answer reopens its question', () => {
        const asked = question('2026-11-20T10:00:00Z')
        const answer: TaskComment = {
            date: '2026-11-20T11:00:00Z',
            text: 'Answer: close',
            answer: { to: asked.date, choice: ['close'] },
        }
        expect(openQuestions([{ ...asked, deleted_at: '2026-11-21' }])).toEqual([])
        expect(openQuestions([asked, answer])).toEqual([])
        expect(openQuestions([asked, { ...answer, deleted_at: '2026-11-21' }])).toEqual([asked])
    })
})

describe('question progress (DEV-973)', () => {
    it('counts answered questions; withdrawn ones count in neither number, a deleted answer reopens', () => {
        const first = question('2026-12-01T10:00:00Z')
        const second = question('2026-12-01T11:00:00Z')
        const third = question('2026-12-01T12:00:00Z')
        const answer = (to: string, date: string): TaskComment => ({
            date,
            text: 'Answer',
            answer: { to, choice: ['close'] },
        })
        const comments = [first, second, third, answer(first.date, 'a1'), answer(second.date, 'a2')]
        expect(questionProgress(comments)).toEqual({ answered: 2, total: 3 })
        expect(
            questionProgress([...comments.slice(0, 2), { ...third, deleted_at: 'x' }, ...comments.slice(3)]),
        ).toEqual({
            answered: 2,
            total: 2,
        })
        expect(questionProgress([first, second, third, { ...answer(first.date, 'a1'), deleted_at: 'x' }])).toEqual({
            answered: 0,
            total: 3,
        })
        expect(questionProgress(null)).toEqual({ answered: 0, total: 0 })
    })
})

describe('relayed answers (DEV-1444)', () => {
    it('names who relayed an answer and where it came from', () => {
        const to = '2026-12-17T10:00:00Z'
        expect(relayLabel({ to, choice: ['a'], relayed_by: 'staff', via: 'INBOX-3696' })).toBe(
            'relayed by staff from INBOX-3696',
        )
        expect(relayLabel({ to, via: 'INBOX-3696' })).toBe('relayed from INBOX-3696')
        expect(relayLabel({ to, relayed_by: 'staff' })).toBe('relayed by staff')
        expect(relayLabel({ to, choice: ['a'] })).toBe('')
        expect(relayLabel(undefined)).toBe('')
    })
})
