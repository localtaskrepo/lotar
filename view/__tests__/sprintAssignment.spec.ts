import { beforeEach, describe, expect, it, vi } from 'vitest'

const { toast } = vi.hoisted(() => ({ toast: vi.fn() }))
vi.mock('../components/toast', () => ({ showToast: toast }))

import type { SprintAssignmentResponse, SprintListItem } from '../api/types'
import {
    notifySprintAssignment,
    sprintAssignmentChanged,
    sprintAssignmentRequest,
    sprintTargetOptions,
} from '../composables/sprints/sprintAssignment'

const sprint = (id: number, state: string, label?: string) =>
    ({ id, state, label, display_name: `Sprint ${id}` }) as SprintListItem

const response = (extra: Partial<SprintAssignmentResponse> = {}): SprintAssignmentResponse => ({
    status: 'ok',
    action: 'add',
    sprint_id: 1,
    modified: [],
    unchanged: [],
    ...extra,
})

describe('sprintAssignment', () => {
    beforeEach(() => toast.mockClear())

    it('offers the relative targets first, then the sprints by ID', () => {
        const active = sprint(2, 'active', 'Two')
        const options = sprintTargetOptions([active, sprint(1, 'complete')], [active])
        expect(options.map((option) => option.value)).toEqual(['active', 'next', 'previous', '1', '2'])
        expect(options[0]?.label).toBe('Auto (active: #2 Two)')
        expect(options[3]?.label).toBe('#1 Sprint 1 (Complete)')
        expect(sprintTargetOptions([], [])[0]?.label).toBe('Auto (requires an active sprint)')
        expect(sprintTargetOptions([], [active, active])[0]?.label).toContain('multiple active sprints')
    })

    it('leaves the active sprint to the server and sends the rest as chosen', () => {
        expect(sprintAssignmentRequest(['A-1'], 'add', 'active')).toEqual({ tasks: ['A-1'], cleanup_missing: true })
        expect(sprintAssignmentRequest(['A-1'], 'add', '3', { allowClosed: true, replaceExisting: true })).toEqual({
            tasks: ['A-1'],
            cleanup_missing: true,
            sprint: 3,
            allow_closed: true,
            force_single: true,
        })
    })

    it('never sends the add options when removing', () => {
        expect(
            sprintAssignmentRequest(['A-1'], 'remove', 'next', { allowClosed: true, replaceExisting: true }),
        ).toEqual({ tasks: ['A-1'], cleanup_missing: true, sprint: 'next' })
    })

    it('shows the server messages, or which sprints the tasks left', () => {
        const replaced = [{ task_id: 'A-1', previous: [1, 2] }]
        notifySprintAssignment(response({ messages: ['From the server'], replaced }), 'add')
        expect(toast.mock.calls).toEqual([['From the server']])
        toast.mockClear()
        notifySprintAssignment(response({ replaced }), 'add')
        expect(toast.mock.calls).toEqual([['A-1 moved from #1, #2']])
    })

    it('counts reassignments and cleaned references as changes (DEV-102)', () => {
        expect(sprintAssignmentChanged(response())).toBe(false)
        expect(sprintAssignmentChanged(response({ modified: ['A-1'] }))).toBe(true)
        expect(sprintAssignmentChanged(response({ replaced: [{ task_id: 'A-1', previous: [1] }] }))).toBe(true)
    })
})
