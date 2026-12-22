import { computed, ref, watch, type Ref } from 'vue'
import type { SprintListItem, TaskDTO } from '../../api/types'
import { MS_PER_DAY, parseTaskDate, startOfLocalDay } from '../../utils/date'
import { firstPreviewImage } from '../../utils/taskAttachments'
import { projectOf } from '../../utils/text'
import { BUILTIN_COLUMNS, provideColumnStore, useColumns } from '../useColumns'
import type { useCompletionPolicy } from '../useCompletionPolicy'
import { useProjectNames } from '../useProjectNames'
import { useSprintFormatting } from '../useSprintFormatting'

const DEFAULT_BOARD_FIELDS: Record<string, boolean> = {
    id: true,
    title: true,
    status: false,
    priority: true,
    task_type: false,
    reporter: false,
    assignee: true,
    effort: false,
    tags: true,
    sprints: true,
    due_date: true,
    modified: false,
    attachments: true,
    relationships: false,
}

export type BoardCardFields = ReturnType<typeof useBoardCardFields>

/** What the board's cards show: the chosen fields, their texts, and the highlighted card. */
export function useBoardCardFields(options: {
    project: Ref<string>
    sprints: Ref<SprintListItem[]>
    availableCustomFields: Ref<string[]>
    completion: ReturnType<typeof useCompletionPolicy>
}) {
    const { project, sprints, availableCustomFields, completion } = options
    const { projectName } = useProjectNames()
    const { sprintLabel, sprintStateClass, sprintTooltip } = useSprintFormatting(sprints)

    // -- Ticket highlight on single click -------------------------------------
    const selectedTaskId = ref('')
    function selectTask(id: string) {
        selectedTaskId.value = selectedTaskId.value === id ? '' : id
    }

    function startOfDay(date: Date) {
        return startOfLocalDay(date)
    }

    function parseDateLike(value?: string | null) {
        return parseTaskDate(value)
    }

    function taskDueInfo(task: TaskDTO): { label: string; overdue: boolean } {
        const raw = (task.due_date || '').trim()
        if (!raw) return { label: '', overdue: false }
        const parsed = parseDateLike(raw)
        if (!parsed) return { label: raw, overdue: false }

        const today = startOfDay(new Date())
        const due = startOfDay(parsed)
        const diffDays = Math.round((due.getTime() - today.getTime()) / MS_PER_DAY)
        const sameYear = parsed.getFullYear() === today.getFullYear()
        const dateLabel = parsed.toLocaleDateString(undefined, {
            month: 'short',
            day: 'numeric',
            year: sameYear ? undefined : 'numeric',
        })
        if (diffDays < 0) {
            // Shared server-basis predicate (terminal tasks are never overdue;
            // stale authoritative buckets follow the server day, not this local
            // diffDays) — keeps the card label consistent with hover/table/sprints.
            const overdue = completion.isTaskOverdue(task)
            return { label: overdue ? `Overdue ${dateLabel}` : `Due ${dateLabel}`, overdue }
        }
        return { label: `Due ${dateLabel}`, overdue: false }
    }

    function taskModifiedInfo(task: TaskDTO): string {
        const raw = (task.modified || '').trim()
        if (!raw) return ''
        let parsed: Date | null
        try {
            const d = new Date(raw)
            parsed = Number.isFinite(d.getTime()) ? d : null
        } catch {
            parsed = null
        }
        if (!parsed) return `Updated ${raw}`
        const now = new Date()
        const sameYear = parsed.getFullYear() === now.getFullYear()
        const dateLabel = parsed.toLocaleDateString(undefined, {
            month: 'short',
            day: 'numeric',
            year: sameYear ? undefined : 'numeric',
        })
        return `Updated ${dateLabel}`
    }

    /** The card's project name, when the Project field is shown (the all-projects board, DEV-1404). */
    function cardProjectName(task: TaskDTO): string {
        return boardFields.isVisible('project') ? projectName(projectOf(task.id)) : ''
    }

    /** First image attachment that loads, when the Attachments field is shown. */
    function cardCover(task: TaskDTO) {
        if (!boardFields.isVisible('attachments')) return null
        return firstPreviewImage(task)
    }

    const boardFields = useColumns({
        storagePrefix: 'lotar.boardFields',
        builtinColumns: [...BUILTIN_COLUMNS, 'relationships'],
        allProjectsColumns: ['project'],
        defaultVisible: Object.entries(DEFAULT_BOARD_FIELDS)
            .filter(([, on]) => on)
            .map(([key]) => key),
    })
    provideColumnStore(boardFields)

    const boardFieldsOptions = computed(() => boardFields.fieldOptions.value)

    const boardSprintHelpers = {
        label: sprintLabel,
        stateClass: sprintStateClass,
        tooltip: sprintTooltip,
    }

    watch(availableCustomFields, (keys) => boardFields.setCustomFieldKeys(keys), { immediate: true })

    watch(project, (next) => boardFields.setProjectKey(next), { immediate: true })

    return {
        boardFields,
        boardFieldsOptions,
        boardSprintHelpers,
        selectedTaskId,
        selectTask,
        taskDueInfo,
        taskModifiedInfo,
        cardProjectName,
        cardCover,
    }
}
