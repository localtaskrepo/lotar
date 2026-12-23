<template>
  <SprintGroup
    id="backlog"
    class="backlog-group"
    :board="board"
    :sprint-id="null"
    name="backlog"
    :drop-target="hoverBacklog"
    :tasks="pagedBacklogTasks"
    :total="backlogTotalCount"
    :offset="backlogOffset"
    :empty-text="backlogOrderError ? '' : 'Backlog is clear.'"
    pagination-label="Backlog pagination"
    data-sprint-id="backlog"
    @dragenter.prevent="onBacklogDragEnter($event)"
    @dragleave="onBacklogDragLeave"
    @dragover.prevent="onBacklogDragOver($event)"
    @drop.prevent="onBacklogDrop($event)"
    @page="goToBacklogPage"
  >
    <template #header>
      <div class="group-title">
        <h2>Backlog</h2>
        <div class="group-meta">
          <span class="muted">Unassigned tasks</span>
          <span v-if="backlogManualOrder" class="muted">Drag rows to reorder</span>
        </div>
      </div>
      <div v-if="!tasksError" class="group-count backlog-count">
        <span class="backlog-count__text">
          <UiHoverButton v-if="statusRows" :label="`Backlog: ${countText}, count per status`">
            {{ countText }}
            <template #card><UiBreakdown :rows="statusRows" /></template>
          </UiHoverButton>
          <template v-else>{{ countText }}</template>
        </span>
      </div>
      <div class="group-actions backlog-actions">
        <UiButton
          class="small"
          type="button"
          :variant="backlogManualOrder ? 'primary' : ''"
          :aria-pressed="backlogManualOrder"
          :disabled="busy"
          data-testid="backlog-manual-order"
          :title="
            backlogManualOrder
              ? 'Use field sorting'
              : 'Switch to Manual order to drag rows before or after another task'
          "
          @click="backlogManualOrder = !backlogManualOrder"
        >
          <IconGlyph name="list" aria-hidden="true" />
          <span>Manual order</span>
        </UiButton>
        <UiButton
          class="small responsive-action"
          type="button"
          data-testid="backlog-add-task"
          aria-label="Add backlog task"
          title="Add backlog task"
          :disabled="busy || taskPanelOpen"
          @click="openCreateForBacklog"
        >
          <IconGlyph name="plus" aria-hidden="true" />
          <span class="responsive-action__label">Add task</span>
        </UiButton>
      </div>
    </template>
    <template #error>
      <LoadErrorCard
        v-if="backlogOrderError"
        class="backlog-order-error"
        what="the manual backlog order"
        :message="backlogOrderError"
        :loading="backlogOrderLoading"
        data-testid="backlog-order-load-error"
        @retry="refreshBacklogOrder"
      />
    </template>
    <p v-if="unloadedDoneCount > 0" class="backlog-older muted" data-testid="backlog-older-done">
      {{ unloadedDoneCount }} older done task{{ unloadedDoneCount === 1 ? '' : 's' }} not loaded.
      <UiButton
        variant="ghost"
        type="button"
        :disabled="busy"
        data-testid="backlog-load-older-done"
        @click="loadOlderDoneTasks"
      >
        Load older
      </UiButton>
    </p>
  </SprintGroup>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { SprintBoard } from '../../composables/sprints/sprintBoard'
import { taskStatusRows } from '../../utils/breakdown'
import IconGlyph from '../IconGlyph.vue'
import LoadErrorCard from '../LoadErrorCard.vue'
import UiBreakdown from '../UiBreakdown.vue'
import UiButton from '../UiButton.vue'
import UiHoverButton from '../UiHoverButton.vue'
import SprintGroup from './SprintGroup.vue'

const props = defineProps<{ board: SprintBoard }>()

const { busy } = props.board
const { hoverBacklog, onBacklogDragEnter, onBacklogDragLeave, onBacklogDragOver, onBacklogDrop } = props.board.drag
const {
  backlogManualOrder,
  backlogOrderLoading,
  backlogOrderError,
  refreshBacklogOrder,
  backlogOffset,
  backlogTotalCount,
  backlogPageStart,
  backlogPageEnd,
  pagedBacklogTasks,
  sortedBacklogTasks,
  goToBacklogPage,
} = props.board.lists
const { taskPanelOpen, openCreateForBacklog } = props.board.taskPanel
const { tasksError, unloadedDoneCount, loadOlderDoneTasks } = props.board.taskState

const countText = computed(() => {
  const total = backlogTotalCount.value
  if (backlogOffset.value === 0 && backlogPageEnd.value === total) return `${total} task${total === 1 ? '' : 's'}`
  return `${backlogPageStart.value}–${backlogPageEnd.value} / ${total}`
})
const statusRows = computed(() => {
  const rows = taskStatusRows(sortedBacklogTasks.value)
  if (!rows || !unloadedDoneCount.value) return rows
  const older = { key: ':unloaded', label: 'Older done, not loaded', value: unloadedDoneCount.value }
  return [...rows, { ...older, part: 'unloaded', muted: true }]
})
</script>

<style scoped>
.backlog-order-error {
  margin-top: 12px;
}

.backlog-count {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  justify-content: flex-end;
}

.backlog-older {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  margin: 0;
  font-size: var(--text-sm, 0.875rem);
}
</style>
