import { computed, reactive, ref, watch, type Ref } from 'vue'
import type { SprintListItem } from '../../api/types'
import { showToast } from '../../components/toast'
import { errorMessage } from '../../utils/errors'
import { folderOf, recordsInFolder } from '../../utils/recordFolders'
import { DEFAULT_VELOCITY_PARAMS, useSprintAnalytics, type SprintMetric } from '../useSprintAnalytics'
import { sprintStateKey } from './useSprintWindow'

type AnalyticsTab = 'burndown' | 'velocity' | 'health' | 'history'

const VELOCITY_WINDOW = DEFAULT_VELOCITY_PARAMS.limit

/** The insights dialog: which sprint, tab and metrics it shows, and loading their analytics. */
export function useSprintAnalyticsDialog(
    sortedSprints: Ref<SprintListItem[]>,
    nonFutureSprints: Ref<SprintListItem[]>,
) {
    const sprintAnalytics = useSprintAnalytics()

    const analyticsModal = reactive<{
        open: boolean
        tab: AnalyticsTab
        burndownMetric: SprintMetric
        velocityMetric: SprintMetric
    }>({
        open: false,
        tab: 'health',
        burndownMetric: 'tasks',
        velocityMetric: DEFAULT_VELOCITY_PARAMS.metric,
    })

    const selectedAnalyticsSprintId = ref<number | null>(null)

    const analyticsDefaultSprintId = computed<number | null>(() => {
        const items = sortedSprints.value
        if (!items.length) return null
        const active = [...items].reverse().find((entry) => {
            const state = sprintStateKey(entry)
            return state === 'active' || state === 'overdue'
        })
        if (active) return active.id
        const fallbackPool = nonFutureSprints.value
        if (fallbackPool.length) {
            return fallbackPool[fallbackPool.length - 1]?.id ?? null
        }
        return items[items.length - 1]?.id ?? null
    })

    watch(
        sortedSprints,
        (list) => {
            if (!Array.isArray(list) || list.length === 0) {
                selectedAnalyticsSprintId.value = null
                return
            }
            const current = selectedAnalyticsSprintId.value
            const exists = current ? list.some((item) => item.id === current) : false
            if (!current || !exists) {
                selectedAnalyticsSprintId.value = analyticsDefaultSprintId.value ?? list[list.length - 1]?.id ?? null
            }
        },
        { immediate: true },
    )

    watch(
        () => selectedAnalyticsSprintId.value,
        (id) => {
            if (!id || analyticsModal.open) return
            void ensureSprintAnalytics()
        },
        { immediate: true },
    )

    const analyticsSummary = computed(() => sprintAnalytics.getSummary(selectedAnalyticsSprintId.value))
    const analyticsBurndown = computed(() => sprintAnalytics.getBurndown(selectedAnalyticsSprintId.value))
    const summaryLoading = computed(() => sprintAnalytics.isSummaryLoading(selectedAnalyticsSprintId.value))
    const summaryError = computed(() => sprintAnalytics.getSummaryError(selectedAnalyticsSprintId.value))
    const burndownLoading = computed(() => sprintAnalytics.isBurndownLoading(selectedAnalyticsSprintId.value))
    const burndownError = computed(() => sprintAnalytics.getBurndownError(selectedAnalyticsSprintId.value))
    const analyticsLoading = computed(() => summaryLoading.value || burndownLoading.value)
    const analyticsError = computed(() => summaryError.value ?? burndownError.value)

    // Velocity compares the sprints of one folder: the selected sprint's.
    const velocityFolder = computed(() => folderOf(selectedAnalyticsSprintId.value ?? 0))
    const velocitySprints = computed(() => recordsInFolder(nonFutureSprints.value, velocityFolder.value))

    const velocityFocusSprintIds = computed(() => {
        const items = velocitySprints.value
        if (!items.length) return []
        const selectedId = selectedAnalyticsSprintId.value
        let anchorIndex = selectedId ? items.findIndex((entry) => entry.id === selectedId) : -1
        if (anchorIndex === -1) {
            anchorIndex = items.length - 1
        }
        const start = Math.max(0, anchorIndex - 3)
        return items.slice(start, anchorIndex + 1).map((entry) => entry.id)
    })

    const velocityWindowSize = computed(() => velocityFocusSprintIds.value.length || 0)

    const velocityHistoryLimit = computed(() => {
        const items = velocitySprints.value
        if (!items.length) return VELOCITY_WINDOW
        const selectedId = selectedAnalyticsSprintId.value
        let index = selectedId ? items.findIndex((entry) => entry.id === selectedId) : -1
        if (index === -1) {
            index = items.length - 1
        }
        const remaining = items.length - index
        return Math.max(VELOCITY_WINDOW, remaining)
    })

    const velocityParams = computed(() => ({
        limit: velocityHistoryLimit.value,
        include_active: DEFAULT_VELOCITY_PARAMS.include_active,
        metric: analyticsModal.velocityMetric,
        folder: velocityFolder.value,
    }))

    const analyticsVelocity = computed(() => sprintAnalytics.getVelocity(velocityParams.value))
    const velocityLoading = computed(() => sprintAnalytics.isVelocityLoading(velocityParams.value))
    const velocityError = computed(() => sprintAnalytics.getVelocityError(velocityParams.value))

    watch(
        () => [selectedAnalyticsSprintId.value, velocityHistoryLimit.value, velocityFolder.value],
        ([id]) => {
            if (!id || !analyticsModal.open) return
            void ensureVelocity(false)
        },
    )

    watch(
        () => analyticsModal.open,
        (open) => {
            if (open) {
                if (!selectedAnalyticsSprintId.value && analyticsDefaultSprintId.value) {
                    selectedAnalyticsSprintId.value = analyticsDefaultSprintId.value
                }
                if (selectedAnalyticsSprintId.value) {
                    void ensureSprintAnalytics(true)
                }
                void ensureVelocity(true)
            }
        },
    )

    watch(
        () => selectedAnalyticsSprintId.value,
        (id, prev) => {
            if (!analyticsModal.open) return
            if (id && id !== prev) {
                void ensureSprintAnalytics(true)
            }
        },
    )

    watch(
        () => analyticsModal.velocityMetric,
        () => {
            if (!analyticsModal.open) return
            void ensureVelocity(false)
        },
    )

    function openAnalytics(initial?: SprintListItem) {
        const candidate = initial?.id ?? selectedAnalyticsSprintId.value ?? analyticsDefaultSprintId.value
        selectedAnalyticsSprintId.value = candidate ?? null
        analyticsModal.tab = 'health'
        analyticsModal.open = true
        if (candidate) {
            void ensureSprintAnalytics(true)
        }
    }

    function closeAnalytics() {
        analyticsModal.open = false
    }

    function selectAnalyticsSprint(id: number | null) {
        selectedAnalyticsSprintId.value = id
    }

    function setAnalyticsTab(tab: AnalyticsTab) {
        analyticsModal.tab = tab
    }

    function setBurndownMetric(metric: SprintMetric) {
        analyticsModal.burndownMetric = metric
    }

    function setVelocityMetric(metric: SprintMetric) {
        if (analyticsModal.velocityMetric === metric) return
        analyticsModal.velocityMetric = metric
        if (analyticsModal.open) {
            void ensureVelocity(false)
        }
    }

    async function ensureSprintAnalytics(force = false) {
        const sprintId = selectedAnalyticsSprintId.value
        if (!sprintId) return
        try {
            await sprintAnalytics.fetchSprintAnalytics(sprintId, { force })
        } catch (error: unknown) {
            const message = errorMessage(error) || 'Failed to load sprint analytics'
            if (force) {
                showToast(message)
            } else {
                console.warn(message, error)
            }
        }
    }

    async function ensureVelocity(force = false) {
        try {
            await sprintAnalytics.loadVelocity(velocityParams.value, { force })
        } catch (error: unknown) {
            const message = errorMessage(error) || 'Failed to load sprint velocity'
            if (force) {
                showToast(message)
            } else {
                console.warn(message, error)
            }
        }
    }

    async function refreshAnalytics() {
        await Promise.all([ensureSprintAnalytics(true), ensureVelocity(true)])
    }

    return {
        analyticsModal,
        selectedAnalyticsSprintId,
        analyticsSummary,
        summaryLoading,
        summaryError,
        analyticsBurndown,
        analyticsVelocity,
        analyticsLoading,
        analyticsError,
        velocityLoading,
        velocityError,
        velocityWindowSize,
        velocityFocusSprintIds,
        openAnalytics,
        closeAnalytics,
        refreshAnalytics,
        selectAnalyticsSprint,
        setAnalyticsTab,
        setBurndownMetric,
        setVelocityMetric,
    }
}
