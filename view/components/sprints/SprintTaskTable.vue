<template>
  <div class="table-wrapper">
    <table class="sprint-table">
      <thead>
        <tr>
          <th
            v-for="col in visibleColumns"
            :key="col"
            :class="['sortable', { active: !manual && sort.key === col }]"
            :aria-sort="manual ? 'none' : ariaSort(col)"
            :data-column="col"
            @dragover.prevent="onColDragOver(col, $event)"
            @drop.prevent="onColDrop(col, $event)"
          >
            <button
              :class="[
                'header-button',
                {
                  'is-drag-over': dragOverCol === col,
                  'is-drag-over--after': dragOverCol === col && dragOverPos === 'after',
                  'is-dragging': draggingCol === col,
                },
              ]"
              type="button"
              draggable="true"
              @click="activateContainerHeader(col, sprintId)"
              @dragstart="onColDragStart(col, $event)"
              @dragend="onColDragEnd"
            >
              {{ headerLabel(col) }}
              <span class="sort-glyph" aria-hidden="true">{{ manual ? '⇅' : sortGlyph(col) }}</span>
            </button>
          </th>
        </tr>
      </thead>
      <tbody>
        <tr
          v-for="task in tasks"
          :key="task.id"
          class="task-row"
          :class="{
            'task-row--dragging': draggingTaskId === task.id && draggingSourceSprint === sprintId && manual,
            'task-row--before':
              rowMarker?.task === task.id && rowMarker.sprint === sprintId && rowMarker.position === 'before',
            'task-row--after':
              rowMarker?.task === task.id && rowMarker.sprint === sprintId && rowMarker.position === 'after',
          }"
          :draggable="!dragBlocked"
          :title="manual ? undefined : automaticOrderHint"
          :aria-describedby="reorderHint?.sprint === sprintId ? 'task-order-tooltip' : undefined"
          :data-task-id="task.id"
          @dragover="onRowDragOver($event, task.id, sprintId)"
          @dragleave="rowMarker = null"
          @mouseleave="hideReorderHint"
          @drop="onRowDrop($event, task.id, sprintId)"
          @dragstart="onTaskDragStart($event, task.id, sprintId)"
          @dragend="onTaskDragEnd"
          @click="onTaskRowClick(task, $event)"
        >
          <SprintTaskCell
            v-for="col in visibleColumns"
            :key="col"
            :task="task"
            :col="col"
            :open-label="col === openerColumn ? openTaskLabel(task) : undefined"
            :context-sprint-id="sprintId"
            :multi-sprint="highlightMultiSprint && multiSprintTaskIds.has(task.id)"
            :overdue="isRowOverdue(task)"
            :multi-sprint-tooltip="multiSprintTooltip"
            :sprint-label="sprintLabel"
            :sprint-state-class="sprintStateClass"
            @open="openTask(task)"
          />
        </tr>
      </tbody>
    </table>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { TaskDTO } from '../../api/types'
import type { SprintBoard } from '../../composables/sprints/sprintBoard'
import { automaticOrderHint } from '../../composables/sprints/useReorderHint'
import SprintTaskCell from '../SprintTaskCell.vue'

const props = defineProps<{ board: SprintBoard; sprintId: number | null; tasks: TaskDTO[] }>()

const {
  visibleColumns,
  headerLabel,
  draggingCol,
  dragOverCol,
  dragOverPos,
  onColDragStart,
  onColDragOver,
  onColDrop,
  onColDragEnd,
  activateContainerHeader,
} = props.board.columns
const {
  draggingTaskId,
  draggingSourceSprint,
  rowMarker,
  dragBlocked,
  onTaskDragStart,
  onTaskDragEnd,
  onRowDragOver,
  onRowDrop,
} = props.board.drag
const { reorderHint, hideReorderHint } = props.board.hint
const { sort, ariaSort, sortGlyph, isContainerManual } = props.board.lists
const { highlightMultiSprint, multiSprintTaskIds, multiSprintTooltip } = props.board.multiSprint
const { sprintLabel, sprintStateClass } = props.board.sprintWindow
const { onTaskRowClick, openTask, openTaskLabel } = props.board.taskPanel
const { isRowOverdue } = props.board.taskState

/** The column whose cell holds the button that opens the row's ticket. */
const openerColumn = computed(
  () => (['title', 'id'] as const).find((col) => visibleColumns.value.includes(col)) ?? visibleColumns.value[0],
)

const manual = computed(() => isContainerManual(props.sprintId))
</script>

<style scoped>
.table-wrapper {
  width: 100%;
  overflow-x: auto;
}

.sprint-table {
  width: 100%;
  border-collapse: collapse;
  min-width: 640px;
}

.sprint-table th,
.sprint-table td {
  padding: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
  border-bottom: 1px solid var(--color-border, var(--border));
  vertical-align: middle;
}

.sprint-table th {
  text-align: left;
  font-weight: 600;
  color: var(--color-muted, var(--muted));
}

.sprint-table th.sortable {
  cursor: default;
}

.sprint-table th[data-column='id'],
.sprint-table td.task-cell--id {
  width: 110px;
}

.sprint-table th[data-column='title'],
.sprint-table td.task-cell--title {
  min-width: 260px;
  width: 40%;
}

.sprint-table th[data-column='status'],
.sprint-table td.task-cell--status {
  width: 140px;
}

.sprint-table th[data-column='priority'],
.sprint-table td.task-cell--priority {
  width: 130px;
}

.sprint-table th[data-column='assignee'],
.sprint-table td.task-cell--assignee {
  width: 160px;
}

.sprint-table th[data-column='due_date'],
.sprint-table td.task-cell--due_date {
  width: 150px;
}

.sprint-table th[data-column='modified'],
.sprint-table td.task-cell--modified {
  width: 170px;
}

.header-button {
  background: transparent;
  border: none;
  padding: 0;
  margin: 0;
  display: inline-flex;
  align-items: center;
  gap: var(--space-1, 0.25rem);
  font: inherit;
  color: inherit;
  cursor: pointer;
}

.header-button.is-drag-over {
  outline: 1px dashed var(--color-border, var(--border));
  outline-offset: 2px;
  border-radius: var(--radius-sm, 0.25rem);
}

.header-button.is-drag-over.is-drag-over--after {
  outline-style: solid;
}

.header-button.is-dragging {
  opacity: 0.65;
}

.sort-glyph {
  font-size: 0.75rem;
  opacity: 0.8;
}

.sortable.active {
  color: var(--color-fg, var(--fg));
}

.task-row {
  cursor: grab;
  transition: background var(--duration-med) var(--ease-standard);
}

.task-row:hover {
  background: color-mix(in oklab, var(--color-border) 40%, transparent);
}

.task-row--dragging {
  opacity: 0.6;
}

.task-cell {
  white-space: nowrap;
}

.task-cell--title {
  white-space: normal;
}

/* Flex on an inner span: a flex <td> leaves table layout and stops
   stretching to the row height (DEV-245). */
.task-cell--id :deep(.task-cell__id) {
  display: inline-flex;
  gap: 6px;
  align-items: baseline;
}

.task-row--before > td {
  box-shadow: inset 0 3px var(--color-primary);
}
.task-row--after > td {
  box-shadow: inset 0 -3px var(--color-primary);
}

@media (max-width: 720px) {
  .sprint-table {
    min-width: 560px;
  }
}
</style>
