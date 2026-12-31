import { reactive, watch } from 'vue'
import type { SprintCreateRequest, SprintDates, SprintListItem, SprintUpdateRequest } from '../api/types'
import { fromDateTimeInputValue, toDateTimeInputValue } from '../utils/date'
import { shownSprintTimes } from '../utils/sprintDates'
import {
    addPlanLength,
    dateTimeInputToTimestamp,
    parseNumberInput,
    planLengthBetween,
    timestampToDateTimeInput,
    toStringValue,
    toTrimmedString,
} from '../utils/sprintPlanning'

export interface SprintFormState {
    label: string
    goal: string
    plan_length: string
    ends_at: string
    starts_at: string
    capacity_points: string
    capacity_hours: string
    overdue_after: string
    notes: string
    skip_defaults: boolean
}

function emptyForm(): SprintFormState {
    return {
        label: '',
        goal: '',
        plan_length: '',
        ends_at: '',
        starts_at: '',
        capacity_points: '',
        capacity_hours: '',
        overdue_after: '',
        notes: '',
        skip_defaults: false,
    }
}

function isPlanLength(value: string): boolean {
    return addPlanLength(0, value) !== null
}

/**
 * Sprint create/edit form state. Start, end and plan length stay in step:
 * changing the dates rewrites the length, and changing the length (or
 * setting a start with no end) moves the end. Text that is no length sets no
 * end: the one from before the length was typed comes back.
 */
export function useSprintForm() {
    const form = reactive<SprintFormState>(emptyForm())
    /** The form as filled from the sprint being edited. */
    let filled: SprintFormState | null = null
    /** Its dates without a time. */
    let plainDates: SprintDates = {}

    /** The end before the plan length set it; null while the end is the user's or the sprint's own. */
    let endBeforeLength: string | null = null
    /** The length just changed the end, so the dates must not rewrite the text being typed. */
    let endChangedByLength = false
    function setEndFromLength(value: string) {
        if (form.ends_at === value) return
        endBeforeLength ??= form.ends_at
        endChangedByLength = true
        form.ends_at = value
    }
    /** Takes back an end that came from an earlier length. */
    function restoreEnd() {
        if (endBeforeLength === null) return
        setEndFromLength(endBeforeLength)
        endBeforeLength = null
    }
    /** The end input for `start` plus the plan length, or '' when either is missing. */
    function endFromLength(start: string, length: string): string {
        const startTs = dateTimeInputToTimestamp(start)
        const endTs = startTs === null ? null : addPlanLength(startTs, length)
        return endTs === null ? '' : timestampToDateTimeInput(endTs)
    }

    watch(
        () => [form.starts_at, form.ends_at] as const,
        ([startValue, endValue], previous) => {
            if (endChangedByLength) {
                endChangedByLength = false
                return
            }
            if (endValue !== previous?.[1]) endBeforeLength = null
            const startTs = dateTimeInputToTimestamp(startValue)
            const endTs = dateTimeInputToTimestamp(endValue)
            if (startTs === null || endTs === null) return
            if (endTs <= startTs) {
                form.plan_length = ''
                return
            }
            const formatted = planLengthBetween(startTs, endTs)
            if (formatted) form.plan_length = formatted
        },
        { immediate: true },
    )
    watch(
        () => form.plan_length,
        (value) => {
            if (toTrimmedString(value) && !isPlanLength(value)) {
                restoreEnd()
                return
            }
            const end = endFromLength(form.starts_at, value)
            if (end) setEndFromLength(end)
        },
    )
    watch(
        () => form.starts_at,
        (value) => {
            if (!value || form.ends_at) return
            const end = endFromLength(value, form.plan_length)
            if (end) setEndFromLength(end)
        },
    )

    function resetForm() {
        Object.assign(form, emptyForm())
        filled = null
        plainDates = {}
        endBeforeLength = null
    }

    function fillFormFromSprint(sprint: SprintListItem) {
        const shown = shownSprintTimes(sprint)
        plainDates = sprint.dates ?? {}
        const starts_at = toDateTimeInputValue(shown.planned_start)
        const ends_at = toDateTimeInputValue(shown.planned_end)
        const startTs = dateTimeInputToTimestamp(starts_at)
        const endTs = dateTimeInputToTimestamp(ends_at)
        // The length the dates give, as the watchers above would set it.
        const fromDates = startTs !== null && endTs !== null ? planLengthBetween(startTs, endTs) : null
        filled = {
            label: sprint.label ?? sprint.display_name,
            goal: sprint.goal ?? '',
            plan_length: fromDates ?? sprint.plan_length ?? '',
            ends_at,
            starts_at,
            capacity_points: sprint.capacity_points != null ? String(sprint.capacity_points) : '',
            capacity_hours: sprint.capacity_hours != null ? String(sprint.capacity_hours) : '',
            overdue_after: sprint.overdue_after ?? '',
            notes: sprint.notes ?? '',
            skip_defaults: false,
        }
        Object.assign(form, filled)
        endBeforeLength = null
    }

    /**
     * The plan length to send. An end date replaces the length, and the
     * length worked out from the dates ("2w 1d 2h") is not one the server
     * takes. Text that is no length goes along, so the server refuses it.
     */
    function lengthToSend(): string {
        const length = toTrimmedString(form.plan_length)
        return form.ends_at && isPlanLength(length) ? '' : length
    }

    function edited(...fields: Array<keyof SprintFormState>): boolean {
        return fields.some((field) => !filled || form[field] !== filled[field])
    }

    /**
     * The start or end to send. One the sprint holds as a date without a
     * time stays a date while it is at midnight, so it doesn't become this
     * browser's midnight.
     */
    function timeToSend(value: string, plain?: string): string | null {
        return plain && value.endsWith('T00:00') ? value.slice(0, 'YYYY-MM-DD'.length) : fromDateTimeInputValue(value)
    }

    /** Create payload with only the fields that were filled in. */
    function createPayload(label: string): SprintCreateRequest {
        const payload: SprintCreateRequest = { label }
        const goal = toTrimmedString(form.goal)
        if (goal) payload.goal = goal
        const planLength = lengthToSend()
        if (planLength) payload.plan_length = planLength
        const endsAt = fromDateTimeInputValue(form.ends_at)
        if (endsAt) payload.ends_at = endsAt
        const startsAt = fromDateTimeInputValue(form.starts_at)
        if (startsAt) payload.starts_at = startsAt
        const overdueAfter = toTrimmedString(form.overdue_after)
        if (overdueAfter) payload.overdue_after = overdueAfter
        const notes = toStringValue(form.notes)
        if (notes.trim()) payload.notes = notes
        const capacityPoints = parseNumberInput(form.capacity_points)
        if (capacityPoints !== null) payload.capacity_points = capacityPoints
        const capacityHours = parseNumberInput(form.capacity_hours)
        if (capacityHours !== null) payload.capacity_hours = capacityHours
        if (form.skip_defaults) payload.skip_defaults = true
        return payload
    }

    /** The fields saved one by one, as the server takes them. */
    function plainFields(state: SprintFormState) {
        return {
            label: toTrimmedString(state.label),
            goal: toTrimmedString(state.goal),
            notes: toStringValue(state.notes),
            capacity_points: parseNumberInput(state.capacity_points),
            capacity_hours: parseNumberInput(state.capacity_hours),
            overdue_after: toTrimmedString(state.overdue_after),
        }
    }

    /**
     * Update payload with only the fields the user changed; blanks clear the
     * stored value. Someone else may have changed the others since the form
     * opened, and an older sprint may hold values the server would refuse.
     * Start, end and plan length go together.
     */
    function updatePayload(sprint: number): SprintUpdateRequest {
        const before = filled && plainFields(filled)
        const changed = Object.entries(plainFields(form)).filter(
            ([field, value]) => value !== before?.[field as keyof typeof before],
        )
        const payload: SprintUpdateRequest = { sprint, ...Object.fromEntries(changed) }
        if (edited('starts_at', 'ends_at', 'plan_length')) {
            payload.plan_length = lengthToSend()
            payload.ends_at = timeToSend(form.ends_at, plainDates.planned_end ?? plainDates.computed_end) ?? ''
            payload.starts_at = timeToSend(form.starts_at, plainDates.planned_start) ?? ''
        }
        return payload
    }

    return { form, resetForm, fillFormFromSprint, createPayload, updatePayload }
}
