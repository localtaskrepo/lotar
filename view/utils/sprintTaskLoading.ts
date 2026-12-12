import type { TaskDTO, TaskListFilter, TaskListResponse } from '../api/types'
import { normalizeStatusKey } from '../composables/useCompletionPolicy'
import { serializeFilterToken } from '../composables/useFilterGrammar'
import { compareTaskIds } from './taskSort'

/** The server's largest page (`/api/tasks/list` caps `limit` at 1000). */
const LIST_PAGE_SIZE = 1000
/** The backlog's done tickets load this many at a time, newest first (DEV-1367). */
export const RECENT_PAGE_SIZE = 100

type ListTasks = (filter: TaskListFilter) => Promise<TaskListResponse>

const rowsOf = (response: TaskListResponse): TaskDTO[] => (Array.isArray(response.tasks) ? response.tasks : [])

/**
 * The first `cap` rows of a query (all of them without a cap): the first page, then the rest side by side. A server
 * that serves smaller pages sets the step.
 */
async function listPages(
    list: ListTasks,
    filter: TaskListFilter,
    cap = Number.POSITIVE_INFINITY,
): Promise<{ tasks: TaskDTO[]; total: number }> {
    if (cap <= 0) return { tasks: [], total: (await list({ ...filter, limit: 1, offset: 0 })).total }
    const first = await list({ ...filter, limit: Math.min(LIST_PAGE_SIZE, cap), offset: 0 })
    const tasks = rowsOf(first)
    const step = tasks.length
    const end = Math.min(first.total, cap)
    const offsets: number[] = []
    for (let offset = step; step > 0 && offset < end; offset += step) offsets.push(offset)
    const rest = await Promise.all(
        offsets.map((offset) => list({ ...filter, limit: Math.min(step, end - offset), offset })),
    )
    for (const response of rest) tasks.push(...rowsOf(response))
    return { tasks, total: first.total }
}

interface SprintTaskLoad {
    tasks: TaskDTO[]
    /** Done tickets in no sprint the filter matches that were not loaded. */
    unloaded: number
}

interface SprintTaskLoadOptions {
    /** Each project in scope with its done statuses; empty when any project's are unknown. */
    doneLabels: Map<string, string[]>
    /** Every sprint's id. */
    sprintIds: number[]
    /** How many of the backlog's done tickets to load, most recently modified first. */
    recentLimit: number
}

interface ProjectLoad {
    tasks: TaskDTO[]
    /** The project's newest done backlog tickets and how many match; absent when the project loaded in full. */
    done?: { tasks: TaskDTO[]; total: number }
}

const NO_SPRINT = `-${serializeFilterToken('has', 'sprint')}`
const withQuery = (filter: TaskListFilter, ...tokens: string[]): string =>
    [filter.query, ...tokens].filter(Boolean).join(' ')
const newestFirst = (a: TaskDTO, b: TaskDTO): number =>
    b.modified.localeCompare(a.modified) || compareTaskIds(a.id, b.id)

/**
 * The Sprints page's tickets (DEV-1367): every open ticket and every ticket in a sprint in full, and the `recentLimit`
 * most recently modified done tickets in no sprint, which only the backlog shows.
 *
 * Each project in scope asks with its own done statuses: one request for its open tickets, one for its newest done
 * tickets in no sprint (`-has:sprint`), all side by side with the sprint request. The newest `recentLimit` of those
 * done tickets across the projects load; the rest are counted. Without known done statuses, or when the sprint request
 * fails, every ticket loads as before; a project whose open request fails loads in full. Nothing is hidden. A failed
 * done request is a load error.
 */
export async function loadSprintPageTasks(
    list: ListTasks,
    filter: TaskListFilter,
    options: SprintTaskLoadOptions,
): Promise<SprintTaskLoad> {
    const loadAll = async (): Promise<SprintTaskLoad> => ({ tasks: (await listPages(list, filter)).tasks, unloaded: 0 })
    const projects = [...options.doneLabels.entries()]
    if (!projects.length || projects.some(([, labels]) => !labels.length)) return loadAll()

    const userSprints = Array.isArray(filter.sprints) ? filter.sprints.length > 0 : Boolean(filter.sprints)
    const sprintFilter = userSprints
        ? filter
        : options.sprintIds.length
          ? { ...filter, sprints: options.sprintIds }
          : null
    // The user's own status filter narrows each project's done statuses; a sprint filter leaves no backlog.
    const userStatuses = new Set((filter.status ?? []).map((status) => normalizeStatusKey(status)))
    const limit = Math.max(options.recentLimit, 0)
    const doneFilter = (project: string, labels: string[]): TaskListFilter | null => {
        if (userSprints) return null
        const status = userStatuses.size
            ? labels.filter((label) => userStatuses.has(normalizeStatusKey(label)))
            : labels
        if (!status.length) return null
        return { ...filter, project, status, query: withQuery(filter, NO_SPRINT), sort_by: 'modified', order: 'desc' }
    }
    // One project's tickets: its open ones and its newest done backlog ones. A project whose open request fails (a
    // done status its query refuses) loads in full instead, as the whole page did before.
    const loadProject = async ([project, labels]: [string, string[]]): Promise<ProjectLoad> => {
        const exclusions = labels.map((label) => `-${serializeFilterToken('status', label)}`)
        const done = doneFilter(project, labels)
        const [open, recent] = await Promise.allSettled([
            listPages(list, { ...filter, project, query: withQuery(filter, ...exclusions) }),
            done ? listPages(list, done, limit) : Promise.resolve({ tasks: [], total: 0 }),
        ])
        if (open.status === 'rejected') return { tasks: (await listPages(list, { ...filter, project })).tasks }
        if (recent.status === 'rejected') throw recent.reason
        return { tasks: open.value.tasks, done: recent.value }
    }

    const [perProject, inSprints] = await Promise.all([
        Promise.all(projects.map(loadProject)),
        sprintFilter ? listPages(list, sprintFilter).catch(() => null) : { tasks: [], total: 0 },
    ])
    if (!inSprints) return loadAll()

    const loaded = new Map<string, TaskDTO>()
    for (const task of [...perProject.flatMap((item) => item.tasks), ...inSprints.tasks]) {
        if (task.id) loaded.set(task.id, task)
    }
    const doneLoads = perProject.flatMap((item) => (item.done ? [item.done] : []))
    let kept = 0
    for (const task of doneLoads.flatMap((item) => item.tasks).sort(newestFirst)) {
        if (kept >= limit) break
        if (!task.id || loaded.has(task.id)) continue
        loaded.set(task.id, task)
        kept += 1
    }
    const matching = doneLoads.reduce((sum, { total }) => sum + total, 0)
    return { tasks: [...loaded.values()], unloaded: Math.max(0, matching - kept) }
}
