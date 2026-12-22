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
          <template v-if="backlogTotalCount === 0">0 tasks</template>
          <template v-else-if="backlogOffset === 0 && backlogPageEnd === backlogTotalCount">
            {{ backlogTotalCount }} task{{ backlogTotalCount === 1 ? '' : 's' }}
          </template>
          <template v-else>{{ backlogPageStart }}–{{ backlogPageEnd }} / {{ backlogTotalCount }}</template>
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
import type { SprintBoard } from '../../composables/sprints/sprintBoard'
import IconGlyph from '../IconGlyph.vue'
import LoadErrorCard from '../LoadErrorCard.vue'
import UiButton from '../UiButton.vue'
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
  goToBacklogPage,
} = props.board.lists
const { taskPanelOpen, openCreateForBacklog } = props.board.taskPanel
const { tasksError, unloadedDoneCount, loadOlderDoneTasks } = props.board.taskState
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
