import { errorMessage } from '../utils/errors'
import { computed, onMounted, ref, type Ref } from 'vue'
import { api } from '../api/client'
import type { SprintIntegrityDiagnostics, SprintListItem } from '../api/types'

const sprints = ref<SprintListItem[]>([])
const loading = ref(false)
const error = ref<string | null>(null)
const integrity = ref<SprintIntegrityDiagnostics | null>(null)
const missingSprints = ref<number[]>([])
let initialized = false
let pending: Promise<void> | null = null
let loadedAt = 0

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
    pending = (async () => {
        loading.value = true
        error.value = null
        try {
            const response = await api.sprintList()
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
        } catch (err: unknown) {
            error.value = errorMessage(err) || 'Failed to load sprints'
            if (force) {
                throw err
            }
        } finally {
            loading.value = false
            pending = null
            initialized = true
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
    return computed(() => sprints.value.map((s) => ({ id: s.id, label: s.display_name || `Sprint ${s.id}` })))
}
