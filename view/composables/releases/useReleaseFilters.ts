import { computed, ref, watch, type Ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import type { ReleaseListItem } from '../../api/types'
import { folderOfProject, recordsInFolder } from '../../utils/recordFolders'
import { compareVersionText } from '../../utils/versions'

type StateFilter = '' | 'planned' | 'released' | 'overdue'
const STATE_FILTERS: StateFilter[] = ['planned', 'released', 'overdue']

const queryText = (value: unknown) => (typeof value === 'string' ? value : '')
const queryState = (value: unknown): StateFilter => STATE_FILTERS.find((state) => state === value) ?? ''

/** The Releases page's filters, kept in the URL: `?project=`, `?q=` and `?state=` (DEV-1320). */
export function useReleaseFilters(allReleases: Ref<ReleaseListItem[]>) {
    const route = useRoute()
    const router = useRouter()

    const project = ref(queryText(route.query.project))
    const search = ref(queryText(route.query.q))
    const stateFilter = ref<StateFilter>(queryState(route.query.state))
    const searchText = computed(() => search.value.trim().toLowerCase())

    /** Sets keys of the URL; an empty value drops the key. */
    function replaceQuery(patch: Partial<Record<'project' | 'q' | 'state', string>>) {
        const query = Object.fromEntries(Object.entries(route.query).filter(([key]) => !(key in patch)))
        for (const [key, value] of Object.entries(patch)) if (value) query[key] = value
        void router.replace({ query })
    }

    function setProject(next: string) {
        if (next !== project.value) replaceQuery({ project: next })
    }

    function setSearch(next: string) {
        search.value = next
        replaceQuery({ q: next.trim() })
    }

    function setStateFilter(next: string) {
        stateFilter.value = queryState(next)
        replaceQuery({ state: stateFilter.value })
    }

    function clearFilters() {
        search.value = ''
        stateFilter.value = ''
        replaceQuery({ q: '', state: '' })
    }

    watch(
        () => queryText(route.query.project),
        (value) => (project.value = value),
    )
    watch(
        () => queryText(route.query.q),
        (value) => {
            if (value !== search.value.trim()) search.value = value
        },
    )
    watch(
        () => queryState(route.query.state),
        (value) => (stateFilter.value = value),
    )

    /** A folder's releases span its projects; on a hub, a picked project hides those of the other folders. */
    const releases = computed(() => recordsInFolder(allReleases.value, folderOfProject(project.value)))

    /** Planned releases first, then released ones, each by version descending. */
    const orderedReleases = computed(() =>
        [...releases.value].sort(
            (a, b) =>
                Number(a.state === 'released') - Number(b.state === 'released') ||
                compareVersionText(b.version, a.version) ||
                b.id - a.id,
        ),
    )

    function stateMatches(release: ReleaseListItem): boolean {
        if (stateFilter.value === 'overdue') return release.overdue
        return !stateFilter.value || release.state === stateFilter.value
    }

    return {
        project,
        search,
        searchText,
        stateFilter,
        setProject,
        setSearch,
        setStateFilter,
        clearFilters,
        releases,
        orderedReleases,
        stateMatches,
    }
}

export type ReleaseFilters = ReturnType<typeof useReleaseFilters>
