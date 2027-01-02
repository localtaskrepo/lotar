import type { TaskDTO } from '../api/types'
import {
    CLEARABLE_SET_FIELDS,
    EVENT_ALIAS_TO_KEY,
    isEmptySetValue,
    type AutomationEventKey,
    type AutomationRecord,
} from './automationRules'
import { displayText } from './text'

/**
 * Plain-language summaries of automation rules and help with `${{...}}`
 * placeholders for the rule editor (DEV-241).
 */

/** An event a rule can run on; the rule dialog doesn't offer `updating`, whose rules are YAML-only. */
type DescribedEvent = AutomationEventKey | 'updating'

const TRIGGER_TEXT: Record<DescribedEvent, string> = {
    updating: 'a change or a new task is about to be saved',
    start: 'a task is created or changed',
    created: 'a task is created',
    updated: 'a task changes',
    assigned: 'a task is assigned',
    commented: 'someone comments',
    sprint_changed: 'a task moves between sprints',
    release_changed: "a task's releases change",
    job_start: 'an agent job starts',
    complete: 'an agent job finishes',
    error: 'an agent job fails',
    cancel: 'an agent job is cancelled',
    pause: 'an agent job pauses',
    manual: 'it is run manually or from cron',
    unblocked: "a task's last open prerequisite is done",
    archived: 'a task is archived',
    unarchived: 'a task is unarchived',
    deleted: 'a task is deleted',
    restored: 'a deleted task is restored',
    moved: 'a task moves to another project',
    sprint_started: "a task's sprint starts",
    sprint_closed: "a task's sprint closes",
    released: "a task's release ships",
    plan_drift: "the budget planner's forecast leaves a provider's budget",
    queue_stall: 'the agent queue has stalled',
    queue_moving: 'the stalled agent queue moves again',
    agent_anomaly: "a task's job start makes its agent profile loop or the task run many jobs",
}

const FIELD_NAMES: Record<string, string> = {
    status: 'status',
    priority: 'priority',
    type: 'type',
    task_type: 'type',
    assignee: 'assignee',
    reporter: 'reporter',
    tags: 'tags',
    labels: 'tags',
    title: 'title',
    description: 'description',
    due_date: 'due date',
    effort: 'effort',
    created: 'created',
    modified: 'last changed',
    status_changed: 'time in current status',
    sprint: 'sprint',
    sprints: 'sprint',
    release: 'release',
    releases: 'release',
    'comment.author': 'comment author',
    'comment.answer': 'chosen answer',
    'comment.review': 'review verdict',
    'job.error': 'job error',
    'job.pause': 'queue pause the job opened',
    'job.status': 'status set during the job',
}

/** A task field as the rule texts name it, e.g. "due date". */
export function fieldText(field: string): string {
    return FIELD_NAMES[field] ?? field
}

export function triggerText(event: AutomationEventKey): string {
    return TRIGGER_TEXT[event]
}

function asList(value: unknown): string[] {
    if (Array.isArray(value)) return value.map(String)
    if (value == null) return []
    return [displayText(value)]
}

function quote(text: string, max = 60): string {
    const single = text.replace(/\s+/g, ' ').trim()
    return `“${single.length > max ? `${single.slice(0, max - 1)}…` : single}”`
}

/** One condition (`field: value` or `field: { operator: value }`) in words. */
export function describeCondition(field: string, condition: unknown): string {
    const name = field.startsWith('custom_fields.') ? field.slice('custom_fields.'.length) : fieldText(field)
    if (typeof condition === 'string') return `${name} is ${condition}`
    if (Array.isArray(condition)) return `${name} is ${condition.join(' or ')}`
    if (!condition || typeof condition !== 'object') return `${name} ${String(condition)}`
    const map = condition as AutomationRecord
    const pastField = field === 'created' || field === 'modified' || field === 'status_changed'
    const parts: string[] = []
    if (map.equals != null) parts.push(`${name} is ${displayText(map.equals)}`)
    if (map.in != null) parts.push(`${name} is ${asList(map.in).join(' or ')}`)
    if (map.contains != null) parts.push(`${name} contains ${displayText(map.contains)}`)
    if (map.any != null) parts.push(`${name} include any of ${asList(map.any).join(', ')}`)
    if (map.all != null) parts.push(`${name} include all of ${asList(map.all).join(', ')}`)
    if (map.none != null) parts.push(`${name} include none of ${asList(map.none).join(', ')}`)
    if (map.starts_with != null) parts.push(`${name} starts with ${displayText(map.starts_with)}`)
    if (map.matches != null) parts.push(`${name} matches /${displayText(map.matches)}/`)
    // Before the null check: narrowed to `{}`, the linter would take false for always truthy.
    const isSet = !!map.exists
    if (map.exists != null) parts.push(isSet ? `${name} is set` : `${name} is empty`)
    if (map.before != null) parts.push(`${name} is before ${displayText(map.before)}`)
    if (map.older_than != null) {
        parts.push(
            field === 'status_changed'
                ? `in its current status for more than ${displayText(map.older_than)}`
                : `${name} more than ${displayText(map.older_than)} ago`,
        )
    }
    if (map.within != null) {
        parts.push(
            pastField
                ? field === 'status_changed'
                    ? `entered its current status in the last ${displayText(map.within)}`
                    : `${name} in the last ${displayText(map.within)}`
                : `${name} within the next ${displayText(map.within)}`,
        )
    }
    if (map.version != null) parts.push(`${name} has a version in ${displayText(map.version)}`)
    return parts.join(' and ') || `${name} (condition)`
}

/** `comment.answer` or `comment.review` in words; `exists` asks whether the comment answers or reviews at all. */
function describeCommentValue(field: 'answer' | 'review', condition: unknown): string {
    if (!condition || typeof condition !== 'object' || Array.isArray(condition)) {
        return describeCondition(`comment.${field}`, condition)
    }
    const { any, exists, ...rest } = condition as AutomationRecord
    const parts: string[] = []
    const isSet = !!exists
    if (exists != null && field === 'answer') {
        parts.push(isSet ? 'the comment answers a question' : 'the comment answers no question')
    } else if (exists != null) {
        parts.push(isSet ? 'the comment is a review' : 'the comment is no review')
    }
    if (any != null) parts.push(describeCondition(`comment.${field}`, asList(any)))
    if (Object.keys(rest).length) parts.push(describeCondition(`comment.${field}`, rest))
    return parts.join(' and ')
}

/** `questions.open` in words: a number, or bounds such as `{ gt: 0 }`. */
function describeOpenQuestions(condition: unknown): string {
    const bounds = condition && typeof condition === 'object' ? (condition as AutomationRecord) : { equals: condition }
    const parts: string[] = []
    let last = 0
    for (const [key, words] of [
        ['equals', ''],
        ['gt', 'more than '],
        ['gte', 'at least '],
        ['lt', 'fewer than '],
        ['lte', 'at most '],
    ] as const) {
        if (bounds[key] == null) continue
        last = Number(bounds[key])
        parts.push(key === 'equals' && last === 0 ? 'no' : `${words}${last}`)
    }
    return parts.length ? `the task has ${parts.join(' and ')} open question${last === 1 ? '' : 's'}` : ''
}

/** One side of a change (`from` or `to`) in words, e.g. "empty" or "Todo or Done". */
function describeChangeValue(condition: unknown): string {
    if (!condition || typeof condition !== 'object' || Array.isArray(condition)) return asList(condition).join(' or ')
    const map = condition as AutomationRecord
    const parts: string[] = []
    if (map.equals != null) parts.push(displayText(map.equals))
    if (map.in != null) parts.push(asList(map.in).join(' or '))
    if (map.any != null) parts.push(asList(map.any).join(' or '))
    if (map.all != null) parts.push(`all of ${asList(map.all).join(', ')}`)
    if (map.none != null) parts.push(`none of ${asList(map.none).join(', ')}`)
    if (map.contains != null) parts.push(`a value containing ${displayText(map.contains)}`)
    if (map.starts_with != null) parts.push(`a value starting with ${displayText(map.starts_with)}`)
    if (map.matches != null) parts.push(`a value matching /${displayText(map.matches)}/`)
    const isSet = !!map.exists
    if (map.exists != null) parts.push(isSet ? 'any value' : 'empty')
    if (map.before != null) parts.push(`a date before ${displayText(map.before)}`)
    if (map.within != null) parts.push(`a date within the next ${displayText(map.within)}`)
    if (map.older_than != null) parts.push(`a date more than ${displayText(map.older_than)} ago`)
    if (map.version != null) parts.push(`a version in ${displayText(map.version)}`)
    return parts.join(' and ') || '(condition)'
}

/** The `when:` block as a list of readable conditions, plus how they combine. */
export function describeConditions(when: unknown): { join: 'all' | 'any'; items: string[] } {
    if (!when || typeof when !== 'object' || Array.isArray(when)) return { join: 'all', items: [] }
    const record = when as AutomationRecord
    /** The alternatives of an `any`, one with several conditions in brackets. */
    const alternatives = (entries: unknown[]): string[] =>
        entries
            .map(describe)
            .filter((items) => items.length > 0)
            .map((items) => (items.length > 1 ? `(${items.join(' and ')})` : items.join('')))
    /** Conditions in one pair of brackets; an `any` with a choice has its own. */
    const bracketed = (items: string[]): string => {
        const text = items.join(' and ')
        return !text || (items.length === 1 && text.startsWith('(')) ? text : `(${text})`
    }
    /** What must all hold for a group; an `any` with a choice is one item. */
    const describe = (value: unknown): string[] => {
        const items: string[] = []
        if (!value || typeof value !== 'object' || Array.isArray(value)) return items
        const entry = value as AutomationRecord
        for (const [key, inner] of Object.entries(entry)) {
            if (key === 'all') {
                if (Array.isArray(inner)) items.push(...inner.flatMap(describe))
                continue
            }
            if (key === 'any') {
                if (!Array.isArray(inner)) continue
                if (inner.length === 1) items.push(...describe(inner[0]))
                else if (inner.length) items.push(`(${alternatives(inner).join(' or ')})`)
                continue
            }
            if (key === 'not') {
                items.push(`not ${bracketed(describe(inner)) || '(any task)'}`)
                continue
            }
            if (key === 'current') {
                const now = describe(inner)
                if (now.length) items.push(`currently ${now.length > 1 ? bracketed(now) : now[0]}`)
                continue
            }
            if (key === 'actor_verified') {
                items.push(inner ? 'LoTaR knows who makes the change' : 'LoTaR doesn’t know who makes the change')
                continue
            }
            if (key === 'questions' && inner && typeof inner === 'object') {
                const open = describeOpenQuestions((inner as AutomationRecord).open)
                if (open) items.push(open)
                continue
            }
            if (key === 'work' && inner && typeof inner === 'object') {
                const { landed } = inner as AutomationRecord
                if (landed === true) items.push('the task’s work is on the main branch')
                if (landed === false) items.push('the task’s work isn’t on the main branch yet')
                continue
            }
            if (key === 'changes' && inner && typeof inner === 'object') {
                for (const [field, change] of Object.entries(inner as AutomationRecord)) {
                    const changeRecord = (change ?? {}) as AutomationRecord
                    const from = changeRecord.from != null ? ` from ${describeChangeValue(changeRecord.from)}` : ''
                    const to = changeRecord.to != null ? ` to ${describeChangeValue(changeRecord.to)}` : ''
                    items.push(`${fieldText(field)} changes${from}${to}`)
                }
                continue
            }
            if (key === 'custom_fields' && inner && typeof inner === 'object') {
                for (const [field, condition] of Object.entries(inner as AutomationRecord)) {
                    items.push(describeCondition(`custom_fields.${field}`, condition))
                }
                continue
            }
            if (key === 'comment' && inner && typeof inner === 'object') {
                const comment = inner as AutomationRecord
                if (comment.author != null) items.push(describeCondition('comment.author', comment.author))
                if (comment.answer != null) items.push(describeCommentValue('answer', comment.answer))
                if (comment.review != null) items.push(describeCommentValue('review', comment.review))
                if (comment.verified === true) items.push('LoTaR knows who commented')
                if (comment.verified === false) items.push('LoTaR doesn’t know who commented')
                continue
            }
            if (key === 'job' && inner && typeof inner === 'object') {
                const job = inner as AutomationRecord
                if (job.error != null) items.push(describeCondition('job.error', job.error))
                if (job.pause != null) items.push(describeCondition('job.pause', job.pause))
                if (job.status != null) items.push(describeCondition('job.status', job.status))
                continue
            }
            items.push(describeCondition(key, inner))
        }
        return items
    }
    const only = Object.keys(record).length === 1 && Array.isArray(record.any) ? record.any : []
    return only.length > 1 ? { join: 'any', items: alternatives(only) } : { join: 'all', items: describe(record) }
}

/** One action (`on.<hook>`) as readable steps. */
export function describeActionSteps(action: unknown): string[] {
    if (!action || typeof action !== 'object' || Array.isArray(action)) return []
    const record = action as AutomationRecord
    const steps: string[] = []
    // In full: the text is all such a rule does.
    if (typeof record.refuse === 'string') steps.push(`refuse it: ${quote(record.refuse, Infinity)}`)
    if (record.set && typeof record.set === 'object') {
        for (const [key, value] of Object.entries(record.set as AutomationRecord)) {
            if (key === 'custom_fields' && value && typeof value === 'object') {
                for (const [field, fieldValue] of Object.entries(value as AutomationRecord)) {
                    steps.push(isEmptySetValue(fieldValue) ? `clear ${field}` : `set ${field} to ${String(fieldValue)}`)
                }
                continue
            }
            if (isEmptySetValue(value)) {
                if (CLEARABLE_SET_FIELDS.has(key)) steps.push(`clear ${FIELD_NAMES[key] ?? key}`)
                continue
            }
            if (key === 'tags' || key === 'labels') {
                steps.push(`replace tags with ${asList(value).join(', ')}`)
                continue
            }
            const name = FIELD_NAMES[key] ?? key
            steps.push(
                key === 'description' || key === 'title'
                    ? `set ${name} to ${quote(displayText(value))}`
                    : `set ${name} to ${displayText(value)}`,
            )
        }
    }
    for (const [verb, section] of [
        ['add', record.add],
        ['remove', record.remove],
    ] as const) {
        if (!section || typeof section !== 'object') continue
        for (const [key, value] of Object.entries(section as AutomationRecord)) {
            const values = asList(value).join(', ')
            if (key === 'tags' || key === 'labels') steps.push(`${verb} tag ${values}`)
            else if (key === 'sprint' || key === 'release')
                steps.push(verb === 'add' ? `add to ${key} ${values}` : `remove from ${key} ${values}`)
            else if (key === 'depends_on' || key === 'blocked_by') steps.push(`${verb} “depends on” ${values}`)
            else if (key === 'blocks') steps.push(`${verb} “blocks” ${values}`)
            else steps.push(`${verb} ${key.replace('_', ' ')} ${values}`)
        }
    }
    if (typeof record.comment === 'string' && record.comment.trim()) steps.push(`comment ${quote(record.comment)}`)
    else if (record.comment && typeof record.comment === 'object') {
        const comment = record.comment as AutomationRecord
        const text = typeof comment.text === 'string' ? comment.text : ''
        const question = comment.question as AutomationRecord | undefined
        const options = Array.isArray(question?.options) ? (question.options as AutomationRecord[]) : []
        if (question) steps.push(`ask ${quote(text)} (${options.map((option) => option.key).join(', ')})`)
        else if (text.trim()) steps.push(`comment ${quote(text)}`)
    }
    if (typeof record.note === 'string' && record.note.trim()) steps.push(`note ${quote(record.note)}`)
    const notify = (
        record.notify && typeof record.notify === 'object' ? record.notify : { body: record.notify }
    ) as AutomationRecord
    const said = [notify.title, notify.body].filter((text) => typeof text === 'string' && text.trim()).map(String)
    if (said.length) steps.push(`notify your devices ${quote(said.join(': '))}`)
    if (record.run) {
        if (typeof record.run === 'string') steps.push(`run ${quote(record.run, 40)}`)
        else if (typeof record.run === 'object') {
            const run = record.run as AutomationRecord
            const args: unknown[] = Array.isArray(run.args) ? run.args : []
            const line = [run.command, ...args].filter(Boolean).join(' ')
            steps.push(line ? `run ${quote(line, 40)}` : 'run a command')
        }
    }
    if (record.agent && typeof record.agent === 'object') {
        const agent = record.agent as AutomationRecord
        const settings = [
            agent.model ? `model ${displayText(agent.model)}` : '',
            agent.effort ? `effort ${displayText(agent.effort)}` : '',
            agent.provider ? `provider ${displayText(agent.provider)}` : '',
            agent.session === 'continue' ? 'the ticket’s last session' : agent.session ? 'a new session' : '',
            agent.thread_name ? `thread name ${quote(displayText(agent.thread_name))}` : '',
            agent.prompt ? 'a custom prompt' : '',
        ].filter(Boolean)
        if (settings.length) steps.push(`run the agent with ${settings.join(', ')}`)
    }
    if (record.tell_agent && typeof record.tell_agent === 'object') {
        const tell = record.tell_agent as AutomationRecord
        const fallback =
            typeof tell.agent === 'string' && tell.agent.trim()
                ? ` (or start @${tell.agent.trim().replace(/^@/, '')})`
                : ''
        steps.push(`tell the ticket’s agent${fallback} ${quote(displayText(tell.message ?? ''))}`)
    }
    if (record.queue === 'first') steps.push('put the ticket’s waiting agent job first in the queue')
    if (record.queue === 'machine') steps.push('put the ticket’s waiting agent job first on this machine')
    if (record.archive === true) steps.push('archive the task')
    if (record.archive === false) steps.push('bring the task back from the archive')
    return steps
}

export interface AutomationRuleDescription {
    name: string
    enabled: boolean
    manual: boolean
    conditions: { join: 'all' | 'any'; items: string[] }
    triggers: Array<{ event: DescribedEvent; when: string; steps: string[] }>
}

/** A rule as readable sentences: one per trigger, so each event shows only its own steps. */
export function describeAutomationRule(rule: AutomationRecord, index = 0): AutomationRuleDescription {
    const on = rule.on && typeof rule.on === 'object' && !Array.isArray(rule.on) ? (rule.on as AutomationRecord) : {}
    const triggers: AutomationRuleDescription['triggers'] = []
    for (const [hook, action] of Object.entries(on)) {
        const event = hook === 'updating' ? hook : EVENT_ALIAS_TO_KEY[hook]
        if (!event) continue
        triggers.push({ event, when: TRIGGER_TEXT[event], steps: describeActionSteps(action) })
    }
    return {
        name: typeof rule.name === 'string' && rule.name.trim() ? rule.name : `Rule ${index + 1}`,
        enabled: rule.enabled !== false,
        manual: triggers.some((trigger) => trigger.event === 'manual'),
        conditions: describeConditions(rule.when),
        triggers,
    }
}

// ── Placeholders ────────────────────────────────────────────────────────────

export interface TemplateVariable {
    /** What goes between `${{` and `}}`. */
    key: string
    label: string
    group:
        | 'Task'
        | 'Before the change'
        | 'Comment'
        | 'Agent job'
        | 'Prerequisites'
        | 'Sprint'
        | 'Release'
        | 'Budget plan'
        | 'Queue stall'
        | 'Runaway work'
}

const TASK_VARIABLES: Array<[string, string]> = [
    ['id', 'ID'],
    ['title', 'Title'],
    ['status', 'Status'],
    ['priority', 'Priority'],
    ['type', 'Type'],
    ['assignee', 'Assignee'],
    ['reporter', 'Reporter'],
    ['due_date', 'Due date'],
    ['effort', 'Effort'],
    ['tags[*]', 'All tags'],
    ['releases[*]', 'Release IDs'],
    ['description', 'Description'],
    ['comments[-1].text', 'Latest comment'],
    ['references[*].link', 'All links'],
]

const CHANGE_EVENTS = new Set<AutomationEventKey>([
    'updated',
    'assigned',
    'sprint_changed',
    'release_changed',
    'moved',
    'start',
])
const JOB_EVENTS = new Set<AutomationEventKey>(['job_start', 'complete', 'error', 'cancel', 'pause'])

/** The placeholders a rule can use, given the events it runs on. Values
 * only some events provide are offered when one of them is selected. */
export function templateVariables(events: AutomationEventKey[], customFields: string[] = []): TemplateVariable[] {
    const variables: TemplateVariable[] = TASK_VARIABLES.map(([key, label]) => ({
        key: `ticket.${key}`,
        label,
        group: 'Task',
    }))
    for (const field of customFields) {
        variables.push({ key: `ticket.field:${field}`, label: field, group: 'Task' })
    }
    if (events.some((event) => CHANGE_EVENTS.has(event))) {
        for (const [key, label] of TASK_VARIABLES.slice(0, 8)) {
            variables.push({ key: `previous.${key}`, label: `${label} before`, group: 'Before the change' })
        }
    }
    if (events.includes('commented')) {
        variables.push({ key: 'comment.text', label: 'The new comment', group: 'Comment' })
        variables.push({ key: 'comment.author', label: 'Who wrote it', group: 'Comment' })
    }
    if (events.includes('unblocked')) {
        variables.push({ key: 'unblocked.by', label: 'Prerequisites with titles', group: 'Prerequisites' })
        variables.push({ key: 'unblocked.ids', label: 'Prerequisite IDs', group: 'Prerequisites' })
    }
    if (events.includes('sprint_started') || events.includes('sprint_closed')) {
        variables.push({ key: 'sprint.id', label: 'Sprint ID', group: 'Sprint' })
        variables.push({ key: 'sprint.label', label: 'Sprint name', group: 'Sprint' })
        variables.push({ key: 'sprint.started_at', label: 'Started at', group: 'Sprint' })
        variables.push({ key: 'sprint.closed_at', label: 'Closed at', group: 'Sprint' })
    }
    if (events.includes('released')) {
        variables.push({ key: 'release.id', label: 'Release ID', group: 'Release' })
        variables.push({ key: 'release.version', label: 'Version', group: 'Release' })
        variables.push({ key: 'release.label', label: 'Release name', group: 'Release' })
        variables.push({ key: 'release.released_at', label: 'Released at', group: 'Release' })
    }
    if (events.includes('agent_anomaly')) {
        const anomalyVariables: [string, string][] = [
            ['kind', 'profile_loop or ticket_jobs'],
            ['subject', 'Looping profile or ticket'],
            ['count', 'Runs in the hour / jobs in 24 h'],
            ['usual', 'Usual runs per hour'],
            ['text', 'What runs away'],
        ]
        for (const [key, label] of anomalyVariables) {
            variables.push({ key: `anomaly.${key}`, label, group: 'Runaway work' })
        }
    }
    if (events.includes('plan_drift')) {
        const planVariables: [string, string][] = [
            ['provider', 'Provider'],
            ['drift', 'Ahead or behind'],
            ['projected', 'Projected % at the reset'],
            ['used', 'Used %'],
            ['end', 'Budget end %'],
            ['reset', 'Window reset'],
            ['waiting', 'Tickets waiting'],
        ]
        for (const [key, label] of planVariables) {
            variables.push({ key: `plan.${key}`, label, group: 'Budget plan' })
        }
    }
    if (events.includes('queue_stall') || events.includes('queue_moving')) {
        const stallVariables: [string, string][] = [
            ['since', 'Stalled since'],
            ['minutes', 'Minutes stalled'],
            ['running', 'Jobs running'],
            ['queued', 'Jobs that could start'],
            ['waits', 'What they wait for'],
        ]
        for (const [key, label] of stallVariables) {
            variables.push({ key: `stall.${key}`, label, group: 'Queue stall' })
        }
    }
    if (events.some((event) => JOB_EVENTS.has(event))) {
        for (const [key, label] of [
            ['profile', 'Agent profile'],
            ['runner', 'Runner'],
            ['job_id', 'Job ID'],
            ['worktree_branch', 'Worktree branch'],
            ['worktree_path', 'Worktree path'],
            ['cost_usd', 'Cost (USD), after the job'],
            ['turns', 'Turns, after the job'],
        ] as const) {
            variables.push({ key: `agent.${key}`, label, group: 'Agent job' })
        }
    }
    return variables
}

function readTaskValue(task: TaskDTO, path: string): string | null {
    const field = path.startsWith('field:') ? null : path
    if (path.startsWith('field:')) {
        const value = task.custom_fields[path.slice('field:'.length)]
        return value == null ? '' : displayText(value)
    }
    const listMatch = /^(tags|releases|comments|references)\[(\*|-?\d+)\](?:\.(\w+))?$/.exec(path)
    if (listMatch) {
        const [, list, selector, prop] = listMatch
        const items: unknown[] =
            list === 'tags'
                ? task.tags
                : list === 'releases'
                  ? task.releases
                  : list === 'comments'
                    ? (task.comments ?? []).filter((comment) => !comment.deleted_at)
                    : task.references
        const pick = (item: unknown) => {
            if (item == null) return ''
            if (typeof item !== 'object') return displayText(item)
            const record = item as Record<string, unknown>
            if (prop) return record[prop] == null ? '' : displayText(record[prop])
            if (list === 'comments') return displayText(record.text ?? '')
            const first = Object.values(record).find((value) => typeof value === 'string' && value)
            return first ? displayText(first) : ''
        }
        if (selector === '*') return items.map(pick).filter(Boolean).join(', ')
        const index = Number(selector)
        const item = index < 0 ? items[items.length + index] : items[index]
        return item === undefined ? '' : pick(item)
    }
    switch (field) {
        case 'id':
        case 'title':
        case 'status':
        case 'priority':
        case 'assignee':
        case 'reporter':
        case 'description':
        case 'due_date':
        case 'effort': {
            const value = (task as unknown as Record<string, unknown>)[field]
            return value == null ? '' : displayText(value)
        }
        case 'type':
            return task.task_type
        case 'tags':
            return task.tags.join(', ')
        case 'releases':
            return task.releases.join(', ')
        case null:
        default:
            return null
    }
}

/** Fill `${{ticket.*}}` placeholders from `task`. Values that only exist
 * when the rule runs (`previous.*`, `comment.*`, `agent.*`) stay as
 * ‹name› so the preview shows where they go. */
export function previewTemplate(text: string, task: TaskDTO | null): string {
    return text.replace(/\$\{\{\s*([^}]+?)\s*\}\}/g, (_match, key: string) => {
        if (task && key.startsWith('ticket.')) {
            const value = readTaskValue(task, key.slice('ticket.'.length))
            if (value !== null) return value
        }
        return `‹${key}›`
    })
}

/** The `${{` placeholder being typed just before `caret`, if any. */
export function openPlaceholderAt(text: string, caret: number): { start: number; query: string } | null {
    const before = text.slice(0, caret)
    const start = before.lastIndexOf('${{')
    if (start === -1) return null
    const inside = before.slice(start + 3)
    if (inside.includes('}}') || /\s/.test(inside)) return null
    return { start, query: inside }
}
