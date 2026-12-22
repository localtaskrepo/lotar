import { computed, type ComputedRef } from 'vue'
import { listFromCsv } from '../useFilterBuilder'
import { chipsForFilterValue, type FilterChip, type FilterValueSource } from '../useFilterGrammar'
import { removeCsvValue, type FilterFields } from './useFilterFields'

const CSV_CUSTOM_KEYS = new Set(['releases', 'agent'])

/** The applied filters as removable chips. */
export function useFilterChips(options: {
    fields: FilterFields
    suggestionSource: ComputedRef<FilterValueSource>
    /** The project gets a chip only once the list has loaded and offers a choice. */
    projectSelectable: () => boolean
}) {
    const { fields, suggestionSource, projectSelectable } = options
    const {
        query,
        project,
        status,
        priority,
        type,
        sprintFilter,
        assignee,
        tags,
        dueDate,
        recent,
        needs,
        has,
        deletion,
        customFilters,
    } = fields

    const structuredFilterValue = computed<Record<string, string>>(() => {
        const v: Record<string, string> = { ...customFilters.value }
        if (projectSelectable() && project.value) v.project = project.value
        if (status.value) v.status = status.value
        if (priority.value) v.priority = priority.value
        if (type.value) v.type = type.value
        if (sprintFilter.value) v.sprints = sprintFilter.value
        if (assignee.value) v.assignee = assignee.value
        if (dueDate.value) v.due = dueDate.value
        if (recent.value) v.recent = recent.value
        if (needs.value) v.needs = needs.value
        if (has.value) v.has = has.value
        return v
    })

    const activeChips = computed<FilterChip[]>(() => {
        const chips = chipsForFilterValue(structuredFilterValue.value, suggestionSource.value)
        for (const tag of listFromCsv(tags.value)) chips.push({ key: 'tags', label: 'Tag', value: tag, display: tag })
        if (deletion.value !== 'active')
            chips.push({
                key: 'deletion',
                label: 'Visibility',
                value: deletion.value,
                display: deletion.value === 'deleted' ? 'Deleted tasks' : 'All tasks',
            })
        return chips
    })

    const activeCount = computed(() => activeChips.value.length + (query.value.trim() ? 1 : 0))
    const hasConditions = computed(
        () =>
            !!(
                query.value ||
                status.value ||
                priority.value ||
                type.value ||
                sprintFilter.value ||
                assignee.value ||
                tags.value ||
                dueDate.value ||
                recent.value ||
                needs.value ||
                has.value ||
                deletion.value !== 'active' ||
                Object.keys(customFilters.value).length
            ),
    )

    function removeChip(chip: FilterChip) {
        switch (chip.key) {
            case 'project':
                project.value = ''
                break
            case 'status':
                status.value = removeCsvValue(status.value, chip.value)
                break
            case 'priority':
                priority.value = removeCsvValue(priority.value, chip.value)
                break
            case 'type':
                type.value = removeCsvValue(type.value, chip.value)
                break
            case 'sprints':
                sprintFilter.value = removeCsvValue(sprintFilter.value, chip.value)
                break
            case 'tags':
                tags.value = removeCsvValue(tags.value, chip.value)
                break
            case 'needs':
                needs.value = removeCsvValue(needs.value, chip.value)
                break
            case 'has':
                has.value = removeCsvValue(has.value, chip.value)
                break
            case 'assignee':
                assignee.value = ''
                break
            case 'due':
                dueDate.value = ''
                break
            case 'recent':
                recent.value = ''
                break
            case 'deletion':
                deletion.value = 'active'
                break
            default: {
                // An exclusion (`-status:done`, DEV-5) removes one value at a time.
                const current = customFilters.value
                const remaining =
                    chip.key.startsWith('-') || CSV_CUSTOM_KEYS.has(chip.key)
                        ? removeCsvValue(current[chip.key] ?? '', chip.value)
                        : ''
                customFilters.value = Object.fromEntries(
                    Object.entries(current).flatMap(([key, value]): [string, string][] =>
                        key !== chip.key ? [[key, value]] : remaining ? [[key, remaining]] : [],
                    ),
                )
            }
        }
    }

    return { activeChips, activeCount, hasConditions, removeChip }
}
