import { computed, getCurrentScope, onScopeDispose, ref } from 'vue'
import type { ApiClient } from '../api/client'
import { api } from '../api/client'
import { forgetSharedGets } from '../api/sharedGets'
import type { ProjectDTO, ProjectStatsDTO } from '../api/types'
import { createResource } from './useResource'

type ProjectsChangeListener = () => void | Promise<void>

const projectsChangeListeners = new Set<ProjectsChangeListener>()

/**
 * The project list each client loaded last, and when (DEV-1359): the app shell, the page and the task panel each
 * hold a `useProjects`, and opening a page asked for the list up to three times.
 */
const recentProjects = new Map<
    ApiClient,
    { at: number; projects: ProjectDTO[]; total: number; limit: number; offset: number }
>()
// Long enough for a page whose own data takes seconds on a large folder: the task panel asks for the list after its
// ticket arrives (DEV-1359 review). A change in this tab asks again at once (`notifyProjectsChanged`).
const RECENT_MS = 10_000
/** Counts invalidations: a list asked for before the latest one is not kept for others. */
let recentGeneration = 0

/**
 * Ask every live useProjects instance with an already-loaded snapshot to
 * refresh, so mounted project selectors pick up mutations (e.g. a project
 * created in ConfigView) without a browser reload. Instances that never
 * loaded stay lazy and fetch on demand. Resolves once every listener has
 * settled; one failing listener cannot break the others.
 */
export async function notifyProjectsChanged(): Promise<void> {
    forgetRecentProjects()
    const listeners = [...projectsChangeListeners]
    await Promise.all(
        listeners.map(async (listener) => {
            try {
                await listener()
            } catch (error) {
                console.warn('useProjects: projects change listener failed', error)
            }
        }),
    )
}

/** A list changed (or a test starts): the next load asks the server. */
export function forgetRecentProjects() {
    recentGeneration += 1
    recentProjects.clear()
    forgetSharedGets()
}

export function createUseProjects(client: ApiClient) {
    const total = ref(0)
    const limit = ref(0)
    const offset = ref(0)

    const projectsResource = createResource<ProjectDTO[], []>(
        async () => {
            const recent = recentProjects.get(client)
            if (recent && Date.now() - recent.at < RECENT_MS) {
                total.value = recent.total
                limit.value = recent.limit
                offset.value = recent.offset
                return recent.projects.map((project) => ({ ...project }))
            }
            const generation = recentGeneration
            const pageSize = 500
            const maxPages = 1000

            const collected: ProjectDTO[] = []
            let currentOffset = 0
            let expectedTotal: number
            let pages = 0

            while (pages < maxPages) {
                pages += 1
                const response = await client.listProjects({ limit: pageSize, offset: currentOffset })

                if (pages === 1) {
                    total.value = response.total
                    limit.value = response.limit
                    offset.value = response.offset
                }

                expectedTotal = response.total
                const batch = Array.isArray(response.projects) ? response.projects : []
                if (batch.length === 0) {
                    break
                }
                collected.push(...batch)
                currentOffset += batch.length

                if (expectedTotal && collected.length >= expectedTotal) {
                    break
                }
            }

            if (pages >= maxPages) {
                console.warn('useProjects: maxPages reached while paging projects')
            }

            if (generation === recentGeneration) {
                recentProjects.set(client, {
                    at: Date.now(),
                    projects: collected,
                    total: total.value,
                    limit: limit.value,
                    offset: offset.value,
                })
            }
            return collected.map((project) => ({ ...project }))
        },
        { initialValue: [] },
    )

    const statsResource = createResource<ProjectStatsDTO | null, [string]>(
        async (project: string) => client.projectStats(project),
        { initialValue: null, throwOnError: true },
    )

    const projects = computed<ProjectDTO[]>(() => projectsResource.data.value ?? [])
    const stats = computed<ProjectStatsDTO | null>(() => statsResource.data.value ?? null)
    const loading = projectsResource.loading
    const error = computed(() => projectsResource.error.value?.message ?? null)

    async function refresh() {
        await projectsResource.refresh()
    }

    async function loadStats(project: string) {
        const result = await statsResource.refresh(project)
        return result
    }

    function handleProjectsChanged() {
        if (projectsResource.status.value === 'idle') return
        return refresh()
    }

    projectsChangeListeners.add(handleProjectsChanged)
    if (getCurrentScope()) {
        onScopeDispose(() => {
            projectsChangeListeners.delete(handleProjectsChanged)
        })
    }

    return {
        projects,
        stats,
        loading,
        error,
        total,
        limit,
        offset,
        status: projectsResource.status,
        ready: projectsResource.ready,
        refresh,
        loadStats,
    }
}

export const useProjects = () => createUseProjects(api)
