import { describe, expect, it } from 'vitest'
import { nextTick, ref } from 'vue'
import type { SprintListItem, TaskDTO } from '../api/types'
import { useSprintWindow } from '../composables/sprints/useSprintWindow'
import { type SprintFormState, useSprintForm } from '../composables/useSprintForm'
import {
    addPlanLength,
    clampPageOffset,
    formatElapsedDuration,
    normalizeSprintMembership,
    pageOffset,
    pageSlice,
    parseDurationToMs,
    parseNumberInput,
    planLengthBetween,
    sprintMembershipMatches,
} from '../utils/sprintPlanning'

const HOUR = 3_600_000
const DAY = 24 * HOUR

describe('sprintPlanning', () => {
    it('parses durations in any supported unit and rejects nonsense', () => {
        expect(parseDurationToMs('2w')).toBe(14 * DAY)
        expect(parseDurationToMs('1d 6 hours')).toBe(DAY + 6 * HOUR)
        expect(parseDurationToMs('90 minutes')).toBe(1.5 * HOUR)
        expect(parseDurationToMs('soon')).toBeNull()
        expect(parseDurationToMs('3 fortnights')).toBeNull()
        expect(parseDurationToMs('')).toBeNull()
    })

    it('reads a zero duration, but not as a plan length', () => {
        for (const zero of ['0h', '0d', '0 weeks']) {
            expect(parseDurationToMs(zero), zero).toBe(0)
            expect(addPlanLength(Date.now(), zero), zero).toBeNull()
        }
        expect(parseDurationToMs('0 fortnights')).toBeNull()
    })

    it.each(['1,5d', '-2w', '2w foo', '3x 2d', '+2w', '1.5.2d', '2w 3'])('reads no part of %s', (text) => {
        expect(parseDurationToMs(text)).toBeNull()
        expect(addPlanLength(Date.now(), text)).toBeNull()
    })

    it('formats plan lengths and elapsed times', () => {
        const start = new Date(2026, 5, 1, 9, 0).getTime()
        expect(planLengthBetween(start, start + 15 * DAY + 2 * HOUR)).toBe('2w 1d 2h')
        expect(planLengthBetween(start, start + 10_000)).toBe('1m')
        expect(planLengthBetween(start, start)).toBe('')
        expect(formatElapsedDuration(3 * DAY + 4 * HOUR + 5 * 60_000)).toBe('3d 4h')
        expect(formatElapsedDuration(DAY + 5 * 60_000)).toBe('1d 5m')
        expect(formatElapsedDuration(30_000)).toBe('<1m')
    })

    it('normalizes sprint membership and compares it order-insensitively', () => {
        expect(normalizeSprintMembership([3, '1', 3, -2, 'x'])).toEqual([1, 3])
        expect(normalizeSprintMembership(null)).toEqual([])
        const task = (sprints: unknown) => ({ id: 'A-1', sprints }) as unknown as TaskDTO
        expect(sprintMembershipMatches(task([2, 1]), task([1, 2]))).toBe(true)
        expect(sprintMembershipMatches(null, task([]))).toBe(true)
        expect(sprintMembershipMatches(task([1]), task([1, 2]))).toBe(false)
    })

    it('reads number inputs', () => {
        expect(parseNumberInput(' 12 ')).toBe(12)
        expect(parseNumberInput('')).toBeNull()
        expect(parseNumberInput('abc')).toBeNull()
    })
})

describe('start delay of a late sprint', () => {
    const delay = (overdue_after: string | null, fallback = '', late = 7 * DAY) => {
        const sprint = { id: 1, planned_start: new Date(Date.now() - late).toISOString(), overdue_after }
        const { startDelayLookup } = useSprintWindow(ref([sprint as SprintListItem]), ref({ overdue_after: fallback }))
        return startDelayLookup.value.get(1)
    }

    it('is danger as soon as a grace period of zero applies', () => {
        for (const zero of ['0h', '0d']) {
            expect(delay(zero), zero).toMatchObject({ severity: 'danger', limitLabel: zero })
            expect(delay(null, zero), `default ${zero}`).toMatchObject({ severity: 'danger', limitLabel: zero })
        }
        expect(delay('0h', '4w')?.severity).toBe('danger')
        expect(delay('0h', '', -HOUR)).toBeUndefined()
    })

    it('is a warning within the grace period, without one, or when it cannot be read', () => {
        expect(delay('1h')?.severity).toBe('danger')
        expect(delay('2w')?.severity).toBe('warning')
        expect(delay('2w', '0h')?.severity).toBe('warning')
        expect(delay(null)).toMatchObject({ severity: 'warning', limitLabel: undefined })
        expect(delay('soon')?.severity).toBe('warning')
    })
})

// March 2 -> 30 crosses both the US (Mar 8) and EU (Mar 29) clock change; in a
// zone without daylight saving these still hold, there is just no change to cross.
describe('plan lengths across a daylight-saving change', () => {
    const start = new Date(2026, 2, 2, 9, 0).getTime()
    const fourWeeksLater = new Date(2026, 2, 30, 9, 0).getTime()

    it('adds weeks and days on the calendar, keeping the time of day', () => {
        expect(addPlanLength(start, '4w')).toBe(fourWeeksLater)
        expect(addPlanLength(start, '27d 6h')).toBe(new Date(2026, 2, 29, 15, 0).getTime())
        expect(addPlanLength(start, 'soon')).toBeNull()
    })

    it('describes a span of whole local days in weeks and days', () => {
        expect(planLengthBetween(start, fourWeeksLater)).toBe('4w')
        expect(planLengthBetween(start, new Date(2026, 2, 30, 8, 30).getTime())).toBe('3w 6d 23h 30m')
    })

    it('does not count an extra day on a 25-hour day', () => {
        const autumn = new Date(2026, 9, 20, 9, 0).getTime()
        const nextMonth = new Date(2026, 10, 3, 8, 59).getTime()
        expect(planLengthBetween(autumn, nextMonth)).toBe('1w 6d 23h 59m')
    })
})

describe('paging helpers', () => {
    it('clamps page offsets to the pages that exist', () => {
        expect(pageOffset(120, 3, 50)).toBe(100)
        expect(pageOffset(120, 9, 50)).toBe(100)
        expect(pageOffset(0, 2, 50)).toBe(0)
        expect(clampPageOffset(100, 60, 50)).toBe(50)
        expect(clampPageOffset(50, 0, 50)).toBe(0)
        expect(clampPageOffset(50, 120, 50)).toBe(50)
    })

    it('returns the same list when it fits on one page', () => {
        const list = [1, 2, 3]
        expect(pageSlice(list, 0, 5)).toBe(list)
        expect(pageSlice([1, 2, 3, 4, 5], 2, 2)).toEqual([3, 4])
    })
})

describe('useSprintForm', () => {
    it('ends a four-week sprint at the same time of day across a clock change', async () => {
        const { form } = useSprintForm()
        form.starts_at = '2026-03-02T09:00'
        form.plan_length = '4w'
        await nextTick()
        expect(form.ends_at).toBe('2026-03-30T09:00')
        form.ends_at = '2026-03-23T09:00'
        await nextTick()
        expect(form.plan_length).toBe('3w')
    })

    it('keeps start, end and plan length in step', async () => {
        const { form } = useSprintForm()
        form.starts_at = '2026-06-01T09:00'
        form.plan_length = '1w'
        await nextTick()
        expect(form.ends_at).toBe('2026-06-08T09:00')

        form.ends_at = '2026-06-15T09:00'
        await nextTick()
        expect(form.plan_length).toBe('2w')
    })

    it('builds create payloads from filled fields only and update payloads that clear blanks', () => {
        const { form, createPayload, updatePayload } = useSprintForm()
        form.label = 'S1'
        form.goal = '  Ship it '
        form.capacity_points = '20'
        form.notes = '  keep  '
        expect(createPayload('S1')).toEqual({ label: 'S1', goal: 'Ship it', capacity_points: 20, notes: '  keep  ' })
        expect(updatePayload(4)).toMatchObject({
            sprint: 4,
            label: 'S1',
            goal: 'Ship it',
            plan_length: '',
            ends_at: '',
            capacity_hours: null,
        })
    })

    it('leaves the length out when an end is sent, and keeps text it cannot read', async () => {
        const { form, createPayload } = useSprintForm()
        form.starts_at = '2026-06-01T09:00'
        form.ends_at = '2026-06-16T11:00'
        await nextTick()
        expect(form.plan_length).toBe('2w 1d 2h')
        expect(createPayload('S1').plan_length).toBeUndefined()
        expect(createPayload('S1').ends_at).toBeTruthy()

        form.plan_length = 'banana'
        await nextTick()
        expect(createPayload('S1').plan_length).toBe('banana')
    })

    it('sends dates and the grace period only when they were edited', async () => {
        const { form, fillFormFromSprint, updatePayload } = useSprintForm()
        fillFormFromSprint({
            id: 4,
            display_name: 'Old',
            label: 'Old',
            planned_start: '2026-06-15T09:00:30Z',
            planned_end: '2026-06-01T09:00:00Z',
            overdue_after: 'xx',
        } as SprintListItem)
        await nextTick()
        form.label = 'Renamed'
        const renamed = updatePayload(4)
        for (const field of ['starts_at', 'ends_at', 'plan_length', 'overdue_after']) {
            expect(renamed).not.toHaveProperty(field)
        }

        form.ends_at = '2026-07-01T09:00'
        form.overdue_after = ''
        await nextTick()
        const edited = updatePayload(4)
        expect(edited.starts_at).toBeTruthy()
        expect(edited.ends_at).toBeTruthy()
        expect(edited.plan_length).toBe('')
        expect(edited.overdue_after).toBe('')
    })

    describe('an edit sends only what the user changed (DEV-2283)', () => {
        function opened(over: Partial<SprintListItem> = {}) {
            const state = useSprintForm()
            state.fillFormFromSprint({
                id: 4,
                display_name: 'Old',
                label: 'Old',
                goal: 'old goal',
                notes: 'old notes',
                capacity_points: 20,
                capacity_hours: 30,
                ...over,
            } as SprintListItem)
            return { ...state, payload: () => state.updatePayload(4) }
        }

        it.each([
            ['label', 'New', 'New'],
            ['goal', ' new goal ', 'new goal'],
            ['notes', 'new notes\n', 'new notes\n'],
            ['capacity_points', '25', 25],
            ['capacity_hours', '35', 35],
        ] as const)('%s', (field, typed, sent) => {
            const { form, payload } = opened()
            form[field] = typed
            expect(payload()).toEqual({ sprint: 4, [field]: sent })
        })

        it.each([
            ['goal', ''],
            ['notes', ''],
            ['capacity_points', null],
            ['capacity_hours', null],
        ] as const)('an emptied %s, to clear it', (field, sent) => {
            const { form, payload } = opened()
            form[field] = ''
            expect(payload()).toEqual({ sprint: 4, [field]: sent })
        })

        it('not a value typed again as it was', () => {
            const { form, payload } = opened()
            // A number input gives v-model a number.
            Object.assign(form, { label: 'Old ', goal: 'old goal ', capacity_points: 20, capacity_hours: 30 })
            expect(payload()).toEqual({ sprint: 4 })
        })

        it('not the shown name of a sprint without one', () => {
            const { form, payload } = opened({ display_name: 'Sprint 4', label: undefined })
            expect(form.label).toBe('Sprint 4')
            form.goal = 'new goal'
            expect(payload()).toEqual({ sprint: 4, goal: 'new goal' })
        })
    })

    describe('a length that is only partly one (DEV-2481)', () => {
        const start = '2027-01-04T09:00'
        const typedEnd = '2027-01-20T17:00'
        const partial = ['1,5d', '-2w', '2w foo', '3x 2d']

        /** Types into the length field key by key, as v-model sees it. */
        async function type(form: SprintFormState, text: string) {
            form.plan_length = ''
            await nextTick()
            for (const key of text) {
                form.plan_length += key
                await nextTick()
            }
        }

        function editing(planned_end?: string) {
            const state = useSprintForm()
            state.fillFormFromSprint({
                id: 4,
                display_name: 'S4',
                label: 'S4',
                planned_start: new Date(start).toISOString(),
                planned_end: planned_end && new Date(planned_end).toISOString(),
            } as SprintListItem)
            return state
        }

        it.each(partial)('%s sets no end and is sent, creating and editing', async (text) => {
            const created = useSprintForm()
            created.form.starts_at = start
            await type(created.form, text)
            expect(created.form).toMatchObject({ ends_at: '', plan_length: text })
            expect(created.createPayload('S')).toMatchObject({ plan_length: text })
            expect(created.createPayload('S')).not.toHaveProperty('ends_at')

            const edited = editing()
            await type(edited.form, text)
            expect(edited.form).toMatchObject({ ends_at: '', plan_length: text })
            expect(edited.updatePayload(4)).toMatchObject({ plan_length: text, ends_at: '' })
        })

        it.each(partial)('%s keeps an end the user typed or the sprint has', async (text) => {
            const ends_at = new Date(typedEnd).toISOString()
            const created = useSprintForm()
            created.form.starts_at = start
            created.form.ends_at = typedEnd
            await nextTick()
            await type(created.form, text)
            expect(created.form).toMatchObject({ ends_at: typedEnd, plan_length: text })
            expect(created.createPayload('S')).toMatchObject({ plan_length: text, ends_at })

            const edited = editing(typedEnd)
            await nextTick()
            await type(edited.form, text)
            expect(edited.form).toMatchObject({ ends_at: typedEnd, plan_length: text })
            expect(edited.updatePayload(4)).toMatchObject({ plan_length: text, ends_at })
        })

        it('keeps an end typed after a length set one', async () => {
            const { form } = useSprintForm()
            form.starts_at = start
            await type(form, '2w')
            form.ends_at = typedEnd
            await nextTick()
            await type(form, '1,5d')
            expect(form.ends_at).toBe(typedEnd)
        })

        it('sets no end when the start comes after the length', async () => {
            const { form } = useSprintForm()
            form.plan_length = '1,5d'
            form.starts_at = start
            await nextTick()
            expect(form).toMatchObject({ ends_at: '', plan_length: '1,5d' })
        })

        it.each([
            ['2w', '2027-01-18T09:00'],
            ['2W', '2027-01-18T09:00'],
            ['10d', '2027-01-14T09:00'],
            ['14 days', '2027-01-18T09:00'],
            ['1.5d', '2027-01-05T21:00'],
            ['2w 1d 2h', '2027-01-19T11:00'],
            ['1d 6 hours', '2027-01-05T15:00'],
            ['90 minutes', '2027-01-04T10:30'],
            ['27d 6h', '2027-01-31T15:00'],
        ])('%s ends at %s', async (text, end) => {
            for (const ownEnd of ['', typedEnd]) {
                const { form, createPayload } = useSprintForm()
                form.starts_at = start
                form.ends_at = ownEnd
                await nextTick()
                await type(form, text)
                expect(form).toMatchObject({ ends_at: end, plan_length: text })
                expect(createPayload('S')).not.toHaveProperty('plan_length')
            }
        })
    })
})
