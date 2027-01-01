import { nextTick, onUnmounted, ref, watch, type Ref } from 'vue'
import { showToast } from '../../components/toast'
import { attachmentDisplayName, attachmentKind } from '../../utils/taskAttachments'
import type { useTaskPanelState } from '../useTaskPanelState'
import { trackPastePositions } from './pastePositions'
import { pastedFiles } from './useTaskPanelAttachmentDrop'
import type { useTaskPanelAttachments } from './useTaskPanelAttachments'

type Panel = ReturnType<typeof useTaskPanelState>

/** Editing the description in place: open on click, preview, paste files, save when focus leaves. */
export function useTaskDescriptionEditor(options: {
    panel: Pick<Panel, 'task' | 'form' | 'requestScope'>
    isDeleted: Ref<boolean>
    isArchived: Ref<boolean>
    attachments: Pick<
        ReturnType<typeof useTaskPanelAttachments>,
        'canAttachFiles' | 'canStageFiles' | 'stageFiles' | 'stagedTarget' | 'referenceMutations'
    >
    save: () => unknown
}) {
    const { isDeleted, isArchived, save } = options
    const { task, form, requestScope } = options.panel
    const { canAttachFiles, canStageFiles, stageFiles, stagedTarget, referenceMutations } = options.attachments
    const isImage = (path: string) => attachmentKind(path) === 'image'

    const editingDescription = ref(false)
    const descriptionPreview = ref(false)
    const descriptionEditorRoot = ref<HTMLElement | null>(null)
    const descriptionTextarea = ref<HTMLTextAreaElement | null>(null)
    const descriptionFocusoutTick = ref(0)

    const pastePositions = trackPastePositions()
    // Typing is followed edit by edit in onDescriptionInput. What code changes counts only as the
    // tick's result: a save response resets the form and puts unsaved text back.
    watch(
        () => form.description || '',
        (text) => pastePositions.textChanged(text, null),
    )

    // While an input method composes a word, v-model leaves the field alone and then writes the field's
    // text over the form's, so text from code has to wait for the word's end.
    const composing = ref(false)
    watch(descriptionTextarea, (textarea) => {
        // A field that goes away doesn't always end its composition.
        composing.value = false
        // Added after v-model's own listeners: the form has the finished word before this ends the wait.
        textarea?.addEventListener('compositionstart', () => (composing.value = true))
        textarea?.addEventListener('compositionend', () => (composing.value = false))
    })
    async function compositionEnded() {
        while (composing.value) {
            await new Promise<void>((resolve) => {
                watch(composing, () => resolve(), { once: true, flush: 'sync' })
            })
        }
    }

    /** Where keepCursor will put the cursor, until the field has the new text. */
    let movedCursor: { start: number; end: number } | null = null

    /** New text in the field moves the cursor to its end: put it back where the user has it. */
    function keepCursor(replaced: { start: number; end: number }, length: number) {
        const textarea = descriptionTextarea.value
        if (!textarea || document.activeElement !== textarea) return
        const moved = (offset: number) => {
            if (offset < replaced.start) return offset
            return offset >= replaced.end ? offset + length - (replaced.end - replaced.start) : replaced.start + length
        }
        // Links that waited for the same composition are added before the field shows the first one.
        const cursor = movedCursor ?? { start: textarea.selectionStart, end: textarea.selectionEnd }
        const next = { start: moved(cursor.start), end: moved(cursor.end) }
        movedCursor = next
        const text = form.description
        void nextTick(() => {
            movedCursor = null
            if (textarea.value === text) textarea.setSelectionRange(next.start, next.end)
        })
    }

    // Pasting a screenshot into the description attaches it and links it inline.
    async function onDescriptionPaste(event: ClipboardEvent) {
        const files = pastedFiles(event)
        if (!files.length) return
        event.preventDefault()
        // The panel-wide paste handler would attach the same files again.
        event.stopPropagation()
        const textarea = event.target as HTMLTextAreaElement
        const start = textarea.selectionStart
        const end = textarea.selectionEnd
        if (canStageFiles.value) {
            // Linked to a placeholder that points at the stored file after create.
            const staged = stageFiles(files)
            const snippet = staged
                .map(
                    (entry) =>
                        `${isImage(entry.file.name) ? '!' : ''}[${attachmentDisplayName(entry.file.name)}](attachment:${stagedTarget(entry.key)})`,
                )
                .join('\n')
            const text = form.description || ''
            form.description = text.slice(0, start) + snippet + text.slice(end)
            onDescriptionInput()
            return
        }
        if (!canAttachFiles.value) {
            showToast('Save the task before attaching files')
            return
        }
        const current = requestScope(task.id)
        // The field stays editable during the upload, so the place to link moves with the text.
        const position = pastePositions.add(form.description || '', start, end)
        const stored = await referenceMutations.uploadFiles(files)
        await compositionEnded()
        // DEV-995: the links belong in the description of the ticket they were pasted into.
        if (!stored.length || !current()) {
            pastePositions.remove(position)
            return
        }
        const snippet = stored
            .map((path) => `${isImage(path) ? '!' : ''}[${attachmentDisplayName(path)}](attachment:${path})`)
            .join('\n')
        const replaced = pastePositions.insert(form.description || '', position, snippet)
        form.description = replaced.text
        keepCursor(replaced, snippet.length)
        onDescriptionInput()
        // The editor may have closed while the upload ran; save in that case. The panel ignores
        // saves until the tick after it took in the upload's answer.
        await nextTick()
        if (!editingDescription.value && current()) void save()
    }

    // Each ticket gets its own field (its key). One that went away can still end its composition, and
    // v-model would write its text into the form, which by then holds another ticket.
    watch(
        descriptionTextarea,
        (textarea) => {
            if (!textarea) return
            const id = task.id
            const ignoreOldTicket = (event: Event) => {
                if (textarea !== descriptionTextarea.value && task.id !== id) event.stopImmediatePropagation()
            }
            for (const type of ['compositionend', 'input', 'change']) {
                textarea.addEventListener(type, ignoreOldTicket, { capture: true })
            }
        },
        { flush: 'sync' },
    )

    function autosizeDescriptionTextarea() {
        const el = descriptionTextarea.value
        if (!el) return

        el.style.height = 'auto'

        const computed = window.getComputedStyle(el)
        const minHeight = Number.parseFloat(computed.minHeight || '0') || 0
        const borderTop = Number.parseFloat(computed.borderTopWidth || '0') || 0
        const borderBottom = Number.parseFloat(computed.borderBottomWidth || '0') || 0

        let target = el.scrollHeight
        if (computed.boxSizing === 'border-box') {
            target += borderTop + borderBottom
        }

        if (!Number.isFinite(target) || target <= 0) {
            return
        }

        // If we're within a couple pixels of the min-height, prefer the min-height.
        // This avoids tiny scrollHeight rounding differences making edit mode look taller.
        const epsilon = 3
        if (minHeight > 0 && target <= minHeight + epsilon) {
            el.style.height = `${minHeight}px`
            return
        }

        el.style.height = `${target}px`
    }

    function onDescriptionInput() {
        const textarea = descriptionTextarea.value
        const text = form.description || ''
        // Each edit on its own, while the text cursor still shows where it was.
        if (textarea?.value === text) pastePositions.textChanged(text, textarea.selectionEnd)
        void nextTick(() => autosizeDescriptionTextarea())
    }

    function startEditingDescription() {
        if (editingDescription.value) return
        if (isDeleted.value) {
            showToast('Restore the task before editing the description')
            return
        }
        if (isArchived.value) {
            showToast('Unarchive the task before editing the description')
            return
        }
        editingDescription.value = true
        descriptionPreview.value = false
        void nextTick(() => {
            descriptionTextarea.value?.focus()
            autosizeDescriptionTextarea()
        })
    }

    // Pressed pointers, so leaving the editor mid-click can wait for the click.
    const pressedPointers = new Set<number>()
    const trackPointerDown = (event: PointerEvent) => pressedPointers.add(event.pointerId)
    const trackPointerUp = (event: PointerEvent) => pressedPointers.delete(event.pointerId)
    window.addEventListener('pointerdown', trackPointerDown, true)
    window.addEventListener('pointerup', trackPointerUp, true)
    window.addEventListener('pointercancel', trackPointerUp, true)
    let pendingDescriptionClose: (() => void) | null = null
    onUnmounted(() => {
        window.removeEventListener('pointerdown', trackPointerDown, true)
        window.removeEventListener('pointerup', trackPointerUp, true)
        window.removeEventListener('pointercancel', trackPointerUp, true)
        pendingDescriptionClose?.()
    })

    function onDescriptionFocusOut(_event: FocusEvent) {
        if (!editingDescription.value) return

        descriptionFocusoutTick.value += 1
        const tick = descriptionFocusoutTick.value

        const close = () => {
            if (tick !== descriptionFocusoutTick.value) return

            const active = document.activeElement as HTMLElement | null
            if (active && descriptionEditorRoot.value?.contains(active)) return

            editingDescription.value = false
            descriptionPreview.value = false
            void save()
        }

        setTimeout(() => {
            if (!pressedPointers.size) {
                close()
                return
            }
            // A press moved focus away (e.g. onto "Create task" below). Closing now
            // shrinks the editor and moves that button before the click lands
            // (DEV-188), so wait until the press ends and its click has run.
            pendingDescriptionClose?.()
            const finish = () => {
                window.removeEventListener('pointerup', finish, true)
                window.removeEventListener('pointercancel', finish, true)
                if (pendingDescriptionClose === cancel) pendingDescriptionClose = null
                setTimeout(close, 0)
            }
            const cancel = () => {
                window.removeEventListener('pointerup', finish, true)
                window.removeEventListener('pointercancel', finish, true)
            }
            pendingDescriptionClose = cancel
            window.addEventListener('pointerup', finish, true)
            window.addEventListener('pointercancel', finish, true)
        }, 0)
    }

    watch(descriptionPreview, (isPreview) => {
        if (editingDescription.value && !isPreview) {
            void nextTick(() => {
                descriptionTextarea.value?.focus()
                autosizeDescriptionTextarea()
            })
        }
    })

    /** Save an open editor now instead of after the focus-out delay: the panel is about to close. */
    function flushDescription() {
        if (!editingDescription.value) return
        descriptionFocusoutTick.value += 1
        pendingDescriptionClose?.()
        pendingDescriptionClose = null
        editingDescription.value = false
        descriptionPreview.value = false
        void save()
    }

    return {
        task,
        form,
        editingDescription,
        descriptionPreview,
        descriptionEditorRoot,
        descriptionTextarea,
        onDescriptionPaste,
        onDescriptionInput,
        startEditingDescription,
        onDescriptionFocusOut,
        flushDescription,
    }
}
