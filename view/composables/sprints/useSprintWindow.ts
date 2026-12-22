import { computed, ref, watch, type Ref } from 'vue'
import type { SprintListItem } from '../../api/types'
import { safeTimestamp } from '../../utils/date'
import { recordId } from '../../utils/recordFolders'
import { formatElapsedDuration, parseDurationToMs, toTrimmedString } from '../../utils/sprintPlanning'
import { storageGet, storageSet } from '../../utils/storage'

type TimeRangeKey = 'current' | '30' | '90' | '180' | 'all'

const timeRangeStorageKey = 'lotar.sprints.window.v2'

const timeRangeChoices: { value: TimeRangeKey; label: string }[] = [
    { value: 'current', label: 'Current sprints' },
    { value: '30', label: 'Last 30 days' },
    { value: '90', label: 'Last 90 days' },
    { value: '180', label: 'Last 180 days' },
    { value: 'all', label: 'All time' },
]

function loadStoredTimeRange(): TimeRangeKey {
    const raw = storageGet(timeRangeStorageKey)
    if (raw === 'current' || raw === '30' || raw === '90' || raw === '180' || raw === 'all') {
        return raw
    }
    return 'current'
}

export function sprintStateKey(sprint: SprintListItem | null | undefined): string {
    return (sprint?.state || '').toLowerCase()
}

function sprintIsFuture(sprint: SprintListItem) {
    return sprintStateKey(sprint) === 'pending'
}

function sprintIsComplete(sprint: SprintListItem) {
    return sprintStateKey(sprint) === 'complete'
}

function sprintReferenceTimestamp(sprint: SprintListItem): number | null {
    return (
        safeTimestamp(sprint.actual_end ?? null) ??
        safeTimestamp(sprint.planned_end ?? null) ??
        safeTimestamp(sprint.computed_end ?? null) ??
        safeTimestamp(sprint.modified ?? null) ??
        safeTimestamp(sprint.created ?? null)
    )
}

export interface StartDelayInfo {
    elapsed: string
    severity: 'warning' | 'danger'
    limitLabel?: string
}

/** The sprints in planning order, those the chosen time range shows, and what the page says about each. */
export function useSprintWindow(
    sprints: Ref<SprintListItem[]>,
    sprintDefaults: Ref<{ overdue_after?: string | null } | null | undefined>,
) {
    const allowClosed = ref(false)
    const timeRange = ref<TimeRangeKey>(loadStoredTimeRange())

    watch(timeRange, (value) => {
        storageSet(timeRangeStorageKey, value)
    })

    const sortedSprints = computed(() => {
        const items = Array.isArray(sprints.value) ? [...sprints.value] : []
        const withStart = items.filter((item) => safeTimestamp(item.planned_start ?? null) !== null)
        const withoutStart = items.filter((item) => safeTimestamp(item.planned_start ?? null) === null)

        withStart.sort((a, b) => {
            const aStart = safeTimestamp(a.planned_start ?? null) ?? Number.MAX_SAFE_INTEGER
            const bStart = safeTimestamp(b.planned_start ?? null) ?? Number.MAX_SAFE_INTEGER
            return aStart - bStart
        })

        withoutStart.sort((a, b) => {
            const aCreated = safeTimestamp(a.created ?? null)
            const bCreated = safeTimestamp(b.created ?? null)
            if (aCreated !== null && bCreated !== null) return aCreated - bCreated
            if (aCreated !== null) return -1
            if (bCreated !== null) return 1
            return a.id - b.id
        })

        return [...withStart, ...withoutStart]
    })

    const nonFutureSprints = computed(() => sortedSprints.value.filter((entry) => !sprintIsFuture(entry)))

    const showCurrentOnly = computed(() => timeRange.value === 'current')

    const timeRangeDays = computed(() => {
        if (timeRange.value === 'all' || timeRange.value === 'current') {
            return null
        }
        return Number(timeRange.value)
    })

    const visibleSprints = computed(() => {
        if (showCurrentOnly.value) {
            return sortedSprints.value.filter((item) => !sprintIsComplete(item))
        }

        const days = timeRangeDays.value
        if (days === null) {
            return sortedSprints.value
        }
        const cutoff = Date.now() - days * 24 * 60 * 60 * 1000
        return sortedSprints.value.filter((item) => {
            if (!sprintIsComplete(item)) {
                return true
            }
            const timestamp = sprintReferenceTimestamp(item)
            if (timestamp === null) {
                return true
            }
            return timestamp >= cutoff
        })
    })

    const hiddenClosedCount = computed(() => {
        const totalClosed = sortedSprints.value.filter((item) => sprintIsComplete(item)).length
        const visibleClosed = visibleSprints.value.filter((item) => sprintIsComplete(item)).length
        return Math.max(0, totalClosed - visibleClosed)
    })

    const showAllowClosedControl = computed(
        () => !showCurrentOnly.value && visibleSprints.value.some((item) => sprintIsComplete(item)),
    )

    const sprintLookup = computed(() => {
        const map: Record<number, { label: string; state?: string }> = {}
        sortedSprints.value.forEach((entry) => {
            map[entry.id] = { label: entry.display_name, state: entry.state }
        })
        return map
    })

    function isClosedSprintId(id: number | null | undefined) {
        if (!id) return false
        const state = sprintLookup.value[id]?.state || ''
        return state.toLowerCase() === 'complete'
    }

    function sprintLabelById(id: number | null | undefined) {
        if (!id) return 'this sprint'
        return sprintLookup.value[id]?.label || `Sprint #${recordId(id)}`
    }

    watch(showAllowClosedControl, (value) => {
        if (!value) {
            allowClosed.value = false
        }
    })

    function sprintLabel(id: number) {
        const entry = sprintLookup.value[id]
        if (entry?.label) return entry.label
        return `#${recordId(id)}`
    }

    function sprintStateClass(id: number) {
        const state = sprintLookup.value[id]?.state?.toLowerCase()
        if (!state) return 'sprint--unknown'
        return `sprint--${state}`
    }

    const overdueLimitLookup = computed(() => {
        const fallback = toTrimmedString(sprintDefaults.value?.overdue_after ?? '')
        const map = new Map<number, string>()
        sprints.value.forEach((sprint) => {
            const specific = toTrimmedString(sprint.overdue_after ?? '')
            if (specific) {
                map.set(sprint.id, specific)
            } else if (fallback) {
                map.set(sprint.id, fallback)
            }
        })
        return map
    })

    const startDelayLookup = computed(() => {
        const fallbackLabel = toTrimmedString(sprintDefaults.value?.overdue_after ?? '')
        const now = Date.now()
        const map = new Map<number, StartDelayInfo>()
        sprints.value.forEach((sprint) => {
            if (sprint.actual_start) return
            const plannedTs = safeTimestamp(sprint.planned_start ?? null)
            if (plannedTs === null) return
            if (now <= plannedTs) return
            const specific = toTrimmedString(sprint.overdue_after ?? '')
            const limitLabel = specific || fallbackLabel
            const limitMs = parseDurationToMs(limitLabel)
            const elapsedMs = now - plannedTs
            const severity: 'warning' | 'danger' = limitMs !== null && elapsedMs > limitMs ? 'danger' : 'warning'
            map.set(sprint.id, {
                elapsed: formatElapsedDuration(elapsedMs),
                severity,
                limitLabel: limitLabel || undefined,
            })
        })
        return map
    })

    return {
        timeRange,
        timeRangeChoices,
        allowClosed,
        sortedSprints,
        nonFutureSprints,
        visibleSprints,
        hiddenClosedCount,
        showAllowClosedControl,
        sprintLookup,
        isClosedSprintId,
        sprintLabelById,
        sprintLabel,
        sprintStateClass,
        overdueLimitLookup,
        startDelayLookup,
    }
}
