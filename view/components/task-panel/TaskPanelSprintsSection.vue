<template>
  <fieldset class="task-panel__group">
    <legend>Sprints</legend>
    <div v-if="loading" class="task-panel__sprints-loading">
      <UiLoader size="sm">Loading sprint info…</UiLoader>
    </div>
    <div v-else class="task-panel__sprint-area">
      <ChipListField
        class="task-panel__sprint-field"
        :model-value="sprintChipLabels"
        empty-label="Not assigned to a sprint."
        add-label="Assign sprint"
        add-behavior="external"
        :removable="false"
        :chip-class="null"
        @add-click="openSprintDialog('add')"
      >
        <template #chip="{ index }">
          <span
            v-if="assignedSprints[index]"
            :class="[
              'task-panel__sprint-chip',
              `task-panel__sprint-chip--${assignedSprints[index].state}`,
              { 'task-panel__sprint-chip--missing': assignedSprints[index].missing },
            ]"
          >
            {{ assignedSprints[index].label }}
            <button
              type="button"
              class="task-panel__sprint-chip-remove"
              :aria-label="`Remove ${assignedSprints[index].label}`"
              :title="`Remove ${assignedSprints[index].label}`"
              :disabled="removingSprintId === assignedSprints[index].id"
              @click.stop="removeSprintChip(assignedSprints[index].id)"
            >
              <IconGlyph name="close" />
            </button>
          </span>
        </template>
      </ChipListField>
      <p v-if="assignedSprintNotice" class="task-panel__sprint-warning">
        {{ assignedSprintNotice }}
      </p>
    </div>
  </fieldset>
</template>

<script setup lang="ts">
import type { useTaskPanelSprintAssignment } from '../../composables/task-panel/useTaskPanelSprintAssignment'
import ChipListField from '../ChipListField.vue'
import IconGlyph from '../IconGlyph.vue'
import UiLoader from '../UiLoader.vue'

const props = defineProps<{
  loading: boolean
  assignedSprints: Array<{ id: number; label: string; state: string; missing: boolean }>
  assignedSprintNotice: string
  state: ReturnType<typeof useTaskPanelSprintAssignment>
}>()

const { sprintChipLabels, removingSprintId, openSprintDialog, removeSprintChip } = props.state
</script>

<style scoped>
.task-panel__sprints-loading {
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  color: var(--color-muted);
}

.task-panel__sprint-area {
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}

.task-panel__sprint-chip-remove {
  margin-left: var(--space-1, 0.25rem);
  border: 0;
  background: transparent;
  color: inherit;
  padding: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
  transition: color 0.15s ease;
}

.task-panel__sprint-chip-remove .icon-glyph {
  width: 0.75rem;
  height: 0.75rem;
}

.task-panel__sprint-chip-remove:hover:not(:disabled),
.task-panel__sprint-chip-remove:focus-visible {
  color: var(--color-danger);
}

.task-panel__sprint-chip-remove:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.task-panel__sprint-field :deep(.chip-field__control) {
  align-items: flex-start;
  gap: var(--space-2, 0.5rem);
}

.task-panel__sprint-field :deep(.chip-field__chip) {
  padding: 0;
  background: transparent;
}

.task-panel__sprint-field :deep(.chip-field__add) {
  margin-left: 0;
}

.task-panel__sprint-chip {
  display: inline-flex;
  align-items: center;
  padding: calc(var(--space-1, 0.25rem)) var(--space-2, 0.5rem);
  border-radius: var(--radius-pill);
  font-size: var(--text-xs, 0.75rem);
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 85%, transparent);
  color: var(--color-muted);
  border: 1px solid color-mix(in oklab, var(--color-border) 70%, transparent);
}

.task-panel__sprint-chip--active {
  background: color-mix(in oklab, var(--color-accent) 18%, transparent);
  color: var(--color-accent-strong);
  border-color: color-mix(in oklab, var(--color-accent) 55%, transparent);
}

.task-panel__sprint-chip--overdue {
  background: color-mix(in oklab, var(--color-danger) 18%, transparent);
  color: var(--color-danger-strong);
  border-color: color-mix(in oklab, var(--color-danger) 55%, transparent);
}

.task-panel__sprint-chip--complete {
  background: color-mix(in oklab, var(--color-success) 18%, transparent);
  color: var(--color-success-strong);
  border-color: color-mix(in oklab, var(--color-success) 55%, transparent);
}

.task-panel__sprint-chip--pending,
.task-panel__sprint-chip--unknown {
  background: color-mix(in oklab, var(--color-muted) 18%, transparent);
  color: var(--color-muted);
  border-color: color-mix(in oklab, var(--color-muted) 55%, transparent);
}

.task-panel__sprint-chip--missing {
  background: color-mix(in oklab, var(--color-danger) 12%, transparent);
  color: var(--color-danger-strong);
  border-color: color-mix(in oklab, var(--color-danger) 55%, transparent);
  border-style: dashed;
}

.task-panel__sprint-warning {
  margin-top: var(--space-2, 0.5rem);
  font-size: var(--text-sm, 0.875rem);
  color: var(--color-danger-strong);
}
</style>
