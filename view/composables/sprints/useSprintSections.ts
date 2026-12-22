import { reactive, watch, type Ref } from 'vue'
import type { SprintListItem } from '../../api/types'
import { removeKey } from '../../utils/text'

/** A list's key: its sprint, or `null` for the backlog. */
export function sectionKey(id: number | null) {
    return id === null ? 'backlog' : `sprint-${id}`
}

/** Which lists are expanded; a sprint that enters the visible window starts expanded. */
export function useSprintSections(visibleSprints: Ref<SprintListItem[]>) {
    const expanded = reactive<Record<string, boolean>>({ backlog: true })

    watch(visibleSprints, (list) => {
        const keep = new Set(list.map((sprint) => sectionKey(sprint.id)))
        Object.keys(expanded)
            .filter((key) => key.startsWith('sprint-') && !keep.has(key))
            .forEach((key) => {
                removeKey(expanded, key)
            })
        list.forEach((sprint) => {
            if (!(sectionKey(sprint.id) in expanded)) {
                expanded[sectionKey(sprint.id)] = true
            }
        })
    })

    function isExpanded(key: string) {
        if (!(key in expanded)) {
            expanded[key] = true
        }
        return expanded[key]
    }

    function toggleSection(key: string) {
        expanded[key] = !isExpanded(key)
    }

    return { isExpanded, toggleSection }
}
