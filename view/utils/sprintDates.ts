import type { SprintDates } from '../api/types'
import { formatDateTime, formatTaskDate, isPlainDate } from './date'

type SprintTimes = { [Field in keyof SprintDates]?: string | null }

/**
 * A sprint's times as people should see them: `YYYY-MM-DD` for one given
 * without a time, the same day in every time zone, else the timestamp. To
 * compare or sort, take the timestamps themselves.
 */
export function shownSprintTimes(sprint: SprintTimes & { dates?: SprintDates }): SprintTimes {
    const { planned_start, planned_end, actual_start, actual_end, computed_end } = sprint
    return { planned_start, planned_end, actual_start, actual_end, computed_end, ...sprint.dates }
}

/** One of {@link shownSprintTimes} as text: a plain date without a time. */
export function formatSprintTime(value?: string | null, opts?: { empty?: string }): string {
    if (isPlainDate(value)) return formatTaskDate(value, { dateStyle: 'medium' })
    return formatDateTime(value, { ...opts, mediumShort: true })
}
