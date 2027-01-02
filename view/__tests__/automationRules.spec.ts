import { describe, expect, it } from 'vitest'
import {
    automationEventOptions,
    buildAutomationRuleFromDraft,
    buildAutomationYamlDocument,
    createEmptyRuleDraft,
    getEditableRuleState,
    parseAutomationYamlDocument,
} from '../utils/automationRules'
import {
    describeActionSteps,
    describeAutomationRule,
    describeConditions,
    templateVariables,
} from '../utils/automationText'

describe('automationRules utilities', () => {
    it('builds any-match rules into an any group', () => {
        const draft = createEmptyRuleDraft()
        draft.matchMode = 'any'
        draft.conditions = [
            {
                id: 'cond-1',
                scope: 'field',
                field: 'status',
                customFieldKey: '',
                operator: 'equals',
                value: 'InProgress',
            },
            {
                id: 'cond-2',
                scope: 'field',
                field: 'priority',
                customFieldKey: '',
                operator: 'equals',
                value: 'High',
            },
        ]

        const completeAction = draft.eventActions.find((entry) => entry.event === 'complete')
        expect(completeAction).toBeTruthy()
        completeAction!.enabled = true
        completeAction!.setFields = [
            {
                id: 'set-1',
                scope: 'field',
                field: 'status',
                customFieldKey: '',
                value: 'Done',
            },
        ]

        const rule = buildAutomationRuleFromDraft(draft)
        expect(rule.when).toEqual({
            any: [{ status: 'InProgress' }, { priority: 'High' }],
        })
        expect(rule.on).toMatchObject({ job_completed: { set: { status: 'Done' } } })
    })

    it('flags NOT conditions as yaml-only', () => {
        const state = getEditableRuleState({
            name: 'Complex',
            when: {
                not: {
                    status: 'Done',
                },
            },
            on: {
                start: {
                    set: {
                        status: 'InProgress',
                    },
                },
            },
        })

        expect(state.editable).toBe(false)
        expect(state.unsupportedReasons.join(' ')).toContain('NOT conditions')
    })

    it('flags current-value conditions as yaml-only', () => {
        const rule = {
            name: 'Change starts',
            when: { all: [{ current: { type: 'Change' } }, { status: 'InProgress' }] },
            on: { updated: { comment: 'started' } },
        }
        const state = getEditableRuleState(rule)

        expect(state.editable).toBe(false)
        expect(state.unsupportedReasons).toEqual(['Current-value conditions are currently YAML-only.'])
    })

    it('flags comment author conditions as yaml-only and describes them', () => {
        const rule = {
            name: 'Owner answered',
            when: { comment: { author: 'mallox' } },
            on: { commented: { comment: 'thanks ${{comment.author}}' } },
        }
        const state = getEditableRuleState(rule)

        expect(state.editable).toBe(false)
        expect(state.unsupportedReasons).toEqual(['Comment author conditions are currently YAML-only.'])
        expect(describeConditions(rule.when).items).toEqual(['comment author is mallox'])
    })

    it('flags job error conditions as yaml-only and describes them', () => {
        const rule = {
            name: 'Limit',
            when: { job: { error: { matches: 'rate limit' } } },
            on: { job_failed: { add: { tags: ['limited'] } } },
        }
        const state = getEditableRuleState(rule)

        expect(state.editable).toBe(false)
        expect(state.unsupportedReasons).toEqual(['Job conditions are currently YAML-only.'])
        expect(describeConditions(rule.when).items).toEqual(['job error matches /rate limit/'])
    })

    it('describes a refusal rule, with a line for each of its events, and keeps it yaml-only', () => {
        const text = `\${{ticket.id}} waits for its live step: ${'only the script closes it. '.repeat(4)}`.trim()
        const rule = {
            name: 'Live step first',
            when: { status: 'Done' },
            on: { updating: { refuse: text }, updated: { add: { tags: ['closed'] } } },
        }

        expect(describeAutomationRule(rule).triggers).toEqual([
            {
                event: 'updating',
                when: 'a change or a new task is about to be saved',
                steps: [`refuse it: “${text}”`],
            },
            { event: 'updated', when: 'a task changes', steps: ['add tag closed'] },
        ])
        const state = getEditableRuleState(rule)
        expect(state.editable).toBe(false)
        expect(state.unsupportedReasons).toEqual(['Unsupported event hook: updating'])
        expect(parseAutomationYamlDocument(buildAutomationYamlDocument([rule])).rules).toEqual([rule])
        expect(automationEventOptions.map((option) => option.value)).not.toContain('updating')
    })

    it.each([
        [{ answer: 'retry' }, ['chosen answer is retry']],
        [{ answer: { any: ['fix', 'retry'] } }, ['chosen answer is fix or retry']],
        [{ answer: { exists: true } }, ['the comment answers a question']],
        [{ answer: { exists: false } }, ['the comment answers no question']],
        [{ answer: { none: ['wait'] } }, ['chosen answer include none of wait']],
        [{ review: 'block' }, ['review verdict is block']],
        [{ review: { exists: true } }, ['the comment is a review']],
        [{ review: { exists: false } }, ['the comment is no review']],
        [{ verified: true }, ['LoTaR knows who commented']],
        [{ verified: false }, ['LoTaR doesn’t know who commented']],
        [
            { author: 'mallox', answer: 'yes', review: 'pass', verified: true },
            ['comment author is mallox', 'chosen answer is yes', 'review verdict is pass', 'LoTaR knows who commented'],
        ],
    ])('describes the comment condition %j', (comment, items) => {
        expect(describeConditions({ comment }).items).toEqual(items)
    })

    it.each([
        [{ questions: { open: 0 } }, 'the task has no open questions'],
        [{ questions: { open: 1 } }, 'the task has 1 open question'],
        [{ questions: { open: { gt: 0 } } }, 'the task has more than 0 open questions'],
        [{ questions: { open: { gte: 2, lt: 5 } } }, 'the task has at least 2 and fewer than 5 open questions'],
        [{ questions: { open: { lte: 1 } } }, 'the task has at most 1 open question'],
        [{ questions: { open: { equals: 3 } } }, 'the task has 3 open questions'],
        [{ work: { landed: true } }, 'the task’s work is on the main branch'],
        [{ work: { landed: false } }, 'the task’s work isn’t on the main branch yet'],
        [{ actor_verified: true }, 'LoTaR knows who makes the change'],
        [{ actor_verified: false }, 'LoTaR doesn’t know who makes the change'],
        [{ current: { type: 'Change' } }, 'currently type is Change'],
        [
            { current: { type: 'Change', custom_fields: { rollback: { exists: false } } } },
            'currently (type is Change and rollback is empty)',
        ],
        [{ not: { status: 'Blocked' } }, 'not (status is Blocked)'],
        [
            { not: { actor: 'mallox', actor_verified: true } },
            'not (actor is mallox and LoTaR knows who makes the change)',
        ],
        [
            { not: { any: [{ current: { tags: { any: ['a'] } } }, { work: { landed: true } }] } },
            'not (currently tags include any of a or the task’s work is on the main branch)',
        ],
    ])('describes the condition %j by its content', (when, text) => {
        expect(describeConditions(when).items).toEqual([text])
    })

    it.each([
        [{ provider: 'codex' }, 'provider codex'],
        [{ session: 'continue' }, 'the ticket’s last session'],
        [{ session: 'fresh' }, 'a new session'],
        [{ thread_name: '${{ticket.id}} rework' }, 'thread name “${{ticket.id}} rework”'],
        [
            { model: 'opus', effort: 'high', provider: 'codex', session: 'fresh', thread_name: 'Fix', prompt: 'Go' },
            'model opus, effort high, provider codex, a new session, thread name “Fix”, a custom prompt',
        ],
    ])('describes the agent settings %j', (agent, text) => {
        expect(describeActionSteps({ agent })).toEqual([`run the agent with ${text}`])
    })

    it('keeps question comments yaml-only and names the question', () => {
        const rule = {
            name: 'Ask',
            on: {
                created: {
                    comment: {
                        text: 'What next for ${{ticket.id}}?',
                        question: {
                            options: [
                                { key: 'close', label: 'Close it', set: { status: 'Done' } },
                                { key: 'keep', label: 'Keep' },
                            ],
                        },
                    },
                },
            },
        }
        const state = getEditableRuleState(rule)

        expect(state.editable).toBe(false)
        expect(state.unsupportedReasons).toEqual(['Task created: comments with a question are currently YAML-only.'])
        expect(describeActionSteps(rule.on.created)).toEqual(['ask “What next for ${{ticket.id}}?” (close, keep)'])
        expect(getEditableRuleState({ name: 'Plain', on: { created: { comment: 'hi' } } }).editable).toBe(true)
    })

    it('describes the queue pause a job opened', () => {
        const rule = { name: 'Sign in', when: { job: { pause: 'auth' } }, on: { job_paused: { comment: 'sign in' } } }

        expect(getEditableRuleState(rule).unsupportedReasons).toEqual(['Job conditions are currently YAML-only.'])
        expect(describeConditions(rule.when).items).toEqual(['queue pause the job opened is auth'])
    })

    it('describes the status set during a job', () => {
        const rule = {
            name: 'Next',
            when: { job: { status: { in: ['Blocked', 'Done'] } } },
            on: { job_completed: { comment: 'next' } },
        }

        expect(describeConditions(rule.when).items).toEqual(['status set during the job is Blocked or Done'])
    })

    it('keeps comment maps without a question yaml-only without calling them questions', () => {
        const rule = { name: 'Note', on: { created: { comment: { text: 'Hi ${{ticket.id}}' } } } }
        const state = getEditableRuleState(rule)

        expect(state.editable).toBe(false)
        expect(state.unsupportedReasons).toEqual(['Task created: comments written as a map are currently YAML-only.'])
        expect(describeActionSteps(rule.on.created)).toEqual(['comment “Hi ${{ticket.id}}”'])
    })

    it('describes tell_agent actions and keeps them yaml-only', () => {
        const rule = {
            name: 'Comments reach the agent',
            on: { commented: { tell_agent: { message: '${{comment.author}}: ${{comment.text}}', agent: '@fix' } } },
        }
        expect(getEditableRuleState(rule).editable).toBe(false)
        expect(describeActionSteps(rule.on.commented)).toEqual([
            'tell the ticket’s agent (or start @fix) “${{comment.author}}: ${{comment.text}}”',
        ])
    })

    it('describes queue actions and keeps them yaml-only (DEV-2335)', () => {
        const rule = { name: 'Owner first', on: { commented: { queue: 'machine' } } }
        expect(getEditableRuleState(rule).editable).toBe(false)
        expect(describeActionSteps(rule.on.commented)).toEqual([
            'put the ticket’s waiting agent job first on this machine',
        ])
        expect(describeActionSteps({ queue: 'first' })).toEqual([
            'put the ticket’s waiting agent job first in the queue',
        ])
    })

    it('describes notify actions and keeps them yaml-only (DEV-2572)', () => {
        const rule = { name: 'Tell me', on: { updated: { notify: '${{ticket.id}} is done' } } }
        expect(getEditableRuleState(rule).editable).toBe(false)
        expect(describeActionSteps(rule.on.updated)).toEqual(['notify your devices “${{ticket.id}} is done”'])
        expect(describeActionSteps({ notify: { title: 'Deploy', body: 'Failed' } })).toEqual([
            'notify your devices “Deploy: Failed”',
        ])
        expect(describeActionSteps({ notify: { title: 'Deploy' } })).toEqual(['notify your devices “Deploy”'])
        expect(describeActionSteps({ notify: ' ' })).toEqual([])
    })

    it('describes a note on the event log next to a comment (DEV-1027)', () => {
        expect(describeActionSteps({ comment: 'Done', note: 'Job ${{agent.job_id}} started' })).toEqual([
            'comment “Done”',
            'note “Job ${{agent.job_id}} started”',
        ])
    })

    it('describes release actions, conditions and the release_changed placeholders (DEV-393)', () => {
        expect(describeActionSteps({ add: { release: '@next' }, remove: { release: '0.14.0' } })).toEqual([
            'add to release @next',
            'remove from release 0.14.0',
        ])
        expect(describeConditions({ release: '@planned' }).items).toEqual(['release is @planned'])
        const keys = templateVariables(['release_changed']).map((variable) => variable.key)
        expect(keys).toContain('ticket.releases[*]')
        expect(keys).toContain('previous.status')
    })

    it('compacts canonical yaml before building summaries', () => {
        const parsed = parseAutomationYamlDocument(`automation:
  rules:
    - name: Auto-tag bugs
      cooldown: null
      when:
        all: null
        any: null
        not: null
        changes: null
        custom_fields: {}
        type: Bug
      on:
        start: null
        created:
          set:
            priority: High
            status: null
          add:
            tags: [bug-detected]
            labels: null
        updated: null
        assigned: null
        commented: null
        sprint_changed: null
        job_started: null
        job_completed: null
        job_failed: null
        job_cancelled: null
`)

        expect(parsed.parseError).toBeNull()
        expect(parsed.rules).toEqual([
            {
                name: 'Auto-tag bugs',
                when: {
                    type: 'Bug',
                },
                on: {
                    created: {
                        set: {
                            priority: 'High',
                        },
                        add: {
                            tags: ['bug-detected'],
                        },
                    },
                },
            },
        ])
    })
})
