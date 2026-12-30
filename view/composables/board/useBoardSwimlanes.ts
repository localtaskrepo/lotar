import { computed, ref, watch, type Ref } from 'vue'
import type { TaskDTO } from '../../api/types'
import type { PartCount } from '../../utils/breakdown'
import { customFieldValues } from '../../utils/customFields'
import { track } from '../../utils/reactivity'
import { storageGet, storageGetJson, storageSet, storageSetJson } from '../../utils/storage'
import { fieldLabels, projectOf } from '../../utils/text'
import { compareVersionText } from '../../utils/versions'
import { useProjectNames } from '../useProjectNames'
import { useTaskStore } from '../useTaskStore'
import type { BoardColumnDescriptor, BoardColumns, BoardLane } from './useBoardColumns'

// `field:<name>` groups by a custom field (DEV-394).
// `parent` groups by the parent task (DEV-1061).
// `project` groups the all-projects board by project (DEV-1291).
type GroupByMode = 'none' | 'assignee' | 'priority' | 'type' | 'parent' | 'project' | `field:${string}`

export type LaneCount = PartCount
/** What a stacked lane's count is made of. */
export type LaneBreakdown = {
    statuses: LaneCount[]
    /** The lane's tickets per swimlane, without empty swimlanes; none when the board isn't grouped. */
    swimlanes: LaneCount[]
    /** Counted done tickets the board hasn't loaded, so their swimlane is unknown. */
    unloaded: number
    /** A ticket shows in several swimlanes (a custom field with a list), so they add up to more than the count. */
    overlapping: boolean
}

/** Whether `a` was changed after `b`; the lower ID wins a tie. */
function changedAfter(a: TaskDTO, b: TaskDTO): boolean {
    return a.modified === b.modified ? a.id < b.id : a.modified > b.modified
}

export type BoardSwimlanes = ReturnType<typeof useBoardSwimlanes>

/** Group by: the board's swimlanes, their tasks per column, and which are collapsed. */
export function useBoardSwimlanes(options: {
    project: Ref<string>
    priorities: Ref<string[]>
    types: Ref<string[]>
    versionFields: Ref<string[]>
    availableCustomFields: Ref<string[]>
    columns: BoardColumns
}) {
    const { project, priorities, types, versionFields, availableCustomFields } = options
    const { boardColumns, columnTasks, countOf, unloadedCount } = options.columns
    const store = useTaskStore()
    const { projectLabel } = useProjectNames()

    // -- Swimlane group-by (persisted per project) ----------------------------
    function groupByKey() {
        return project.value ? `lotar.boardGroupBy::${project.value}` : 'lotar.boardGroupBy'
    }
    function loadGroupBy(): GroupByMode {
        const v = storageGet(groupByKey())
        if (v === 'assignee' || v === 'priority' || v === 'type' || v === 'parent') return v
        if (v === 'project' && !project.value) return v
        if (v?.startsWith('field:') && v.length > 'field:'.length) return v as GroupByMode
        return 'none'
    }
    const groupBy = ref<GroupByMode>(loadGroupBy())
    const groupByField = computed(() =>
        groupBy.value.startsWith('field:') ? groupBy.value.slice('field:'.length) : '',
    )
    // A saved field stays selectable while the config loads or after it is undeclared.
    const groupByFieldNames = computed(() => {
        const names = availableCustomFields.value.filter((name) => name !== '*')
        const current = groupByField.value
        return current && !names.some((name) => name.toLowerCase() === current.toLowerCase())
            ? [...names, current]
            : names
    })
    // Built-in Group by choices count as taken labels, so a field `type` reads `Type (type)`.
    const GROUP_BY_BUILTIN_LABELS = ['None', 'Project', 'Assignee', 'Priority', 'Type', 'Parent']
    const groupByFieldLabels = computed(() => fieldLabels(groupByFieldNames.value, GROUP_BY_BUILTIN_LABELS))
    const groupByVersionField = computed(() =>
        versionFields.value.some((name) => name.toLowerCase() === groupByField.value.toLowerCase()),
    )
    function saveGroupBy() {
        storageSet(groupByKey(), groupBy.value)
    }

    // -- Collapsible groups (persisted per project and grouping) ---------------
    function collapsedKey() {
        return `lotar.boardCollapsed::${project.value}::${groupBy.value}`
    }
    function loadCollapsed(key = collapsedKey()): Set<string> {
        const saved = storageGetJson(key)
        return new Set(Array.isArray(saved) ? saved.filter((label): label is string => typeof label === 'string') : [])
    }
    const savedCollapsed = ref<Set<string>>(loadCollapsed())
    // Earlier versions saved a stored spelling, so the saved names are folded as the groups are.
    const collapsedGroups = computed(() => new Set([...savedCollapsed.value].map(groupKey)))
    function toggleGroup(group: string) {
        const next = new Set(collapsedGroups.value)
        if (!next.delete(group)) next.add(group)
        savedCollapsed.value = next
        storageSetJson(collapsedKey(), [...next])
    }

    // -- Collapsible status sections of stacked lanes, by column key (DEV-1607) --
    // Saved like the swimlanes, per project and grouping; a status folds in every swimlane.
    function collapsedSectionsKey() {
        return `lotar.boardCollapsedSections::${project.value}::${groupBy.value}`
    }
    const collapsedSections = ref<Set<string>>(loadCollapsed(collapsedSectionsKey()))
    /** A lane with a single status has no section header to expand it again, so it never collapses. */
    function sectionCollapsed(lane: BoardLane, col: BoardColumnDescriptor): boolean {
        return lane.stacked && collapsedSections.value.has(col.key)
    }
    function toggleSection(col: BoardColumnDescriptor) {
        const next = new Set(collapsedSections.value)
        if (!next.delete(col.key)) next.add(col.key)
        collapsedSections.value = next
        storageSetJson(collapsedSectionsKey(), [...next])
    }

    // -- Aligned swimlane group-by ---------------------------------------------
    /**
     * Loaded tasks that list a task in their `children`, by child ID (DEV-1068):
     * without reciprocal relationships, only the parent may name the child.
     */
    const listedParents = computed(() => {
        const parents = new Map<string, string[]>()
        track(store.version.value)
        for (const task of store._map.value.values()) {
            if (task.deleted_at) continue
            for (const child of task.relationships.children ?? []) {
                const id = child.trim()
                if (!id) continue
                const list = parents.get(id) ?? []
                if (!list.includes(task.id)) list.push(task.id)
                parents.set(id, list)
            }
        }
        return parents
    })

    /** A card's own `parent` wins; else each loaded task whose `children` names it. */
    function parentKeysFor(task: TaskDTO): string[] {
        const own = (task.relationships.parent || '').trim()
        if (own) return [own]
        const listed = listedParents.value.get(task.id)
        return listed?.length ? listed : ['(none)']
    }

    /**
     * The swimlane a value belongs to: letter case doesn't count, as in the task filters and
     * `lotar stats` (DEV-2369). Task IDs, project prefixes and versions stay exact.
     */
    function groupKey(value: string): string {
        const exact = groupBy.value === 'parent' || groupBy.value === 'project' || groupByVersionField.value
        return exact ? value : value.toLowerCase()
    }

    // A task whose custom field holds a list shows in the lane of each value.
    function groupValuesFor(task: TaskDTO): string[] {
        if (groupBy.value === 'assignee') return [(task.assignee || '').trim() || '(none)']
        if (groupBy.value === 'priority') return [(task.priority || '').trim() || '(none)']
        if (groupBy.value === 'type') return [(task.task_type || '').trim() || '(none)']
        if (groupBy.value === 'parent') return parentKeysFor(task)
        if (groupBy.value === 'project') return [projectOf(task.id) || '(none)']
        if (groupByField.value) {
            const values = customFieldValues(task.custom_fields, groupByField.value)
            return values.length ? values : ['(none)']
        }
        return ['']
    }

    /** Each swimlane's tasks by column key, in column order, sorted in one pass (DEV-1400). */
    const swimlanes = computed(() => {
        const cells = new Map<string, Map<string, TaskDTO[]>>()
        // Each swimlane's name: the spelling of its ticket changed last, whatever the board's sort order.
        const names = new Map<string, { value: string; task: TaskDTO }>()
        if (groupBy.value === 'none') return { cells, names }
        for (const col of boardColumns.value) {
            for (const task of columnTasks(col)) {
                // Two spellings of one value in a list count once.
                const values = new Map<string, string>()
                for (const value of groupValuesFor(task)) {
                    const group = groupKey(value)
                    if (!values.has(group)) values.set(group, value)
                }
                for (const [group, value] of values) {
                    const named = names.get(group)
                    if (!named || changedAfter(task, named.task)) names.set(group, { value, task })
                    let row = cells.get(group)
                    if (!row) {
                        row = new Map()
                        cells.set(group, row)
                    }
                    const list = row.get(col.key)
                    if (list) list.push(task)
                    else row.set(col.key, [task])
                }
            }
        }
        return { cells, names }
    })

    /** The configured priorities or types, in order; empty for other groupings. */
    const configuredValues = computed(() => {
        const source = groupBy.value === 'priority' ? priorities.value : groupBy.value === 'type' ? types.value : []
        return source.map((label) => label.trim()).filter(Boolean)
    })

    /** Each swimlane's value in one spelling: the configured list's (its first match), else a stored one. */
    const groupNames = computed(() => {
        const names = new Map([...swimlanes.value.names].map(([group, { value }]) => [group, value]))
        for (const label of [...configuredValues.value].reverse()) {
            if (names.has(groupKey(label))) names.set(groupKey(label), label)
        }
        return names
    })
    function groupName(group: string): string {
        return groupNames.value.get(group) ?? group
    }

    /** The swimlanes' keys, in display order. */
    const groups = computed<string[]>(() => {
        // Spaces, `-` and `_` don't count for the order either, as in the server's enum keys.
        const rankKey = (label: string) => label.toLowerCase().replace(/[ _-]/g, '')
        const ranks = new Map<string, number>()
        configuredValues.value.forEach((label, index) => {
            const key = rankKey(label)
            if (key && !ranks.has(key)) ranks.set(key, groupBy.value === 'priority' ? -index : index)
        })
        return [...swimlanes.value.cells.keys()].sort((a, b) => {
            if (a === '(none)') return 1
            if (b === '(none)') return -1
            const aRank = ranks.get(rankKey(a)) ?? Infinity
            const bRank = ranks.get(rankKey(b)) ?? Infinity
            if (aRank !== bRank) return aRank - bRank
            if (groupByVersionField.value) return compareVersionText(a, b)
            // Parent IDs in number order: SHOP-2 before SHOP-10.
            return a.localeCompare(b, undefined, { numeric: groupBy.value === 'parent' })
        })
    })

    /** A lane's heading: a parent lane names the parent's title (fetched when the filter hides it). */
    function groupLabel(group: string): string {
        if (groupBy.value === 'project') return group === '(none)' ? group : projectLabel(group)
        if (groupBy.value !== 'parent' || group === '(none)') return groupName(group)
        const title = store._map.value.get(group)?.title
        return title ? `${group} ${title}` : group
    }

    // Parents the board has asked for once; a failed fetch leaves the bare ID (DEV-1068).
    const fetchedParents = new Set<string>()
    watch(groups, (labels) => {
        if (groupBy.value !== 'parent') return
        for (const id of labels) {
            if (id === '(none)' || fetchedParents.has(id) || store._map.value.has(id)) continue
            fetchedParents.add(id)
            store.fetchOne(id).catch(() => null)
        }
    })

    const NO_TASKS: TaskDTO[] = []
    function groupedColumnTasks(col: BoardColumnDescriptor, group: string): TaskDTO[] {
        return swimlanes.value.cells.get(group)?.get(col.key) ?? NO_TASKS
    }

    function groupTotalCount(group: string): number {
        let count = 0
        for (const tasks of swimlanes.value.cells.get(group)?.values() ?? []) count += tasks.length
        return count
    }

    /** A swimlane's tickets per status, over all columns or a lane's. */
    function groupStatusCounts(group: string, columns = boardColumns.value): LaneCount[] {
        return columns.map((col) => ({
            key: col.key,
            label: col.label,
            count: groupedColumnTasks(col, group).length,
        }))
    }

    /** A lane's tickets in one swimlane. */
    function laneGroupCount(lane: BoardLane, group: string): number {
        return lane.columns.reduce((sum, col) => sum + groupedColumnTasks(col, group).length, 0)
    }

    /** The parts of a stacked lane's count; a lane with one status has none. */
    function laneBreakdown(lane: BoardLane): LaneBreakdown | null {
        if (!lane.stacked) return null
        const statuses = lane.columns.map((col) => ({ key: col.key, label: col.label, count: countOf(col) }))
        const parts = groups.value
            .map((group) => ({ key: group, label: groupLabel(group), count: laneGroupCount(lane, group) }))
            .filter((group) => group.count > 0)
        const loaded = lane.columns.reduce((sum, col) => sum + columnTasks(col).length, 0)
        return {
            statuses,
            swimlanes: parts,
            unloaded: lane.columns.reduce((sum, col) => sum + unloadedCount(col), 0),
            overlapping: parts.reduce((sum, group) => sum + group.count, 0) > loaded,
        }
    }

    watch(groupBy, () => {
        saveGroupBy()
        savedCollapsed.value = loadCollapsed()
        collapsedSections.value = loadCollapsed(collapsedSectionsKey())
    })

    /** Drop the grouping, with the toolbar's "Clear filters". */
    function clearGrouping() {
        groupBy.value = 'none'
        saveGroupBy()
        savedCollapsed.value = new Set()
    }

    /** Re-read the saved grouping, for a new project. */
    function reloadGrouping() {
        groupBy.value = loadGroupBy()
        savedCollapsed.value = loadCollapsed()
        collapsedSections.value = loadCollapsed(collapsedSectionsKey())
    }

    return {
        groupBy,
        groupByFieldNames,
        groupByFieldLabels,
        clearGrouping,
        reloadGrouping,
        collapsedGroups,
        toggleGroup,
        sectionCollapsed,
        toggleSection,
        groups,
        groupLabel,
        groupedColumnTasks,
        groupStatusCounts,
        groupTotalCount,
        laneGroupCount,
        laneBreakdown,
    }
}
