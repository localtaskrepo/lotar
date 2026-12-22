import { computed, type Ref } from 'vue'
import type { SprintListItem } from '../api/types'
import { recordId } from '../utils/recordFolders'

export type SprintLookup = Record<number, { label: string; state?: string }>

/** A sprint's label from a lookup (`#12 Name`, whitespace after the number collapsed); `#12` when unknown. */
export function sprintLabelOf(lookup: SprintLookup, id: number): string {
    const raw = (lookup[id]?.label || `#${recordId(id)}`).trim()
    const firstSpace = raw.indexOf(' ')
    if (firstSpace === -1) return raw
    const head = raw.slice(0, firstSpace)
    const tail = raw.slice(firstSpace + 1).trim()
    return tail ? `${head} ${tail}` : head
}

/** The `sprint--<state>` class for a sprint chip; `sprint--unknown` without a state. */
export function sprintStateClassOf(lookup: SprintLookup, id: number): string {
    const state = lookup[id]?.state?.toLowerCase()
    return state ? `sprint--${state}` : 'sprint--unknown'
}

export function useSprintFormatting(sprints: Ref<SprintListItem[]>) {
    const sprintLookup = computed<SprintLookup>(() => {
        const lookup: SprintLookup = {}
        for (const sprint of sprints.value) {
            const base = sprint.display_name || sprint.label || `Sprint ${recordId(sprint.id)}`
            lookup[sprint.id] = {
                label: `#${recordId(sprint.id)} ${base}`.trim(),
                state: sprint.state,
            }
        }
        return lookup
    })

    const sprintLabel = (id: number) => sprintLabelOf(sprintLookup.value, id)
    const sprintStateClass = (id: number) => sprintStateClassOf(sprintLookup.value, id)
    const sprintTooltip = sprintLabel

    type SprintState = SprintListItem['state']
    const sprintStateColors: Record<SprintState | 'default', string> = {
        pending: 'var(--color-muted)',
        active: 'var(--color-accent)',
        overdue: 'var(--color-danger)',
        complete: 'var(--color-success)',
        default: 'var(--color-muted)',
    }

    function sprintColorForState(state?: string | null): string {
        const normalized = (state || '').toLowerCase() as SprintState
        return sprintStateColors[normalized] || sprintStateColors.default
    }

    return { sprintLookup, sprintLabel, sprintStateClass, sprintTooltip, sprintColorForState }
}
