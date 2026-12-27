<template>
  <SprintGroup
    :board="board"
    :sprint-id="sprint.id"
    :name="sprint.display_name"
    :drop-target="hoverSprintId === sprint.id"
    :tasks="getPagedTasksForSprint(sprint.id)"
    :total="total"
    :offset="sprintTaskOffset(sprint.id)"
    empty-text="No tasks in this sprint."
    :pagination-label="`Sprint #${recordId(sprint.id)} pagination`"
    :data-sprint-id="sprint.id"
    @dragenter.prevent="onSprintDragEnter($event, sprint.id)"
    @dragleave="onSprintDragLeave(sprint.id)"
    @dragover.prevent="onSprintDragOver($event, sprint.id)"
    @drop.prevent="onSprintDrop($event, sprint.id)"
    @page="goToSprintPage(sprint.id, $event)"
  >
    <template #header>
      <div class="group-title">
        <div class="group-title__heading">
          <h2>{{ sprint.display_name }}</h2>
          <span class="badge" :class="badgeClass(sprint.state)">{{ sprint.state }}</span>
        </div>
        <SprintMeta
          :sprint="sprint"
          :tasks="tasksError ? [] : tasks"
          :start-delay="startDelayLookup.get(sprint.id)"
          :overdue-limit="overdueLimitLookup.get(sprint.id)"
        />
      </div>
      <span v-if="!tasksError" class="group-count">
        <UiHoverButton v-if="statusRows" :label="`${total} tasks in ${sprint.display_name}, count per status`">
          {{ total }} tasks
          <template #card><UiBreakdown :rows="statusRows" /></template>
        </UiHoverButton>
        <template v-else>{{ total }} task{{ total === 1 ? '' : 's' }}</template>
      </span>
      <div class="group-actions">
        <UiButton
          class="small"
          type="button"
          :variant="isSprintManual(sprint.id) ? 'primary' : ''"
          :aria-pressed="isSprintManual(sprint.id)"
          :disabled="busy"
          data-testid="sprint-manual-order"
          :aria-label="`Manual order for ${sprint.display_name}`"
          :title="
            isSprintManual(sprint.id)
              ? 'Use field sorting'
              : 'Switch to Manual order to drag rows before or after another task'
          "
          @click="toggleSprintManual(sprint.id)"
        >
          <IconGlyph name="list" aria-hidden="true" />
          <span>Manual order</span>
        </UiButton>
        <UiLoader v-if="isLifecycleBusy(sprint.id)" size="sm" />
        <UiButton
          class="small responsive-action"
          type="button"
          data-testid="sprint-add-task"
          :aria-label="`Add task to ${sprint.display_name}`"
          :title="sprintAddTitle(sprint)"
          :disabled="busy || taskPanelOpen || sprintAddDisabled(sprint)"
          @click="openCreateForSprint(sprint)"
        >
          <IconGlyph name="plus" aria-hidden="true" />
          <span class="responsive-action__label">Add task</span>
        </UiButton>
        <UiButton
          v-if="canStartSprint(sprint)"
          class="small"
          type="button"
          :aria-label="`Start ${sprint.display_name}`"
          :disabled="isLifecycleBusy(sprint.id)"
          @click="startSprint(sprint)"
        >
          Start
        </UiButton>
        <UiButton
          v-if="canCompleteSprint(sprint)"
          class="small"
          type="button"
          :aria-label="`Complete ${sprint.display_name}`"
          :disabled="isLifecycleBusy(sprint.id)"
          @click="completeSprint(sprint)"
        >
          Complete
        </UiButton>
        <UiButton
          v-if="canReopenSprint(sprint)"
          class="small"
          type="button"
          :aria-label="`Reopen ${sprint.display_name}`"
          :disabled="isLifecycleBusy(sprint.id)"
          @click="reopenSprint(sprint)"
        >
          Reopen
        </UiButton>
        <UiButton
          class="small"
          type="button"
          :aria-label="`Insights for ${sprint.display_name}`"
          @click="emit('insights')"
        >
          Insights
        </UiButton>
        <UiButton
          icon-only
          type="button"
          :aria-label="`Edit ${sprint.display_name}`"
          :title="`Edit ${sprint.display_name}`"
          @click="emit('edit')"
        >
          <IconGlyph name="edit" />
        </UiButton>
        <UiButton
          class="sprint-delete-button"
          icon-only
          type="button"
          :aria-label="`Delete ${sprint.display_name}`"
          :title="`Delete ${sprint.display_name}`"
          data-testid="sprint-delete"
          :disabled="deleteDisabled"
          @click="emit('delete')"
        >
          <IconGlyph name="trash" />
        </UiButton>
      </div>
    </template>
  </SprintGroup>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { SprintListItem } from '../../api/types'
import type { SprintBoard } from '../../composables/sprints/sprintBoard'
import { taskStatusRows } from '../../utils/breakdown'
import { recordId } from '../../utils/recordFolders'
import IconGlyph from '../IconGlyph.vue'
import UiBreakdown from '../UiBreakdown.vue'
import UiButton from '../UiButton.vue'
import UiHoverButton from '../UiHoverButton.vue'
import UiLoader from '../UiLoader.vue'
import SprintGroup from './SprintGroup.vue'
import SprintMeta from './SprintMeta.vue'

const props = defineProps<{ sprint: SprintListItem; board: SprintBoard; deleteDisabled: boolean }>()
const emit = defineEmits<{ insights: []; edit: []; delete: [] }>()

const { busy } = props.board
const { hoverSprintId, onSprintDragEnter, onSprintDragLeave, onSprintDragOver, onSprintDrop } = props.board.drag
const {
  isLifecycleBusy,
  canStartSprint,
  canCompleteSprint,
  canReopenSprint,
  startSprint,
  completeSprint,
  reopenSprint,
} = props.board.lifecycle
const {
  isSprintManual,
  toggleSprintManual,
  getTasksForSprint,
  getPagedTasksForSprint,
  sprintTaskOffset,
  goToSprintPage,
} = props.board.lists
const { overdueLimitLookup, startDelayLookup } = props.board.sprintWindow
const { taskPanelOpen, sprintAddDisabled, sprintAddTitle, openCreateForSprint } = props.board.taskPanel
const { tasksError } = props.board.taskState

const tasks = computed(() => getTasksForSprint(props.sprint.id))
const total = computed(() => tasks.value.length)
const statusRows = computed(() => taskStatusRows(tasks.value))

function badgeClass(state: string) {
  const lowered = (state || '').toLowerCase()
  if (lowered === 'active') return 'badge--info'
  if (lowered === 'overdue') return 'badge--danger'
  if (lowered === 'complete') return 'badge--success'
  return 'badge--muted'
}
</script>

<style scoped>
.group-title__heading {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  min-width: 0;
}

.badge {
  display: inline-flex;
  align-items: center;
  padding: 0.15rem 0.45rem;
  border-radius: var(--radius-pill);
  font-size: var(--text-xs, 0.75rem);
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.badge--info {
  background: color-mix(in oklab, var(--color-accent) 18%, transparent);
  color: var(--color-accent-strong);
}

.badge--danger {
  background: color-mix(in oklab, var(--color-danger) 18%, transparent);
  color: var(--color-danger-strong);
}

.badge--success {
  background: color-mix(in oklab, var(--color-success) 18%, transparent);
  color: var(--color-success-strong);
}

.badge--muted {
  background: color-mix(in oklab, var(--color-muted) 20%, transparent);
  color: var(--color-muted);
}

.sprint-delete-button {
  background: color-mix(in oklab, var(--color-surface) 94%, transparent);
  border-color: color-mix(in oklab, var(--color-border) 85%, transparent);
  color: var(--color-muted);
  transition:
    background var(--duration-fast) var(--ease-standard),
    border-color var(--duration-fast) var(--ease-standard),
    color var(--duration-fast) var(--ease-standard);
}

.sprint-delete-button:hover {
  background: color-mix(in oklab, var(--color-danger) 18%, transparent);
  color: var(--color-danger);
  border-color: color-mix(in oklab, var(--color-danger) 45%, transparent);
}

.sprint-delete-button:hover .icon-glyph {
  color: inherit;
}
</style>
