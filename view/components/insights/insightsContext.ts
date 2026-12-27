import { computed, inject, provide, type ComputedRef, type InjectionKey, type Ref } from 'vue'
import { useRouter } from 'vue-router'
import type { InsightsCompletedTask, InsightsOpenTask, InsightsPeriodStats, InsightsResponse } from '../../api/types'
import { useTaskPanelController } from '../../composables/useTaskPanelController'
import { countRows, type BreakdownRow } from '../../utils/breakdown'
import { required } from '../../utils/lookup'
import {
    bucketLabel,
    changeRatio,
    countBy,
    DAY_MS,
    effortTotals,
    formatDays,
    orderByConfigured,
    parseDue,
    PERIOD_OPTIONS,
    roundTenth,
    type Bucket,
    type BucketUnit,
    type CountEntry,
    type PeriodKey,
    type Range,
} from '../../utils/insightsMetrics'
import type { BarRow, StatDelta } from './insightsTypes'

// -- Formatting (pure) ----------------------------------------------------------
const numberFormat = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 })
export function fmt(value: number, digits = 0): string {
    const factor = 10 ** digits
    return numberFormat.format(Math.round(value * factor) / factor)
}
export function pct(ratio: number): string {
    return `${Math.round(ratio * 100)}%`
}
/** `part` as a share of `whole`, or null when `whole` is 0. */
export function share(part: number, whole: number): number | null {
    return whole > 0 ? part / whole : null
}
export const dayFormat = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' })
export function formatDue(value: string | null | undefined): string {
    const at = parseDue(value)
    return at === null ? value || '—' : dayFormat.format(at)
}
/** Local-midnight timestamp for a `YYYY-MM-DD` day. */
export function localDay(value: string): number {
    return new Date(`${value}T00:00:00`).getTime()
}
/** The local `YYYY-MM-DD` day containing `at`. */
export function toDay(at: number): string {
    const date = new Date(at)
    const pad = (n: number) => String(n).padStart(2, '0')
    return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`
}
/** Summed effort, e.g. "12h + 5pt", or "—" when nothing is estimated. */
export function effortText(list: ReadonlyArray<{ effort?: string | null }>): string {
    const totals = effortTotals(list)
    const parts = []
    if (totals.hours) parts.push(`${Math.round(totals.hours)}h`)
    if (totals.points) parts.push(`${roundTenth(totals.points)}pt`)
    return parts.join(' + ') || '—'
}
/** The median of `values`, or null when there are none. */
export function median(values: ReadonlyArray<number | null | undefined>): number | null {
    const sorted = values.filter((value): value is number => typeof value === 'number').sort((a, b) => a - b)
    if (!sorted.length) return null
    const rank = (sorted.length - 1) / 2
    const low = sorted[Math.floor(rank)] ?? 0
    const high = sorted[Math.ceil(rank)] ?? low
    return low + (high - low) * (rank - Math.floor(rank))
}
/** Rows for a hover card, or null when there is nothing to break down. */
export function entryRows(entries: readonly CountEntry[], total: number): BreakdownRow[] | null {
    return countRows(
        entries.map(({ key, count }) => ({ key, label: key, count })),
        total,
    )
}
/** Rows whose key has no matching Tasks-list filter are not clickable. */
export function rows(entries: CountEntry[], mutedKey = '(none)', clickable = true): BarRow[] {
    return entries.map((entry) => ({
        key: entry.key,
        label: entry.key,
        value: entry.count,
        muted: entry.key === mutedKey,
        clickable: clickable && entry.key !== mutedKey,
    }))
}

/** A search term for tasks with the whole `tag`. Characters with a meaning in the pattern or the search box are escaped. */
function wholeTagTerm(tag: string): string {
    const pattern = tag.replace(
        /[^\p{L}\p{M}\p{N}_-]/gu,
        (char) => `\\x{${required(char.codePointAt(0), 'code point').toString(16)}}`,
    )
    return `tag:/^${pattern}$/`
}

/**
 * Tasks must carry every `has` and `needs` kind, so a drill-down extends the page's own list. A `tags` filter means any
 * of its tags, so next to the page's own one the clicked tag becomes a search term (DEV-2197). Other filters are replaced.
 */
function addFilter(target: Record<string, string>, key: string, value: string) {
    if (key === 'tags' && target.tags) {
        // A leading `=` already asks for the whole tag (DEV-2190).
        target.q = [target.q, wholeTagTerm(value.replace(/^=/, ''))].filter(Boolean).join(' ')
        return
    }
    const extend = (key === 'has' || key === 'needs') && target[key]
    target[key] = extend ? [...new Set(`${target[key]},${value}`.split(','))].join(',') : value
}

// -- Shared state for the lenses -------------------------------------------------
export type PeriodChoice = PeriodKey | 'custom'
/** An open task as `GET /api/insights` returns it: no history, comments or description. */
export type OpenTask = InsightsOpenTask

export interface InsightsInput {
    /** The latest answer of `GET /api/insights`; kept while a reload runs or fails. */
    data: Readonly<Ref<InsightsResponse | null>>
    project: Readonly<Ref<string>>
    /** Current filter-bar values, carried into Tasks-list drill-downs. */
    filter: Readonly<Ref<Record<string, string>>>
    statuses: Readonly<Ref<string[]>>
    priorities: Readonly<Ref<string[]>>
    types: Readonly<Ref<string[]>>
    period: Readonly<Ref<PeriodChoice>>
    customFrom: Readonly<Ref<string>>
    customTo: Readonly<Ref<string>>
    /** The signed-in person, for "My work". */
    me: Readonly<Ref<string>>
    now: Readonly<Ref<number>>
}

type TaskKey = (task: OpenTask) => string | string[] | null | undefined
interface OpenRowsOptions {
    list?: readonly OpenTask[]
    order?: readonly string[]
    /** The key of tasks without a value. */
    blank?: string
    /** A bar's parts; per status by default. */
    partsOf?: (list: readonly OpenTask[]) => BreakdownRow[] | null
}

export interface InsightsContext extends InsightsInput {
    customRange: ComputedRef<Range | null>
    range: ComputedRef<Range>
    /** The equally long period before `range`; null for all time. */
    prevRange: ComputedRef<Range | null>
    periodLabel: ComputedRef<string>
    buckets: ComputedRef<Bucket[]>
    bucketLabels: ComputedRef<string[]>
    bucketPartial: ComputedRef<boolean[]>
    bucketUnit: ComputedRef<BucketUnit>

    open: ComputedRef<OpenTask[]>
    /** Tasks completed in the period, newest first. */
    completed: ComputedRef<InsightsCompletedTask[]>
    /** Counts and percentiles for the period and the one before it. */
    stats: ComputedRef<InsightsPeriodStats>
    prevStats: ComputedRef<InsightsPeriodStats>
    series: ComputedRef<InsightsResponse['series']>
    overdue: ComputedRef<OpenTask[]>
    /** Today through seven days out, as the server's `due_within=7`: Overdue ends yesterday (DEV-1474). */
    dueNext7Days: ComputedRef<OpenTask[]>
    noDueDate: ComputedRef<OpenTask[]>
    /** In an active status: started, not waiting and not done. */
    wip: ComputedRef<OpenTask[]>
    /** In a waiting status (Blocked, HelpNeeded): apart from work in progress (DEV-1466). */
    waiting: ComputedRef<OpenTask[]>
    openByStatus: ComputedRef<BarRow[]>
    openByTag: ComputedRef<BarRow[]>

    /** `list` per status, in the configured order, for the hover card of its number. */
    statusParts(list: readonly OpenTask[]): BreakdownRow[] | null
    /** Bars of open work by `keyOf`, in the configured `order` if given, each with its parts. */
    openRows(keyOf: TaskKey, options?: OpenRowsOptions): BarRow[]
    /** Count rows for `list` by priority, highest first. */
    priorityRows(list: OpenTask[]): BarRow[]
    /** Days since work on an in-progress task started. */
    startedDays(task: OpenTask): number
    /** Days a waiting task has waited. */
    waitedDays(task: OpenTask): number
    /** Change vs the previous period; `goodWhen` says which direction is good news. */
    delta(current: number, previous: number, goodWhen: 'up' | 'down' | null, digits?: number): StatDelta | null
    /** Change in a duration vs the previous period (shorter is better). */
    durationDelta(current: number | null, previous: number | null): StatDelta | null
    /** Open the Tasks list with the current filters plus `extra`; `openOnly` adds `has:open`. */
    openTasks(extra: Record<string, string>, openOnly?: boolean): void
    openTask(id: string): void
}

const INSIGHTS_KEY: InjectionKey<InsightsContext> = Symbol('insights')

const NO_STATS: InsightsPeriodStats = {
    created: 0,
    completed: 0,
    wont_do: 0,
    lead_p50: null,
    cycle_p50: null,
    cycle_p85: null,
    with_due: 0,
    on_time: 0,
    bugs_reported: 0,
    bugs_fixed: 0,
    bug_fix_p50: null,
    reopened: 0,
    flow_efficiency: null,
}
const NO_SERIES: InsightsResponse['series'] = {
    created: [],
    completed: [],
    bugs_reported: [],
    bugs_fixed: [],
    open: [],
    open_bugs: [],
}

/** Build the shared Insights state and provide it to the lens components. */
export function provideInsights(input: InsightsInput): InsightsContext {
    const router = useRouter()
    const { openTaskPanel } = useTaskPanelController()
    const { data, project, filter, statuses, priorities, period, customFrom, customTo, now } = input

    // -- Time: the server's range and buckets; an estimate until it answers ----------
    const customRange = computed<Range | null>(() => {
        if (!customFrom.value || !customTo.value) return null
        const start = localDay(customFrom.value)
        const end = new Date(localDay(customTo.value))
        end.setDate(end.getDate() + 1)
        return end.getTime() > start ? { start, end: end.getTime() } : null
    })
    const range = computed<Range>(() => {
        if (data.value) return data.value.range
        if (period.value === 'custom' && customRange.value) return customRange.value
        const days = PERIOD_OPTIONS.find((option) => option.value === period.value)?.days ?? 30
        return { start: now.value - days * DAY_MS, end: now.value }
    })
    const prevRange = computed<Range | null>(() => data.value?.previous ?? null)
    const comparable = computed(() => !!data.value?.previous_stats)
    const shortDay = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', year: 'numeric' })
    const periodLabel = computed(() => {
        if (period.value === 'custom') {
            return customRange.value
                ? `${shortDay.format(customRange.value.start)} – ${shortDay.format(customRange.value.end - 1)}`
                : 'Custom range'
        }
        return required(
            PERIOD_OPTIONS.find((option) => option.value === period.value),
            `period option ${period.value}`,
        ).label
    })
    /** "previous 30 days", "previous period" for comparisons. */
    const previousLabel = computed(() =>
        period.value === 'custom'
            ? 'previous period'
            : `previous ${periodLabel.value.replace(/^Last /, '').toLowerCase()}`,
    )
    const bucketUnit = computed<BucketUnit>(() => data.value?.unit ?? 'day')
    const buckets = computed<Bucket[]>(() =>
        (data.value?.buckets ?? []).map((bucket) => ({
            ...bucket,
            label: bucketLabel(bucket.start, bucketUnit.value),
        })),
    )
    const bucketLabels = computed(() => buckets.value.map((bucket) => bucket.label))
    const bucketPartial = computed(() => buckets.value.map((bucket) => bucket.partial))

    // -- Open and completed work ---------------------------------------------------
    const open = computed<OpenTask[]>(() => data.value?.open ?? [])
    const completed = computed(() => data.value?.completed ?? [])
    const stats = computed(() => data.value?.current ?? NO_STATS)
    const prevStats = computed(() => data.value?.previous_stats ?? NO_STATS)
    const series = computed(() => data.value?.series ?? NO_SERIES)
    const overdue = computed(() => open.value.filter((task) => task.due_bucket === 'overdue'))
    const dueNext7Days = computed(() =>
        open.value.filter((task) => task.due_bucket === 'today' || task.due_bucket === 'soon'),
    )
    const noDueDate = computed(() => open.value.filter((task) => !task.due_date))
    const wip = computed(() => open.value.filter((task) => task.started_at != null))
    const waiting = computed(() => open.value.filter((task) => task.waiting))

    // -- Breakdowns used by several lenses -----------------------------------------
    const byStatus = (list: readonly OpenTask[]) =>
        orderByConfigured(
            countBy(list, (task) => task.status),
            statuses.value,
        )
    const byPriority = (list: readonly OpenTask[]) =>
        orderByConfigured(
            countBy(list, (task) => task.priority),
            [...priorities.value].reverse(),
        )
    function statusParts(list: readonly OpenTask[]) {
        return entryRows(byStatus(list), list.length)
    }
    function openRows(keyOf: TaskKey, options: OpenRowsOptions = {}): BarRow[] {
        const { list = open.value, order, blank = '(none)', partsOf = statusParts } = options
        const members = new Map<string, OpenTask[]>()
        for (const task of list)
            for (const { key } of countBy([task], keyOf, blank)) {
                const group = members.get(key)
                if (group) group.push(task)
                else members.set(key, [task])
            }
        const counts = countBy(list, keyOf, blank)
        return rows(order ? orderByConfigured(counts, order) : counts, blank).map((row) => ({
            ...row,
            breakdown: partsOf(members.get(row.key) ?? []),
        }))
    }
    const openByStatus = computed(() =>
        openRows((task) => task.status, {
            order: statuses.value,
            partsOf: (list) => entryRows(byPriority(list), list.length),
        }),
    )
    const openByTag = computed(() => openRows((task) => (task.tags?.length ? task.tags : null), { blank: 'No tag' }))
    function priorityRows(list: OpenTask[]): BarRow[] {
        return openRows((task) => task.priority, { list, order: [...priorities.value].reverse() })
    }
    function startedDays(task: OpenTask): number {
        return task.started_at == null ? 0 : Math.max(0, (now.value - task.started_at) / DAY_MS)
    }
    function waitedDays(task: OpenTask): number {
        return task.waiting_since == null ? 0 : Math.max(0, (now.value - task.waiting_since) / DAY_MS)
    }

    // -- Comparisons ---------------------------------------------------------------
    function delta(current: number, previous: number, goodWhen: 'up' | 'down' | null, digits = 0): StatDelta | null {
        if (!comparable.value) return null
        const ratio = changeRatio(current, previous)
        const direction = current > previous ? 'up' : current < previous ? 'down' : 'flat'
        const tone = direction === 'flat' || !goodWhen ? 'neutral' : direction === goodWhen ? 'good' : 'bad'
        const vs = `vs ${previousLabel.value}`
        if (direction === 'flat') return { text: `No change ${vs}`, direction, tone }
        const word = direction === 'up' ? 'Up' : 'Down'
        // Percentages of tiny baselines mislead ("1300%"); show the difference instead.
        const amount =
            ratio === null || previous < 10 ? fmt(Math.abs(current - previous), digits) : pct(Math.abs(ratio))
        return { text: `${word} ${amount} ${vs}`, direction, tone }
    }
    function durationDelta(current: number | null, previous: number | null): StatDelta | null {
        if (!comparable.value || current === null || previous === null) return null
        const direction = current > previous ? 'up' : current < previous ? 'down' : 'flat'
        return {
            text:
                direction === 'flat'
                    ? 'No change'
                    : `${direction === 'up' ? 'Up' : 'Down'} from ${formatDays(previous)}`,
            direction,
            tone: direction === 'flat' ? 'neutral' : direction === 'down' ? 'good' : 'bad',
        }
    }

    // -- Navigation ----------------------------------------------------------------
    function openTasks(extra: Record<string, string>, openOnly = false) {
        const target: Record<string, string> = { ...filter.value }
        if (project.value) target.project = project.value
        for (const [key, value] of Object.entries(extra)) if (value) addFilter(target, key, value)
        // By each project's own `issue.done_states`, as the counts: a status name can be done in one project only (DEV-1894).
        if (openOnly) addFilter(target, 'has', 'open')
        void router.push({ path: '/', query: target })
    }
    function openTask(id: string) {
        openTaskPanel({ taskId: id })
    }

    const context: InsightsContext = {
        ...input,
        customRange,
        range,
        prevRange,
        periodLabel,
        buckets,
        bucketLabels,
        bucketPartial,
        bucketUnit,
        open,
        completed,
        stats,
        prevStats,
        series,
        overdue,
        dueNext7Days,
        noDueDate,
        wip,
        waiting,
        openByStatus,
        openByTag,
        statusParts,
        openRows,
        priorityRows,
        startedDays,
        waitedDays,
        delta,
        durationDelta,
        openTasks,
        openTask,
    }
    provide(INSIGHTS_KEY, context)
    return context
}

export function useInsights(): InsightsContext {
    const context = inject(INSIGHTS_KEY, null)
    if (!context) throw new Error('Insights lenses must be rendered inside the Insights page')
    return context
}
