<template>
  <UiModal
    :open="task !== null"
    :aria-label="task ? `Actions for ${task.id}` : 'Task actions'"
    size="sm"
    @close="emit('close')"
  >
    <div v-if="task" class="card-actions" data-testid="board-card-actions-dialog">
      <header class="row card-actions__header">
        <div class="card-actions__title">
          <span class="muted">{{ task.id }}</span>
          <strong>{{ task.title }}</strong>
        </div>
        <UiButton
          variant="ghost"
          icon-only
          type="button"
          aria-label="Close dialog"
          title="Close dialog"
          @click="emit('close')"
        >
          <IconGlyph name="close" />
        </UiButton>
      </header>
      <p class="muted card-actions__label">Move to</p>
      <div class="card-actions__list" role="group" aria-label="Move to">
        <button
          v-for="col in moveTargets"
          :key="col.key"
          type="button"
          class="card-actions__item"
          :aria-pressed="isCurrentStatus(task, col)"
          :disabled="!statusAllowed(task.id, col)"
          :title="statusAllowed(task.id, col) ? undefined : refusedMessage(task.id, col)"
          @click="emit('move', col)"
        >
          <span>{{ col.label }}</span>
          <IconGlyph v-if="isCurrentStatus(task, col)" name="check" aria-hidden="true" />
          <span v-else-if="!statusAllowed(task.id, col)" class="muted card-actions__refused"
            >not in {{ projectOf(task.id) }}</span
          >
          <span v-else class="muted">{{ countOf(col) }}</span>
        </button>
      </div>
      <UiButton type="button" class="card-actions__open" @click="emit('open')">Open task</UiButton>
    </div>
  </UiModal>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { TaskDTO } from '../../api/types'
import type { BoardColumnDescriptor, BoardColumns } from '../../composables/board/useBoardColumns'
import { completionStatusKey } from '../../composables/useCompletionPolicy'
import { projectOf } from '../../utils/text'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'

/** The card's ⋯ sheet: move without dragging, or open the task. */
const props = defineProps<{
  /** The card's task; null while the sheet is closed. */
  task: TaskDTO | null
  columns: BoardColumns
}>()

const emit = defineEmits<{
  (event: 'close'): void
  (event: 'move', col: BoardColumnDescriptor): void
  (event: 'open'): void
}>()

const { boardColumns, statusAllowed, refusedMessage, countOf } = props.columns

const moveTargets = computed(() => boardColumns.value.filter((col) => !col.synthetic))
function isCurrentStatus(task: TaskDTO, col: BoardColumnDescriptor): boolean {
  return completionStatusKey(task.status) === completionStatusKey(col.label)
}
</script>

<style scoped>
.card-actions {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.card-actions__header {
  justify-content: space-between;
  align-items: flex-start;
  gap: 8px;
}

.card-actions__title {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  overflow-wrap: anywhere;
}

.card-actions__label {
  margin: 4px 0 0;
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.card-actions__list {
  display: flex;
  flex-direction: column;
}

.card-actions__item {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
  min-height: 44px;
  padding: 0 4px;
  border: none;
  border-bottom: 1px solid var(--border);
  background: none;
  color: var(--fg);
  font: inherit;
  text-align: left;
  cursor: pointer;
}

/* DEV-1291: a status the card's project lacks stays listed, dimmed, with a note. */
.card-actions__item:disabled {
  color: var(--color-muted, var(--fg));
  opacity: 0.55;
  cursor: not-allowed;
}
.card-actions__refused {
  font-size: var(--text-xs, 0.75rem);
}
.card-actions__item[aria-pressed='true'] {
  color: var(--color-accent-strong, var(--color-accent));
  font-weight: 600;
}
</style>
