import { reactive } from 'vue'
import { api } from '../../api/client'
import type { SprintListItem, SprintUpdateRequest } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { removeKey } from '../../utils/text'

/** Start, complete and reopen a sprint; `lifecycleBusy` holds the sprints with a request running. */
export function useSprintLifecycle(refreshAll: (force: boolean) => Promise<void>) {
    const lifecycleBusy = reactive<Record<number, boolean>>({})

    function setLifecycleBusy(id: number, busy: boolean) {
        if (busy) {
            lifecycleBusy[id] = true
        } else {
            removeKey(lifecycleBusy, id)
        }
    }

    function isLifecycleBusy(id: number) {
        return Boolean(lifecycleBusy[id])
    }

    function canStartSprint(sprint: SprintListItem) {
        if (isLifecycleBusy(sprint.id)) return false
        if (sprint.actual_end) return false
        return !sprint.actual_start
    }

    function canCompleteSprint(sprint: SprintListItem) {
        if (isLifecycleBusy(sprint.id)) return false
        if (sprint.actual_end) return false
        return Boolean(sprint.actual_start) || sprint.state === 'active' || sprint.state === 'overdue'
    }

    function canReopenSprint(sprint: SprintListItem) {
        if (isLifecycleBusy(sprint.id)) return false
        return Boolean(sprint.actual_end)
    }

    async function startSprint(sprint: SprintListItem) {
        if (!canStartSprint(sprint)) return
        await runSprintLifecycle(
            sprint,
            { sprint: sprint.id, actual_started_at: new Date().toISOString() },
            (name) => `Marked ${name} as started`,
            'Failed to start sprint',
        )
    }

    async function runSprintLifecycle(
        sprint: SprintListItem,
        payload: SprintUpdateRequest,
        successMessage: (displayName: string) => string,
        errorFallback: string,
    ) {
        setLifecycleBusy(sprint.id, true)
        try {
            const response = await api.sprintUpdate(payload)
            showToast(successMessage(response.sprint.display_name))
            if (response.warnings?.length) {
                response.warnings.forEach((warning) => showToast(`Warning: ${warning}`))
            }
            await refreshAll(true)
        } catch (error: unknown) {
            showToast(errorMessage(error) || errorFallback)
        } finally {
            setLifecycleBusy(sprint.id, false)
        }
    }

    async function completeSprint(sprint: SprintListItem) {
        if (!canCompleteSprint(sprint)) return
        await runSprintLifecycle(
            sprint,
            { sprint: sprint.id, actual_closed_at: new Date().toISOString() },
            (name) => `Marked ${name} as completed`,
            'Failed to complete sprint',
        )
    }

    async function reopenSprint(sprint: SprintListItem) {
        if (!canReopenSprint(sprint)) return
        await runSprintLifecycle(
            sprint,
            { sprint: sprint.id, actual_closed_at: null },
            (name) => `Reopened ${name}`,
            'Failed to reopen sprint',
        )
    }

    return {
        lifecycleBusy,
        isLifecycleBusy,
        canStartSprint,
        canCompleteSprint,
        canReopenSprint,
        startSprint,
        completeSprint,
        reopenSprint,
    }
}
