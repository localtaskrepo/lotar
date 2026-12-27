import { computed, type Ref } from 'vue'
import type { SprintListItem, TaskDTO } from '../../api/types'
import { projectsOfRecord, recordId } from '../../utils/recordFolders'
import { normalizeTaskRecord, sprintMembershipMatches } from '../../utils/sprintPlanning'
import { projectOf, taskTitle } from '../../utils/text'
import { useTaskPanelController } from '../useTaskPanelController'

/** Opening the task panel from the sprint page: a row's task, or a new one in a sprint or the backlog. */
export function useSprintTaskPanel(options: {
    tasks: Ref<TaskDTO[]>
    project: Ref<string>
    allowClosed: Ref<boolean>
    busy: Ref<boolean>
    draggingTaskId: Ref<string | null>
    isClosedSprintId: (id: number) => boolean
    isLifecycleBusy: (id: number) => boolean
    refreshAll: (force: boolean) => Promise<void>
}) {
    const { tasks, project, allowClosed, busy, draggingTaskId, isClosedSprintId, isLifecycleBusy, refreshAll } = options
    const { state: taskPanelState, openTaskPanel } = useTaskPanelController()
    // Preserve an open draft instead of silently changing its destination.
    const taskPanelOpen = computed(() => taskPanelState.open)

    function handleTaskPanelUpdated(updated: TaskDTO) {
        if (!updated.id) return
        const normalized = normalizeTaskRecord(updated)
        const index = tasks.value.findIndex((item) => item.id === normalized.id)
        const previous = index >= 0 ? tasks.value[index] : null
        const membershipUnchanged = previous ? sprintMembershipMatches(previous, normalized) : false
        if (index >= 0) {
            tasks.value[index] = normalized
        } else {
            tasks.value.push(normalized)
        }
        if (index < 0 || !membershipUnchanged) {
            void refreshAll(true)
        }
    }

    // DEV-104: sprint-header/backlog Add task controls open the shared create
    // panel with the destination prefilled. The sprint id is carried verbatim —
    // even if sprint metadata is stale — so creation can never silently fall
    // back to the backlog; the atomic create request rejects a missing id.
    function sprintAddDisabled(sprint: SprintListItem) {
        return isClosedSprintId(sprint.id) && !allowClosed.value
    }

    function sprintAddTitle(sprint: SprintListItem) {
        if (sprintAddDisabled(sprint)) {
            return 'Enable "Allow editing closed sprints" above to add tasks'
        }
        return `Add task to ${sprint.display_name}`
    }

    function openCreateForSprint(sprint: SprintListItem) {
        if (taskPanelOpen.value || busy.value || isLifecycleBusy(sprint.id) || sprintAddDisabled(sprint)) return
        openTaskPanel({
            taskId: 'new',
            initialProject: project.value || projectsOfRecord(sprint.id)[0] || null,
            initialSprint: recordId(sprint.id),
            onCreated: handleTaskPanelCreated,
        })
    }

    function openCreateForBacklog() {
        if (taskPanelOpen.value || busy.value) return
        openTaskPanel({
            taskId: 'new',
            initialProject: project.value || null,
            initialSprint: null,
            onCreated: handleTaskPanelCreated,
        })
    }

    // The host updates the entity cache; only the server query establishes which
    // newly created tasks belong in this filtered view.
    function handleTaskPanelCreated(created: TaskDTO) {
        if (!created.id) return
        void refreshAll(true)
    }

    function onTaskRowClick(task: TaskDTO, event: MouseEvent) {
        if (event.defaultPrevented) return
        if (typeof event.button === 'number' && event.button !== 0) return
        const target = event.target as HTMLElement | null
        if (target && target.closest('button, a, input, textarea, select')) {
            return
        }
        openTask(task)
        event.stopPropagation()
    }

    /** Titles that more than one ticket on the page has. */
    const sharedTitles = computed(() => {
        const seen = new Set<string>()
        const shared = new Set<string>()
        for (const task of tasks.value) {
            const title = taskTitle(task)
            if (seen.has(title)) shared.add(title)
            seen.add(title)
        }
        return shared
    })

    /** The name of the button that opens a ticket: its title, with the ID when others share the title. */
    function openTaskLabel(task: TaskDTO): string {
        const title = taskTitle(task)
        return sharedTitles.value.has(title) ? `${title} (${task.id})` : title
    }

    function openTask(task: TaskDTO) {
        if (!task.id || draggingTaskId.value) return
        const prefix = projectOf(task.id)
        openTaskPanel({
            taskId: task.id,
            initialProject: prefix ? prefix : null,
            onUpdated: handleTaskPanelUpdated,
        })
    }

    return {
        taskPanelOpen,
        sprintAddDisabled,
        sprintAddTitle,
        openCreateForSprint,
        openCreateForBacklog,
        onTaskRowClick,
        openTask,
        openTaskLabel,
    }
}
