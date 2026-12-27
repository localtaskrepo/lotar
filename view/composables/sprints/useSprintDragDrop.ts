import { computed, onMounted, onUnmounted, ref, type Ref } from 'vue'
import { api } from '../../api/client'
import type { SprintAssignmentRequest, TaskDTO } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { canHoldTask, folderOfTasks, recordId } from '../../utils/recordFolders'
import { normalizeSprintMembership } from '../../utils/sprintPlanning'
import type { ColKey } from '../useColumns'
import { useCopyModifier } from '../useCopyModifier'
import { notifySprintAssignment } from './sprintAssignment'
import type { useReorderHint } from './useReorderHint'
import type { useSprintTaskLists } from './useSprintTaskLists'
import type { useSprintWindow } from './useSprintWindow'

interface MutationOptions {
    silent?: boolean
    forceSingle?: boolean
}

/** Dragging tasks between the lists (move, or copy with the modifier) and within a manually ordered one. */
export function useSprintDragDrop(options: {
    tasks: Ref<TaskDTO[]>
    sprintWindow: ReturnType<typeof useSprintWindow>
    lists: ReturnType<typeof useSprintTaskLists>
    hint: ReturnType<typeof useReorderHint>
    /** The column a header drag moves: rows ignore it. */
    draggingCol: Ref<ColKey | null>
    lifecycleBusy: Record<number, boolean>
    supersedeTaskLoads: () => void
    refreshAll: (force: boolean) => Promise<void>
}) {
    const { tasks, draggingCol, lifecycleBusy, supersedeTaskLoads, refreshAll } = options
    const { allowClosed, sprintLookup, isClosedSprintId, sprintLabelById } = options.sprintWindow
    const {
        backlogManualOrder,
        isSprintManual,
        isContainerManual,
        supersedeOrderLoads,
        isLatestOrder,
        applyTaskOrder,
    } = options.lists
    const { showReorderHint, hideReorderHint } = options.hint
    const {
        copyModifierActive,
        resolveCopyModifier,
        resetCopyModifier,
        bindCopyModifierListeners,
        unbindCopyModifierListeners,
    } = useCopyModifier()

    const draggingTaskId = ref<string | null>(null)
    const draggingSourceSprint = ref<number | null>(null)
    const hoverSprintId = ref<number | null>(null)
    const hoverBacklog = ref(false)
    const reordering = ref(false)
    const rowMarker = ref<{ task: string; sprint: number | null; position: 'before' | 'after' } | null>(null)
    let disposed = false

    // DEV-132: dragging only waits for in-flight writes. Read-only refreshes
    // (usually the file-watcher echo of the previous reorder) are superseded by a
    // drop: reorders are anchored on task IDs, the server response is
    // authoritative, and generation counters discard the loads it replaces.
    const dragBlocked = computed(() => reordering.value || Object.keys(lifecycleBusy).length > 0)

    /** Whether two tasks have one order: on a hub, each folder orders its own backlog. */
    const shareOrder = (task: string, other: string) => folderOfTasks([task, other]) !== null

    function onRowDragOver(event: DragEvent, task: string, sprint: number | null) {
        if (!draggingTaskId.value || draggingCol.value || dragBlocked.value) return
        if (!isContainerManual(sprint)) {
            rowMarker.value = null
            if (draggingSourceSprint.value === sprint) {
                event.preventDefault()
                event.stopPropagation()
                if (event.dataTransfer) event.dataTransfer.dropEffect = 'none'
                showReorderHint(event, sprint)
            } else {
                hideReorderHint()
            }
            return
        }
        hideReorderHint()
        if (!shareOrder(draggingTaskId.value, task)) {
            rowMarker.value = null
            // From another list the drop still moves the task; within this one there is no place for it.
            if (draggingSourceSprint.value === sprint) event.stopPropagation()
            return
        }
        event.preventDefault()
        event.stopPropagation()
        const bounds = (event.currentTarget as HTMLElement).getBoundingClientRect()
        rowMarker.value = {
            task,
            sprint,
            position: event.clientY < bounds.top + bounds.height / 2 ? 'before' : 'after',
        }
    }

    async function onRowDrop(event: DragEvent, anchor: string, sprint: number | null) {
        if (!draggingTaskId.value || draggingCol.value) return
        event.preventDefault()
        event.stopPropagation()
        if (dragBlocked.value) {
            onTaskDragEnd()
            return
        }
        const task = draggingTaskId.value
        const source = draggingSourceSprint.value
        const copyMode = resolveCopyModifier(event)
        const bounds = (event.currentTarget as HTMLElement).getBoundingClientRect()
        const position = event.clientY < bounds.top + bounds.height / 2 ? 'before' : 'after'
        rowMarker.value = null
        const manual = isContainerManual(sprint) && shareOrder(task, anchor)
        if (source === sprint && !manual) {
            showReorderHint(event, sprint)
            onTaskDragEnd()
            return
        }
        hideReorderHint()
        if (task === anchor) {
            onTaskDragEnd()
            return
        }
        if (source === sprint && copyMode) {
            showToast('Release the copy modifier to reorder tasks within this list.')
            onTaskDragEnd()
            return
        }
        if (!allowClosed.value && (isClosedSprintId(source) || isClosedSprintId(sprint))) {
            showToast('Enable "Allow editing closed sprints" above to reorder this sprint.')
            onTaskDragEnd()
            return
        }
        reordering.value = true
        let moved = false
        try {
            if (source !== sprint) {
                moved =
                    sprint === null
                        ? (await onBacklogDrop(event)) === true
                        : (await onSprintDrop(event, sprint)) === true
                if (!moved) return
            }
            if (!manual) return
            const generation = supersedeOrderLoads(sprint)
            supersedeTaskLoads()
            const response = await api.reorderTasks({
                task,
                sprint,
                [position]: anchor,
                ...(allowClosed.value ? { allow_closed: true } : {}),
            })
            if (disposed) return
            if (isLatestOrder(sprint, generation)) applyTaskOrder(sprint, response.tasks)
        } catch (error: unknown) {
            showToast(
                `${moved ? 'Task moved, but placement failed: ' : 'Could not reorder tasks: '}${errorMessage(error) || 'Refresh and try again.'}`,
            )
        } finally {
            reordering.value = false
            onTaskDragEnd()
        }
    }

    async function assignTasksToSprint(
        taskIds: string[],
        sprintId: number,
        options: MutationOptions = {},
    ): Promise<boolean> {
        if (!taskIds.length) return false
        const targetMeta = sprintLookup.value[sprintId]
        const sprintState = (targetMeta?.state || '').toLowerCase()
        const isClosedTarget = sprintState === 'complete'
        const sprintName = targetMeta?.label || `Sprint #${recordId(sprintId)}`
        if (isClosedTarget && !allowClosed.value) {
            if (!options.silent) {
                showToast(`Enable "Allow editing closed sprints" above to modify ${sprintName}.`)
            }
            return false
        }

        const forceSingle = options.forceSingle ?? !copyModifierActive.value
        const payload: SprintAssignmentRequest = {
            tasks: [...taskIds],
            cleanup_missing: true,
            sprint: sprintId,
        }
        if (forceSingle) {
            payload.force_single = true
        }
        if (allowClosed.value) payload.allow_closed = true

        try {
            const response = await api.sprintAdd(payload)
            const changed = response.modified.length
            const replaced = Array.isArray(response.replaced) && response.replaced.length > 0
            const responseName =
                response.sprint_label || (response.sprint_id ? `Sprint #${response.sprint_id}` : 'sprint')

            if (!options.silent) {
                if (changed > 0) {
                    showToast(`Added ${changed} task${changed === 1 ? '' : 's'} to ${responseName}`)
                } else if (!replaced) {
                    showToast(`No changes were applied for ${responseName}`)
                }

                notifySprintAssignment(response, 'add')
            }
            return changed > 0 || replaced
        } catch (error: unknown) {
            showToast(errorMessage(error) || 'Failed to assign to sprint')
            throw error
        }
    }

    async function removeTasksFromSprint(
        taskIds: string[],
        sprintId: number,
        options: MutationOptions = {},
    ): Promise<boolean> {
        if (!taskIds.length) return false
        const targetMeta = sprintLookup.value[sprintId]
        const sprintState = (targetMeta?.state || '').toLowerCase()
        const isClosedTarget = sprintState === 'complete'
        const sprintName = targetMeta?.label || `Sprint #${recordId(sprintId)}`
        if (isClosedTarget && !allowClosed.value) {
            if (!options.silent) {
                showToast(`Enable "Allow editing closed sprints" above to modify ${sprintName}.`)
            }
            return false
        }

        const payload: SprintAssignmentRequest = {
            tasks: [...taskIds],
            cleanup_missing: true,
            sprint: sprintId,
        }

        try {
            const response = await api.sprintRemove(payload)
            const changed = response.modified.length
            const responseName =
                response.sprint_label || (response.sprint_id ? `Sprint #${response.sprint_id}` : 'sprint')
            if (changed > 0 && !options.silent) {
                showToast(`Removed ${changed} task${changed === 1 ? '' : 's'} from ${responseName}`)
            }
            if (!options.silent) notifySprintAssignment(response, 'remove')
            return changed > 0
        } catch (error: unknown) {
            showToast(errorMessage(error) || 'Failed to remove from sprint')
            throw error
        }
    }

    function onTaskDragStart(event: DragEvent, taskId: string, sourceSprint: number | null) {
        if (dragBlocked.value || draggingCol.value) {
            event.preventDefault()
            return
        }
        const target = event.target as HTMLElement | null
        if (target && target.closest('button, a, input, textarea, select')) {
            event.preventDefault()
            return
        }
        resolveCopyModifier(event)
        draggingTaskId.value = taskId
        draggingSourceSprint.value = sourceSprint
        if (!isContainerManual(sourceSprint)) showReorderHint(event, sourceSprint)
        else hideReorderHint()
        event.dataTransfer?.setData('text/plain', taskId)
        if (event.dataTransfer) {
            event.dataTransfer.effectAllowed = 'copyMove'
        }
    }

    function onTaskDragEnd() {
        rowMarker.value = null
        draggingTaskId.value = null
        draggingSourceSprint.value = null
        hoverSprintId.value = null
        hoverBacklog.value = false
        resetCopyModifier()
    }

    function onSprintDragEnter(_event: DragEvent, id: number) {
        if (!draggingTaskId.value || !canHoldTask(id, draggingTaskId.value)) return
        hoverSprintId.value = id
    }

    function onSprintDragLeave(id: number) {
        if (hoverSprintId.value === id) {
            hoverSprintId.value = null
        }
    }

    function onSprintDragOver(event: DragEvent, id: number) {
        // Not accepted: the browser shows that the task cannot go here and sends no drop.
        if (!draggingTaskId.value || !canHoldTask(id, draggingTaskId.value)) return
        event.preventDefault()
        if (event.dataTransfer) {
            const copyMode = resolveCopyModifier(event)
            event.dataTransfer.dropEffect = copyMode ? 'copy' : 'move'
        }
    }

    async function onSprintDrop(event: DragEvent, id: number) {
        if (draggingTaskId.value && draggingSourceSprint.value === id && !isSprintManual(id)) {
            showReorderHint(event, id)
            onTaskDragEnd()
            return false
        }
        hideReorderHint()
        if (!draggingTaskId.value) return
        resolveCopyModifier(event)
        const taskId = draggingTaskId.value
        const source = draggingSourceSprint.value
        const copyMode = resolveCopyModifier(event)
        hoverSprintId.value = null
        if (!canHoldTask(id, taskId)) {
            onTaskDragEnd()
            return
        }
        if (!allowClosed.value) {
            if (isClosedSprintId(id)) {
                showToast(`Enable "Allow editing closed sprints" above to modify ${sprintLabelById(id)}.`)
                onTaskDragEnd()
                return
            }
            if (source && isClosedSprintId(source)) {
                showToast(`Enable "Allow editing closed sprints" above to modify ${sprintLabelById(source)}.`)
                onTaskDragEnd()
                return
            }
        }
        // DEV-102: dropping a task on a sprint it already occupies is a
        // client-side no-op when the add itself cannot change anything — move
        // mode with the target as the sole membership beside closed sprints,
        // which the server keeps (DEV-2182), or copy mode with the target
        // already among the memberships. Everything else keeps the request and
        // the response-authoritative remove/refresh flow: a genuinely different
        // sprint reassigns (add + silent source remove), and a move-mode drop
        // with other open memberships still trims via force_single.
        // Unknown task state (stale row) defers to the server.
        const draggedTask = tasks.value.find((item) => item.id === taskId)
        if (draggedTask) {
            const memberships = normalizeSprintMembership(draggedTask.sprints)
            const leaves = memberships.some((other) => other !== id && (allowClosed.value || !isClosedSprintId(other)))
            if (!copyMode && memberships.includes(id) && !leaves) {
                onTaskDragEnd()
                return true
            }
            if (copyMode && memberships.includes(id)) {
                onTaskDragEnd()
                return true
            }
        }
        let added = false
        let succeeded = false
        try {
            added = await assignTasksToSprint([taskId], id, { forceSingle: !copyMode })
            if (added && !copyMode && source && source !== id) {
                await removeTasksFromSprint([taskId], source, { silent: true })
            }
            succeeded = added
        } catch {
            /* errors already surfaced */
        } finally {
            if (added) {
                await refreshAll(true)
            }
            onTaskDragEnd()
        }
        return succeeded
    }

    function onBacklogDragEnter(event: DragEvent) {
        if (!draggingTaskId.value) return
        const copyMode = resolveCopyModifier(event)
        hoverBacklog.value = !copyMode
        if (event.dataTransfer) {
            event.dataTransfer.dropEffect = copyMode ? 'none' : 'move'
        }
    }

    function onBacklogDragLeave() {
        hoverBacklog.value = false
    }

    function onBacklogDragOver(event: DragEvent) {
        if (!draggingTaskId.value) return
        event.preventDefault()
        if (event.dataTransfer) {
            const copyMode = resolveCopyModifier(event)
            hoverBacklog.value = !copyMode
            event.dataTransfer.dropEffect = copyMode ? 'none' : 'move'
        }
    }

    async function onBacklogDrop(event: DragEvent) {
        if (draggingTaskId.value && draggingSourceSprint.value === null && !backlogManualOrder.value) {
            showReorderHint(event, null)
            onTaskDragEnd()
            return false
        }
        hideReorderHint()
        if (!draggingTaskId.value) return
        resolveCopyModifier(event)
        const taskId = draggingTaskId.value
        const copyMode = resolveCopyModifier(event)
        hoverBacklog.value = false
        if (copyMode) {
            showToast('Release the copy modifier to move a task back to the backlog.')
            onTaskDragEnd()
            return
        }
        const task = tasks.value.find((item) => item.id === taskId)
        const sprints = task?.sprints
        const memberships = Array.isArray(sprints)
            ? Array.from(
                  new Set(
                      sprints.filter((id): id is number => typeof id === 'number' && Number.isFinite(id) && id > 0),
                  ),
              )
            : []
        if (!memberships.length) {
            onTaskDragEnd()
            return
        }
        if (!allowClosed.value) {
            const blockedSprint = memberships.find((id) => isClosedSprintId(id))
            if (blockedSprint) {
                showToast(`Enable "Allow editing closed sprints" above to modify ${sprintLabelById(blockedSprint)}.`)
                onTaskDragEnd()
                return
            }
        }
        let removedAny = false
        let succeeded = false
        try {
            for (let index = 0; index < memberships.length; index += 1) {
                const sprintId = memberships[index]
                if (sprintId === undefined) continue
                const result = await removeTasksFromSprint([taskId], sprintId, { silent: index > 0 })
                removedAny = removedAny || result
            }
            succeeded = removedAny
        } catch {
            /* toast already shown */
        } finally {
            if (removedAny) {
                await refreshAll(true)
            }
            onTaskDragEnd()
        }
        return succeeded
    }

    onMounted(bindCopyModifierListeners)
    onUnmounted(() => {
        disposed = true
        unbindCopyModifierListeners()
    })

    return {
        draggingTaskId,
        draggingSourceSprint,
        hoverSprintId,
        hoverBacklog,
        rowMarker,
        reordering,
        dragBlocked,
        onTaskDragStart,
        onTaskDragEnd,
        onRowDragOver,
        onRowDrop,
        onSprintDragEnter,
        onSprintDragLeave,
        onSprintDragOver,
        onSprintDrop,
        onBacklogDragEnter,
        onBacklogDragLeave,
        onBacklogDragOver,
        onBacklogDrop,
    }
}
