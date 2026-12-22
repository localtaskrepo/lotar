import { ref, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ReferenceEntry, TaskDTO } from '../../api/types'
import { showToast } from '../../components/toast'
import { moveTo, reorderSubset } from '../../utils/taskAttachments'
import type { useTaskPanelState } from '../useTaskPanelState'

export type AttachmentGroup = 'gallery' | 'files'

/** Changing the order of a task's attachments by drag or keyboard. */
export function useAttachmentReorder(options: {
    panel: Pick<ReturnType<typeof useTaskPanelState>, 'task' | 'requestScope'>
    attachments: Ref<ReferenceEntry[]>
    galleryAttachments: Ref<ReferenceEntry[]>
    fileAttachments: Ref<ReferenceEntry[]>
    canAttachFiles: Ref<boolean>
    referenceResponse: (id: string) => (updated: TaskDTO) => void
}) {
    const { attachments, galleryAttachments, fileAttachments, canAttachFiles, referenceResponse } = options
    const { task, requestScope } = options.panel

    // Reordering: drag tiles or chips, or Alt+Arrow on a focused one. Images and
    // files reorder within their own group; the first image is the cover.
    async function saveAttachmentOrder(order: string[]) {
        const current = attachments.value.map((entry) => entry.attachment || '')
        if (order.join('|') === current.join('|') || !task.id) return
        const before = task.references.map((reference) => ({ ...reference }))
        // Show the new order right away; the server confirms it.
        const queue = [...order]
        task.references = task.references.map((reference) =>
            reference.attachment ? { ...reference, attachment: queue.shift() } : reference,
        )
        const id = task.id
        const stillShown = requestScope(id)
        const respond = referenceResponse(id)
        try {
            respond(await api.reorderTaskAttachments({ id, attachments: order }))
        } catch (error) {
            console.warn('Failed to reorder attachments', error)
            // DEV-995: after a switch, `before` is no longer what the panel shows.
            if (stillShown()) task.references = before
            showToast('Could not save the new attachment order')
        }
    }
    function groupPaths(group: AttachmentGroup): string[] {
        return (group === 'gallery' ? galleryAttachments.value : fileAttachments.value).map(
            (entry) => entry.attachment || '',
        )
    }
    function moveWithinGroup(group: AttachmentGroup, path: string, index: number) {
        const all = attachments.value.map((entry) => entry.attachment || '')
        void saveAttachmentOrder(reorderSubset(all, moveTo(groupPaths(group), path, index)))
    }
    function useAsCover(path: string) {
        moveWithinGroup('gallery', path, 0)
    }

    const REORDER_MIME = 'application/x-lotar-attachment'
    const dragging = ref<{ group: AttachmentGroup; path: string } | null>(null)
    const dropTarget = ref<string | null>(null)
    function onReorderDragStart(event: DragEvent, group: AttachmentGroup, path: string) {
        if (!canAttachFiles.value || !event.dataTransfer) return
        // Drop the link/image data browsers add, so the panel's own drop zone does
        // not mistake the drag for a file or link to attach.
        event.dataTransfer.clearData()
        event.dataTransfer.setData(REORDER_MIME, path)
        event.dataTransfer.effectAllowed = 'move'
        dragging.value = { group, path }
    }
    function onReorderDragOver(event: DragEvent, group: AttachmentGroup, path: string) {
        if (dragging.value?.group !== group) return
        event.preventDefault()
        if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
        dropTarget.value = path === dragging.value.path ? null : path
    }
    function onReorderDragLeave(path: string) {
        if (dropTarget.value === path) dropTarget.value = null
    }
    function onReorderDrop(event: DragEvent, group: AttachmentGroup, path: string) {
        const source = dragging.value
        if (source?.group !== group) return
        event.preventDefault()
        event.stopPropagation()
        dropTarget.value = null
        dragging.value = null
        if (source.path !== path) moveWithinGroup(group, source.path, groupPaths(group).indexOf(path))
    }
    function onReorderDragEnd() {
        dragging.value = null
        dropTarget.value = null
    }
    function onReorderKey(event: KeyboardEvent, group: AttachmentGroup, path: string) {
        if (!event.altKey || !canAttachFiles.value) return
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
        event.preventDefault()
        const paths = groupPaths(group)
        moveWithinGroup(group, path, paths.indexOf(path) + (event.key === 'ArrowLeft' ? -1 : 1))
    }

    return {
        dropTarget,
        useAsCover,
        onReorderDragStart,
        onReorderDragOver,
        onReorderDragLeave,
        onReorderDrop,
        onReorderDragEnd,
        onReorderKey,
    }
}
