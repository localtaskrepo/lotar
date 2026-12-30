import { describe, expect, it } from 'vitest'
import {
    type AutomationRecord,
    buildAutomationRuleFromDraft,
    buildAutomationYamlDocument,
    createChangeDraft,
    createConditionDraft,
    createSetFieldDraft,
    getEditableRuleState,
    parseAutomationYamlDocument,
} from '../utils/automationRules'
import {
    describeActionSteps,
    describeAutomationRule,
    describeConditions,
    templateVariables,
} from '../utils/automationText'

function roundTrip(rule: AutomationRecord) {
    const state = getEditableRuleState(rule)
    return { state, rebuilt: buildAutomationRuleFromDraft(state.draft) }
}

describe('automation rule form round trips', () => {
    it('rebuilds a rule with conditions, changes and every action kind', () => {
        const rule: AutomationRecord = {
            name: 'Escalate blocked bugs',
            cooldown: '1h',
            when: {
                all: [
                    { type: 'Bug' },
                    { priority: { in: ['High', 'Critical'] } },
                    { tags: { exists: true } },
                    { custom_fields: { severity: 'sev1' } },
                    // The builder always writes change conditions last.
                    { changes: { status: { from: 'InProgress', to: 'Blocked' } } },
                ],
            },
            on: {
                updated: {
                    set: { assignee: '@reporter', status: 'Review', custom_fields: { team: 'core' } },
                    // Lists with several values stay lists; a single value is
                    // written as a scalar, which the server accepts too.
                    add: { tags: ['escalated', 'needs-owner'] },
                    remove: { labels: 'triage' },
                    comment: 'Escalated automatically',
                    run: {
                        command: 'notify',
                        args: ['--channel', 'bugs'],
                        env: { LEVEL: 'high' },
                        cwd: 'scripts',
                        wait: false,
                        ignore_failure: true,
                    },
                },
            },
        }
        const { state, rebuilt } = roundTrip(rule)
        expect(state.unsupportedReasons).toEqual([])
        expect(rebuilt).toEqual(rule)
    })

    it('rebuilds the agent run settings of a hand-over action', () => {
        const rule: AutomationRecord = {
            name: 'Hand over to testing',
            when: { assignee: '@implement' },
            on: {
                job_completed: {
                    set: { assignee: '@test', status: 'Testing' },
                    agent: { model: 'haiku', effort: 'low', prompt: 'Run the tests for ${{ticket.id}}' },
                },
            },
        }
        const { state, rebuilt } = roundTrip(rule)
        expect(state.unsupportedReasons).toEqual([])
        expect(rebuilt).toEqual(rule)
        expect(getEditableRuleState({ on: { job_completed: { agent: { budget: 3 } } } }).unsupportedReasons).toEqual([
            expect.stringContaining('agent.budget'),
        ])
    })

    it('rebuilds any-match rules and shell run actions', () => {
        const rule: AutomationRecord = {
            when: { any: [{ status: 'Done' }, { assignee: '@bot' }] },
            on: { created: { run: 'echo created' } },
        }
        const { state, rebuilt } = roundTrip(rule)
        expect(state.editable).toBe(true)
        expect(rebuilt).toEqual(rule)
    })

    it('flags shapes the form cannot represent', () => {
        const state = getEditableRuleState({
            on: {
                created: {
                    run: { command: 'notify', env: { RETRIES: 3 }, shell: true },
                    archive: true,
                },
            },
        })
        expect(state.editable).toBe(false)
        const reasons = state.unsupportedReasons.join(' ')
        expect(reasons).toContain('run.shell')
        expect(reasons).toContain('run.env values must be strings')
        // DEV-241: archive (DEV-4) is editable in the builder.
        expect(reasons).not.toContain('archive')
    })

    it('reads and writes enabled: false and the manual hook (DEV-241)', () => {
        const rule = {
            name: 'Nightly',
            enabled: false,
            when: { modified: { older_than: '7d' } },
            on: { manual: { add: { tags: ['stale', 'old'] } } },
        }
        const state = getEditableRuleState(rule)
        expect(state.editable).toBe(true)
        expect(state.draft.enabled).toBe(false)
        expect(buildAutomationRuleFromDraft(state.draft)).toEqual(rule)
        state.draft.enabled = true
        expect(buildAutomationRuleFromDraft(state.draft)).not.toHaveProperty('enabled')
    })

    it('reads and writes the unblocked hook and describes it (DEV-385)', () => {
        const rule = {
            name: 'Prerequisites done',
            when: { status: 'Blocked' },
            on: {
                unblocked: {
                    set: { assignee: '@fix' },
                    agent: { prompt: 'Waited for ${{unblocked.by}}' },
                },
            },
        }
        const state = getEditableRuleState(rule)
        expect(state.editable).toBe(true)
        expect(buildAutomationRuleFromDraft(state.draft)).toEqual(rule)
        const described = describeAutomationRule(rule)
        expect(described.triggers.map((trigger) => trigger.when)).toEqual(["a task's last open prerequisite is done"])
        expect(templateVariables(['unblocked']).map((variable) => variable.key)).toContain('unblocked.by')
    })

    it('reads and writes the lifecycle hooks and offers their values (DEV-1038)', () => {
        const rule = {
            name: 'Lifecycle',
            on: {
                archived: { add: { tags: 'archived' } },
                unarchived: { remove: { tags: 'archived' } },
                deleted: { comment: 'Deleted' },
                restored: { comment: 'Restored' },
                moved: { comment: 'Moved from ${{previous.id}}' },
                sprint_started: { comment: 'Sprint ${{sprint.label}} started' },
                sprint_closed: { comment: 'Sprint ${{sprint.label}} closed' },
                released: { comment: 'Shipped in ${{release.version}}' },
            },
        }
        const state = getEditableRuleState(rule)
        expect(state.editable).toBe(true)
        expect(buildAutomationRuleFromDraft(state.draft)).toEqual(rule)
        expect(describeAutomationRule(rule).triggers.map((trigger) => trigger.when)).toEqual([
            'a task is archived',
            'a task is unarchived',
            'a task is deleted',
            'a deleted task is restored',
            'a task moves to another project',
            "a task's sprint starts",
            "a task's sprint closes",
            "a task's release ships",
        ])
        const keys = (events: Parameters<typeof templateVariables>[0]) =>
            templateVariables(events).map((variable) => variable.key)
        expect(keys(['moved'])).toContain('previous.id')
        expect(keys(['sprint_closed'])).toEqual(expect.arrayContaining(['sprint.id', 'sprint.label']))
        expect(keys(['released'])).toEqual(expect.arrayContaining(['release.version', 'release.released_at']))
        expect(keys(['archived'])).not.toContain('previous.id')
    })
})

describe('nested and mixed all/any conditions (DEV-2371)', () => {
    const withWhen = (when: AutomationRecord): AutomationRecord => ({ when, on: { updated: { comment: 'Hit' } } })
    const several = 'ANY entries with several conditions are currently YAML-only.'
    const beside = 'ANY groups beside other conditions are currently YAML-only.'

    it.each<[string, AutomationRecord, string]>([
        ['two fields in one entry', { any: [{ status: 'Done', type: 'Bug' }, { priority: 'High' }] }, several],
        [
            'two fields in one changes',
            { any: [{ changes: { status: { to: 'Done' }, type: { to: 'Bug' } } }, { priority: 'High' }] },
            several,
        ],
        [
            'two custom fields in one entry',
            { any: [{ custom_fields: { team: 'core', area: 'ui' } }, { priority: 'High' }] },
            several,
        ],
        ['an all beside it', { all: [{ status: 'Done' }], any: [{ type: 'Bug' }, { type: 'Chore' }] }, beside],
        ['a field beside it', { status: 'Done', any: [{ type: 'Bug' }, { type: 'Chore' }] }, beside],
    ])('shows an any with %s as yaml-only', (_name, when, reason) => {
        expect(getEditableRuleState(withWhen(when)).unsupportedReasons).toEqual([reason])
    })

    it.each<[string, AutomationRecord, AutomationRecord]>([
        [
            'fields beside all',
            { type: 'Bug', all: [{ status: 'Done' }] },
            { all: [{ type: 'Bug' }, { status: 'Done' }] },
        ],
        [
            'several fields in one all entry',
            { all: [{ status: 'Done', type: 'Bug' }, { priority: 'High' }] },
            { all: [{ status: 'Done' }, { type: 'Bug' }, { priority: 'High' }] },
        ],
        [
            'several fields in the only any entry',
            { any: [{ status: 'Done', type: 'Bug' }] },
            { all: [{ status: 'Done' }, { type: 'Bug' }] },
        ],
        [
            'a field beside an any with one entry',
            { type: 'Bug', any: [{ status: 'Done' }] },
            { all: [{ type: 'Bug' }, { status: 'Done' }] },
        ],
    ])('keeps every condition of %s', (_name, when, saved) => {
        const { state, rebuilt } = roundTrip(withWhen(when))
        expect(state.unsupportedReasons).toEqual([])
        expect(rebuilt.when).toEqual(saved)
    })

    it('keeps an any with one condition an any, so a second one joins with or', () => {
        expect(getEditableRuleState(withWhen({ any: [{ status: 'Done' }] })).draft.matchMode).toBe('any')
    })

    it('tells and from or in the summary', () => {
        expect(describeConditions({ any: [{ status: 'Done', type: 'Bug' }, { priority: 'High' }] })).toEqual({
            join: 'any',
            items: ['(status is Done and type is Bug)', 'priority is High'],
        })
        expect(describeConditions({ all: [{ status: 'Done' }], any: [{ type: 'Bug' }, { type: 'Chore' }] })).toEqual({
            join: 'all',
            items: ['status is Done', '(type is Bug or type is Chore)'],
        })
        expect(describeConditions({ any: [{ status: 'Done', type: 'Bug' }] })).toEqual({
            join: 'all',
            items: ['status is Done', 'type is Bug'],
        })
    })
})

describe('version conditions (DEV-373)', () => {
    it('describes a version range in words (DEV-2371)', () => {
        expect(describeConditions({ release: { version: '>=0.15' } }).items).toEqual([
            'release has a version in >=0.15',
        ])
        expect(describeConditions({ custom_fields: { fixed_in: { version: '^1.0' } } }).items).toEqual([
            'fixed_in has a version in ^1.0',
        ])
    })

    it('round trips a version range on a custom field and at the top level', () => {
        for (const when of [
            { affects: { version: '>=0.13 <0.14' } },
            { custom_fields: { fixed_in: { version: '^1.0' } } },
        ]) {
            const rule = { name: 'Old bugs', when, on: { updated: { comment: 'Affects 0.13' } } }
            const state = getEditableRuleState(rule)
            expect(state.editable).toBe(true)
            expect(state.draft.conditions.map((row) => row.operator)).toEqual(['version'])
            expect(buildAutomationRuleFromDraft(state.draft)).toEqual(rule)
        }
    })
})

describe('release rules (DEV-393)', () => {
    it('round trips the release_changed event, release conditions and release actions', () => {
        const rule: AutomationRecord = {
            name: 'Ship with the next release',
            when: { all: [{ release: { version: '>=0.15' } }, { status: 'Done' }] },
            on: {
                release_changed: { comment: 'Now in ${{ticket.releases[*]}}' },
                updated: { add: { release: '@next' }, remove: { release: '0.14.0' } },
            },
        }
        const state = getEditableRuleState(rule)
        expect(state.unsupportedReasons).toEqual([])
        expect(state.draft.conditions.map((row) => [row.field, row.operator])).toEqual([
            ['release', 'version'],
            ['status', 'equals'],
        ])
        expect(buildAutomationRuleFromDraft(state.draft)).toEqual(rule)
    })

    it('keeps the release_changed hook through yaml', () => {
        const yaml = buildAutomationYamlDocument([{ name: 'r', on: { release_changed: { comment: 'x' } } }], '')
        expect(yaml).toContain('release_changed:')
        expect(parseAutomationYamlDocument(yaml).rules).toEqual([
            { name: 'r', on: { release_changed: { comment: 'x' } } },
        ])
    })
})

describe('values with a comma (DEV-2374)', () => {
    const comma = (label: string) => `${label} has a comma inside a value, which is currently YAML-only.`
    const hit = { updated: { comment: 'Hit' } }

    it.each<[AutomationRecord, string]>([
        [{ when: { title: { any: ['a, b', 'c'] } }, on: hit }, comma('Condition for title')],
        [{ when: { title: ['a, b', 'c'] }, on: hit }, comma('Condition for title')],
        [{ when: { all: [{ title: { none: ['a,b'] } }, { status: 'Done' }] }, on: hit }, comma('Condition for title')],
        [{ when: { custom_fields: { team: { in: ['a, b'] } } }, on: hit }, comma('Custom field condition for team')],
        [{ when: { changes: { title: { to: 'a, b' } } }, on: hit }, comma('Change condition for title.to')],
        [{ when: { changes: { title: { from: ['a, b', 'c'] } } }, on: hit }, comma('Change condition for title.from')],
        [{ on: { updated: { run: { command: 'notify', args: ['--text', 'a, b'] } } } }, comma('Task updated run.args')],
        [{ on: { updated: { set: { tags: ['a, b', 'c'] } } } }, comma('Task updated set.tags')],
        [{ on: { updated: { add: { tags: 'a, b' } } } }, comma('Task updated add.tags')],
    ])('shows %j as yaml-only', (rule, reason) => {
        expect(getEditableRuleState(rule).unsupportedReasons).toEqual([reason])
    })

    it.each<AutomationRecord>([
        { title: 'a, b' },
        { title: { contains: 'a, b' } },
        { title: { matches: '^a{1,2}$' } },
        { status: { in: ['Todo', 'Done'] } },
        { changes: { status: { from: ['Todo', 'Done'] } } },
    ])('keeps %j, which the form can show', (when) => {
        const { state, rebuilt } = roundTrip({ when, on: hit })
        expect(state.unsupportedReasons).toEqual([])
        expect(rebuilt).toEqual({ when, on: hit })
    })
})

describe('automation yaml documents', () => {
    it('round trips rules and max_iterations through yaml', () => {
        const rules: AutomationRecord[] = [
            { name: 'First', on: { created: { set: { status: 'Todo' } } } },
            { name: 'Second', when: { type: 'Bug' }, on: { assigned: { comment: 'Picked up' } } },
        ]
        const yaml = buildAutomationYamlDocument(rules, '7')
        expect(yaml).toContain('max_iterations: 7\n')

        const parsed = parseAutomationYamlDocument(yaml)
        expect(parsed).toEqual({ rules, maxIterations: '7', parseError: null })
    })

    it('keeps a non-numeric max_iterations as text and drops empty documents', () => {
        expect(buildAutomationYamlDocument([], ' ')).toBe('')
        const yaml = buildAutomationYamlDocument([], '07')
        expect(yaml).toContain('max_iterations: "07"')
        expect(parseAutomationYamlDocument(yaml).maxIterations).toBe('07')
    })

    it('keeps shared: beside rules through an edit (DEV-1305)', () => {
        const parsed = parseAutomationYamlDocument('automation:\n  shared: false\n  rules:\n    - name: Mine\n')
        expect(parsed.shared).toBe(false)
        const yaml = buildAutomationYamlDocument([...parsed.rules, { name: 'Added' }], '', parsed.shared)
        expect(parseAutomationYamlDocument(yaml)).toMatchObject({
            shared: false,
            rules: [{ name: 'Mine' }, { name: 'Added' }],
        })
        expect(buildAutomationYamlDocument([], '', ['Triage'])).toContain('shared:\n    - Triage')
    })

    it('accepts bare rule lists and reports invalid yaml', () => {
        expect(parseAutomationYamlDocument('').rules).toEqual([])
        expect(parseAutomationYamlDocument('- name: Bare\n- 42\n').rules).toEqual([{ name: 'Bare' }])
        expect(parseAutomationYamlDocument('automation:\n  - name: Listed\n').rules).toEqual([{ name: 'Listed' }])

        const broken = parseAutomationYamlDocument('automation: [unclosed')
        expect(broken.rules).toEqual([])
        expect(broken.parseError).toBeTruthy()
    })

    it('keeps a set value that clears its field (DEV-2047)', () => {
        const yaml = `automation:
  rules:
    - name: Reset
      on:
        updated:
          set: { assignee: null, reporter: ~, due_date: , effort: '', description: null, tags: [], priority: null, custom_fields: { team: null } }
`
        const rule = parseAutomationYamlDocument(yaml).rules[0]!
        const cleared = {
            assignee: null,
            reporter: null,
            due_date: null,
            effort: '',
            description: null,
            tags: [],
            custom_fields: { team: null },
        }
        // Another rule was edited: this one is saved as it was read.
        expect(parseAutomationYamlDocument(buildAutomationYamlDocument([rule])).rules[0]).toEqual({
            name: 'Reset',
            on: { updated: { set: cleared } },
        })
        // This rule was edited in the form.
        const { state, rebuilt } = roundTrip(rule)
        expect(state.unsupportedReasons).toEqual([])
        expect(rebuilt.on).toEqual({ updated: { set: { ...cleared, effort: null, tags: null } } })
        expect(describeActionSteps((rule.on as AutomationRecord).updated)).toEqual([
            'clear assignee',
            'clear reporter',
            'clear due date',
            'clear effort',
            'clear description',
            'clear tags',
            'clear team',
        ])
    })

    it('adds no clear for a field left without a value (DEV-2047)', () => {
        const { draft } = getEditableRuleState({ name: 'New', on: { updated: { set: { status: 'Done' } } } })
        const action = draft.eventActions.find((entry) => entry.event === 'updated')!
        action.setFields.push({ ...createSetFieldDraft(), field: 'assignee' })
        expect(buildAutomationRuleFromDraft(draft).on).toEqual({ updated: { set: { status: 'Done' } } })
    })
})

describe('change conditions (DEV-2368)', () => {
    const changing = (changes: AutomationRecord): AutomationRecord => ({
        name: 'Changed',
        when: { changes },
        on: { updated: { comment: 'Seen' } },
    })

    it.each([
        ['exists: false', { exists: false }, 'empty'],
        ['exists: true', { exists: true }, 'any value'],
        ['equals', { equals: 'bob' }, 'bob'],
        ['in', { in: ['ann', 'bob'] }, 'ann or bob'],
        ['any', { any: ['ann', 'bob'] }, 'ann or bob'],
        ['all', { all: ['ann', 'bob'] }, 'all of ann, bob'],
        ['none', { none: ['ann', 'bob'] }, 'none of ann, bob'],
        ['contains', { contains: 'bo' }, 'a value containing bo'],
        ['starts_with', { starts_with: 'bo' }, 'a value starting with bo'],
        ['matches', { matches: '^bo' }, 'a value matching /^bo/'],
        ['before', { before: 'today' }, 'a date before today'],
        ['within', { within: '7d' }, 'a date within the next 7d'],
        ['older_than', { older_than: '7d' }, 'a date more than 7d ago'],
        ['version', { version: '>=0.13' }, 'a version in >=0.13'],
        ['two operators', { starts_with: 'b', none: ['bob'] }, 'none of bob and a value starting with b'],
    ])('leaves from and to with %s to YAML and puts them in words', (_name, condition, words) => {
        for (const side of ['from', 'to']) {
            const rule = changing({ assignee: { [side]: condition } })
            const state = getEditableRuleState(rule)
            expect(state.editable).toBe(false)
            expect(state.unsupportedReasons.join(' ')).toContain(`assignee.${side}`)
            expect(describeAutomationRule(rule).conditions.items).toEqual([`assignee changes ${side} ${words}`])
        }
    })

    it('says "from empty to bob" for a ticket nobody had', () => {
        const rule = changing({ assignee: { from: { exists: false }, to: 'bob' } })
        expect(getEditableRuleState(rule).editable).toBe(false)
        expect(describeAutomationRule(rule).conditions.items).toEqual(['assignee changes from empty to bob'])
    })

    it.each([
        ['a value', { status: { from: 'Todo', to: 'Done' } }],
        ['a list', { status: { to: ['Review', 'Done'] } }],
        ['a list of one', { tags: { to: ['urgent'] } }],
        ['a text with a comma', { title: { to: 'Hello, world' } }],
        ['an alias', { labels: { to: 'urgent' } }],
        ['another letter case', { Due_Date: { from: '2026-12-01' } }],
        ['a custom field', { area: { to: 'backend' } }],
        ['a prefixed custom field', { 'field:area': { to: 'backend' } }],
    ])('keeps %s', (_name, changes) => {
        const { state, rebuilt } = roundTrip(changing(changes))
        expect(state.unsupportedReasons).toEqual([])
        expect(rebuilt).toEqual(changing(changes))
    })

    it('writes an edited value, not the one it loaded', () => {
        const { draft } = getEditableRuleState(changing({ tags: { from: ['old'], to: ['urgent'] } }))
        draft.changeConditions[0]!.to = 'urgent, late'
        expect(buildAutomationRuleFromDraft(draft).when).toEqual({
            changes: { tags: { from: ['old'], to: ['urgent', 'late'] } },
        })
    })
})

describe('conditions with an empty value (DEV-2373)', () => {
    const withWhen = (when: AutomationRecord): AutomationRecord => ({ when, on: { updated: { comment: 'Hit' } } })
    const empty = (label: string) => `${label} has an empty value, which is currently YAML-only.`

    it.each<[AutomationRecord, string]>([
        [{ all: [{ reporter: '' }, { status: 'Done' }] }, empty('Condition for reporter')],
        [{ reporter: ' ' }, empty('Condition for reporter')],
        [{ title: { contains: '' } }, empty('Condition for title')],
        [{ tags: [] }, empty('Condition for tags')],
        [{ tags: { any: [] } }, empty('Condition for tags')],
        [{ assignee: { in: ['', '@bot'] } }, empty('Condition for assignee')],
        [{ custom_fields: { team: '' } }, empty('Custom field condition for team')],
        [{ changes: { assignee: { from: '', to: '@bot' } } }, empty('Change condition for assignee.from')],
        [{ changes: { assignee: { from: '@bot', to: [] } } }, empty('Change condition for assignee.to')],
        [{ changes: { status: {} } }, 'Change condition for status without from and to is currently YAML-only.'],
        [{ any: [] }, 'An empty ANY group is currently YAML-only.'],
        [
            { changes: { assignee: { from: { exists: false }, to: '@bot' } } },
            'Operators in the change condition for assignee.from are currently YAML-only.',
        ],
    ])('shows %j as yaml-only and keeps it when another rule is saved', (when, reason) => {
        const rule = withWhen(when)
        expect(getEditableRuleState(rule).unsupportedReasons).toEqual([reason])
        expect(parseAutomationYamlDocument(buildAutomationYamlDocument([rule])).rules).toEqual([rule])
    })

    it('saves no condition for a row left without a value', () => {
        const { draft } = getEditableRuleState(withWhen({ status: 'Done' }))
        draft.conditions.push({ ...createConditionDraft(), field: 'reporter' })
        draft.changeConditions.push({ ...createChangeDraft(), field: 'assignee' })
        draft.changeConditions.push({ ...createChangeDraft(), field: 'priority', to: 'High' })
        expect(buildAutomationRuleFromDraft(draft).when).toEqual({
            all: [{ status: 'Done' }, { changes: { priority: { to: 'High' } } }],
        })
    })
})
