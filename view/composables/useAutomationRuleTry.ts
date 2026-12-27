import { ref, watch } from 'vue'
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

    // Only the latest try counts; the answer of an abandoned one can arrive later.
    let tryRequest = 0
    function dropTry() {
        tryRequest += 1
        trying.value = false
        tryResult.value = null
        tryError.value = ''
    }

    /** Starts over for a newly loaded rule; the picked task stays. */
    function resetTry(event: AutomationEventKey | '') {
        tryEvent.value = event
        dropTry()
    }

    // The result belongs to one ticket, event and rule. Sync, so no answer slips in between a change and the drop.
    watch([() => previewQuery.value.trim(), tryEvent, () => JSON.stringify(options.rule())], dropTry, { flush: 'sync' })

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
        const ticket = previewQuery.value.trim()
        const event = tryEvent.value
        if (!event || !ticket) return
        dropTry()
        const request = tryRequest
        trying.value = true
        try {
            await loadPreviewTask()
            if (request !== tryRequest) return
            const result = await api.simulateAutomation({ ticket_id: ticket, event, rule: options.rule() })
            if (request === tryRequest) tryResult.value = result
        } catch (error) {
            if (request === tryRequest)
                tryError.value = (error as Error | undefined)?.message || 'Could not try the rule'
        } finally {
            if (request === tryRequest) trying.value = false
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
