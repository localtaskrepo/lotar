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
    function searchPreviewTasks() {
        if (searchTimer) clearTimeout(searchTimer)
        const query = previewQuery.value.trim()
        if (!query) return
        searchTimer = setTimeout(() => void loadSuggestions(query), 200)
    }

    async function loadSuggestions(query: string) {
        try {
            previewSuggestions.value = await api.suggestTasks(query, options.project() || undefined, 8)
        } catch {
            previewSuggestions.value = []
        }
    }

    async function loadPreviewTask() {
        const id = previewQuery.value.trim()
        if (!id) {
            previewTask.value = null
            return
        }
        try {
            previewTask.value = await api.getTask(id)
        } catch {
            previewTask.value = null
        }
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
