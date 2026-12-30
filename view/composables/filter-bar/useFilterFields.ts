import { computed, ref } from 'vue'
import { listFromCsv } from '../useFilterBuilder'
import { exclusionsAddUp, GRAMMAR_KEYS } from '../useFilterGrammar'

// Keys that have dedicated UI controls and must not fall through to the
// custom-field map. Derived from the grammar so aliases stay in one place.
// Grammar keys without a control of their own (DEV-230) travel with the
// custom filters: kept, shown as chips and removed like them.
const PASS_THROUGH_KEYS = new Set(['due_within', 'effort_min', 'effort_max', 'archived', 'releases', 'parent', 'agent'])
const CUSTOM_UI_KEYS = new Set([
    'q',
    'order',
    'deletion',
    'sort_by',
    ...GRAMMAR_KEYS.map((meta) => meta.key).filter((key) => !PASS_THROUGH_KEYS.has(key)),
])

export function customFieldsFrom(value: Record<string, unknown>): Record<string, string> {
    return Object.fromEntries(
        Object.entries(value).filter(([key, raw]) => !CUSTOM_UI_KEYS.has(key) && typeof raw === 'string' && !!raw),
    ) as Record<string, string>
}

export function normalizeDeletionValue(value: unknown): 'active' | 'deleted' | 'all' {
    return value === 'deleted' || value === 'all' ? value : 'active'
}

function mergeIntoCsv(csv: string, value: string): string {
    return Array.from(new Set([...listFromCsv(csv), ...listFromCsv(value)])).join(',')
}

export function removeCsvValue(csv: string, value: string): string {
    return listFromCsv(csv)
        .filter((v) => v !== value)
        .join(',')
}

/** Every filter the bar holds, one ref per control, plus the search text not applied yet. */
export function useFilterFields() {
    const query = ref('')
    const project = ref('')
    const status = ref('')
    const priority = ref('')
    const type = ref('')
    const sprintFilter = ref('')
    const order = ref<'asc' | 'desc'>('desc')
    // DEV-92 deletion visibility: 'active' (default) never emits a filter key —
    // the server default and clean URLs stay untouched; 'deleted'/'all' become
    // part of the filter value (and therefore the query key and URL).
    const deletion = ref<'active' | 'deleted' | 'all'>('active')
    // Server sort key (`sort_by` wire value). The table headers own the value; the
    // filter bar only preserves it across re-emits so it survives filter edits.
    const sortBy = ref('')
    const tags = ref('')
    const assignee = ref('')
    const dueDate = ref('')
    const recent = ref('')
    const needs = ref('')
    const has = ref('')
    const customFilters = ref<Record<string, string>>({})

    // The search box: its text can run ahead of `query` until Enter applies it.
    const searchDraft = ref('')
    const searchPending = ref(false)
    const searchFocused = ref(false)
    const searchCaret = ref<number | null>(null)
    const searchErrors = ref<string[]>([])

    function applyGrammarFilters(filters: Record<string, string>, replaceKeys: string[] = []) {
        const replacements = new Set(replaceKeys)
        const csvValue = (key: string, current: string, value: string) =>
            replacements.has(key) ? value : mergeIntoCsv(current, value)
        const extras: Record<string, string> = Object.assign(
            Object.create(null) as Record<string, string>,
            customFilters.value,
        )
        for (const [key, value] of Object.entries(filters)) {
            switch (key) {
                case 'status':
                    status.value = csvValue(key, status.value, value)
                    break
                case 'priority':
                    priority.value = csvValue(key, priority.value, value)
                    break
                case 'type':
                    type.value = csvValue(key, type.value, value)
                    break
                case 'sprints':
                    sprintFilter.value = csvValue(key, sprintFilter.value, value)
                    break
                case 'assignee':
                    assignee.value = value
                    break
                case 'tags':
                    tags.value = csvValue(key, tags.value, value)
                    break
                case 'due':
                    dueDate.value = value
                    break
                case 'recent':
                    recent.value = value
                    break
                case 'needs':
                    needs.value = csvValue(key, needs.value, value)
                    break
                case 'has':
                    has.value = csvValue(key, has.value, value)
                    break
                case 'mine':
                    if (value === 'true') assignee.value = '@me'
                    break
                case 'project':
                    project.value = value
                    break
                case 'order':
                    order.value = value as 'asc' | 'desc'
                    break
                case 'sort_by':
                    sortBy.value = value
                    break
                case 'deletion':
                    deletion.value = value as 'active' | 'deleted' | 'all'
                    break
                case 'q':
                    break
                case 'releases':
                case 'agent':
                    extras[key] = csvValue(key, extras[key] ?? '', value)
                    break
                default:
                    // Exclusions (`-status:done`) add up over entries as they do within one.
                    extras[key] =
                        key.startsWith('-') && exclusionsAddUp(key.slice(1))
                            ? csvValue(key, extras[key] ?? '', value)
                            : value
            }
        }
        if (JSON.stringify(extras) !== JSON.stringify(customFilters.value)) customFilters.value = extras
    }

    const smartChipsValue = computed<Record<string, string>>(() => ({
        ...(status.value ? { status: status.value } : {}),
        ...(priority.value ? { priority: priority.value } : {}),
        ...(type.value ? { type: type.value } : {}),
        ...(assignee.value ? { assignee: assignee.value } : {}),
        ...(tags.value ? { tags: tags.value } : {}),
        ...(dueDate.value ? { due: dueDate.value } : {}),
        ...(recent.value ? { recent: recent.value } : {}),
        ...(needs.value ? { needs: needs.value } : {}),
        ...(has.value ? { has: has.value } : {}),
        ...(customFilters.value.agent ? { agent: customFilters.value.agent } : {}),
    }))

    function onSmartChipsUpdate(next: Record<string, string>) {
        status.value = next.status || ''
        priority.value = next.priority || ''
        type.value = next.type || ''
        assignee.value = next.assignee || ''
        tags.value = next.tags || ''
        dueDate.value = next.due || ''
        recent.value = next.recent || ''
        needs.value = next.needs || ''
        has.value = next.has || ''
        if ((next.agent || '') !== (customFilters.value.agent || '')) {
            const rest = Object.fromEntries(Object.entries(customFilters.value).filter(([key]) => key !== 'agent'))
            customFilters.value = next.agent ? { ...rest, agent: next.agent } : rest
        }
    }

    return {
        query,
        project,
        status,
        priority,
        type,
        sprintFilter,
        order,
        deletion,
        sortBy,
        tags,
        assignee,
        dueDate,
        recent,
        needs,
        has,
        customFilters,
        searchDraft,
        searchPending,
        searchFocused,
        searchCaret,
        searchErrors,
        applyGrammarFilters,
        smartChipsValue,
        onSmartChipsUpdate,
    }
}

export type FilterFields = ReturnType<typeof useFilterFields>
