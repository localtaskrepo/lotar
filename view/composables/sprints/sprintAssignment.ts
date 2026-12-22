import type {
    SprintAssignmentRequest,
    SprintAssignmentResponse,
    SprintIntegrityDiagnostics,
    SprintListItem,
} from '../../api/types'
import { showToast } from '../../components/toast'
import { recordId } from '../../utils/recordFolders'
import { titleCase } from '../../utils/text'
import { notifyIntegrity } from './notifyIntegrity'

export type SprintAssignMode = 'add' | 'remove'

/** What a task can be assigned to: the relative targets, then every sprint by ID. */
export function sprintTargetOptions(sprints: SprintListItem[], active: SprintListItem[]) {
    const label = (sprint: SprintListItem) =>
        `#${recordId(sprint.id)} ${sprint.label || sprint.display_name || `Sprint ${recordId(sprint.id)}`}`
    const single = active[0]
    const activeLabel = !single
        ? 'Auto (requires an active sprint)'
        : active.length === 1
          ? `Auto (active: ${label(single)})`
          : 'Auto (multiple active sprints – specify one)'
    return [
        { value: 'active', label: activeLabel },
        { value: 'next', label: 'Next sprint' },
        { value: 'previous', label: 'Previous sprint' },
        ...[...sprints]
            .sort((a, b) => a.id - b.id)
            .map((sprint) => ({ value: String(sprint.id), label: `${label(sprint)} (${titleCase(sprint.state)})` })),
    ]
}

/** The sprint a chosen option stands for; undefined lets the server pick the active one. */
export function parseSprintToken(token: string): number | string | undefined {
    const trimmed = token.trim()
    if (!trimmed || trimmed === 'active' || trimmed === 'auto') return undefined
    if (trimmed === 'next') return 'next'
    if (trimmed === 'previous' || trimmed === 'prev') return 'previous'
    const numeric = Number(trimmed)
    if (Number.isInteger(numeric) && numeric > 0) return numeric
    return trimmed
}

export function sprintAssignmentRequest(
    tasks: string[],
    mode: SprintAssignMode,
    token: string,
    options: { allowClosed?: boolean; replaceExisting?: boolean } = {},
): SprintAssignmentRequest {
    const payload: SprintAssignmentRequest = { tasks, cleanup_missing: true }
    const sprint = parseSprintToken(token)
    if (sprint !== undefined) payload.sprint = sprint
    if (mode === 'add' && options.allowClosed) payload.allow_closed = true
    if (mode === 'add' && options.replaceExisting) payload.force_single = true
    return payload
}

/** Say what the server reported beyond the count: its messages, or the tasks that left another sprint. */
export function notifySprintAssignment(response: SprintAssignmentResponse, mode: SprintAssignMode) {
    const messages = Array.isArray(response.messages) ? response.messages : []
    if (messages.length) {
        messages.forEach((message) => showToast(message))
    } else if (mode === 'add' && Array.isArray(response.replaced)) {
        response.replaced.forEach((entry) => {
            if (!entry.previous.length) return
            showToast(`${entry.task_id} moved from ${entry.previous.map((id) => `#${id}`).join(', ')}`)
        })
    }
    notifyIntegrity(response.integrity)
}

/**
 * DEV-102: whether a response changed anything (modified tasks, sprint reassignments or
 * integrity cleanup). A pure no-op needs no refresh of sprints or tasks.
 */
export function sprintAssignmentChanged(response: {
    modified: string[]
    replaced?: unknown[] | null
    integrity?: SprintIntegrityDiagnostics | null
}): boolean {
    const replaced = Array.isArray(response.replaced) ? response.replaced.length : 0
    const cleaned = response.integrity?.auto_cleanup?.removed_references ?? 0
    return response.modified.length > 0 || replaced > 0 || cleaned > 0
}
