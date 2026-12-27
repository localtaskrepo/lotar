import type { AutomationEventActionDraft } from './automationRules'

/** The rule dialog's datalist with known values for a field. */
export function valueListFor(field: string) {
    if (field === 'status') return 'automation-status-values'
    if (field === 'priority') return 'automation-priority-values'
    if (field === 'type') return 'automation-type-values'
    if (field === 'tags' || field === 'labels') return 'automation-tag-values'
    return undefined
}

/** Assignee and reporter values pick from people and agents; lists and patterns stay typed. */
export function usesPersonPicker(field: string, operator?: string) {
    if (field !== 'assignee' && field !== 'reporter') return false
    return operator !== 'in' && operator !== 'matches'
}

export function actionHasContent(action: AutomationEventActionDraft) {
    return Boolean(
        action.setFields.some((row) => row.value.trim() || row.clears) ||
        action.addFields.some((row) => row.value.trim()) ||
        action.removeFields.some((row) => row.value.trim()) ||
        action.comment.trim() ||
        (action.runMode === 'shell' && action.runShell.trim()) ||
        (action.runMode === 'command' && action.runCommand.trim()) ||
        action.agentModel.trim() ||
        action.agentEffort.trim() ||
        action.agentPrompt.trim() ||
        action.archive,
    )
}
