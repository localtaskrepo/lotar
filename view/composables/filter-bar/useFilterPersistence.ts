import { computed, nextTick, onMounted, onUnmounted, ref, watch, watchEffect } from 'vue'
import { filterStorageKey } from '../../utils/preferences'
import { storageGetJson, storageRemove, storageSetJson } from '../../utils/storage'
import { useProjects } from '../useProjects'
import { customFieldsFrom, normalizeDeletionValue, type FilterFields } from './useFilterFields'

function hasMeaningfulIncoming(value?: Record<string, string>): boolean {
    if (!value) return false
    for (const [key, raw] of Object.entries(value)) {
        // Sorting belongs to the page and may be restored independently of filters.
        if (key === 'order' || key === 'sort_by') continue
        // Presence matters: an explicit empty query/project also overrides storage.
        if (typeof raw === 'string') return true
    }
    return false
}

/**
 * Coming back to the project the filter was saved for (browser Back keeps
 * only `?project=` in the URL) restores that saved filter; any other routed
 * value still takes precedence over storage.
 */
function isReturnToSavedProject(value: Record<string, string> | undefined, saved: Record<string, unknown>): boolean {
    const incomingProject = value?.project
    if (!incomingProject || saved.project !== incomingProject) return false
    return Object.entries(value).every(
        ([key, raw]) => key === 'project' || key === 'order' || key === 'sort_by' || typeof raw !== 'string',
    )
}

function isKnownProject(list: Array<{ prefix?: string; name?: string }>, value: string): boolean {
    const v = value.trim().toLowerCase()
    if (!v) return false
    return list.some((p) => {
        const prefix = (p.prefix ?? '').trim().toLowerCase()
        if (!prefix) return false
        if (prefix === v) return true
        const name = (p.name ?? '').trim().toLowerCase()
        if (name && name === v) return true
        return v.startsWith(prefix) || prefix.startsWith(v)
    })
}

/**
 * Where the filters come from and go to: the page's `value`, the filter saved in the browser and the project list
 * fill the fields; every change is saved and emitted.
 */
export function useFilterPersistence(options: {
    props: { value?: Record<string, string>; storageKey?: string; emitProjectKey?: boolean }
    emit: { (e: 'update:value', v: Record<string, string>, automatic: boolean): void; (e: 'ready'): void }
    fields: FilterFields
}) {
    const { props, emit, fields } = options
    const {
        query,
        project,
        status,
        priority,
        type,
        sprintFilter,
        order,
        deletion,
        sortBy,
        tags,
        assignee,
        dueDate,
        recent,
        needs,
        has,
        customFilters,
        searchDraft,
        searchPending,
        searchFocused,
        searchCaret,
        searchErrors,
    } = fields

    let synchronousTaskSnapshot = ''
    let unmounted = false
    let filtersHydrated = false
    let pendingHydrationEmit = false
    let readyEmitted = false
    /** Emit `ready` after both the restore and the project list, once their filter emits have flushed. */
    async function emitReadyOnce() {
        if (readyEmitted || !filtersHydrated || !projectsLoaded.value) return
        readyEmitted = true
        await nextTick()
        if (!unmounted) emit('ready')
    }

    const { projects, refresh } = useProjects()
    const singleProject = computed(() => (projects.value.length === 1 ? projects.value[0] : null))
    const hasSingleProject = computed(() => !!singleProject.value)
    // Until the project list loads, a lone project would show as a chip that
    // vanishes a moment later and shifts the page (DEV-399).
    const projectsLoaded = ref(false)

    // Persist last used filter to localStorage for convenience. With the "same
    // search and filters on every page" preference, all pages share one key
    // (DEV-142); it is read when saving and restoring, so a change applies on the
    // next page visited.
    const filterKey = () => filterStorageKey(props.storageKey || 'lotar.tasks.filter')
    onMounted(async () => {
        // Parents initialize routed filters in onMounted. Wait for their props to
        // settle before restoring, otherwise that initialization erases the snapshot.
        await nextTick()
        if (unmounted) return
        filtersHydrated = true
        try {
            const stored = storageGetJson(filterKey())
            const usable = !!stored && typeof stored === 'object' && !Array.isArray(stored)
            const saved = (usable ? stored : {}) as Record<string, unknown>
            if (usable && (!hasMeaningfulIncoming(props.value) || isReturnToSavedProject(props.value, saved))) {
                const asText = (v: unknown) => (typeof v === 'string' ? v : '')
                query.value = asText(saved.q)
                searchDraft.value = query.value
                project.value = asText(saved.project)
                status.value = asText(saved.status)
                priority.value = asText(saved.priority)
                type.value = asText(saved.type)
                sprintFilter.value = asText(saved.sprints)
                assignee.value = asText(saved.assignee)
                tags.value = asText(saved.tags)
                dueDate.value = asText(saved.due)
                recent.value = asText(saved.recent)
                needs.value = asText(saved.needs)
                has.value = asText(saved.has)
                deletion.value = normalizeDeletionValue(saved.deletion)
                // Sort persistence has a single owner: the page's per-project sort
                // storage (`lotar.tasks.sort::*`). Deliberately do NOT restore
                // sort_by/order from this snapshot — a stale one must never override
                // the page-restored sort on a plain route reload.
                customFilters.value = customFieldsFrom(saved)
            }
        } catch {
            // A corrupt saved filter state falls back to the defaults set above.
        }
        // Publish changes queued during initialization only after the full restore.
        // This also covers a lone project selected before the field watcher existed.
        if (pendingHydrationEmit || (project.value && project.value !== (props.value?.project || '')))
            emitFilter(true, true)
        void emitReadyOnce()
    })

    onUnmounted(() => {
        unmounted = true
    })

    onMounted(async () => {
        try {
            await refresh()
        } finally {
            projectsLoaded.value = true
            void emitReadyOnce()
        }
    })

    watchEffect(() => {
        const p = singleProject.value
        if (!p) return
        const prefix = p.prefix.trim()
        if (!prefix) return
        if (project.value !== prefix) {
            project.value = prefix
        }
    })

    // localStorage is shared per browser origin, so a saved filter written by a
    // different LoTaR instance (same host/port, different workspace) can reference
    // a project this server does not know. Drop it once the real list arrives.
    // Matching stays lenient (prefix or name, case-insensitive, either-direction
    // prefix overlap) because the server itself resolves full project names to
    // generated prefixes, e.g. name "ALPHA" -> prefix "ALPH".
    watch(projects, (list) => {
        if (!list.length) return
        if (project.value && !isKnownProject(list, project.value)) {
            project.value = ''
        }
    })

    // Hydration depends only on incoming filters, never option loading or draft edits.
    watch(
        () => props.value,
        (value) => {
            if (value) {
                query.value = value.q || ''
                if (!searchPending.value && !searchFocused.value) {
                    searchDraft.value = query.value
                    searchCaret.value = null
                }
                project.value = value.project || ''
                status.value = value.status || ''
                priority.value = value.priority || ''
                type.value = value.type || ''
                sprintFilter.value = value.sprints || ''
                const incomingAssignee = value.assignee || ''
                const isMine = value.mine === 'true' || incomingAssignee === '@me'
                assignee.value = isMine ? '@me' : incomingAssignee
                tags.value = value.tags || ''
                dueDate.value = value.due || ''
                recent.value = value.recent || ''
                needs.value = value.needs || ''
                has.value = value.has || ''
                deletion.value = normalizeDeletionValue(value.deletion)
                const o = value.order
                order.value = o === 'asc' || o === 'desc' ? o : order.value
                sortBy.value = value.sort_by || ''
                const extras = customFieldsFrom(value)
                if (JSON.stringify(extras) !== JSON.stringify(customFilters.value)) customFilters.value = extras
            } else if (Object.keys(customFilters.value).length) {
                customFilters.value = {}
            }
        },
        { immediate: true, deep: true },
    )

    /** `restoring`: the saved filters went into the fields, not a choice the user makes now. */
    function emitFilter(synchronousTask = false, restoring = false) {
        const v: Record<string, string> = { ...customFilters.value }
        if (query.value) v.q = query.value
        const shouldEmitProject = props.emitProjectKey || !!project.value
        if (shouldEmitProject) v.project = project.value || ''
        if (status.value) v.status = status.value
        if (priority.value) v.priority = priority.value
        if (type.value) v.type = type.value
        if (sprintFilter.value) v.sprints = sprintFilter.value
        if (assignee.value) v.assignee = assignee.value
        if (tags.value) v.tags = tags.value
        if (dueDate.value) v.due = dueDate.value
        if (recent.value) v.recent = recent.value
        if (needs.value) v.needs = needs.value
        if (has.value) v.has = has.value
        if (deletion.value !== 'active') v.deletion = deletion.value
        v.order = order.value
        if (sortBy.value) {
            v.sort_by = sortBy.value
        }
        const serialized = JSON.stringify(v)
        const alreadyEmitted = !synchronousTask && synchronousTaskSnapshot === serialized
        synchronousTaskSnapshot = synchronousTask ? serialized : ''
        // The batched watcher must not echo a synchronous selection/hydration emit.
        if (alreadyEmitted) return
        // Persist the snapshot WITHOUT the sort keys (see the restore note above):
        // the live emit carries them for the current page, the snapshot must not.
        const { sort_by: _snapshotSortBy, order: _snapshotOrder, ...snapshot } = v
        storageSetJson(filterKey(), snapshot)
        emit('update:value', v, restoring || hasSingleProject.value)
    }

    /** The fields changed: emit, or wait for the restore. */
    function onFieldsChanged() {
        // Do not publish or persist a partial parent initialization over saved filters.
        if (filtersHydrated) emitFilter()
        else pendingHydrationEmit = true
    }

    function onClear(keepScope = false) {
        // Reset all local state and emit an empty filter
        query.value = ''
        searchDraft.value = ''
        searchCaret.value = null
        searchPending.value = false
        searchErrors.value = []
        if (!keepScope) project.value = ''
        status.value = ''
        priority.value = ''
        type.value = ''
        sprintFilter.value = ''
        tags.value = ''
        assignee.value = ''
        dueDate.value = ''
        recent.value = ''
        needs.value = ''
        has.value = ''
        if (!keepScope) {
            order.value = 'desc'
            sortBy.value = ''
        }
        deletion.value = 'active'
        customFilters.value = {}
        storageRemove(filterKey())
        const empty: Record<string, string> = {}
        empty.order = order.value
        if (keepScope && (props.emitProjectKey || project.value)) empty.project = project.value
        if (keepScope && sortBy.value) empty.sort_by = sortBy.value
        emit('update:value', empty, hasSingleProject.value)
    }

    return { projects, singleProject, hasSingleProject, projectsLoaded, emitFilter, onFieldsChanged, onClear }
}
