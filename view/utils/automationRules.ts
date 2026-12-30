import { errorText } from './errors'
import { parse as parseYaml, stringify as stringifyYaml } from 'yaml'
import { listFromCsv } from '../composables/useFilterBuilder'
import { displayText } from './text'

/** A plain YAML mapping from an automation document. Values are untrusted
 * user YAML, so they stay `unknown` until narrowed. */
export type AutomationRecord = Record<string, unknown>

function isRecord(value: unknown): value is AutomationRecord {
    return !!value && typeof value === 'object' && !Array.isArray(value)
}

function asRecord(value: unknown): AutomationRecord {
    return isRecord(value) ? value : {}
}

export type AutomationEventKey =
    | 'start'
    | 'created'
    | 'updated'
    | 'assigned'
    | 'commented'
    | 'sprint_changed'
    | 'release_changed'
    | 'job_start'
    | 'complete'
    | 'error'
    | 'cancel'
    | 'pause'
    | 'manual'
    | 'unblocked'
    | 'archived'
    | 'unarchived'
    | 'deleted'
    | 'restored'
    | 'moved'
    | 'sprint_started'
    | 'sprint_closed'
    | 'released'
    | 'plan_drift'
    | 'queue_stall'
    | 'queue_moving'
    | 'agent_anomaly'

export type AutomationConditionOperator =
    | 'equals'
    | 'in'
    | 'contains'
    | 'any'
    | 'all'
    | 'none'
    | 'starts_with'
    | 'exists'
    | 'matches'
    | 'before'
    | 'within'
    | 'older_than'
    /** One of the field's versions meets a range such as `>=0.13 <0.14` (DEV-373). */
    | 'version'

export interface AutomationConditionDraft {
    id: string
    scope: 'field' | 'custom_field'
    field: string
    customFieldKey: string
    operator: AutomationConditionOperator
    value: string
}

export interface AutomationChangeDraft {
    id: string
    scope: 'field' | 'custom_field'
    /** The field as the rule writes it, an alias such as `labels` included. */
    field: string
    customFieldKey: string
    from: string
    to: string
    /** `from` and `to` as the rule has them: a side whose text stays the same is written back unchanged. */
    loaded?: { from?: unknown; to?: unknown }
}

export interface AutomationSetFieldDraft {
    id: string
    scope: 'field' | 'custom_field'
    field: string
    customFieldKey: string
    value: string
    /** The rule clears this field, so an empty value is kept on save (DEV-2047). */
    clears?: boolean
}

export interface AutomationListFieldDraft {
    id: string
    field: 'tags' | 'labels' | 'sprint' | 'release' | 'depends_on' | 'blocks' | 'related'
    value: string
}

export interface AutomationRunEnvDraft {
    id: string
    key: string
    value: string
}

export interface AutomationEventActionDraft {
    event: AutomationEventKey
    enabled: boolean
    comment: string
    setFields: AutomationSetFieldDraft[]
    addFields: AutomationListFieldDraft[]
    removeFields: AutomationListFieldDraft[]
    runMode: 'none' | 'shell' | 'command'
    runShell: string
    runCommand: string
    runArgs: string
    runCwd: string
    runWait: boolean
    runIgnoreFailure: boolean
    runEnv: AutomationRunEnvDraft[]
    /** Settings for the agent job this action's assignment starts. */
    agentModel: string
    agentEffort: string
    agentPrompt: string
    /** `archive: true|false` (DEV-4); empty leaves the archive alone. */
    archive: '' | 'archive' | 'unarchive'
}

export interface AutomationRuleDraft {
    name: string
    /** `false` writes `enabled: false`: the rule stays but never runs (DEV-241). */
    enabled: boolean
    cooldown: string
    matchMode: 'all' | 'any'
    conditions: AutomationConditionDraft[]
    changeConditions: AutomationChangeDraft[]
    eventActions: AutomationEventActionDraft[]
}

export interface AutomationParsedDocument {
    rules: AutomationRecord[]
    maxIterations: string
    /** `shared:` beside `rules:` (DEV-1305), kept as written so a save doesn't drop it. */
    shared?: unknown
    parseError: string | null
}

export interface AutomationEditableRuleState {
    editable: boolean
    draft: AutomationRuleDraft
    unsupportedReasons: string[]
}

type NamedOption<T extends string> = {
    value: T
    label: string
}

let rowCounter = 0

const EVENT_LABELS: Record<AutomationEventKey, string> = {
    start: 'Match',
    created: 'Task created',
    updated: 'Task updated',
    assigned: 'Assigned',
    commented: 'Comment added',
    sprint_changed: 'Sprint changed',
    release_changed: 'Releases changed',
    job_start: 'Job started',
    complete: 'Job completed',
    error: 'Job failed',
    cancel: 'Job cancelled',
    pause: 'Job paused',
    manual: 'Run manually or from cron',
    unblocked: 'Prerequisites done',
    archived: 'Task archived',
    unarchived: 'Task unarchived',
    deleted: 'Task deleted',
    restored: 'Task restored',
    moved: 'Task moved',
    sprint_started: 'Sprint started',
    sprint_closed: 'Sprint closed',
    released: 'Release shipped',
    plan_drift: 'Budget plan drifts',
    queue_stall: 'Queue stalled',
    queue_moving: 'Queue moving again',
    agent_anomaly: 'Agent work runs away',
}

/** Every hook name a rule may use, aliases included, to its event. */
export const EVENT_ALIAS_TO_KEY: Record<string, AutomationEventKey> = {
    start: 'start',
    match: 'start',
    created: 'created',
    updated: 'updated',
    assigned: 'assigned',
    commented: 'commented',
    sprint_changed: 'sprint_changed',
    release_changed: 'release_changed',
    job_start: 'job_start',
    job_started: 'job_start',
    complete: 'complete',
    success: 'complete',
    job_success: 'complete',
    job_completed: 'complete',
    error: 'error',
    failure: 'error',
    job_failure: 'error',
    job_failed: 'error',
    cancel: 'cancel',
    job_cancel: 'cancel',
    job_cancelled: 'cancel',
    pause: 'pause',
    job_pause: 'pause',
    job_paused: 'pause',
    manual: 'manual',
    unblocked: 'unblocked',
    archived: 'archived',
    unarchived: 'unarchived',
    deleted: 'deleted',
    restored: 'restored',
    moved: 'moved',
    sprint_started: 'sprint_started',
    sprint_closed: 'sprint_closed',
    released: 'released',
    plan_drift: 'plan_drift',
    queue_stall: 'queue_stall',
    queue_moving: 'queue_moving',
    agent_anomaly: 'agent_anomaly',
}

const YAML_EVENT_KEYS: Record<AutomationEventKey, string> = {
    start: 'start',
    created: 'created',
    updated: 'updated',
    assigned: 'assigned',
    commented: 'commented',
    sprint_changed: 'sprint_changed',
    release_changed: 'release_changed',
    // Write the canonical job hook names; the old aliases are still read.
    job_start: 'job_started',
    complete: 'job_completed',
    error: 'job_failed',
    cancel: 'job_cancelled',
    pause: 'job_paused',
    manual: 'manual',
    unblocked: 'unblocked',
    archived: 'archived',
    unarchived: 'unarchived',
    deleted: 'deleted',
    restored: 'restored',
    moved: 'moved',
    sprint_started: 'sprint_started',
    sprint_closed: 'sprint_closed',
    released: 'released',
    plan_drift: 'plan_drift',
    queue_stall: 'queue_stall',
    queue_moving: 'queue_moving',
    agent_anomaly: 'agent_anomaly',
}

const CONDITION_OPERATORS: AutomationConditionOperator[] = [
    'equals',
    'in',
    'contains',
    'any',
    'all',
    'none',
    'starts_with',
    'exists',
    'matches',
    'before',
    'within',
    'older_than',
    'version',
]

/** The built-in fields `changes` can match; any other name is a custom field. */
const CHANGE_FIELDS = new Set([
    'status',
    'priority',
    'type',
    'assignee',
    'reporter',
    'tags',
    'title',
    'description',
    'due_date',
    'effort',
])

/** The built-in field a `changes` key names, in any letter case or by its alias; `null` for a custom field. */
export function changeFieldName(key: string): string | null {
    const lower = key.trim().toLowerCase()
    const name = lower === 'labels' ? 'tags' : lower === 'task_type' ? 'type' : lower
    return CHANGE_FIELDS.has(name) ? name : null
}

const SUPPORTED_RULE_KEYS = new Set(['name', 'enabled', 'cooldown', 'when', 'triggers', 'on'])
const SUPPORTED_ACTION_KEYS = new Set(['set', 'add', 'remove', 'run', 'comment', 'agent', 'archive'])
const SUPPORTED_WHEN_KEYS = new Set(['all', 'any', 'changes', 'custom_fields'])
const SUPPORTED_SET_FIELDS = new Set([
    'status',
    'assignee',
    'reporter',
    'priority',
    'type',
    'due_date',
    'effort',
    'title',
    'description',
    'tags',
    'labels',
    'custom_fields',
])
/** Fields a rule clears with an empty value; a task can't be without the others. */
export const CLEARABLE_SET_FIELDS = new Set([
    'assignee',
    'reporter',
    'due_date',
    'effort',
    'description',
    'tags',
    'label',
    'labels',
])
const SUPPORTED_LIST_FIELDS = new Set(['tags', 'labels', 'sprint', 'release', 'depends_on', 'blocks', 'related'])

export const automationEventOptions: NamedOption<AutomationEventKey>[] = (
    Object.keys(EVENT_LABELS) as AutomationEventKey[]
).map((value) => ({ value, label: EVENT_LABELS[value] }))

export function parseAutomationYamlDocument(yaml: string): AutomationParsedDocument {
    if (!yaml.trim()) {
        return { rules: [], maxIterations: '', parseError: null }
    }

    try {
        const parsed: unknown = parseYaml(yaml)
        if (Array.isArray(parsed)) {
            return { rules: sanitizeRuleList(parsed), maxIterations: '', parseError: null }
        }

        const automation: unknown =
            parsed && typeof parsed === 'object' && 'automation' in parsed
                ? (parsed as AutomationRecord).automation
                : parsed

        if (Array.isArray(automation)) {
            return { rules: sanitizeRuleList(automation), maxIterations: '', parseError: null }
        }

        const automationRecord = asRecord(automation)
        const rules = Array.isArray(automationRecord.rules) ? sanitizeRuleList(automationRecord.rules) : []

        const maxIterations = automationRecord.max_iterations
        return {
            rules,
            maxIterations: maxIterations == null ? '' : displayText(maxIterations),
            ...(automationRecord.shared === undefined ? {} : { shared: automationRecord.shared }),
            parseError: null,
        }
    } catch (error) {
        return {
            rules: [],
            maxIterations: '',
            parseError: errorText(error),
        }
    }
}

export function buildAutomationYamlDocument(rules: AutomationRecord[], maxIterations = '', shared?: unknown): string {
    const trimmedMaxIterations = maxIterations.trim()
    if (!rules.length && !trimmedMaxIterations && shared === undefined) {
        return ''
    }

    const automation: AutomationRecord = shared === undefined ? { rules } : { shared, rules }
    if (trimmedMaxIterations) {
        const numeric = Number(trimmedMaxIterations)
        automation.max_iterations =
            Number.isFinite(numeric) && `${numeric}` === trimmedMaxIterations ? numeric : trimmedMaxIterations
    }

    return stringifyYaml({ automation })
}

export function getEditableRuleState(rule: AutomationRecord): AutomationEditableRuleState {
    const unsupportedReasons = collectUnsupportedRuleReasons(rule)
    return {
        editable: unsupportedReasons.length === 0,
        draft: createRuleDraftFromRule(rule),
        unsupportedReasons,
    }
}

export function createEmptyRuleDraft(): AutomationRuleDraft {
    return {
        name: '',
        enabled: true,
        cooldown: '',
        matchMode: 'all',
        conditions: [createConditionDraft()],
        changeConditions: [],
        eventActions: automationEventOptions.map((option) => createEventActionDraft(option.value)),
    }
}

export function buildAutomationRuleFromDraft(draft: AutomationRuleDraft): AutomationRecord {
    const rule: AutomationRecord = {}
    if (draft.name.trim()) {
        rule.name = draft.name.trim()
    }
    if (!draft.enabled) {
        rule.enabled = false
    }
    if (draft.cooldown.trim()) {
        rule.cooldown = draft.cooldown.trim()
    }

    const when = buildWhenFromDraft(draft)
    if (Object.keys(when).length) {
        rule.when = when
    }

    const on: AutomationRecord = {}
    draft.eventActions.forEach((actionDraft) => {
        if (!actionDraft.enabled) return
        const action = buildActionFromDraft(actionDraft)
        if (Object.keys(action).length === 0) return
        on[YAML_EVENT_KEYS[actionDraft.event]] = action
    })
    rule.on = on

    return rule
}

function sanitizeRuleList(value: unknown[]): AutomationRecord[] {
    return value
        .filter((entry) => entry && typeof entry === 'object' && !Array.isArray(entry))
        .map((entry) => compactAutomationRecord(cloneRecord(entry as AutomationRecord)))
        .filter((entry) => Object.keys(entry).length > 0)
}

function formatValue(value: unknown): string {
    if (Array.isArray(value)) return value.join(', ')
    if (value && typeof value === 'object') return JSON.stringify(value)
    return value == null ? '' : displayText(value)
}

function collectUnsupportedRuleReasons(rule: AutomationRecord): string[] {
    const reasons: string[] = []

    for (const key of Object.keys(rule)) {
        if (!SUPPORTED_RULE_KEYS.has(key)) {
            reasons.push(`Unsupported rule key: ${key}`)
        }
    }

    reasons.push(...collectUnsupportedWhenReasons(rule.when))

    const on = rule.on
    if (!on || typeof on !== 'object' || Array.isArray(on)) {
        reasons.push('Rule must contain an on: block.')
    } else {
        for (const [rawKey, action] of Object.entries(on)) {
            const eventKey = normalizeEventKey(rawKey)
            if (!eventKey) {
                reasons.push(`Unsupported event hook: ${rawKey}`)
                continue
            }
            reasons.push(...collectUnsupportedActionReasons(action, eventKey))
        }
    }

    return reasons
}

function collectUnsupportedWhenReasons(when: unknown, depth = 0): string[] {
    if (!when) return []
    if (typeof when !== 'object' || Array.isArray(when)) {
        return ['when must be an object.']
    }

    const reasons: string[] = []
    const record = when as AutomationRecord

    if ('not' in record) {
        reasons.push('NOT conditions are currently YAML-only.')
    }
    if ('current' in record) {
        reasons.push('Current-value conditions are currently YAML-only.')
    }
    if ('comment' in record) {
        reasons.push('Comment author conditions are currently YAML-only.')
    }
    if ('job' in record) {
        reasons.push('Job conditions are currently YAML-only.')
    }

    for (const key of Object.keys(record)) {
        if (SUPPORTED_WHEN_KEYS.has(key)) continue
        if (key !== 'not' && key !== 'current' && key !== 'comment' && key !== 'job') {
            reasons.push(...collectUnsupportedFieldConditionReasons(record[key], `Condition for ${key}`))
        }
    }

    if (record.custom_fields && typeof record.custom_fields === 'object') {
        for (const [key, value] of Object.entries(record.custom_fields)) {
            reasons.push(...collectUnsupportedFieldConditionReasons(value, `Custom field condition for ${key}`))
        }
    }

    if (record.changes && typeof record.changes === 'object') {
        for (const [key, value] of Object.entries(record.changes)) {
            if (!value || typeof value !== 'object' || Array.isArray(value)) {
                reasons.push(`Change condition for ${key} is invalid.`)
                continue
            }
            const changeRecord = value as AutomationRecord
            if (changeRecord.from == null && changeRecord.to == null) {
                reasons.push(`Change condition for ${key} without from and to is currently YAML-only.`)
            }
            for (const side of ['from', 'to'] as const) {
                const condition = changeRecord[side]
                if (condition == null) continue
                if (isRecord(condition)) {
                    reasons.push(`Operators in the change condition for ${key}.${side} are currently YAML-only.`)
                } else {
                    reasons.push(
                        ...collectUnsupportedFieldConditionReasons(condition, `Change condition for ${key}.${side}`),
                    )
                }
            }
        }
    }

    reasons.push(...collectCommaConditionReasons(record))

    for (const combinator of ['all', 'any'] as const) {
        if (!(combinator in record)) continue
        const entries = record[combinator]
        if (!Array.isArray(entries)) {
            reasons.push(`${combinator} must be a list.`)
            continue
        }
        if (depth > 0) {
            reasons.push(`Nested ${combinator.toUpperCase()} groups are currently YAML-only.`)
            continue
        }
        if (combinator === 'any' && !entries.length) {
            reasons.push('An empty ANY group is currently YAML-only.')
        }
        entries.forEach((entry) => {
            reasons.push(...collectUnsupportedWhenReasons(entry, depth + 1))
        })
    }

    // The editor joins one flat list with a single and/or. An `any` with one entry is an `and`.
    if (depth === 0 && Array.isArray(record.any) && record.any.length > 1) {
        if (record.any.some((entry) => countConditions(entry) !== 1)) {
            reasons.push('ANY entries with several conditions are currently YAML-only.')
        }
        if (countConditions(record) > 0 || (Array.isArray(record.all) && record.all.length > 0)) {
            reasons.push('ANY groups beside other conditions are currently YAML-only.')
        }
    }

    return reasons
}

/** Conditions the editor would split at a comma: it shows a list as text with commas between the entries. */
function collectCommaConditionReasons(when: AutomationRecord): string[] {
    const labels: string[] = []
    const checkLists = (fields: AutomationRecord, label: string) => {
        for (const [key, value] of Object.entries(fields)) {
            const lists = isRecord(value) ? Object.values(value) : [value]
            if (lists.some(hasCommaEntry)) labels.push(`${label} for ${key}`)
        }
    }
    checkLists(Object.fromEntries(Object.entries(when).filter(([key]) => !SUPPORTED_WHEN_KEYS.has(key))), 'Condition')
    checkLists(asRecord(when.custom_fields), 'Custom field condition')
    for (const [key, change] of Object.entries(asRecord(when.changes))) {
        for (const side of ['from', 'to'] as const) {
            // A change row has no operator: a comma in it always makes a list.
            const value = asRecord(change)[side]
            if (hasCommaEntry([value].flat())) labels.push(`Change condition for ${key}.${side}`)
        }
    }
    return labels.map(commaReason)
}

function hasCommaEntry(value: unknown): boolean {
    return Array.isArray(value) && value.some((entry) => typeof entry === 'string' && entry.includes(','))
}

function commaReason(label: string): string {
    return `${label} has a comma inside a value, which is currently YAML-only.`
}

function collectUnsupportedActionReasons(action: unknown, event: AutomationEventKey): string[] {
    if (!action || typeof action !== 'object' || Array.isArray(action)) {
        return [`${EVENT_LABELS[event]} action is invalid.`]
    }

    const record = action as AutomationRecord
    const reasons: string[] = []
    for (const key of Object.keys(record)) {
        if (!SUPPORTED_ACTION_KEYS.has(key)) {
            reasons.push(`${EVENT_LABELS[event]} uses unsupported action key: ${key}`)
        }
    }

    if (record.set && typeof record.set === 'object' && !Array.isArray(record.set)) {
        for (const [key, value] of Object.entries(record.set)) {
            if (!SUPPORTED_SET_FIELDS.has(key)) {
                reasons.push(`${EVENT_LABELS[event]} set.${key} is not editable in the builder.`)
                continue
            }
            if ((key === 'tags' || key === 'labels') && hasCommaEntry([value].flat())) {
                reasons.push(commaReason(`${EVENT_LABELS[event]} set.${key}`))
            }
            if (key === 'custom_fields') {
                if (!value || typeof value !== 'object' || Array.isArray(value)) {
                    reasons.push(`${EVENT_LABELS[event]} custom_fields must be a map.`)
                    continue
                }
                for (const [customKey, customValue] of Object.entries(value as Record<string, unknown>)) {
                    if (!isScalarYamlValue(customValue)) {
                        reasons.push(`${EVENT_LABELS[event]} custom_fields.${customKey} must be a scalar value.`)
                    }
                }
            }
        }
    }

    for (const key of ['add', 'remove'] as const) {
        const section = record[key]
        if (!section) continue
        if (typeof section !== 'object' || Array.isArray(section)) {
            reasons.push(`${EVENT_LABELS[event]} ${key} action must be a map.`)
            continue
        }
        for (const [field, value] of Object.entries(section)) {
            if (!SUPPORTED_LIST_FIELDS.has(field)) {
                reasons.push(`${EVENT_LABELS[event]} ${key}.${field} is not editable in the builder.`)
                continue
            }
            if (!isScalarOrListValue(value)) {
                reasons.push(`${EVENT_LABELS[event]} ${key}.${field} must be a scalar or list.`)
            } else if (field !== 'sprint' && field !== 'release' && hasCommaEntry([value].flat())) {
                reasons.push(commaReason(`${EVENT_LABELS[event]} ${key}.${field}`))
            }
        }
    }

    if (record.agent !== undefined) {
        if (!isRecord(record.agent)) {
            reasons.push(`${EVENT_LABELS[event]} agent settings must be a map.`)
        } else {
            for (const [key, value] of Object.entries(record.agent)) {
                if (!['model', 'effort', 'prompt'].includes(key)) {
                    reasons.push(`${EVENT_LABELS[event]} agent.${key} is not editable in the builder.`)
                } else if (typeof value !== 'string') {
                    reasons.push(`${EVENT_LABELS[event]} agent.${key} must be text.`)
                }
            }
        }
    }

    if (record.comment !== undefined && typeof record.comment !== 'string') {
        const kind =
            isRecord(record.comment) && record.comment.question !== undefined ? 'with a question' : 'written as a map'
        reasons.push(`${EVENT_LABELS[event]}: comments ${kind} are currently YAML-only.`)
    }

    if (record.run) {
        if (typeof record.run === 'string') {
            return reasons
        }
        if (!isRecord(record.run)) {
            reasons.push(`${EVENT_LABELS[event]} run action must be a string or command map.`)
            return reasons
        }
        for (const key of Object.keys(record.run)) {
            if (!['command', 'args', 'env', 'cwd', 'ignore_failure', 'wait'].includes(key)) {
                reasons.push(`${EVENT_LABELS[event]} run.${key} is not editable in the builder.`)
            }
        }
        if (hasCommaEntry(record.run.args)) {
            reasons.push(commaReason(`${EVENT_LABELS[event]} run.args`))
        }
        if (isRecord(record.run.env)) {
            for (const value of Object.values(record.run.env)) {
                if (typeof value !== 'string') {
                    reasons.push(`${EVENT_LABELS[event]} run.env values must be strings.`)
                    break
                }
            }
        }
    }

    return reasons
}

function collectUnsupportedFieldConditionReasons(value: unknown, label: string): string[] {
    if (!isSupportedFieldCondition(value)) return [`${label} uses an unsupported shape.`]
    // An editor row without a value is one not filled in yet, which a save leaves out.
    const values = isRecord(value) ? Object.values(value) : [value]
    return values.some(hasEmptyConditionValue) ? [`${label} has an empty value, which is currently YAML-only.`] : []
}

function hasEmptyConditionValue(value: unknown): boolean {
    if (Array.isArray(value)) return !value.length || value.some(hasEmptyConditionValue)
    return typeof value === 'string' && !value.trim()
}

function isSupportedFieldCondition(value: unknown): boolean {
    if (typeof value === 'string') return true
    if (Array.isArray(value)) return value.every((entry) => typeof entry === 'string')
    if (!value || typeof value !== 'object') return false
    const record = value as Record<string, unknown>
    const active = CONDITION_OPERATORS.filter((operator) => operator in record)
    if (active.length !== 1) return false
    const operator = active[0]
    if (operator === undefined) return false
    const currentValue = record[operator]
    if (operator === 'exists') {
        return typeof currentValue === 'boolean'
    }
    return isScalarOrListValue(currentValue)
}

function isScalarOrListValue(value: unknown): boolean {
    return typeof value === 'string' || (Array.isArray(value) && value.every((entry) => typeof entry === 'string'))
}

function isScalarYamlValue(value: unknown): boolean {
    return ['string', 'number', 'boolean'].includes(typeof value) || value == null
}

function createRuleDraftFromRule(rule: AutomationRecord): AutomationRuleDraft {
    const when = extractWhen(rule.when)
    const on = rule.on && typeof rule.on === 'object' && !Array.isArray(rule.on) ? (rule.on as AutomationRecord) : {}

    return {
        name: typeof rule.name === 'string' ? rule.name : '',
        enabled: rule.enabled !== false,
        cooldown: typeof rule.cooldown === 'string' ? rule.cooldown : '',
        matchMode: when.matchMode,
        conditions: when.conditions,
        changeConditions: when.changeConditions,
        eventActions: automationEventOptions.map((option) => {
            const action = resolveActionForEvent(on, option.value)
            return extractEventActionDraft(option.value, action)
        }),
    }
}

function extractWhen(value: unknown): Pick<AutomationRuleDraft, 'matchMode' | 'conditions' | 'changeConditions'> {
    const conditions: AutomationConditionDraft[] = []
    const changeConditions: AutomationChangeDraft[] = []

    if (!isRecord(value)) {
        return { matchMode: 'all', conditions, changeConditions }
    }

    const all: unknown[] = Array.isArray(value.all) ? value.all : []
    const any: unknown[] = Array.isArray(value.any) ? value.any : []
    for (const entry of [value, ...all, ...any]) {
        extractLeafConditions(entry, conditions, changeConditions)
    }

    // The only entry of an `any` is an `and` when it, or what is beside it, has more conditions.
    const isAny = any.length > 1 || (any.length === 1 && conditions.length + changeConditions.length <= 1)
    return { matchMode: isAny ? 'any' : 'all', conditions, changeConditions }
}

/** How many editor rows a condition group gives, without those in its `all` and `any`. */
function countConditions(value: unknown): number {
    const conditions: AutomationConditionDraft[] = []
    const changeConditions: AutomationChangeDraft[] = []
    extractLeafConditions(value, conditions, changeConditions)
    return conditions.length + changeConditions.length
}

function extractLeafConditions(
    value: unknown,
    conditions: AutomationConditionDraft[],
    changeConditions: AutomationChangeDraft[],
) {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return
    const record = value as AutomationRecord

    if (record.custom_fields && typeof record.custom_fields === 'object') {
        for (const [key, fieldCondition] of Object.entries(record.custom_fields)) {
            conditions.push(conditionToDraft(fieldCondition, key, 'custom_field'))
        }
    }

    if (record.changes && typeof record.changes === 'object') {
        for (const [field, change] of Object.entries(record.changes)) {
            if (!change || typeof change !== 'object' || Array.isArray(change)) continue
            const changeRecord = change as Record<string, unknown>
            const custom = changeFieldName(field) === null
            changeConditions.push({
                id: nextRowId('change'),
                scope: custom ? 'custom_field' : 'field',
                field: custom ? 'custom_field' : field,
                customFieldKey: custom ? field : '',
                from: stringifyConditionValue(changeRecord.from),
                to: stringifyConditionValue(changeRecord.to),
                loaded: { from: changeRecord.from, to: changeRecord.to },
            })
        }
    }

    for (const [field, fieldCondition] of Object.entries(record)) {
        if (SUPPORTED_WHEN_KEYS.has(field) || field === 'not' || field === 'current') continue
        conditions.push(conditionToDraft(fieldCondition, field, 'field'))
    }
}

function conditionToDraft(value: unknown, field: string, scope: 'field' | 'custom_field'): AutomationConditionDraft {
    if (typeof value === 'string') {
        return {
            id: nextRowId('condition'),
            scope,
            field: scope === 'field' ? field : 'custom_field',
            customFieldKey: scope === 'custom_field' ? field : '',
            operator: 'equals',
            value,
        }
    }

    if (Array.isArray(value)) {
        return {
            id: nextRowId('condition'),
            scope,
            field: scope === 'field' ? field : 'custom_field',
            customFieldKey: scope === 'custom_field' ? field : '',
            operator: 'any',
            value: value.join(', '),
        }
    }

    const record = value && typeof value === 'object' ? (value as AutomationRecord) : {}
    const operator = CONDITION_OPERATORS.find((candidate) => candidate in record) ?? 'equals'
    return {
        id: nextRowId('condition'),
        scope,
        field: scope === 'field' ? field : 'custom_field',
        customFieldKey: scope === 'custom_field' ? field : '',
        operator,
        value: stringifyConditionValue(record[operator]),
    }
}

function stringifyConditionValue(value: unknown): string {
    if (value == null) return ''
    if (Array.isArray(value)) return value.join(', ')
    if (typeof value === 'boolean') return value ? 'true' : 'false'
    return displayText(value)
}

function extractEventActionDraft(event: AutomationEventKey, action: unknown): AutomationEventActionDraft {
    if (!action || typeof action !== 'object' || Array.isArray(action)) {
        return createEventActionDraft(event)
    }

    const record = action as AutomationRecord
    const setFields: AutomationSetFieldDraft[] = []
    const addFields: AutomationListFieldDraft[] = []
    const removeFields: AutomationListFieldDraft[] = []

    if (record.set && typeof record.set === 'object' && !Array.isArray(record.set)) {
        for (const [key, value] of Object.entries(record.set)) {
            if (key === 'custom_fields' && value && typeof value === 'object' && !Array.isArray(value)) {
                for (const [customKey, customValue] of Object.entries(value as Record<string, unknown>)) {
                    setFields.push({
                        id: nextRowId('set'),
                        scope: 'custom_field',
                        field: 'custom_field',
                        customFieldKey: customKey,
                        value: customValue == null ? '' : displayText(customValue),
                        clears: isEmptySetValue(customValue),
                    })
                }
                continue
            }

            setFields.push({
                id: nextRowId('set'),
                scope: 'field',
                field: key === 'type' ? 'type' : key,
                customFieldKey: '',
                value: formatValue(value),
                clears: CLEARABLE_SET_FIELDS.has(key) && isEmptySetValue(value),
            })
        }
    }

    for (const [target, destination] of [
        [record.add, addFields],
        [record.remove, removeFields],
    ] as const) {
        if (!target || typeof target !== 'object' || Array.isArray(target)) continue
        for (const [key, value] of Object.entries(target)) {
            destination.push({
                id: nextRowId('list'),
                field: normalizeListField(key),
                value: formatValue(value),
            })
        }
    }

    const draft = createEventActionDraft(event)
    draft.enabled = hasActionContent(record)
    draft.comment = typeof record.comment === 'string' ? record.comment : ''
    draft.setFields = setFields
    draft.addFields = addFields
    draft.removeFields = removeFields

    if (typeof record.run === 'string') {
        draft.runMode = 'shell'
        draft.runShell = record.run
    } else if (isRecord(record.run)) {
        draft.runMode = 'command'
        draft.runCommand = typeof record.run.command === 'string' ? record.run.command : ''
        draft.runArgs = Array.isArray(record.run.args) ? record.run.args.join(', ') : ''
        draft.runCwd = typeof record.run.cwd === 'string' ? record.run.cwd : ''
        draft.runWait = record.run.wait !== false
        draft.runIgnoreFailure = Boolean(record.run.ignore_failure)
        draft.runEnv = Object.entries(asRecord(record.run.env)).map(([key, value]) => ({
            id: nextRowId('env'),
            key,
            value: typeof value === 'string' ? value : '',
        }))
    }

    if (isRecord(record.agent)) {
        draft.agentModel = typeof record.agent.model === 'string' ? record.agent.model : ''
        draft.agentEffort = typeof record.agent.effort === 'string' ? record.agent.effort : ''
        draft.agentPrompt = typeof record.agent.prompt === 'string' ? record.agent.prompt : ''
    }

    if (typeof record.archive === 'boolean') {
        draft.archive = record.archive ? 'archive' : 'unarchive'
    }

    return draft
}

function createEventActionDraft(event: AutomationEventKey): AutomationEventActionDraft {
    return {
        event,
        enabled: false,
        comment: '',
        setFields: [],
        addFields: [],
        removeFields: [],
        runMode: 'none',
        runShell: '',
        runCommand: '',
        runArgs: '',
        runCwd: '',
        runWait: true,
        runIgnoreFailure: false,
        runEnv: [],
        agentModel: '',
        agentEffort: '',
        agentPrompt: '',
        archive: '',
    }
}

function hasActionContent(value: AutomationRecord): boolean {
    return Boolean(
        value.comment ||
        value.run ||
        typeof value.archive === 'boolean' ||
        (isRecord(value.agent) && Object.keys(value.agent).length) ||
        (value.set && Object.keys(value.set).length) ||
        (value.add && Object.keys(value.add).length) ||
        (value.remove && Object.keys(value.remove).length),
    )
}

function buildWhenFromDraft(draft: AutomationRuleDraft): AutomationRecord {
    const entries = buildWhenEntries(draft.conditions, draft.changeConditions)
    if (!entries.length) {
        return {}
    }

    if (entries.length === 1) {
        return entries[0] ?? {}
    }

    return draft.matchMode === 'any' ? { any: entries } : { all: entries }
}

function buildWhenEntries(
    conditions: AutomationConditionDraft[],
    changeConditions: AutomationChangeDraft[],
): AutomationRecord[] {
    const entries: AutomationRecord[] = []

    conditions.forEach((condition) => {
        const fieldCondition = buildFieldConditionFromDraft(condition)
        if (fieldCondition == null) return
        if (condition.scope === 'custom_field') {
            const customFieldKey = condition.customFieldKey.trim()
            if (!customFieldKey) return
            entries.push({ custom_fields: { [customFieldKey]: fieldCondition } })
            return
        }

        const fieldKey = condition.field.trim()
        if (!fieldKey || fieldKey === 'custom_field') return
        entries.push({ [fieldKey]: fieldCondition })
    })

    changeConditions.forEach((change) => {
        const field = (change.scope === 'custom_field' ? change.customFieldKey : change.field).trim()
        if (!field) return
        const changeRecord: AutomationRecord = {}
        if (change.from.trim()) {
            changeRecord.from = parseChangeConditionValue(change.from, change.loaded?.from)
        }
        if (change.to.trim()) {
            changeRecord.to = parseChangeConditionValue(change.to, change.loaded?.to)
        }
        if (Object.keys(changeRecord).length) {
            entries.push({ changes: { [field]: changeRecord } })
        }
    })

    return entries
}

function buildFieldConditionFromDraft(condition: AutomationConditionDraft): string | AutomationRecord | undefined {
    const value = condition.value.trim()
    if (!value && condition.operator !== 'exists') {
        return undefined
    }

    switch (condition.operator) {
        case 'equals':
            return value
        case 'in':
        case 'any':
        case 'all':
        case 'none':
            return { [condition.operator]: listFromCsv(value) }
        case 'exists':
            return { exists: value !== 'false' }
        case 'contains':
        case 'starts_with':
        case 'matches':
        case 'before':
        case 'older_than':
        case 'within':
        case 'version':
            return { [condition.operator]: value }
    }
}

function parseChangeConditionValue(value: string, loaded: unknown): unknown {
    // A comma in a text and a list of one don't survive the text field (DEV-2368).
    if (loaded != null && value === stringifyConditionValue(loaded)) return loaded
    const trimmed = value.trim()
    if (!trimmed) return undefined
    if (trimmed.includes(',')) {
        return listFromCsv(trimmed)
    }
    return trimmed
}

function buildActionFromDraft(actionDraft: AutomationEventActionDraft): AutomationRecord {
    const action: AutomationRecord = {}
    const set: AutomationRecord = {}
    const customFields: AutomationRecord = {}

    actionDraft.setFields.forEach((entry) => {
        const value = entry.value.trim()
        if (!value && !entry.clears) return
        if (entry.scope === 'custom_field') {
            const key = entry.customFieldKey.trim()
            if (!key) return
            customFields[key] = value ? parseYamlScalar(value) : null
            return
        }
        set[entry.field] = value ? parseSetValue(entry.field, value) : null
    })

    if (Object.keys(customFields).length) {
        set.custom_fields = customFields
    }
    if (Object.keys(set).length) {
        action.set = set
    }

    const add = buildListAction(actionDraft.addFields)
    if (Object.keys(add).length) {
        action.add = add
    }

    const remove = buildListAction(actionDraft.removeFields)
    if (Object.keys(remove).length) {
        action.remove = remove
    }

    if (actionDraft.comment.trim()) {
        action.comment = actionDraft.comment.trim()
    }

    if (actionDraft.runMode === 'shell' && actionDraft.runShell.trim()) {
        action.run = actionDraft.runShell.trim()
    }

    if (actionDraft.runMode === 'command' && actionDraft.runCommand.trim()) {
        const run: AutomationRecord = {
            command: actionDraft.runCommand.trim(),
        }
        const args = listFromCsv(actionDraft.runArgs)
        if (args.length) {
            run.args = args
        }
        if (actionDraft.runCwd.trim()) {
            run.cwd = actionDraft.runCwd.trim()
        }
        if (actionDraft.runIgnoreFailure) {
            run.ignore_failure = true
        }
        if (!actionDraft.runWait) {
            run.wait = false
        }
        const env = actionDraft.runEnv.reduce<Record<string, string>>((acc, entry) => {
            const key = entry.key.trim()
            if (!key) return acc
            acc[key] = entry.value
            return acc
        }, {})
        if (Object.keys(env).length) {
            run.env = env
        }
        action.run = run
    }

    const agent: AutomationRecord = {}
    if (actionDraft.agentModel.trim()) agent.model = actionDraft.agentModel.trim()
    if (actionDraft.agentEffort.trim()) agent.effort = actionDraft.agentEffort.trim()
    if (actionDraft.agentPrompt.trim()) agent.prompt = actionDraft.agentPrompt.trim()
    if (Object.keys(agent).length) {
        action.agent = agent
    }

    if (actionDraft.archive) {
        action.archive = actionDraft.archive === 'archive'
    }

    return action
}

function parseSetValue(field: string, value: string): string | string[] {
    if (field === 'tags' || field === 'labels') {
        const values = listFromCsv(value)
        return values.length > 1 ? values : (values[0] ?? value)
    }
    return value
}

function buildListAction(entries: AutomationListFieldDraft[]): AutomationRecord {
    return entries.reduce<AutomationRecord>((acc, entry) => {
        const value = entry.value.trim()
        if (!value) return acc
        // A sprint or release is one value (`@active`, `@next`, `0.15.0`).
        const single = entry.field === 'sprint' || entry.field === 'release'
        const values = single ? value : listFromCsv(value)
        acc[entry.field] = single ? value : values.length === 1 ? values[0] : values
        return acc
    }, {})
}

function parseYamlScalar(value: string): unknown {
    try {
        return parseYaml(value)
    } catch {
        return value
    }
}

export function createConditionDraft(): AutomationConditionDraft {
    return {
        id: nextRowId('condition'),
        scope: 'field',
        field: 'status',
        customFieldKey: '',
        operator: 'equals',
        value: '',
    }
}

export function createChangeDraft(): AutomationChangeDraft {
    return {
        id: nextRowId('change'),
        scope: 'field',
        field: 'status',
        customFieldKey: '',
        from: '',
        to: '',
    }
}

export function createSetFieldDraft(): AutomationSetFieldDraft {
    return {
        id: nextRowId('set'),
        scope: 'field',
        field: 'status',
        customFieldKey: '',
        value: '',
    }
}

export function createListFieldDraft(field: AutomationListFieldDraft['field'] = 'tags'): AutomationListFieldDraft {
    return {
        id: nextRowId('list'),
        field,
        value: '',
    }
}

/** The action for an event under any of its names (canonical or alias). */
function resolveActionForEvent(on: AutomationRecord, event: AutomationEventKey): unknown {
    const direct = on[YAML_EVENT_KEYS[event]] ?? on[denormalizeEventKey(event)]
    if (direct !== undefined) return direct
    const alias = Object.keys(on).find((key) => EVENT_ALIAS_TO_KEY[key] === event)
    return alias === undefined ? undefined : on[alias]
}

function normalizeEventKey(rawKey: string): AutomationEventKey | null {
    return EVENT_ALIAS_TO_KEY[rawKey] ?? null
}

function denormalizeEventKey(event: AutomationEventKey): string {
    switch (event) {
        case 'job_start':
            return 'job_started'
        case 'complete':
            return 'job_completed'
        case 'error':
            return 'job_failed'
        case 'cancel':
            return 'job_cancelled'
        case 'pause':
            return 'job_paused'
        case 'created':
        case 'updated':
        case 'assigned':
        case 'commented':
        case 'sprint_changed':
        case 'release_changed':
        case 'manual':
        case 'unblocked':
        case 'archived':
        case 'unarchived':
        case 'deleted':
        case 'restored':
        case 'moved':
        case 'sprint_started':
        case 'sprint_closed':
        case 'released':
        case 'plan_drift':
        case 'queue_stall':
        case 'queue_moving':
        case 'agent_anomaly':
        case 'start':
            return event
    }
}

function normalizeListField(rawKey: string): AutomationListFieldDraft['field'] {
    if (rawKey === 'label' || rawKey === 'labels') return 'labels'
    if (rawKey === 'blocked_by') return 'depends_on'
    if (rawKey === 'references') return 'related'
    return (SUPPORTED_LIST_FIELDS.has(rawKey) ? rawKey : 'tags') as AutomationListFieldDraft['field']
}

function cloneRecord(value: AutomationRecord): AutomationRecord {
    return JSON.parse(JSON.stringify(value)) as AutomationRecord
}

function compactAutomationRecord(value: AutomationRecord): AutomationRecord {
    const compacted = compactAutomationValue(value)
    return compacted && typeof compacted === 'object' && !Array.isArray(compacted)
        ? (compacted as AutomationRecord)
        : {}
}

/** Whether a `set` value clears its field: null, an empty text or an empty list. */
export function isEmptySetValue(value: unknown): boolean {
    return value == null || value === '' || (Array.isArray(value) && value.length === 0)
}

/** An action's `set` keeps the empty values that clear a field (DEV-2047). */
function compactSet(set: AutomationRecord): AutomationRecord | undefined {
    const record: AutomationRecord = {}
    for (const [key, entry] of Object.entries(set)) {
        const clears = CLEARABLE_SET_FIELDS.has(key) && isEmptySetValue(entry)
        const customFields = key === 'custom_fields' && isRecord(entry) && Object.keys(entry).length > 0
        const kept = clears || customFields ? entry : compactAutomationValue(entry)
        if (kept !== undefined) record[key] = kept
    }
    return Object.keys(record).length ? record : undefined
}

/** A `when` keeps its empty values: they are conditions, and without them the rule fires more often (DEV-2373). */
function compactWhen(value: unknown): unknown {
    if (Array.isArray(value)) return value.map(compactWhen)
    if (!isRecord(value)) return value
    const record: AutomationRecord = {}
    for (const [key, entry] of Object.entries(value)) {
        if (entry == null) continue
        const kept = compactWhen(entry)
        const emptyMap = isRecord(kept) && Object.keys(kept).length === 0
        if (emptyMap && (key === 'custom_fields' || key === 'changes')) continue
        record[key] = kept
    }
    return record
}

function compactAutomationValue(value: unknown): unknown {
    if (value == null) {
        return undefined
    }

    if (Array.isArray(value)) {
        const items = value.map((item) => compactAutomationValue(item)).filter((item) => item !== undefined)
        return items.length ? items : undefined
    }

    if (typeof value !== 'object') {
        return value
    }

    const record: Record<string, unknown> = {}
    for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
        const compacted =
            key === 'when'
                ? compactWhen(entry)
                : key === 'set' && isRecord(entry)
                  ? compactSet(entry)
                  : compactAutomationValue(entry)
        if (compacted == null) {
            continue
        }
        if (Array.isArray(compacted) && compacted.length === 0) {
            continue
        }
        if (typeof compacted === 'object' && !Array.isArray(compacted) && Object.keys(compacted).length === 0) {
            continue
        }
        record[key] = compacted
    }

    return Object.keys(record).length ? record : undefined
}

function nextRowId(prefix: string): string {
    rowCounter += 1
    return `${prefix}-${rowCounter}`
}
