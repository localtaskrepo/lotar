import type { CommentAnswer, TaskComment } from '../api/types'

/** DEV-488: question comments no answer points to, oldest first. A deleted question is withdrawn (DEV-809). */
export function openQuestions(comments: readonly TaskComment[] | null | undefined): TaskComment[] {
    const list = comments ?? []
    return list.filter((comment) => comment.question && !comment.deleted_at && !answerTo(list, comment))
}

/**
 * DEV-973: how many of a task's questions are answered, counted as the server's
 * `open_questions` does: a withdrawn (deleted) question counts in neither number.
 */
export function questionProgress(comments: readonly TaskComment[] | null | undefined): {
    answered: number
    total: number
} {
    const list = comments ?? []
    const total = list.filter((comment) => comment.question && !comment.deleted_at).length
    return { answered: total - openQuestions(list).length, total }
}

/** The newest open question: the one an answer without `to` answers. */
export function lastOpenQuestion(comments: readonly TaskComment[] | null | undefined): TaskComment | null {
    const open = openQuestions(comments)
    return open[open.length - 1] ?? null
}

/** The answer comment pointing to `question`, if any; a deleted answer answers nothing (DEV-809). */
export function answerTo(comments: readonly TaskComment[], question: TaskComment): TaskComment | null {
    return comments.find((comment) => comment.answer?.to === question.date && !comment.deleted_at) ?? null
}

/**
 * The question without the options the server appends to its text in prose
 * ("\n\nOptions:\n- key: label"), since the UI shows them as buttons.
 */
export function questionPrompt(comment: TaskComment): string {
    const text = comment.text || ''
    const cut = text.lastIndexOf('\n\nOptions:\n')
    return cut >= 0 ? text.slice(0, cut) : text
}

/** The chosen options' labels, for an answer shown under its question. */
export function answerLabels(question: TaskComment, answer: CommentAnswer): string[] {
    const options = question.question?.options ?? []
    return (answer.choice ?? []).map((key) => options.find((option) => option.key === key)?.label ?? key)
}

/**
 * DEV-1444: "relayed by <who> from <source>" for an answer someone passed on
 * for the answerer, or the part known; empty for an answer given here.
 */
export function relayLabel(answer: CommentAnswer | null | undefined): string {
    const by = answer?.relayed_by?.trim()
    const via = answer?.via?.trim()
    if (by && via) return `relayed by ${by} from ${via}`
    if (by) return `relayed by ${by}`
    if (via) return `relayed from ${via}`
    return ''
}
