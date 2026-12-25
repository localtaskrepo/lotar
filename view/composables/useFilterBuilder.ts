import { computed, type Ref } from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import type { TaskListFilter } from '../api/types'
import { normalizeSortBy } from '../utils/taskSort'
import { serializeFilterToken } from './useFilterGrammar'

const BUILTIN_QUERY_KEYS = new Set([
    'q',
    'project',
    'status',
    'priority',
    'type',
    'assignee',
    'tags',
    'due',
    'recent',
    'needs',
    'has',
    'agent',
    'due_within',
    'effort_min',
    'effort_max',
    'sprints',
    'releases',
    'sort_by',
    'order',
    'deletion',
    'archived',
])

export function listFromCsv(value: string): string[] {
    return value
        .split(',')
        .map((entry) => entry.trim())
        .filter(Boolean)
}

export function normalizeFilter(raw: Record<string, string>) {
    const normalized: Record<string, string> = {}
    const extras: Record<string, string> = Object.create(null) as Record<string, string>
    for (const [key, value] of Object.entries(raw)) {
        if (!value || key === 'order') continue
        if (key === 'sort_by') {
            // Round-trip the raw value: valid keys normalize on the wire, invalid
            // ones are forwarded so the server's strict parser surfaces the error
            // instead of the UI silently re-sorting by default.
            normalized.sort_by = value.trim()
            continue
        }
        if (BUILTIN_QUERY_KEYS.has(key)) {
            normalized[key] = value
        } else {
            extras[key] = value
        }
    }
    normalized.order = raw.order && raw.order.trim() ? raw.order : 'desc'
    return { normalized, extras }
}

export function buildServerFilter(
    raw: Record<string, string>,
    project: string,
): {
    serverFilter: TaskListFilter
    normalized: Record<string, string>
    extras: Record<string, string>
} {
    const { normalized, extras } = normalizeFilter(raw)
    const serverFilter: TaskListFilter = {}
    if (project) serverFilter.project = project
    if (normalized.q) serverFilter.q = normalized.q
    if (normalized.status) serverFilter.status = listFromCsv(normalized.status)
    if (normalized.priority) serverFilter.priority = listFromCsv(normalized.priority)
    if (normalized.type) serverFilter.type = listFromCsv(normalized.type)
    // Forwarded verbatim, including `__none__` (unassigned) and `@me`, both of
    // which the server resolves.
    if (normalized.assignee) serverFilter.assignee = normalized.assignee
    if (normalized.tags) serverFilter.tags = listFromCsv(normalized.tags)
    if (normalized.sprints) {
        // Strict sprints CSV (backend rejects invalid entries): forward parsed
        // ids only when EVERY token is a positive integer; otherwise pass the
        // raw value through so the API rejects the query instead of the UI
        // silently widening it by dropping bad tokens.
        const tokens = listFromCsv(normalized.sprints)
        const ids = tokens.map((token) => Number(token))
        const allValid = tokens.length > 0 && tokens.every((token) => /^\d+$/.test(token) && Number(token) > 0)
        serverFilter.sprints = allValid ? ids : normalized.sprints
    }
    // Release selectors (DEV-393) go through as typed; the server resolves them.
    if (normalized.releases) serverFilter.releases = normalized.releases
    if (normalized.due) serverFilter.due = normalized.due
    if (normalized.recent) serverFilter.recent = normalized.recent
    if (normalized.needs) serverFilter.needs = normalized.needs
    if (normalized.has) serverFilter.has = normalized.has
    if (normalized.agent) serverFilter.agent = normalized.agent
    if (normalized.due_within) serverFilter.due_within = normalized.due_within
    if (normalized.effort_min) serverFilter.effort_min = normalized.effort_min
    if (normalized.effort_max) serverFilter.effort_max = normalized.effort_max
    // DEV-92 deletion visibility; forwarded verbatim (strict server parser
    // rejects invalid values) and omitted for the default `active` view so
    // URLs stay clean.
    if (normalized.deletion) {
        serverFilter.deletion = normalized.deletion as TaskListFilter['deletion']
    }
    // DEV-4 archive visibility, forwarded the same way (default `no` omitted).
    if (normalized.archived) {
        serverFilter.archived = normalized.archived as TaskListFilter['archived']
    }
    const sortByRaw = (normalized.sort_by || '').trim()
    if (sortByRaw) serverFilter.sort_by = normalizeSortBy(sortByRaw) ?? sortByRaw
    // Forwarded verbatim — including invalid values — so explicit errors
    // surface server-side instead of silently defaulting.
    serverFilter.order = normalized.order
    // Exclusions (`-status:done`, DEV-5) reach the server in the search
    // syntax via `query`; every other extra is a field filter.
    const fieldExtras: Record<string, string> = Object.create(null) as Record<string, string>
    const exclusions: string[] = []
    for (const [key, value] of Object.entries(extras)) {
        if (key.startsWith('-')) exclusions.push(`-${serializeFilterToken(key.slice(1), value)}`)
        else fieldExtras[key] = value
    }
    if (exclusions.length) serverFilter.query = exclusions.join(' ')
    return { serverFilter: { ...serverFilter, ...fieldExtras }, normalized, extras }
}

export function useProjectFilterSync(
    projectRef: Ref<string>,
    filterRef: Ref<Record<string, string>>,
    options?: {
        onProjectChange?: (project: string) => void
        /** When set (and no onProjectChange), keep ?project= in the URL in sync on this path. */
        routePath?: string
        /** Other query keys (page view state) that survive a project change. */
        keepQuery?: readonly string[]
    },
) {
    const hasFilters = computed(() =>
        Object.entries(filterRef.value).some(([key, value]) => key !== 'order' && !!value),
    )

    const route = useRoute()
    const router = useRouter()
    // A move to another page is underway (its page may still be loading): a push
    // to this page's path now would cancel that navigation (DEV-720, as DEV-355).
    let leaving = false
    onBeforeRouteLeave(() => {
        leaving = true
        const stop = router.afterEach(() => {
            leaving = false
            stop()
        })
    })

    function syncProjectRoute(nextProject: string) {
        if (leaving) return
        const desired = nextProject || ''
        const current = typeof route.query.project === 'string' ? route.query.project : ''
        if (current === desired) return
        const query: Record<string, string> = {}
        for (const key of options?.keepQuery ?? []) {
            const value = route.query[key]
            if (typeof value === 'string') query[key] = value
        }
        if (desired) query.project = desired
        void router.push({ path: options?.routePath ?? route.path, query })
    }

    /**
     * A project the filter bar set by itself goes into the address in place. A history entry of its own would trap
     * Back: it returns to the address without the project, where the bar sets it again (DEV-1795).
     */
    function replaceProjectInRoute(nextProject: string) {
        if (leaving) return
        const { project: current, ...query } = route.query
        if ((current || '') === nextProject) return
        if (nextProject) query.project = nextProject
        void router.replace({ path: route.path, query, hash: route.hash })
    }

    function resolveProjectSelection(requested: string | undefined) {
        return (requested || '').trim()
    }

    function sanitizeFilterInput(payload: Record<string, string | undefined>) {
        const next: Record<string, string> = Object.create(null) as Record<string, string>
        const hasProjectKey = Object.prototype.hasOwnProperty.call(payload, 'project')
        if (hasProjectKey) {
            const nextProject = resolveProjectSelection(payload.project)
            if (nextProject !== projectRef.value) {
                projectRef.value = nextProject
            }
        }
        Object.entries(payload).forEach(([key, value]) => {
            if (key === 'project') return
            // Chip toggles can hand over cleared keys as undefined.
            if (value === undefined) return
            next[key] = value
        })
        const prev = filterRef.value
        const sameSize = Object.keys(next).length === Object.keys(prev).length
        if (sameSize) {
            const unchanged = Object.entries(next).every(([key, value]) => prev[key] === value)
            if (unchanged) return prev
        }
        return next
    }

    function onFilterUpdate(v: Record<string, string>, automatic = false) {
        const hasProjectKey = Object.prototype.hasOwnProperty.call(v, 'project')
        if (hasProjectKey) {
            const nextProject = (v.project || '').trim()
            if (automatic && (options?.onProjectChange || options?.routePath)) {
                replaceProjectInRoute(nextProject)
            } else if (options?.onProjectChange) {
                options.onProjectChange(nextProject)
            } else if (options?.routePath) {
                syncProjectRoute(nextProject)
            }
        }
        filterRef.value = sanitizeFilterInput(v)
    }

    function clearFilters(filterBarRef: Ref<{ clear?: () => void } | null>) {
        filterRef.value = {}
        filterBarRef.value?.clear?.()
    }

    return { hasFilters, sanitizeFilterInput, onFilterUpdate, clearFilters }
}
