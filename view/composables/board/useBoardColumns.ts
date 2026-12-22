import { computed, ref, type Ref } from 'vue'
import type { TaskDTO } from '../../api/types'
import { MS_PER_DAY } from '../../utils/date'
import { statusEnteredAt } from '../../utils/taskHistory'
import { projectOf } from '../../utils/text'
import { computeBoardLanes, unionStatuses, useBoardLayout, type BoardLane as Lane } from '../useBoardLayout'
import type { useBoardSort } from '../useBoardSort'
import { ensureCompletionPolicy, normalizeStatusKey, projectStatusesFor } from '../useCompletionPolicy'
import { DONE_PAGE_SIZE, type BoardTasks } from './useBoardTasks'

// Column descriptors drive every render branch (flat + grouped). `key` is the
// normalized status for configured columns and a reserved sentinel for the
// synthetic fallback; normalizeStatusKey strips underscores, so no configured
// status can ever collide with the sentinel key — a user workflow status
// literally named "Other" or "__other__" stays a real configured column.
// The synthetic bucket is presentation-only: it is never a completion
// status, never a done-filter target, and never a status-write target.
const OTHER_COLUMN_KEY = '__other__'
export type BoardColumnDescriptor = {
    key: string
    label: string
    norm: string
    synthetic: boolean
}

/** A visual column of the board, holding one or more status columns. */
export type BoardLane = Lane<BoardColumnDescriptor>

export function statusAttr(col: BoardColumnDescriptor): string {
    return col.synthetic ? OTHER_COLUMN_KEY : col.label
}

export function kindAttr(col: BoardColumnDescriptor): string {
    return col.synthetic ? 'other' : 'status'
}

export type BoardColumns = ReturnType<typeof useBoardColumns>

/** The board's status columns and lanes: which tasks each holds, its counts, and its WIP limit. */
export function useBoardColumns(options: {
    project: Ref<string>
    projects: Ref<readonly { prefix: string }[]>
    statuses: Ref<string[]>
    priorities: Ref<string[]>
    tasks: BoardTasks
    boardSort: ReturnType<typeof useBoardSort>
}) {
    const { project, projects, statuses, priorities, boardSort } = options
    const { items, doneQueries, doneColumns } = options.tasks

    // -- All-projects board (DEV-1291) -------------------------------------------
    // Each project's configured statuses, by prefix; a project whose config
    // failed to load is missing, so its drops are left to the server.
    const projectStatuses = ref<Map<string, string[]>>(new Map())
    let projectStatusesSeq = 0
    async function loadProjectStatuses() {
        const seq = ++projectStatusesSeq
        if (project.value) {
            projectStatuses.value = new Map()
            return
        }
        // The completion policy fetches each project's config once; its statuses come with it (DEV-1355).
        const prefixes = projects.value.map((item) => item.prefix)
        await Promise.all(prefixes.map((prefix) => ensureCompletionPolicy(prefix)))
        if (seq !== projectStatusesSeq) return
        const next = new Map<string, string[]>()
        for (const prefix of prefixes) {
            const own = projectStatusesFor(prefix)
            if (own) next.set(prefix, own)
        }
        projectStatuses.value = next
    }

    /** Whether a card may move to a status: its project has it, or its statuses are unknown. */
    function statusAllowed(taskId: string, col: BoardColumnDescriptor): boolean {
        if (col.synthetic) return false
        if (project.value) return true
        const own = projectStatuses.value.get(projectOf(taskId))
        return !own || own.some((label) => normalizeStatusKey(label) === col.norm)
    }

    function refusedMessage(taskId: string, col: BoardColumnDescriptor): string {
        return `${projectOf(taskId)} has no status ${col.label}`
    }

    const statusSource = computed(() => {
        if (!project.value && projectStatuses.value.size) {
            return unionStatuses(projects.value.map((item) => projectStatuses.value.get(item.prefix) ?? []))
        }
        if (statuses.value.length) {
            return [...statuses.value]
        }
        const derived = new Set<string>()
        for (const task of items.value) {
            if (task.status) {
                const label = task.status.trim()
                if (label) derived.add(label)
            }
        }
        return Array.from(derived)
    })

    const columnsData = computed(() => {
        const seen = new Set<string>()
        const ordered: Array<{ label: string; norm: string }> = []
        for (const raw of statusSource.value) {
            const label = raw.trim()
            if (!label) continue
            const norm = normalizeStatusKey(label)
            if (!norm || seen.has(norm)) continue
            seen.add(norm)
            ordered.push({ label, norm })
        }
        return ordered
    })

    // DEV-130: per-project board layout (column order, stacked and hidden
    // statuses, per-column WIP limits and card rules).
    const layoutStatuses = computed(() => columnsData.value.map(({ label, norm }) => ({ key: norm, label })))
    const boardLayout = useBoardLayout(project, layoutStatuses)
    boardLayout.load()

    const columnLookup = computed(() => {
        const map = new Map<string, string>()
        columnsData.value.forEach(({ label, norm }) => {
            map.set(norm, label)
        })
        return map
    })

    // DEV-68 shared ordered base: ONE deterministic pass (project-prefix guard +
    // server-basis display sort) partitions tasks into configured columns plus a
    // synthetic fallback bucket for unknown custom statuses. Flat and grouped
    // renders derive from the same buckets, so ordering, counts, and membership
    // cannot diverge. Filter semantics stay server-authoritative — this pass only
    // orders and buckets the query's own rows.
    const partitionedBoardTasks = computed<{ configured: Record<string, TaskDTO[]>; other: TaskDTO[] }>(() => {
        const lookup = columnLookup.value
        const activeProject = project.value
        // Smart filters (due/recent/needs/assignee) are applied server-side by the
        // hydrate; only the deterministic display order is applied here.
        const sorted = boardSort.apply(items.value, priorities.value)
        const configured: Record<string, TaskDTO[]> = {}
        for (const { label } of columnsData.value) configured[label] = []
        const other: TaskDTO[] = []
        for (const t of sorted) {
            if (activeProject && !t.id.startsWith(`${activeProject}-`)) continue
            const key = lookup.get(normalizeStatusKey(t.status))
            if (key) (configured[key] ??= []).push(t)
            else other.push(t)
        }
        return { configured, other }
    })

    const grouped = computed<Record<string, TaskDTO[]>>(() => applyCardRules(partitionedBoardTasks.value.configured))

    /**
     * Per-column card rules from the board layout (DEV-130): hide cards that
     * entered their status more than N days ago (see statusEnteredAt) and/or keep only the N
     * most recently modified cards. Rules apply to each status section of the
     * column; hidden cards still exist and stay searchable.
     */
    const cardRules = computed(() => {
        const configByLabel = new Map<string, { maxAgeDays?: number; maxVisible?: number }>()
        for (const column of boardLayout.layout.value.columns) {
            if (!column.maxAgeDays && !column.maxVisible) continue
            for (const key of column.statuses) {
                const label = columnLookup.value.get(key)
                if (label) configByLabel.set(label, column)
            }
        }
        return configByLabel
    })

    function applyCardRules(groups: Record<string, TaskDTO[]>) {
        const configByLabel = cardRules.value
        if (!configByLabel.size) return groups
        const now = Date.now()
        const result: Record<string, TaskDTO[]> = {}
        Object.entries(groups).forEach(([label, tasks]) => {
            const rules = configByLabel.get(label)
            if (!rules) {
                result[label] = tasks
                return
            }
            let filtered = [...tasks]
            if (rules.maxAgeDays) {
                const ageMs = rules.maxAgeDays * MS_PER_DAY
                filtered = filtered.filter((task) => {
                    const ts = statusEnteredAt(task, label)
                    return ts === null || now - ts <= ageMs
                })
            }
            if (rules.maxVisible) {
                // Keep the most recently modified cards, shown in the board's sort order.
                const keep = new Set(
                    [...filtered]
                        .sort((a, b) => b.modified.localeCompare(a.modified))
                        .slice(0, rules.maxVisible)
                        .map((task) => task.id),
                )
                filtered = filtered.filter((task) => keep.has(task.id))
            }
            result[label] = filtered
        })
        return result
    }

    const boardColumns = computed<BoardColumnDescriptor[]>(() => {
        const cols: BoardColumnDescriptor[] = columnsData.value.map(({ label, norm }) => ({
            key: norm,
            label,
            norm,
            synthetic: false,
        }))
        if (partitionedBoardTasks.value.other.length) {
            cols.push({ key: OTHER_COLUMN_KEY, label: 'Other', norm: OTHER_COLUMN_KEY, synthetic: true })
        }
        return cols
    })

    // DEV-130: per-project column layout (hidden and stacked statuses). Lanes are
    // the visual columns; each lane holds one or more status columns, and every
    // status keeps its own section, counts, WIP limit and drop target.
    const boardLanes = computed<BoardLane[]>(() => computeBoardLanes(boardColumns.value, boardLayout.layout.value))
    const hiddenColumns = computed(() =>
        boardColumns.value.filter((col) => !col.synthetic && boardLayout.isHidden(col.key)),
    )
    const hiddenTaskCount = computed(() =>
        hiddenColumns.value.reduce(
            (sum, col) => sum + (partitionedBoardTasks.value.configured[col.label]?.length ?? 0) + unloadedCount(col),
            0,
        ),
    )

    function columnTasks(col: BoardColumnDescriptor): TaskDTO[] {
        return col.synthetic ? partitionedBoardTasks.value.other : grouped.value[col.label] || []
    }

    /**
     * Done tickets of a column the server counted but the board doesn't show yet.
     * A column with card rules (DEV-130) counts only those its rules would show:
     * up to its `maxVisible`, none once its oldest shown ticket is past `maxAgeDays`.
     */
    function unloadedCount(col: BoardColumnDescriptor): number {
        const done = col.synthetic ? undefined : doneColumns.value.get(col.norm)
        if (!done) return 0
        let unloaded = Math.max(0, done.total - done.rows.length)
        const rules = cardRules.value.get(col.label)
        if (rules?.maxVisible) unloaded = Math.min(unloaded, Math.max(0, rules.maxVisible - done.rows.length))
        const oldest = done.rows[done.rows.length - 1]?.modified
        if (rules?.maxAgeDays && oldest && Date.now() - Date.parse(oldest) > rules.maxAgeDays * MS_PER_DAY) unloaded = 0
        return unloaded
    }
    function nextDonePageSize(col: BoardColumnDescriptor): number {
        return Math.min(DONE_PAGE_SIZE, unloadedCount(col))
    }

    /** "Show more" past a done column's loaded tickets: its next page. */
    function loadNextDonePage(col: BoardColumnDescriptor) {
        const handle = doneQueries.value.get(col.norm)
        const missing = handle ? Math.min(handle.total.value - handle.ids.value.length, DONE_PAGE_SIZE) : 0
        if (handle && missing > 0) void handle.loadMore(missing)
    }
    const lanesWithUnloaded = computed(() =>
        boardLanes.value.filter((lane) => lane.columns.some((col) => unloadedCount(col) > 0)),
    )

    // --- WIP limits: one limit per board column, counting all of its statuses ---
    function laneCount(lane: BoardLane): number {
        return lane.columns.reduce((sum, col) => sum + countOf(col), 0)
    }
    function laneLimit(lane: BoardLane): number {
        return lane.config.wipLimit ?? 0
    }
    function laneOverLimit(lane: BoardLane): boolean {
        const limit = laneLimit(lane)
        return limit > 0 && laneCount(lane) > limit
    }
    function countOf(col: BoardColumnDescriptor): number {
        return columnTasks(col).length + unloadedCount(col)
    }

    return {
        loadProjectStatuses,
        statusAllowed,
        refusedMessage,
        layoutStatuses,
        boardLayout,
        boardColumns,
        boardLanes,
        hiddenColumns,
        hiddenTaskCount,
        columnTasks,
        unloadedCount,
        nextDonePageSize,
        loadNextDonePage,
        lanesWithUnloaded,
        laneCount,
        laneLimit,
        laneOverLimit,
        countOf,
    }
}
