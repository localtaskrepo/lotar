import { ref } from 'vue'
import { api } from '../api/client'
import type { AutomationSimulateResponse, TaskDTO } from '../api/types'
import type { AutomationEventKey, AutomationRecord } from '../utils/automationRules'

/**
 * The rule dialog's "Try it" state: the picked task (which placeholder previews use too, and which stays picked
 * when the dialog closes) and the dry run of the rule on it.
 */
export function useAutomationRuleTry(options: { project: () => string; rule: () => AutomationRecord }) {
    const previewQuery = ref('')
    const previewSuggestions = ref<Array<{ id: string; title: string }>>([])
    const previewTask = ref<TaskDTO | null>(null)
    const tryEvent = ref<AutomationEventKey | ''>('')
    const trying = ref(false)
    const tryError = ref('')
    const tryResult = ref<AutomationSimulateResponse | null>(null)

    /** Starts over for a newly loaded rule; the picked task stays. */
    function resetTry(event: AutomationEventKey | '') {
        tryEvent.value = event
        tryResult.value = null
        tryError.value = ''
    }

    let searchTimer: ReturnType<typeof setTimeout> | null = null
    // Only the answer for the current text counts; an earlier one can arrive later.
    let searchRequest = 0
    let taskRequest = 0
    function searchPreviewTasks() {
        if (searchTimer) clearTimeout(searchTimer)
        searchRequest += 1
        const query = previewQuery.value.trim()
        if (!query) {
            previewSuggestions.value = []
            return
        }
        searchTimer = setTimeout(() => void loadSuggestions(query), 200)
    }

    async function loadSuggestions(query: string) {
        const request = searchRequest
        let found: typeof previewSuggestions.value = []
        try {
            found = await api.suggestTasks(query, options.project() || undefined, 8)
        } catch {
            // Suggestions are optional: a full ID works without them.
        }
        if (request === searchRequest) previewSuggestions.value = found
    }

    async function loadPreviewTask() {
        const request = ++taskRequest
        const id = previewQuery.value.trim()
        let task: TaskDTO | null = null
        try {
            if (id) task = await api.getTask(id)
        } catch {
            // No such task: previews go without one.
        }
        if (request === taskRequest) previewTask.value = task
    }

    async function tryRule() {
        if (!tryEvent.value || !previewQuery.value.trim()) return
        trying.value = true
        tryError.value = ''
        tryResult.value = null
        try {
            await loadPreviewTask()
            tryResult.value = await api.simulateAutomation({
                ticket_id: previewQuery.value.trim(),
                event: tryEvent.value,
                rule: options.rule(),
            })
        } catch (error) {
            tryError.value = (error as Error | undefined)?.message || 'Could not try the rule'
        } finally {
            trying.value = false
        }
    }

    return {
        previewQuery,
        previewSuggestions,
        previewTask,
        tryEvent,
        trying,
        tryError,
        tryResult,
        resetTry,
        searchPreviewTasks,
        loadPreviewTask,
        tryRule,
    }
}

export type AutomationRuleTryState = ReturnType<typeof useAutomationRuleTry>
