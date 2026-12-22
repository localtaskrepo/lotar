import { computed, nextTick, ref, watch, type Ref } from 'vue'
import { storageGet, storageSet } from '../../utils/storage'
import { normalizeStatusKey } from '../useCompletionPolicy'
import { buildServerFilter } from '../useFilterBuilder'
import type { BoardLane } from './useBoardColumns'

export type BoardCompactLanes = ReturnType<typeof useBoardCompactLanes>

/** The lane the compact phone board shows (DEV-419), remembered per project. */
export function useBoardCompactLanes(
    project: Ref<string>,
    filter: Ref<Record<string, string>>,
    boardLanes: Ref<BoardLane[]>,
) {
    function compactLaneKey() {
        return `lotar.boards.compactLane::${project.value || 'default'}`
    }
    // A URL whose status filter names one status opens on that status's lane (DEV-1449);
    // it is not remembered, so the board without that filter opens on the stored lane.
    const filteredLaneKey = computed(() => {
        const statuses = buildServerFilter(filter.value, project.value).serverFilter.status
        const only = statuses?.length === 1 ? normalizeStatusKey(statuses[0]) : ''
        if (!only) return ''
        return boardLanes.value.find((lane) => lane.columns.some((col) => col.norm === only))?.key ?? ''
    })
    const activeLaneKey = ref(filteredLaneKey.value || (storageGet(compactLaneKey()) ?? ''))
    watch(project, () => {
        activeLaneKey.value = filteredLaneKey.value || (storageGet(compactLaneKey()) ?? '')
    })
    watch(filteredLaneKey, (key) => {
        if (!key) return
        activeLaneKey.value = key
        revealTab(key)
    })
    const activeLaneIndex = computed(() =>
        Math.max(
            0,
            boardLanes.value.findIndex((lane) => lane.key === activeLaneKey.value),
        ),
    )
    const activeLane = computed(() => boardLanes.value[activeLaneIndex.value] ?? null)

    function selectLane(key: string) {
        activeLaneKey.value = key
        storageSet(compactLaneKey(), key)
        revealTab(key)
    }

    function revealTab(key: string) {
        void nextTick(() => {
            const tab = document.querySelector<HTMLElement>(`.board-tab[data-lane="${CSS.escape(key)}"]`)
            tab?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
        })
    }

    function stepLane(delta: number) {
        const next = boardLanes.value[activeLaneIndex.value + delta]
        if (next) selectLane(next.key)
    }

    return { activeLane, activeLaneIndex, selectLane, stepLane, revealTab }
}
