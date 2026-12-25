import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import type { SprintListItem, SprintSummaryReportResponse } from '../api/types'
import SprintAnalyticsDialog from '../components/analytics/SprintAnalyticsDialog.vue'
import SprintHealthWidget from '../components/analytics/SprintHealthWidget.vue'
import SprintMeta from '../components/sprints/SprintMeta.vue'
import { useSprintForm } from '../composables/useSprintForm'
import { buildSprintSchedule } from '../utils/sprintCalendar'

// The UI tests run in America/Los_Angeles (view/vitest.config.ts); these
// sprints come from a server in Europe/Berlin, whose midnight is 15:00 the
// day before here.
const instants = {
    planned_start: '2026-12-20T23:00:00+00:00',
    planned_end: '2026-12-24T23:00:00+00:00',
    actual_start: '2026-12-20T23:00:00+00:00',
    computed_end: '2026-12-24T23:00:00+00:00',
}
const dates = {
    planned_start: '2026-12-21',
    planned_end: '2026-12-25',
    actual_start: '2026-12-21',
    computed_end: '2026-12-25',
}

function sprint(over: Partial<SprintListItem> = {}): SprintListItem {
    return { id: 1, display_name: 'Winter', state: 'active', ...instants, ...over }
}

function day(date: number) {
    return new Date(2026, 11, date).toLocaleDateString(undefined, { dateStyle: 'medium' })
}

function moment(iso: string) {
    return new Date(iso).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

function summary(over: object = {}): SprintSummaryReportResponse {
    return {
        status: 'ok',
        sprint: { id: 1, status: 'active', sprint: {} },
        lifecycle: { status: 'active', state: 'active', ...instants, ...over },
        metrics: { tasks: { committed: 0, done: 0, remaining: 0, completion_ratio: 0 }, blocked: 0 },
        timeline: {},
        blocked_tasks: [],
    }
}

function headerText(item: SprintListItem) {
    return mount(SprintMeta, { props: { sprint: item } })
        .text()
        .replace(/\s+/g, ' ')
}

function healthRows(value: SprintSummaryReportResponse) {
    const rows = mount(SprintHealthWidget, { props: { summary: value } }).findAll('dl div')
    return Object.fromEntries(rows.map((row) => [row.get('dt').text(), row.get('dd').text()]))
}

function historyText(value: SprintSummaryReportResponse) {
    const wrapper = mount(SprintAnalyticsDialog, {
        props: {
            open: true,
            activeTab: 'history',
            summary: value,
            selectedSprintId: 1,
            sprintOptions: [],
            burndownMetric: 'tasks',
            velocityMetric: 'tasks',
        } as never,
        global: { stubs: { teleport: true } },
    })
    const text = wrapper.text()
    wrapper.unmount()
    return text
}

describe('sprint dates without a time, browser west of the server (DEV-1799)', () => {
    it('the sprint header shows them as given', () => {
        const text = headerText(sprint({ dates }))
        expect(text).toContain(`Started${day(21)}`)
        expect(text).toContain(`Planned end${day(25)}`)
        expect(headerText(sprint({ dates, actual_start: undefined }))).toContain(`Planned start${day(21)}`)
        const closed = sprint({
            actual_end: '2026-12-23T23:00:00+00:00',
            dates: { ...dates, actual_end: '2026-12-24' },
        })
        expect(headerText(closed)).toContain(`Completed${day(24)}`)
    })

    it('health and history show them without a time', () => {
        const rows = healthRows(summary({ dates }))
        expect(rows['Start']).toBe(day(21))
        expect(rows['End (planned)']).toBe(day(25))
        expect(rows['End (actual)']).toBe(day(25))
        const text = historyText(summary({ dates }))
        expect(text).toContain(day(21))
        expect(text).toContain(day(25))
        expect(text).not.toContain(day(20))
        expect(text).not.toContain(day(24))
    })

    it('the calendar puts them on their days', () => {
        const days = Object.keys(
            buildSprintSchedule([sprint({ dates })], new Date(2026, 11, 1), new Date(2026, 11, 31)),
        ).sort()
        expect(days[0]).toBe('2026-12-21')
        expect(days[days.length - 1]).toBe('2026-12-25')
    })

    it('timestamps with a time stay in the browser zone', () => {
        const text = headerText(sprint())
        expect(text).toContain(`Started${day(20)}`)
        expect(text).toContain(`Planned end${day(24)}`)
        expect(healthRows(summary())['Start']).toBe(moment(instants.actual_start))
        expect(historyText(summary())).toContain(moment(instants.planned_end))
        // One of each: only the date is taken as given.
        const mixed = headerText(sprint({ dates: { planned_end: '2026-12-25' } }))
        expect(mixed).toContain(`Started${day(20)}`)
        expect(mixed).toContain(`Planned end${day(25)}`)
    })

    it('the edit form shows them, and saves them as dates while they are at midnight', () => {
        const { form, fillFormFromSprint, updatePayload } = useSprintForm()
        fillFormFromSprint(sprint({ dates }))
        expect([form.starts_at, form.ends_at]).toEqual(['2026-12-21T00:00', '2026-12-25T00:00'])

        form.ends_at = '2026-12-28T00:00'
        expect(updatePayload(1, 'Winter')).toMatchObject({ starts_at: '2026-12-21', ends_at: '2026-12-28' })
        form.ends_at = '2026-12-28T18:00'
        expect(updatePayload(1, 'Winter')).toMatchObject({
            starts_at: '2026-12-21',
            ends_at: new Date(2026, 11, 28, 18).toISOString(),
        })
    })

    it('the edit form sends the end a length gives as a date when the start is one', () => {
        const { form, fillFormFromSprint, updatePayload } = useSprintForm()
        fillFormFromSprint({
            id: 1,
            display_name: 'Winter',
            state: 'pending',
            plan_length: '1w',
            planned_start: instants.planned_start,
            computed_end: '2026-12-27T23:00:00+00:00',
            dates: { planned_start: '2026-12-21', computed_end: '2026-12-28' },
        })
        form.ends_at = '2026-12-30T00:00'
        expect(updatePayload(1, 'Winter')).toMatchObject({ starts_at: '2026-12-21', ends_at: '2026-12-30' })
    })

    it('the edit form keeps timestamps as timestamps, and forgets the last sprint', () => {
        const { form, fillFormFromSprint, updatePayload, resetForm, createPayload } = useSprintForm()
        fillFormFromSprint(sprint({ dates }))
        fillFormFromSprint(sprint())
        expect(form.starts_at).toBe('2026-12-20T15:00')
        form.starts_at = '2026-12-20T00:00'
        expect(updatePayload(1, 'Winter').starts_at).toBe(new Date(2026, 11, 20).toISOString())

        fillFormFromSprint(sprint({ dates }))
        resetForm()
        form.starts_at = '2026-12-21T00:00'
        expect(createPayload('New').starts_at).toBe(new Date(2026, 11, 21).toISOString())
    })
})
