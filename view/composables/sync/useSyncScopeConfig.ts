import { computed, onUnmounted, ref, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ConfigInspectResult, SyncRemoteConfig } from '../../api/types'
import { errorMessage } from '../../utils/errors'
import type { SyncScope } from '../useSyncRuns'

/** One remote of the current scope, with the config it is defined in. */
export interface SyncRemoteEntry {
    name: string
    remote: SyncRemoteConfig
    origin: 'project' | 'global'
}

export function scopeLabelFor(scopeKey: SyncScope): string {
    return scopeKey ? `Project ${scopeKey}` : 'Global'
}

/** The shared useConfigScope keeps its last inspectData during reloads and on
 * failures. Displaying remotes from it would show the previous scope's rows
 * (clickable) while the new scope is still loading or has failed to load, and
 * a run started from such a row would execute the NEW scope's definition.
 * SyncHub therefore renders only from its own stamped snapshot: rows exist
 * exactly when the displayed data belongs to the current scope.
 */
export function useSyncScopeConfig(scope: Ref<SyncScope>) {
    let alive = true
    onUnmounted(() => {
        alive = false
    })

    const scopedInspect = ref<ConfigInspectResult | null>(null)
    const inspectStamp = ref<SyncScope | null>(null)
    const scopeLoading = ref(false)
    const scopeLoadError = ref<string | null>(null)
    let inspectGen = 0

    const scopeValid = computed(() => inspectStamp.value !== null && inspectStamp.value === scope.value)

    const scopeUnavailableHint = computed(() =>
        scopeLoading.value
            ? 'Loading sync settings for this scope…'
            : `Sync settings for ${scopeLabelFor(scope.value)} are unavailable (load failed or was superseded). Actions are disabled until a successful reload.`,
    )

    async function loadScopeConfig(scopeKey: SyncScope = scope.value) {
        const gen = ++inspectGen
        scopeLoading.value = true
        scopeLoadError.value = null
        try {
            const fresh = await api.inspectConfig(scopeKey || undefined)
            if (!alive || gen !== inspectGen) return
            scopedInspect.value = fresh
            inspectStamp.value = scopeKey
        } catch (err: unknown) {
            if (!alive || gen !== inspectGen) return
            // Keep the previous stamp: a failed load never validates a scope's rows.
            scopeLoadError.value = errorMessage(err) || `Failed to load ${scopeLabelFor(scopeKey)} config`
        } finally {
            if (gen === inspectGen) {
                scopeLoading.value = false
            }
        }
    }

    const projectRemotes = computed<Record<string, SyncRemoteConfig>>(
        () => scopedInspect.value?.project_raw?.remotes ?? {},
    )
    const effectiveRemotes = computed<Record<string, SyncRemoteConfig>>(
        () => scopedInspect.value?.effective.remotes ?? {},
    )

    const remoteEntries = computed<SyncRemoteEntry[]>(() =>
        Object.entries(effectiveRemotes.value)
            .map(([name, remote]) => ({
                name,
                remote,
                origin: projectRemotes.value[name] ? ('project' as const) : ('global' as const),
            }))
            .sort((a, b) => a.name.localeCompare(b.name)),
    )

    const reportsDirLabel = computed(() => {
        const dir = (scopedInspect.value?.effective.sync_reports_dir || '@reports').trim()
        if (!dir) return '.tasks/@reports'
        if (dir.startsWith('/')) {
            return dir.replace(/\/+$/, '')
        }
        const cleaned = dir.replace(/^\/+/, '').replace(/\/+$/, '')
        return `.tasks/${cleaned}`
    })

    /** Changes with every load, so an async step can tell that the config moved on meanwhile. */
    function loadGeneration() {
        return inspectGen
    }

    return {
        scopedInspect,
        inspectStamp,
        scopeLoading,
        scopeLoadError,
        scopeValid,
        scopeUnavailableHint,
        loadScopeConfig,
        loadGeneration,
        effectiveRemotes,
        remoteEntries,
        reportsDirLabel,
    }
}

export type SyncScopeConfig = ReturnType<typeof useSyncScopeConfig>
