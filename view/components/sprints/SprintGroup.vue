<template>
  <UiCard class="sprint-group" :class="{ 'sprint-group--drop': dropTarget }" @mouseleave="hideReorderHint">
    <header class="group-header">
      <button
        class="collapse-btn"
        type="button"
        :aria-expanded="isExpanded(key)"
        :aria-label="`${isExpanded(key) ? 'Collapse' : 'Expand'} ${name}`"
        @click="toggleSection(key)"
      >
        <span aria-hidden="true">{{ isExpanded(key) ? '▾' : '▸' }}</span>
      </button>
      <slot name="header" />
    </header>
    <!-- Outside the collapsing part: a collapsed list still shows its failed load. -->
    <slot name="error" />
    <transition name="collapse">
      <div v-show="isExpanded(key)" class="group-body">
        <p v-if="placeholder" class="muted empty-placeholder">{{ placeholder }}</p>
        <SprintTaskTable v-if="total" :board="board" :sprint-id="sprintId" :tasks="tasks" />
        <UiPagination
          :offset="offset"
          :total="total"
          :page-size="tasksPageSize"
          :disabled="busy"
          :ariaLabel="paginationLabel"
          @page="emit('page', $event)"
        />
        <slot />
      </div>
    </transition>
  </UiCard>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { TaskDTO } from '../../api/types'
import type { SprintBoard } from '../../composables/sprints/sprintBoard'
import { sectionKey } from '../../composables/sprints/useSprintSections'
import UiCard from '../UiCard.vue'
import UiPagination from '../UiPagination.vue'
import SprintTaskTable from './SprintTaskTable.vue'

/** The card of one task list: a sprint, or the backlog (`sprintId` null). */
const props = defineProps<{
  board: SprintBoard
  sprintId: number | null
  name: string
  dropTarget: boolean
  /** The current page's tasks. */
  tasks: TaskDTO[]
  /** Tasks on all pages. */
  total: number
  offset: number
  /** Shown when there are no tasks; empty shows nothing. */
  emptyText: string
  paginationLabel: string
}>()
const emit = defineEmits<{ page: [page: number] }>()

const { busy } = props.board
const { hideReorderHint } = props.board.hint
const { tasksPageSize } = props.board.lists
const { isExpanded, toggleSection } = props.board.sections
const { tasksError } = props.board.taskState
const key = computed(() => sectionKey(props.sprintId))
const placeholder = computed(() => {
  if (props.total) return ''
  return tasksError.value ? 'Tasks not loaded.' : props.emptyText
})
</script>

<style scoped>
.sprint-group {
  position: relative;
  transition:
    border-color var(--duration-med) var(--ease-standard),
    background var(--duration-med) var(--ease-standard);
}

.sprint-group--drop {
  border: 1px dashed var(--color-accent);
  background: color-mix(in oklab, var(--color-accent) 10%, transparent);
}

.group-header {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
}

.collapse-btn {
  border: none;
  background: transparent;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: var(--control-height);
  height: var(--control-height);
  flex: 0 0 auto;
  align-self: flex-start;
  cursor: pointer;
  color: inherit;
}

/* Both cards fill the header slot with these. */
:slotted(.group-title) {
  display: flex;
  flex: 1 1 136px;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

:slotted(.group-title h2) {
  margin: 0;
  font-size: var(--text-lg, 1.125rem);
  min-width: 0;
  overflow-wrap: anywhere;
}

:slotted(.group-meta) {
  display: flex;
  flex-wrap: wrap;
  gap: 12px 18px;
  align-items: center;
}

:slotted(.group-count) {
  margin-left: auto;
  font-size: var(--text-sm, 0.875rem);
  color: var(--color-muted);
}

:slotted(.group-actions) {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
  justify-content: flex-end;
}

.group-body {
  margin-top: 12px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.empty-placeholder {
  margin: 0;
}

.collapse-enter-active,
.collapse-leave-active {
  transition: opacity var(--duration-med) var(--ease-standard);
}

.collapse-enter-from,
.collapse-leave-to {
  opacity: 0;
}

@media (max-width: 720px) {
  :slotted(.group-actions) {
    width: 100%;
    justify-content: flex-start;
  }
}
</style>
