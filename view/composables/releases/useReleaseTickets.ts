import { computed, reactive, ref, shallowReactive, shallowRef, watch, type Ref } from 'vue'
import { api } from '../../api/client'
import type { ReleaseListItem, ReleaseListResponse, TaskDTO } from '../../api/types'
import { errorMessage } from '../../utils/errors'
import type { ReleaseFilters } from './useReleaseFilters'

/** A release's unfinished and finished tickets load apart: the finished ones only when their list is opened. */
export type TicketPart = 'open' | 'done'
export const TICKET_PARTS: readonly TicketPart[] = ['open', 'done']
const PART_TERM: Record<TicketPart, string> = { open: 'has:open', done: '-has:open' }

export type Section = number | 'backlog'

export interface TicketCounts {
    open: number
    done: number
}

/** The shown page of one part of a release's tickets. */
export interface TicketPage {
    /** What the rows were asked for; another query makes them the wrong ones. */
    query: string
    /** Null until the first page loaded. */
    rows: TaskDTO[] | null
    total: number
    offset: number
    loading: boolean
    error: string
    request: number
    /** The page refresh this load belongs to. */
    round: number
}

/** A search opens the past releases it finds tickets in, up to this many: each costs a request. */
const OPENED_BY_SEARCH = 5
const SEARCH_DELAY_MS = 200

type CountsById = Map<number, TicketCounts>
const countsById = (response: ReleaseListResponse): CountsById =>
    new Map(response.releases.map((release) => [release.id, { open: release.open_count, done: release.done_count }]))

/** `name:` with a quoted phrase, which has no way to write a quote itself. */
const nameTerm = (text: string) => `name:"${text.replace(/"/g, ' ').trim()}"`
const terms = (...parts: string[]) => parts.filter(Boolean).join(' ')

/** What the releases on the page hold: counts, which of them are open, and the loaded tickets (DEV-2512). */
export function useReleaseTickets(options: {
    filters: ReleaseFilters
    pageSize: number
    /** Tickets that were on a release's shown page and are gone, or archived, after it loaded again. */
    onGone: (release: number, tasks: string[]) => void
}) {
    const { filters, pageSize, onGone } = options
    const { project, searchText, releases, orderedReleases, stateMatches } = filters
    const projectTerm = () => (project.value ? `project:${project.value}` : '')

    // --- Counts: the release list has those over all projects; a project and a search each ask for their own ---

    const projectCounts = shallowRef<{ counts: CountsById | null; error: string }>({ counts: null, error: '' })
    let projectRequest = 0

    async function loadProjectCounts(): Promise<void> {
        const request = ++projectRequest
        const query = projectTerm()
        let next: { counts: CountsById | null; error: string } = { counts: null, error: '' }
        try {
            if (query) next = { counts: countsById(await api.releaseList({ query })), error: '' }
        } catch (err: unknown) {
            next = { counts: null, error: errorMessage(err) || 'Request failed' }
        }
        if (request === projectRequest) projectCounts.value = next
    }

    /** The search the page shows, which follows the typed one once its answer is there. */
    const found = shallowRef<{ text: string; counts: CountsById | null; error: string }>({
        text: searchText.value,
        counts: null,
        error: '',
    })
    const searchPending = ref(Boolean(searchText.value))
    let searchRequest = 0
    let searchTimer: ReturnType<typeof setTimeout> | null = null

    async function applySearch(): Promise<void> {
        searchPending.value = true
        if (searchTimer !== null) clearTimeout(searchTimer)
        searchTimer = null
        const request = ++searchRequest
        const text = searchText.value
        let counts: CountsById | null = null
        let error = ''
        if (text.replace(/"/g, '').trim()) {
            try {
                counts = countsById(await api.releaseList({ query: terms(projectTerm(), nameTerm(text)) }))
            } catch (err: unknown) {
                error = errorMessage(err) || 'Request failed'
            }
        }
        if (request !== searchRequest) return
        found.value = { text, counts, error }
        searchPending.value = false
    }

    watch(searchText, (text) => {
        if (searchTimer !== null) clearTimeout(searchTimer)
        if (text === found.value.text && !searchPending.value) return
        searchPending.value = true
        if (text) searchTimer = setTimeout(() => void applySearch(), SEARCH_DELAY_MS)
        else void applySearch()
    })

    const releaseOf = (id: number) => releases.value.find((release) => release.id === id)

    /** Whether the search finds the release itself, by version, label or notes; it then shows all its tickets. */
    function searchNames(release: ReleaseListItem): boolean {
        return [release.version, release.label, release.display_name, release.notes].some((field) =>
            field?.toLowerCase().includes(found.value.text),
        )
    }

    /** Whether only the tickets of a release that match the search show. */
    const onlyMatches = (release: ReleaseListItem) => Boolean(found.value.text) && !searchNames(release)

    /** The release's tickets in the project shown; null while unknown. */
    function countsOf(release: ReleaseListItem): TicketCounts | null {
        if (!project.value) return { open: release.open_count, done: release.done_count }
        return projectCounts.value.counts?.get(release.id) ?? null
    }

    /** How many tickets of a release the search finds; null when it shows all of them. */
    function matchCount(release: ReleaseListItem): number | null {
        if (!onlyMatches(release)) return null
        const counts = found.value.counts?.get(release.id)
        return counts ? counts.open + counts.done : null
    }

    /** The tickets the page can list for a release: all of the project's, or the search's. */
    const shownCounts = (release: ReleaseListItem) =>
        onlyMatches(release) ? (found.value.counts?.get(release.id) ?? null) : countsOf(release)

    const visibleReleases = computed(() =>
        orderedReleases.value.filter(
            (release) => stateMatches(release) && (!onlyMatches(release) || Boolean(matchCount(release))),
        ),
    )
    const plannedReleases = computed(() => visibleReleases.value.filter((release) => release.state !== 'released'))
    const pastReleases = computed(() => visibleReleases.value.filter((release) => release.state === 'released'))

    // --- What is open: a toggle wins over the defaults ---

    const toggled = reactive(new Map<Section, boolean>())
    const doneToggled = reactive(new Map<number, boolean>())
    const openedBySearch = computed(
        () =>
            new Set(
                pastReleases.value
                    .filter(onlyMatches)
                    .slice(0, OPENED_BY_SEARCH)
                    .map((release) => release.id),
            ),
    )

    function isExpanded(section: Section): boolean {
        const explicit = toggled.get(section)
        if (explicit !== undefined) return explicit
        // A search doesn't cover the backlog, which would stand between the releases it finds.
        if (section === 'backlog') return !found.value.text
        return releaseOf(section)?.state !== 'released' || openedBySearch.value.has(section)
    }

    /** The finished tickets of a planned release stay folded, unless a search found some. */
    function isDoneOpen(id: number): boolean {
        const explicit = doneToggled.get(id)
        if (explicit !== undefined) return explicit
        const release = releaseOf(id)
        return Boolean(release && (release.state === 'released' || onlyMatches(release)))
    }

    const toggleExpanded = (section: Section) => void toggled.set(section, !isExpanded(section))
    const toggleDone = (id: number) => void doneToggled.set(id, !isDoneOpen(id))

    // --- Tickets: only of what is open ---

    const pages = shallowReactive(new Map<string, TicketPage>())
    const pageKey = (id: number, part: TicketPart) => `${id}:${part}`
    let requests = 0
    let round = 0

    interface WantedPage {
        id: number
        part: TicketPart
        key: string
        query: string
    }

    const wanted = computed<WantedPage[]>(() =>
        visibleReleases.value.flatMap((release) => {
            if (!isExpanded(release.id)) return []
            const counts = shownCounts(release)
            // Without the project's counts the tickets themselves tell; while those load, wait for them.
            if (!counts && !projectCounts.value.error) return []
            const base = terms(projectTerm(), onlyMatches(release) ? nameTerm(found.value.text) : '')
            return TICKET_PARTS.filter(
                (part) => (!counts || counts[part] > 0) && (part === 'open' || isDoneOpen(release.id)),
            ).map((part) => ({
                id: release.id,
                part,
                key: pageKey(release.id, part),
                query: terms(base, PART_TERM[part]),
            }))
        }),
    )

    const pageOf = (id: number, part: TicketPart): TicketPage | undefined => pages.get(pageKey(id, part))

    async function loadPage(page: WantedPage, offset: number): Promise<void> {
        const { id, key, query } = page
        const held = pages.get(key)
        const base = held?.query === query ? held : { query, rows: null, total: 0, offset: 0 }
        const request = ++requests
        pages.set(key, { ...base, loading: true, error: '', request, round })
        try {
            const response = await api.releaseGet(id, { query, limit: pageSize, offset })
            const current = pages.get(key)
            if (current?.request !== request) return
            const rows = Array.isArray(response.tasks) ? response.tasks : []
            if (!rows.length && offset > 0) {
                const last = Math.max(0, Math.floor((response.total - 1) / pageSize) * pageSize)
                await loadPage(page, Math.min(last, offset - pageSize))
                return
            }
            if (current.rows && current.offset === offset) {
                const present = new Set(rows.filter((task) => !task.archived).map((task) => task.id))
                const gone = current.rows.filter((task) => !present.has(task.id)).map((task) => task.id)
                if (gone.length) onGone(id, gone)
            }
            pages.set(key, { ...current, rows, total: response.total, offset, loading: false })
        } catch (err: unknown) {
            const current = pages.get(key)
            if (current?.request !== request) return
            pages.set(key, { ...current, loading: false, error: errorMessage(err) || 'Request failed' })
        }
    }

    /** Loads what is shown and was not asked for yet. */
    function loadMissing() {
        for (const page of wanted.value) if (pages.get(page.key)?.query !== page.query) void loadPage(page, 0)
    }
    watch(wanted, loadMissing)

    /** Drops a page that is no longer shown; the tickets of a part that emptied left the release. */
    function forget(key: string, page: TicketPage) {
        pages.delete(key)
        const [id, part] = key.split(':') as [string, TicketPart]
        const release = releaseOf(Number(id))
        const emptied = release && !onlyMatches(release) && countsOf(release)?.[part] === 0
        if (emptied && page.rows?.length)
            onGone(
                release.id,
                page.rows.map((task) => task.id),
            )
    }

    /**
     * Loads the shown tickets again in place, of all releases or the named ones; the rest is forgotten. What was asked
     * for since `startRound` is fresh already.
     */
    async function reloadPages(only?: Set<number>): Promise<void> {
        const keys = new Set(wanted.value.map((page) => page.key))
        for (const [key, page] of pages) if (!keys.has(key)) forget(key, page)
        await Promise.all(
            wanted.value
                .filter((page) => !only || only.has(page.id))
                .filter((page) => {
                    const held = pages.get(page.key)
                    return held?.query !== page.query || held.round !== round
                })
                .map((page) => {
                    const held = pages.get(page.key)
                    return loadPage(page, held?.query === page.query ? held.offset : 0)
                }),
        )
    }

    /** Loads the failed parts of one release again. */
    async function retry(id: number): Promise<void> {
        const failed = wanted.value.filter((page) => page.id === id && pages.get(page.key)?.error)
        await Promise.all(failed.map((page) => loadPage(page, pages.get(page.key)?.offset ?? 0)))
    }

    async function goToPage(id: number, part: TicketPart, page: number): Promise<void> {
        const target = wanted.value.find((entry) => entry.key === pageKey(id, part))
        if (target) await loadPage(target, Math.max(0, (page - 1) * pageSize))
    }

    const errorOf = (id: number) => TICKET_PARTS.map((part) => pageOf(id, part)?.error).find(Boolean) ?? ''
    const isLoading = (id: number) => TICKET_PARTS.some((part) => pageOf(id, part)?.loading)
    const anyLoading = () => [...pages.values()].some((page) => page.loading)

    /** Every ticket of a release, or null while some are not loaded. */
    function allTickets(release: ReleaseListItem): TaskDTO[] | null {
        const counts = countsOf(release)
        if (!counts || onlyMatches(release)) return null
        const tickets: TaskDTO[] = []
        for (const part of TICKET_PARTS) {
            if (!counts[part]) continue
            const page = pageOf(release.id, part)
            if (!page?.rows || page.error || page.rows.length !== counts[part]) return null
            tickets.push(...page.rows)
        }
        return tickets
    }

    const loadedTickets = () => [...pages.values()].flatMap((page) => page.rows ?? [])

    /** Shows the changed tickets among the loaded rows. */
    function patchRows(fresh: Map<string, TaskDTO>) {
        for (const [key, page] of pages) {
            if (!page.rows?.some((row) => fresh.has(row.id.toUpperCase()))) continue
            pages.set(key, { ...page, rows: page.rows.map((row) => fresh.get(row.id.toUpperCase()) ?? row) })
        }
    }

    /** A new page refresh: loads that began before it don't count as fresh. */
    function startRound() {
        round += 1
    }

    /** Forgets the previous project's tickets and counts. */
    function clear() {
        pages.clear()
        projectCounts.value = { counts: null, error: '' }
        found.value = { text: searchText.value, counts: null, error: '' }
        searchPending.value = Boolean(searchText.value)
    }

    function stop() {
        if (searchTimer !== null) clearTimeout(searchTimer)
    }

    return {
        found: found as Readonly<Ref<{ text: string; error: string }>>,
        searchPending,
        retrySearch: applySearch,
        projectCountsError: computed(() => projectCounts.value.error),
        plannedReleases,
        pastReleases,
        visibleReleases,
        countsOf,
        shownCounts,
        matchCount,
        isExpanded,
        toggleExpanded,
        isDoneOpen,
        toggleDone,
        pageOf,
        pageSize,
        goToPage,
        errorOf,
        isLoading,
        anyLoading,
        retry,
        allTickets,
        loadedTickets,
        patchRows,
        loadCounts: () => Promise.all([loadProjectCounts(), applySearch()]),
        reloadPages,
        startRound,
        clear,
        stop,
    }
}

export type ReleaseTickets = ReturnType<typeof useReleaseTickets>
