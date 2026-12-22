import { errorMessage } from '../utils/errors'
import { reactive } from 'vue'
import { api } from '../api/client'
import type { SprintBurndownResponse, SprintSummaryReportResponse, SprintVelocityResponse } from '../api/types'

export type SprintMetric = 'tasks' | 'points' | 'hours'

type VelocityParams = {
    limit?: number
    include_active?: boolean
    metric?: SprintMetric
    /** On a hub: the served folder whose sprints count. */
    folder?: string
}
type NormalizedVelocityParams = Required<Omit<VelocityParams, 'folder'>> & Pick<VelocityParams, 'folder'>

type SprintFetchOptions = {
    force?: boolean
}

type VelocityFetchOptions = {
    force?: boolean
}

export const DEFAULT_VELOCITY_PARAMS: NormalizedVelocityParams = {
    limit: 8,
    include_active: true,
    metric: 'points',
}

function normalizeVelocityParams(params: VelocityParams = {}): NormalizedVelocityParams {
    return {
        limit:
            typeof params.limit === 'number' && params.limit > 0
                ? Math.floor(params.limit)
                : DEFAULT_VELOCITY_PARAMS.limit,
        include_active:
            typeof params.include_active === 'boolean' ? params.include_active : DEFAULT_VELOCITY_PARAMS.include_active,
        metric: (params.metric ?? DEFAULT_VELOCITY_PARAMS.metric) satisfies SprintMetric,
        ...(params.folder ? { folder: params.folder } : {}),
    }
}

function velocityKey(params: NormalizedVelocityParams): string {
    return `${params.metric}:${params.limit}:${params.include_active ? '1' : '0'}:${params.folder ?? ''}`
}

/** Loads and caches one report per key. The newest request for a key wins: an older one changes no state. */
function createReportLoader<K extends string | number, T>(failureMessage: string) {
    const cache = reactive({}) as Record<K, T | undefined>
    const loading = reactive({}) as Record<K, boolean | undefined>
    const errors = reactive({}) as Record<K, string | null | undefined>
    // The newest running request per key; an older request no longer finds itself here.
    const pending = new Map<K, Promise<T>>()

    async function load(key: K, send: () => Promise<T>, force = false): Promise<T> {
        if (!force) {
            const cached = cache[key]
            if (cached) return cached
            const running = pending.get(key)
            if (running) return running
        }
        const reply = send()
        loading[key] = true
        errors[key] = null
        const isNewest = () => pending.get(key) === request
        const request: Promise<T> = (async () => {
            try {
                const response = await reply
                if (isNewest()) cache[key] = response
                return response
            } catch (error: unknown) {
                if (isNewest()) errors[key] = errorMessage(error) || failureMessage
                throw error
            } finally {
                if (isNewest()) {
                    loading[key] = false
                    pending.delete(key)
                }
            }
        })()
        pending.set(key, request)
        return request
    }

    return { cache, loading, errors, load }
}

export function useSprintAnalytics() {
    const summary = createReportLoader<number, SprintSummaryReportResponse>('Failed to load sprint summary')
    const burndown = createReportLoader<number, SprintBurndownResponse>('Failed to load sprint burndown')
    const velocity = createReportLoader<string, SprintVelocityResponse>('Failed to load sprint velocity')

    async function fetchSummary(
        sprintId: number,
        options: SprintFetchOptions = {},
    ): Promise<SprintSummaryReportResponse> {
        if (sprintId <= 0) {
            throw new Error('sprintId must be greater than zero')
        }
        return summary.load(sprintId, () => api.sprintSummary(sprintId), options.force)
    }

    async function fetchBurndown(sprintId: number, options: SprintFetchOptions = {}): Promise<SprintBurndownResponse> {
        if (sprintId <= 0) {
            throw new Error('sprintId must be greater than zero')
        }
        return burndown.load(sprintId, () => api.sprintBurndown(sprintId), options.force)
    }

    async function fetchSprintAnalytics(sprintId: number, options: SprintFetchOptions = {}): Promise<void> {
        await Promise.all([fetchSummary(sprintId, options), fetchBurndown(sprintId, options)])
    }

    function getSummary(sprintId: number | null | undefined): SprintSummaryReportResponse | undefined {
        if (!sprintId) return undefined
        return summary.cache[sprintId]
    }

    function getBurndown(sprintId: number | null | undefined): SprintBurndownResponse | undefined {
        if (!sprintId) return undefined
        return burndown.cache[sprintId]
    }

    function isSummaryLoading(sprintId: number | null | undefined): boolean {
        if (!sprintId) return false
        return Boolean(summary.loading[sprintId])
    }

    function isBurndownLoading(sprintId: number | null | undefined): boolean {
        if (!sprintId) return false
        return Boolean(burndown.loading[sprintId])
    }

    function getSummaryError(sprintId: number | null | undefined): string | null {
        if (!sprintId) return null
        return summary.errors[sprintId] ?? null
    }

    function getBurndownError(sprintId: number | null | undefined): string | null {
        if (!sprintId) return null
        return burndown.errors[sprintId] ?? null
    }

    async function loadVelocity(
        params: VelocityParams = {},
        options: VelocityFetchOptions = {},
    ): Promise<SprintVelocityResponse> {
        const normalized = normalizeVelocityParams(params)
        return velocity.load(velocityKey(normalized), () => api.sprintVelocity(normalized), options.force)
    }

    function getVelocity(params: VelocityParams = {}): SprintVelocityResponse | undefined {
        const normalized = normalizeVelocityParams(params)
        return velocity.cache[velocityKey(normalized)]
    }

    function isVelocityLoading(params: VelocityParams = {}): boolean {
        const normalized = normalizeVelocityParams(params)
        return Boolean(velocity.loading[velocityKey(normalized)])
    }

    function getVelocityError(params: VelocityParams = {}): string | null {
        const normalized = normalizeVelocityParams(params)
        return velocity.errors[velocityKey(normalized)] ?? null
    }

    return {
        DEFAULT_VELOCITY_PARAMS,
        fetchSummary,
        fetchBurndown,
        fetchSprintAnalytics,
        getSummary,
        getBurndown,
        isSummaryLoading,
        isBurndownLoading,
        getSummaryError,
        getBurndownError,
        loadVelocity,
        getVelocity,
        isVelocityLoading,
        getVelocityError,
    }
}
