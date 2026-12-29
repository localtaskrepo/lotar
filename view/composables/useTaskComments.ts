import { errorMessage } from '../utils/errors'
import type { Ref } from 'vue'
import { nextTick, ref } from 'vue'
import { api } from '../api/client'
import type { TaskComment, TaskDTO } from '../api/types'
import { showToast } from '../components/toast'
import { isDeletedTask } from '../utils/text'

/**
 * DEV-995: made when a request starts. Calling it says whether the panel
 * still shows that ticket in the same panel generation; `store` takes a
 * response the panel no longer shows into the store only.
 */
export type RequestScope = (() => boolean) & { store: (task: TaskDTO) => void }

interface UseTaskCommentsOptions {
    mode: Ref<'create' | 'edit'>
    task: TaskDTO
    submitting: Ref<boolean>
    /** Takes a response into the panel; fields changed and not yet saved keep the user's value (DEV-2120). */
    mergeTask: (task: TaskDTO) => void
    emitUpdated: (task: TaskDTO) => void
    requestScope: (id: string) => RequestScope
}

export function useTaskComments(options: UseTaskCommentsOptions) {
    const newComment = ref('')
    const editingCommentIndex = ref<number | null>(null)
    const editingCommentText = ref('')
    const editingCommentSubmitting = ref(false)
    /** DEV-2310: the comment's text when its editor opened; the server refuses the save when it has another one by then. */
    let openedText = ''
    /** The newer text a save was refused for, until the user chooses between it and the typed one. */
    const editingCommentConflict = ref<string | null>(null)
    const editingCommentTextarea = ref<HTMLTextAreaElement | null>(null)
    /** DEV-2114: changes when an editor opens or closes, so a late save answer leaves a newer editor alone. */
    let editorSession = 0
    /** DEV-488: the `date` of the question an answer is being sent for. */
    const answeringQuestion = ref<string | null>(null)

    function setEditingCommentTextarea(el: HTMLTextAreaElement | null) {
        editingCommentTextarea.value = el
    }

    function updateNewComment(value: string) {
        newComment.value = value
    }

    function updateEditingCommentText(value: string) {
        editingCommentText.value = value
    }

    function cancelEditComment() {
        editorSession += 1
        editingCommentIndex.value = null
        editingCommentText.value = ''
        editingCommentConflict.value = null
        editingCommentSubmitting.value = false
        editingCommentTextarea.value = null
    }

    function resetComments() {
        newComment.value = ''
        cancelEditComment()
        releaseRequests()
    }

    /** DEV-995: the panel dropped its requests (new ticket, delete/restore reload): unlock the controls. */
    function releaseRequests() {
        answeringQuestion.value = null
        editingCommentSubmitting.value = false
    }

    /** Applies a response to the panel; false (store only) once the panel moved on. */
    function applyResponse(current: RequestScope, updated: TaskDTO): boolean {
        if (!current()) {
            current.store(updated)
            return false
        }
        options.mergeTask(updated)
        options.emitUpdated(updated)
        return true
    }

    function startEditComment(index: number) {
        const list = options.task.comments
        if (!Array.isArray(list) || !list[index]) return
        editorSession += 1
        editingCommentIndex.value = index
        openedText = list[index].text || ''
        editingCommentText.value = openedText
        editingCommentConflict.value = null
        editingCommentSubmitting.value = false
        void nextTick(() => {
            const el = editingCommentTextarea.value
            if (el) {
                el.focus()
                const len = el.value.length
                try {
                    el.setSelectionRange(len, len)
                } catch {
                    // ignore selection errors
                }
            }
        })
    }

    async function addComment() {
        if (options.mode.value !== 'edit') return
        // DEV-92: comments are blocked on trash rows until restored.
        if (isDeletedTask(options.task)) return
        const id = options.task.id
        if (!id) return
        const sent = newComment.value
        const trimmed = sent.trim()
        if (!trimmed) return
        const current = options.requestScope(id)
        options.submitting.value = true
        try {
            const updated = await api.addComment(id, trimmed)
            // DEV-2114: text changed since sending is a new draft.
            if (applyResponse(current, updated) && newComment.value === sent) newComment.value = ''
        } catch (error: unknown) {
            showToast(errorMessage(error) || 'Failed to add comment')
        } finally {
            if (current()) options.submitting.value = false
        }
    }

    async function saveCommentEdit(index?: number) {
        if (options.mode.value !== 'edit') return
        if (isDeletedTask(options.task)) return
        const id = options.task.id
        if (!id) return
        const targetIndex = typeof index === 'number' ? index : editingCommentIndex.value
        if (targetIndex === null) return
        // A refused save waits for the user's choice.
        if (editingCommentConflict.value !== null) return
        const trimmed = editingCommentText.value.trim()
        if (!trimmed || trimmed === openedText.trim()) {
            cancelEditComment()
            return
        }
        await sendCommentEdit(id, targetIndex, trimmed, openedText)
    }

    /** Saves the typed text over the newer one shown; refused again when that one changed too. */
    async function keepMyCommentEdit() {
        const index = editingCommentIndex.value
        const newer = editingCommentConflict.value
        const id = options.task.id
        const trimmed = editingCommentText.value.trim()
        if (index === null || newer === null || !id || !trimmed || isDeletedTask(options.task)) return
        await sendCommentEdit(id, index, trimmed, newer)
    }

    async function sendCommentEdit(id: string, index: number, text: string, expected: string) {
        const current = options.requestScope(id)
        const session = editorSession
        const sameEditor = () => session === editorSession
        editingCommentSubmitting.value = true
        try {
            const updated = await api.updateComment(id, index, text, expected)
            if (applyResponse(current, updated) && sameEditor()) cancelEditComment()
        } catch (error: unknown) {
            if ((error as { status?: number } | null)?.status === 409) {
                const newest = await api.getTask(id, undefined, { includeDeleted: true }).catch(() => null)
                const newer = newest?.comments?.[index]?.text
                if (newest && newer !== undefined) {
                    if (!applyResponse(current, newest) || !sameEditor()) return
                    if (newer === text) cancelEditComment()
                    else editingCommentConflict.value = newer
                    return
                }
            }
            showToast(errorMessage(error) || 'Failed to update comment')
        } finally {
            if (current() && sameEditor()) editingCommentSubmitting.value = false
        }
    }

    /** DEV-809: soft-delete (or restore) the comment at `index`; a deleted question is withdrawn. */
    async function setCommentDeleted(index: number, deleted: boolean) {
        if (options.mode.value !== 'edit') return
        if (isDeletedTask(options.task)) return
        const id = options.task.id
        if (!id || !options.task.comments?.[index]) return
        if (editingCommentIndex.value === index) cancelEditComment()
        const current = options.requestScope(id)
        try {
            const updated = deleted ? await api.deleteComment(id, index) : await api.restoreComment(id, index)
            applyResponse(current, updated)
        } catch (error: unknown) {
            showToast(
                errorMessage(error) || (deleted ? 'Failed to delete the comment' : 'Failed to restore the comment'),
            )
        }
    }

    const deleteComment = (index: number) => setCommentDeleted(index, true)
    const restoreComment = (index: number) => setCommentDeleted(index, false)

    async function answerQuestion(question: TaskComment, value: { choice: string[]; note: string }) {
        if (options.mode.value !== 'edit') return
        if (isDeletedTask(options.task)) return
        const id = options.task.id
        if (!id || answeringQuestion.value) return
        const current = options.requestScope(id)
        answeringQuestion.value = question.date
        try {
            const updated = await api.answerQuestion(id, {
                to: question.date,
                choice: value.choice,
                note: value.note || undefined,
            })
            applyResponse(current, updated)
        } catch (error: unknown) {
            showToast(errorMessage(error) || 'Failed to answer the question')
        } finally {
            if (current()) answeringQuestion.value = null
        }
    }

    return {
        answeringQuestion,
        answerQuestion,
        newComment,
        editingCommentIndex,
        editingCommentText,
        editingCommentSubmitting,
        editingCommentConflict,
        setEditingCommentTextarea,
        updateNewComment,
        updateEditingCommentText,
        addComment,
        startEditComment,
        cancelEditComment,
        saveCommentEdit,
        keepMyCommentEdit,
        deleteComment,
        restoreComment,
        resetComments,
        releaseRequests,
    }
}
