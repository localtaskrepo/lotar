import { errorMessage } from '../utils/errors'
import { computed, onMounted, ref, type Ref } from 'vue'
import { api } from '../api/client'
import type { SprintIntegrityDiagnostics, SprintListItem } from '../api/types'
import { recordId } from '../utils/recordFolders'

const sprints = ref<SprintListItem[]>([])
const loading = ref(false)
const error = ref<string | null>(null)
const integrity = ref<SprintIntegrityDiagnostics | null>(null)
const missingSprints = ref<number[]>([])
let initialized = false
let pending: Promise<void> | null = null
let loadedAt = 0
/** The newest load's number: an older one that ends after it changes nothing. */
let generation = 0

/**
 * How old a list a page that just opened takes as it is (DEV-1359): the app shell and the page each ask for the
 * sprints when a page opens, a moment apart.
 */
const RECENT_MS = 2_000

/** `force`: always ask the server; `'recent'`: reuse a load in flight or one less than `RECENT_MS` old. */
async function load(force: boolean | 'recent' = false): Promise<void> {
    if (force === 'recent') {
        if (pending) return pending
        if (initialized && !error.value && Date.now() - loadedAt < RECENT_MS) return
        force = true
    }
    if (pending && !force) {
        return pending
    }
    const own = ++generation
    pending = (async () => {
        loading.value = true
        try {
            const response = await api.sprintList()
            // A newer load's list counts, also for who waits for this one.
            if (own !== generation) {
                if (pending) await pending
                return
            }
            const normalized = Array.isArray(response.sprints)
                ? response.sprints.map((item) => ({
                      ...item,
                      warnings: Array.isArray(item.warnings) ? item.warnings : [],
                  }))
                : []
            sprints.value = normalized
            missingSprints.value = Array.isArray(response.missing_sprints) ? response.missing_sprints : []
            integrity.value = response.integrity ?? null
            loadedAt = Date.now()
            // Not earlier: a retry keeps showing the error until the sprints are there.
            error.value = null
        } catch (err: unknown) {
            if (own === generation) error.value = errorMessage(err) || 'Failed to load sprints'
            if (force) {
                throw err
            }
        } finally {
            if (own === generation) {
                loading.value = false
                pending = null
                initialized = true
            }
        }
    })()
    return pending
}

export function useSprints() {
    async function refresh(force: boolean | 'recent' = false) {
        await load(force)
    }

    onMounted(() => {
        if (!initialized && !pending) {
            void load()
        }
    })

    const active = computed(() => sprints.value.filter((item) => item.state === 'active' || item.state === 'overdue'))
    const defaultSprintId = computed<number | undefined>(() =>
        active.value.length === 1 ? (active.value[0]?.id ?? undefined) : undefined,
    )
    const hasMissing = computed(() => missingSprints.value.length > 0)

    return {
        sprints,
        loading,
        error,
        refresh,
        active,
        defaultSprintId,
        integrity,
        missingSprints,
        hasMissing,
    }
}

/** Dropdown options for the sprint grammar/filter UI (id + label), shared by pages. */
export function useSprintFilterOptions(sprints: Ref<SprintListItem[]>) {
    return computed(() => {
        // A search names a sprint by its plain ID, which several of a hub's folders can have.
        const names = new Map<number, Set<string>>()
        for (const sprint of sprints.value) {
            const id = recordId(sprint.id)
            names.set(id, (names.get(id) ?? new Set()).add(sprint.display_name || `Sprint ${id}`))
        }
        return [...names].map(([id, labels]) => ({ id, label: [...labels].join(' / ') }))
    })
}
