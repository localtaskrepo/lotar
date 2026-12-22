import { computed, ref, watch, type Ref } from 'vue'
import type { TaskDTO } from '../../api/types'
import { recordId } from '../../utils/recordFolders'
import { storageGetFlag, storageSetFlag } from '../../utils/storage'

const highlightPreferenceStorageKey = 'lotar.sprints.highlightMulti'

/** Tasks in several sprints: whether to highlight them, which they are, and the tooltip naming the other sprints. */
export function useMultiSprintHints(tasks: Ref<TaskDTO[]>, sprintLookup: Ref<Record<number, { label: string }>>) {
    const highlightMultiSprint = ref(storageGetFlag(highlightPreferenceStorageKey, true))

    watch(highlightMultiSprint, (value) => {
        storageSetFlag(highlightPreferenceStorageKey, value)
    })

    const multiSprintTaskIds = computed(() => {
        const set = new Set<string>()
        tasks.value.forEach((task) => {
            if (Array.isArray(task.sprints) && task.sprints.length > 1) {
                set.add(task.id)
            }
        })
        return set
    })

    function multiSprintTooltip(task: TaskDTO, currentSprintId: number | null): string {
        const memberships = Array.isArray(task.sprints)
            ? task.sprints.filter((id): id is number => typeof id === 'number' && Number.isFinite(id))
            : []
        const uniqueMemberships = Array.from(new Set(memberships))
        if (uniqueMemberships.length <= 1) {
            return 'Assigned to multiple sprints'
        }
        const labelFor = (id: number) => sprintLookup.value[id]?.label || `Sprint #${recordId(id)}`
        const otherIds =
            currentSprintId === null ? uniqueMemberships : uniqueMemberships.filter((id) => id !== currentSprintId)
        const hints = Array.from(new Set(otherIds.map(labelFor).filter((label) => label && label.trim().length > 0)))
        if (hints.length) {
            return `Also assigned to ${hints.join(', ')}`
        }
        const fallback = Array.from(new Set(uniqueMemberships.map(labelFor)))
        if (fallback.length) {
            return `Also assigned to ${fallback.join(', ')}`
        }
        return 'Assigned to multiple sprints'
    }

    return { highlightMultiSprint, multiSprintTaskIds, multiSprintTooltip }
}
