import { computed, ref } from 'vue'
import { folderOfTasks, recordsInFolder } from '../../utils/recordFolders'
import type { ReleaseFilters } from './useReleaseFilters'

/** The tickets picked for a bulk change; each is selected in the section it was picked from, null being the backlog. */
export function useReleaseSelection({ releases, orderedReleases }: ReleaseFilters) {
    const selection = ref(new Map<string, { task: string; source: number | null }>())
    const bulkTarget = ref('')

    const keyOf = (task: string, source: number | null) => `${source ?? 'backlog'}:${task}`
    const taskIds = computed(() => [...new Set([...selection.value.values()].map((entry) => entry.task))])
    const count = computed(() => taskIds.value.length)
    const inReleases = computed(() => [...selection.value.values()].some((entry) => entry.source !== null))

    /** The releases every selected ticket can join: those of the tickets' folder, none when they span folders. */
    const targets = computed(() => {
        const folder = folderOfTasks(taskIds.value)
        return folder === null ? [] : recordsInFolder(orderedReleases.value, folder)
    })

    function change(edit: (next: typeof selection.value) => void) {
        const next = new Map(selection.value)
        edit(next)
        selection.value = next
        if (targets.value.some((release) => String(release.id) === bulkTarget.value)) return
        const planned = releases.value.find((release) => release.state === 'planned' && targets.value.includes(release))
        const target = planned ?? targets.value[0]
        bulkTarget.value = target ? String(target.id) : ''
    }

    const isSelected = (task: string, source: number | null) => selection.value.has(keyOf(task, source))

    function toggle(task: string, source: number | null) {
        change((next) => {
            if (!next.delete(keyOf(task, source))) next.set(keyOf(task, source), { task, source })
        })
    }

    function toggleAll(tasks: string[], source: number | null, checked: boolean) {
        change((next) => {
            for (const task of tasks) {
                if (checked) next.set(keyOf(task, source), { task, source })
                else next.delete(keyOf(task, source))
            }
        })
    }

    function clear() {
        selection.value = new Map()
    }

    /** Drops tickets that left the section they were selected in. */
    function drop(source: number | null, tasks: string[]) {
        const gone = tasks.filter((task) => isSelected(task, source))
        if (gone.length) toggleAll(gone, source, false)
    }

    /** Drops tickets selected in a release that is no longer listed. */
    function dropDeleted() {
        const listed = new Set(releases.value.map((release) => release.id))
        const kept = [...selection.value].filter(([, { source }]) => source === null || listed.has(source))
        if (kept.length !== selection.value.size) selection.value = new Map(kept)
    }

    /** The selected tickets by the section they were selected in. */
    function bySource(): Map<number | null, string[]> {
        const groups = new Map<number | null, string[]>()
        for (const { task, source } of selection.value.values()) {
            groups.set(source, [...(groups.get(source) ?? []), task])
        }
        return groups
    }

    return {
        bulkTarget,
        taskIds,
        count,
        inReleases,
        targets,
        isSelected,
        toggle,
        toggleAll,
        clear,
        drop,
        dropDeleted,
        bySource,
    }
}

export type ReleaseSelection = ReturnType<typeof useReleaseSelection>
