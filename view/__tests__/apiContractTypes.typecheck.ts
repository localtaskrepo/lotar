/**
 * DEV-82 static contract regression: pins the wire-accurate optionality and
 * nullability of the repaired TS interfaces. Type-check only (DEV-1089): not a
 * spec, vitest never runs it; `vue-tsc` checks the assignments and the
 * `@ts-expect-error` lines via `npm run lint:frontend`. Exports keep the
 * fixtures from counting as unused.
 */
import type {
    AutomationSimulateResponse,
    SprintCreateRequest,
    SprintCreateResponse,
    SprintDeleteResponse,
    SprintListItem,
    SprintUpdateRequest,
    SprintUpdateResponse,
    TaskDTO,
    TaskListResponse,
} from '../api/types'

const task: TaskDTO = {
    id: 'QA-1',
    title: 'Contract shape',
    status: 'Todo',
    priority: 'Medium',
    task_type: 'Feature',
    created: '2026-09-15T10:00:00Z',
    modified: '2026-09-15T11:30:00Z',
    tags: [],
    relationships: {},
    comments: [],
    references: [],
    sprints: [],
    releases: [],
    history: [],
    custom_fields: {},
}

// Task list pages carry tasks, also when empty.
export const emptyPage: TaskListResponse = { total: 0, limit: 50, offset: 0, tasks: [] }

// Sprint responses omit empty vectors.
export const created: SprintCreateResponse = { status: 'ok', sprint: sprintItem() }
export const updated: SprintUpdateResponse = { status: 'ok', sprint: sprintItem() }

// Wire shape after cleanup_missing=true with nothing missing (matches the
// Rust/spec example already validated by the dev82 contract tests):
// missing_sprints/removed_by_sprint/remaining_missing are omitted.
export const deleted: SprintDeleteResponse = {
    status: 'ok',
    deleted: true,
    sprint_id: 1,
    sprint_label: 'W42',
    removed_references: 3,
    updated_tasks: 2,
    integrity: {
        auto_cleanup: { removed_references: 3, updated_tasks: 2 },
    },
}

// Simulate always carries all six keys.
export const unmatched: AutomationSimulateResponse = {
    matched: false,
    rules: [],
    actions: [],
    task_before: task,
    task_after: null,
    warnings: [],
}

function sprintItem(): SprintListItem {
    // Minimal wire shape: optional members omitted, never null.
    return { id: 1, display_name: 'W42', state: 'pending' }
}

// Requests accept null-as-omission on Option fields (skip_defaults stays bool).
export const createRequest: SprintCreateRequest = {
    label: 'W42',
    goal: null,
    plan_length: null,
    ends_at: null,
    starts_at: null,
    capacity_points: null,
    capacity_hours: null,
    overdue_after: null,
    notes: null,
    skip_defaults: true,
}

// Single-value options treat null as omitted; double-options clear.
export const updateRequest: SprintUpdateRequest = {
    sprint: 1,
    label: null,
    goal: null,
    overdue_after: null,
    notes: null,
    capacity_points: null,
    actual_started_at: null,
}

// @ts-expect-error rules is always present (empty when unmatched)
export const missingRules: AutomationSimulateResponse = {
    matched: false,
    actions: [],
    task_before: task,
    task_after: null,
}

// @ts-expect-error task_after is required, null when unmatched
export const missingTaskAfter: AutomationSimulateResponse = {
    matched: true,
    rules: [{ name: 'r', actions: [], warnings: [] }],
    actions: [],
    task_before: task,
}

export const stringTaskAfter: AutomationSimulateResponse = {
    matched: true,
    rules: [{ name: 'r', actions: [], warnings: [] }],
    actions: [],
    task_before: task,
    // @ts-expect-error task_after must be a task or null, never a string
    task_after: 'nope',
}

// @ts-expect-error task_before is required and always a task object
export const missingTaskBefore: AutomationSimulateResponse = {
    matched: true,
    rules: [{ name: 'r', actions: [], warnings: [] }],
    actions: [],
    task_after: null,
}

// @ts-expect-error sprint list items never carry null on the wire
export const nullLabel: SprintListItem = { id: 1, display_name: 'W42', state: 'pending', label: null }

// @ts-expect-error total is always present
export const missingTotal: TaskListResponse = { limit: 50, offset: 0, tasks: [] }

// @ts-expect-error tasks is always present, also on an empty page
export const missingTasks: TaskListResponse = { total: 0, limit: 50, offset: 0 }

// @ts-expect-error skip_defaults is a bool and cannot be null
export const nullSkipDefaults: SprintCreateRequest = { skip_defaults: null }
