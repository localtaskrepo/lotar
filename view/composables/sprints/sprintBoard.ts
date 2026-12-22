import type { ComputedRef } from 'vue'
import type { useMultiSprintHints } from './useMultiSprintHints'
import type { useReorderHint } from './useReorderHint'
import type { useSprintColumns } from './useSprintColumns'
import type { useSprintDragDrop } from './useSprintDragDrop'
import type { useSprintLifecycle } from './useSprintLifecycle'
import type { useSprintSections } from './useSprintSections'
import type { useSprintTaskLists } from './useSprintTaskLists'
import type { useSprintTaskPanel } from './useSprintTaskPanel'
import type { useSprintTasks } from './useSprintTasks'
import type { useSprintWindow } from './useSprintWindow'

/** What the sprint and backlog cards share: the page's composables, created once by the page. */
export interface SprintBoard {
    busy: ComputedRef<boolean>
    columns: ReturnType<typeof useSprintColumns>
    drag: ReturnType<typeof useSprintDragDrop>
    hint: ReturnType<typeof useReorderHint>
    lifecycle: ReturnType<typeof useSprintLifecycle>
    lists: ReturnType<typeof useSprintTaskLists>
    multiSprint: ReturnType<typeof useMultiSprintHints>
    sections: ReturnType<typeof useSprintSections>
    sprintWindow: ReturnType<typeof useSprintWindow>
    taskPanel: ReturnType<typeof useSprintTaskPanel>
    taskState: ReturnType<typeof useSprintTasks>
}
