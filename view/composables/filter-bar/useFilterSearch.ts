import { computed, nextTick, onUnmounted, ref, watch, type ComputedRef } from 'vue'
import type { TaskSuggestion } from '../../api/types'
import { isComposingKey } from '../../utils/inputComposition'
import { itemAt } from '../../utils/lookup'
import { parseTaskId, type TaskIdParts } from '../../utils/text'
import {
    filterFragment,
    findGrammarKey,
    GRAMMAR_KEYS,
    parseFilterQuery,
    serializeFilterToken,
    suggestForFragment,
    type SuggestionItem,
    type FilterValueSource,
} from '../useFilterGrammar'
import type { FilterFields } from './useFilterFields'

export type SearchSuggestion = SuggestionItem & { taskId?: string }

function isCompletingGrammar(fragment: string): boolean {
    // `-status:` excludes a filter; it completes like `status:` (DEV-247).
    const lower = fragment.toLowerCase().replace(/^-(?![-/])/, '')
    return (
        !!lower &&
        (lower.includes('=') ||
            lower.startsWith('field:') ||
            (lower.includes(':') && !!findGrammarKey(lower.split(':')[0] || '')) ||
            [
                'field',
                'q',
                'order',
                'sort_by',
                'deletion',
                'archived',
                ...GRAMMAR_KEYS.flatMap((meta) => meta.aliases),
            ].some((key) => key.startsWith(lower)))
    )
}

function isSameId(id: string, wanted: TaskIdParts): boolean {
    const parsed = parseTaskId(id)
    return parsed?.number === wanted.number && parsed.project.toLowerCase() === wanted.project.toLowerCase()
}

/** The search box: filter grammar, suggestions with keyboard navigation, and task lookup. */
export function useFilterSearch(options: {
    props: { taskSuggestions?: (query: string, project?: string) => Promise<TaskSuggestion[]> }
    fields: FilterFields
    suggestionSource: ComputedRef<FilterValueSource>
    /** Emit the filters now, not with the next batch of changes. */
    emitNow: () => void
    onTaskSelected: (id: string) => void
}) {
    const { props, fields, suggestionSource, emitNow, onTaskSelected } = options
    const {
        query,
        project,
        searchDraft,
        searchPending,
        searchFocused,
        searchCaret,
        searchErrors,
        applyGrammarFilters,
    } = fields

    const searchInput = ref<HTMLInputElement | null>(null)
    const suggestionsOpen = ref(false)
    const activeSuggestion = ref(0)
    const suggestionNavigated = ref(false)
    const taskCandidates = ref<SearchSuggestion[]>([])
    let searchBlurTimer: number | undefined
    let exactRequest = 0

    function appendCustomFilter(expr: string) {
        const trimmed = expr.trim()
        if (!trimmed) return
        const token = trimmed.endsWith('=') ? serializeFilterToken(trimmed.slice(0, -1), '') : trimmed
        const current = searchDraft.value.trimEnd()
        if (!current.endsWith(token)) searchDraft.value = [current, token].filter(Boolean).join(' ')
        searchCaret.value = null
        searchErrors.value = []
        searchPending.value = true
        if (!trimmed.endsWith('=')) applySearchDraft()
        suggestionsOpen.value = true
        void nextTick(() => searchInput.value?.focus())
    }

    const grammarSuggestions = computed<SuggestionItem[]>(() => {
        const fragment = currentFragment()
        if (!fragment && !searchDraft.value.trim()) return []
        return suggestForFragment(fragment, suggestionSource.value)
    })

    const taskLookupText = computed(() => {
        if (!props.taskSuggestions || isCompletingGrammar(currentFragment())) return ''
        const parsed = parseFilterQuery(searchDraft.value)
        return parsed.errors?.length ? '' : (parsed.filters.q ?? parsed.text).trim()
    })

    watch(
        [taskLookupText, project, () => props.taskSuggestions, suggestionsOpen],
        async ([text, scope, source, open], _old, onCleanup) => {
            taskCandidates.value = []
            const lookup = { current: true }
            onCleanup(() => {
                lookup.current = false
            })
            if (!source || !text || !open) return
            try {
                const results = await source(text, scope || undefined)
                if (lookup.current)
                    taskCandidates.value = results.map((task) => ({
                        insert: task.id,
                        label: task.id,
                        hint: task.title,
                        taskId: task.id,
                    }))
            } catch {
                // Lookup is advisory; live search and exact-ID acceptance remain available.
            }
        },
    )

    const suggestions = computed<SearchSuggestion[]>(() =>
        taskLookupText.value ? [...taskCandidates.value, ...grammarSuggestions.value] : grammarSuggestions.value,
    )

    watch(suggestions, (next) => {
        if (activeSuggestion.value >= next.length) activeSuggestion.value = 0
    })

    function currentFragment(): string {
        return filterFragment(searchDraft.value.slice(0, searchCaret.value ?? searchDraft.value.length)).fragment
    }

    function updateSearchCaret() {
        searchCaret.value = searchInput.value?.selectionStart ?? null
    }

    function onSearchFocus() {
        searchFocused.value = true
        suggestionsOpen.value = true
    }

    function replaceFragment(replacement: string): void {
        const caret = searchCaret.value ?? searchDraft.value.length
        const { prefix } = filterFragment(searchDraft.value.slice(0, caret))
        let end = prefix.length
        let quote = ''
        for (; end < searchDraft.value.length; end++) {
            const char = itemAt(searchDraft.value, end)
            if (quote) {
                if (char === '\\' && ['\\', quote].includes(searchDraft.value[end + 1] || '')) end++
                else if (char === quote) quote = ''
            } else if (char === '"' || char === "'") quote = char
            else if (/\s/.test(char)) break
        }
        const tail = searchDraft.value.slice(end).trimStart()
        // Key prefixes are inserted without a trailing space so the
        // current fragment stays "key:" and value suggestions appear immediately.
        const completingKey = replacement.endsWith(':') || replacement.endsWith('=')
        const suffix = !replacement || (completingKey && !tail) ? '' : ' '
        searchDraft.value = `${prefix}${replacement}${suffix}${tail}`
        searchCaret.value = completingKey ? prefix.length + replacement.length : null
        if (completingKey) {
            const position = prefix.length + replacement.length
            void nextTick(() => searchInput.value?.setSelectionRange(position, position))
        }
    }

    function onSearchInput(event: Event) {
        suggestionsOpen.value = true
        activeSuggestion.value = 0
        suggestionNavigated.value = false
        const value = (event.target as HTMLInputElement | null)?.value ?? ''
        searchDraft.value = value
        updateSearchCaret()
        searchErrors.value = []
        const parsed = parseFilterQuery(value)
        const fragment = currentFragment()
        searchPending.value = !!(
            Object.keys(parsed.filters).length ||
            parsed.errors?.length ||
            isCompletingGrammar(fragment)
        )
        // Structured drafts are committed on Enter; normal text still searches live.
        if (!searchPending.value) query.value = parsed.text
    }

    function onSearchBlur() {
        searchFocused.value = false
        // Delay so mousedown-based picks register before the blur clears state.
        if (searchBlurTimer !== undefined) window.clearTimeout(searchBlurTimer)
        searchBlurTimer = window.setTimeout(() => {
            if (document.activeElement !== searchInput.value) suggestionsOpen.value = false
        }, 120)
    }

    function selectTask(id: string) {
        const parsed = parseFilterQuery(searchDraft.value)
        if (parsed.errors?.length) return
        applyGrammarFilters(parsed.filters, parsed.replaceKeys)
        query.value = id
        searchDraft.value = id
        searchCaret.value = null
        searchPending.value = false
        searchErrors.value = []
        suggestionsOpen.value = false
        activeSuggestion.value = 0
        // Root selection reads the parent's latest filters, including this draft.
        emitNow()
        onTaskSelected(id)
    }

    function pickSuggestion(item: SearchSuggestion) {
        if (item.taskId) {
            selectTask(item.taskId)
            searchInput.value?.focus()
            suggestionsOpen.value = false
            return
        }
        if (!item.insert.endsWith(':') && !item.insert.endsWith('=')) {
            replaceFragment(item.insert)
            applySearchDraft()
            suggestionsOpen.value = false
            activeSuggestion.value = 0
        } else {
            // Key prefix picked: keep the list open so the values for this key are
            // offered right away (the prefix is inserted without a trailing space).
            replaceFragment(item.insert)
            searchPending.value = true
            activeSuggestion.value = 0
            suggestionsOpen.value = true
        }
        searchInput.value?.focus()
    }

    function clearSearch() {
        query.value = ''
        searchDraft.value = ''
        searchCaret.value = null
        searchPending.value = false
        searchErrors.value = []
        suggestionsOpen.value = false
        activeSuggestion.value = 0
        if (searchBlurTimer !== undefined) window.clearTimeout(searchBlurTimer)
        searchBlurTimer = undefined
        void nextTick(() => searchInput.value?.focus())
    }

    /**
     * Text such as `utf-8` has the shape of an ID. It is one when its project is listed, or when the lookup finds
     * the ticket: a moved ticket keeps its old ID after its old project is gone.
     */
    async function openExactOrSearch(exact: TaskIdParts) {
        const typed = `${exact.project}-${exact.number}`
        const projects = suggestionSource.value.projects ?? []
        if (projects.some(({ prefix }) => prefix.toLowerCase() === exact.project.toLowerCase())) {
            selectTask(typed)
            return
        }
        const request = ++exactRequest
        const draft = searchDraft.value
        suggestionsOpen.value = false
        let found: string | undefined
        try {
            // Every project: the ticket may have moved to one outside the filter.
            const matches = (await props.taskSuggestions?.(taskLookupText.value)) ?? []
            found = matches.find((task) => [task.id, ...(task.moved_from ?? [])].some((id) => isSameId(id, exact)))?.id
        } catch {
            // Without the project list either, nothing rules the ID out.
            if (!projects.length) found = typed
        }
        if (request !== exactRequest || searchDraft.value !== draft) return
        if (found) selectTask(found)
        else applySearchDraft()
    }

    function onSearchKeydown(event: KeyboardEvent) {
        if (isComposingKey(event)) return
        if (suggestionsOpen.value && suggestions.value.length) {
            if (event.key === 'ArrowDown') {
                event.preventDefault()
                suggestionNavigated.value = true
                activeSuggestion.value = (activeSuggestion.value + 1) % suggestions.value.length
                return
            }
            if (event.key === 'ArrowUp') {
                event.preventDefault()
                suggestionNavigated.value = true
                activeSuggestion.value =
                    (activeSuggestion.value - 1 + suggestions.value.length) % suggestions.value.length
                return
            }
            if (event.key === 'Tab') {
                event.preventDefault()
                const highlighted = suggestions.value[activeSuggestion.value]
                if (highlighted) pickSuggestion(highlighted)
                return
            }
        }
        if (event.key === 'Enter') {
            event.preventDefault()
            const exact = taskLookupText.value && parseTaskId(taskLookupText.value)
            if (exact && !suggestionNavigated.value) {
                void openExactOrSearch(exact)
                return
            }
            const highlighted =
                suggestionsOpen.value && currentFragment().trim()
                    ? suggestions.value[activeSuggestion.value]
                    : undefined
            if (highlighted) {
                pickSuggestion(highlighted)
                return
            }
            applySearchDraft()
            suggestionsOpen.value = false
        } else if (event.key === 'Escape') {
            if (suggestionsOpen.value && suggestions.value.length) {
                suggestionsOpen.value = false
                event.preventDefault()
                event.stopPropagation()
            } else suggestionsOpen.value = false
        }
    }

    function applySearchDraft() {
        const parsed = parseFilterQuery(searchDraft.value)
        const errors = [...(parsed.errors ?? [])]
        if (parsed.filters.order && !['asc', 'desc'].includes(parsed.filters.order))
            errors.push('Sort direction must be asc or desc.')
        if (parsed.filters.deletion && !['active', 'deleted', 'all'].includes(parsed.filters.deletion))
            errors.push('Visibility must be active, deleted, or all.')
        if (parsed.filters.archived && !['no', 'yes', 'all'].includes(parsed.filters.archived))
            errors.push('Archived must be no, yes, or all.')
        searchErrors.value = errors
        if (errors.length) return
        applyGrammarFilters(parsed.filters, parsed.replaceKeys)
        query.value = parsed.filters.q ?? parsed.text
        searchDraft.value = query.value
        searchCaret.value = null
        searchPending.value = false
    }

    onUnmounted(() => {
        exactRequest += 1
        if (searchBlurTimer !== undefined) window.clearTimeout(searchBlurTimer)
    })

    return {
        searchInput,
        suggestionsOpen,
        activeSuggestion,
        suggestions,
        appendCustomFilter,
        updateSearchCaret,
        onSearchFocus,
        onSearchInput,
        onSearchBlur,
        onSearchKeydown,
        pickSuggestion,
        clearSearch,
    }
}
