import { computed, ref, watch, type ComputedRef } from 'vue'
import { api } from '../../api/client'
import type { AttachmentInfo, TaskDTO } from '../../api/types'
import { showToast } from '../../components/toast'
import { itemAt } from '../../utils/lookup'
import {
    attachmentDisplayName,
    attachmentKind,
    attachmentUrl as buildAttachmentUrl,
    formatFileSize,
    taskAttachments,
} from '../../utils/taskAttachments'
import { projectPrefixOfTaskId } from '../../utils/text'
import type { useTaskPanelState } from '../useTaskPanelState'
import { useAttachmentReorder } from './useAttachmentReorder'
import { useDeferredAttachmentRemoval } from './useDeferredAttachmentRemoval'
import { useTaskPanelAttachmentDrop, useTaskPanelAttachmentPreferences } from './useTaskPanelAttachmentDrop'
import { useTaskPanelReferenceMutations } from './useTaskPanelReferenceMutations'
import { useTaskPanelStagedAttachments } from './useTaskPanelStagedAttachments'

type Panel = ReturnType<typeof useTaskPanelState>

/**
 * The files and links of the shown task: attaching (at once, or staged while creating), removing,
 * ordering and viewing. The panel holds this, so a reload of the task doesn't drop pending work.
 */
export function useTaskPanelAttachments(options: {
    panel: Pick<Panel, 'task' | 'mode' | 'requestScope' | 'mergeServerTask' | 'setAfterCreate'>
    props: { readonly open: boolean; readonly taskId?: string | null }
    panelTaskId: ComputedRef<string>
    isReadOnly: ComputedRef<boolean>
    rejectDeletedMutation: (label: string) => boolean
    onUpdated: (task: TaskDTO) => void
}) {
    const { props, panelTaskId, isReadOnly, rejectDeletedMutation, onUpdated } = options
    const { task, mode, requestScope, mergeServerTask, setAfterCreate } = options.panel

    const attachmentPreferences = useTaskPanelAttachmentPreferences()
    const {
        showAttachments: showAttachmentsPreference,
        showLinksInAttachments: showLinksInAttachmentsPreference,
        autoDetectLinks: autoDetectLinksPreference,
    } = attachmentPreferences

    const referenceMutations = useTaskPanelReferenceMutations({
        task,
        mode,
        rejectDeletedMutation,
        mergeTask: mergeServerTask,
        emitUpdated: onUpdated,
        requestScope,
    })
    const {
        attachments,
        linkReferences,
        attachmentsUploading,
        addingLinkReferences,
        removingAttachmentPath,
        removingLinkUrl,
        uploadProgress,
        applyReferencesFromTaskResponse,
        removeLinkReference,
    } = referenceMutations

    // DEV-244: files and links added while creating wait here until the task exists.
    const {
        stagedFiles,
        stagedLinks,
        stageFiles,
        stageLinks,
        unstageFile,
        unstageLink,
        clearStaged,
        stagedTarget,
        uploadStaged,
    } = useTaskPanelStagedAttachments()
    watch(
        () => [props.open, props.taskId],
        () => {
            clearStaged()
            referenceMutations.resetPendingRemovals()
        },
    )
    setAfterCreate(async (created) => {
        if (!stagedFiles.value.length && !stagedLinks.value.length) return created
        const count = stagedFiles.value.length + stagedLinks.value.length
        const { task: updated, failed, warnings } = await uploadStaged(created)
        for (const warning of warnings) showToast(warning, 'Check this file', 6000)
        if (failed.length) {
            showToast(
                `${failed.length} of ${count} could not be attached: ${failed.join(', ')}`,
                `Created ${created.id}`,
                8000,
            )
        }
        return updated
    })

    const {
        attachmentsDragActive,
        attachmentsDropLabel,
        onAttachmentsDragEnter,
        onAttachmentsDragOver,
        onAttachmentsDragLeave,
        onAttachmentsDrop,
        attachPickedFiles,
    } = useTaskPanelAttachmentDrop({
        task,
        mode,
        taskId: panelTaskId,
        isDeleted: isReadOnly,
        isOpen: () => props.open,
        targetTaskId: () => props.taskId,
        preferences: attachmentPreferences,
        mutations: referenceMutations,
        staging: { files: (files) => void stageFiles(files), links: stageLinks },
    })

    function onReferencesUpdated(updated: TaskDTO) {
        mergeServerTask(updated)
        applyReferencesFromTaskResponse(updated)
        onUpdated(updated)
    }

    /**
     * DEV-995: for a reference request on `id` about to start. Its response goes
     * into the panel while the panel still shows `id`, else into the store only.
     */
    function referenceResponse(id: string): (updated: TaskDTO) => void {
        const current = requestScope(id)
        return (updated) => (current() ? onReferencesUpdated(updated) : current.store(updated))
    }

    // Files can be attached once the task exists and is not deleted.
    const canAttachFiles = computed(() => mode.value === 'edit' && !isReadOnly.value && Boolean(task.id))
    // While creating, files are staged and uploaded once the task exists (DEV-244).
    const canStageFiles = computed(() => mode.value === 'create')

    const attachmentUrl = (relPath: string) => buildAttachmentUrl(relPath, task.id)
    // Images get a preview gallery; other files keep compact chips with a type tile.
    const attachmentView = (relPath: string) =>
        itemAt(taskAttachments({ id: task.id, references: [{ attachment: relPath }] }), 0, 'attachment view')
    const isImagePath = (relPath: string) => attachmentKind(relPath) === 'image'

    // Removing from the Attachments area hides the file at once and offers Undo;
    // the removal is sent when the toast expires, or right away when the panel
    // closes or switches task (DEV-216).
    const deferredRemoval = useDeferredAttachmentRemoval({
        currentTaskId: () => task.id,
        responseFor: referenceResponse,
    })
    watch(
        () => [props.open, props.taskId],
        () => deferredRemoval.flush(),
    )

    const visibleAttachments = computed(() =>
        attachments.value.filter((entry) => !deferredRemoval.isPending(entry.attachment || '')),
    )
    // Pictures and videos get preview tiles; other files keep compact chips.
    const isVisual = (relPath: string) => ['image', 'video'].includes(attachmentKind(relPath))
    const galleryAttachments = computed(() =>
        visibleAttachments.value.filter((entry) => isVisual(entry.attachment || '')),
    )
    const fileAttachments = computed(() =>
        visibleAttachments.value.filter((entry) => !isVisual(entry.attachment || '')),
    )
    /** The first image is the card cover on boards and hover cards. */
    const coverPath = computed(
        () => visibleAttachments.value.find((entry) => isImagePath(entry.attachment || ''))?.attachment ?? null,
    )

    // In-app viewer over everything shown, gallery first.
    const viewerIndex = ref<number | null>(null)
    const viewerPaths = computed(() =>
        [...galleryAttachments.value, ...fileAttachments.value].map((entry) => entry.attachment || ''),
    )
    const viewerAttachments = computed(() => viewerPaths.value.map((path) => attachmentView(path)))
    function openViewer(event: MouseEvent, relPath: string) {
        // Modified clicks keep the browser's own new-tab/download behaviour.
        if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return
        event.preventDefault()
        viewerIndex.value = Math.max(0, viewerPaths.value.indexOf(relPath))
    }
    watch(
        () => [props.open, props.taskId],
        () => {
            viewerIndex.value = null
        },
    )

    // Sizes and dimensions for tooltips and the viewer, fetched once per file.
    const attachmentInfo = ref<Record<string, AttachmentInfo>>({})
    watch(
        () => attachments.value.map((entry) => entry.attachment || '').join('|'),
        async () => {
            const missing = attachments.value
                .map((entry) => entry.attachment || '')
                .filter((path) => path && !attachmentInfo.value[path])
            if (!missing.length || !task.id) return
            try {
                const response = await api.attachmentInfo({
                    project: projectPrefixOfTaskId(task.id) || undefined,
                    attachments: missing,
                })
                const next = { ...attachmentInfo.value }
                for (const item of response.items) next[item.attachment] = item
                attachmentInfo.value = next
            } catch {
                // Tooltips just show the name.
            }
        },
        { immediate: true },
    )
    function attachmentTooltip(relPath: string): string {
        const parts = [attachmentDisplayName(relPath)]
        const info = attachmentInfo.value[relPath]
        if (info?.width && info.height) parts.push(`${info.width}×${info.height}`)
        if (info) parts.push(formatFileSize(info.size))
        return parts.join(' · ')
    }

    function uploadStateLabel(item: { state: string; fraction: number }): string {
        if (item.state === 'done') return 'Done'
        if (item.state === 'failed') return 'Failed'
        if (item.state === 'waiting') return 'Waiting'
        return `${Math.round(item.fraction * 100)}%`
    }

    const reorder = useAttachmentReorder({
        panel: options.panel,
        attachments,
        galleryAttachments,
        fileAttachments,
        canAttachFiles,
        referenceResponse,
    })

    return {
        ...reorder,
        showAttachmentsPreference,
        showLinksInAttachmentsPreference,
        autoDetectLinksPreference,
        referenceMutations,
        attachments,
        linkReferences,
        attachmentsUploading,
        addingLinkReferences,
        removingAttachmentPath,
        removingLinkUrl,
        uploadProgress,
        removeLinkReference,
        stagedFiles,
        stagedLinks,
        stageFiles,
        unstageFile,
        unstageLink,
        stagedTarget,
        attachmentsDragActive,
        attachmentsDropLabel,
        onAttachmentsDragEnter,
        onAttachmentsDragOver,
        onAttachmentsDragLeave,
        onAttachmentsDrop,
        attachPickedFiles,
        referenceResponse,
        canAttachFiles,
        canStageFiles,
        attachmentUrl,
        attachmentView,
        isImagePath,
        deferredRemoval,
        visibleAttachments,
        galleryAttachments,
        fileAttachments,
        coverPath,
        viewerIndex,
        viewerAttachments,
        openViewer,
        attachmentInfo,
        attachmentTooltip,
        uploadStateLabel,
    }
}
