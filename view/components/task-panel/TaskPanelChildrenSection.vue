<template>
  <section
    class="task-panel__group task-panel-children"
    aria-labelledby="task-panel-children-heading"
    data-testid="task-panel-children"
  >
    <header class="task-panel-children__header">
      <h3 id="task-panel-children-heading" class="task-panel-children__heading">Children</h3>
      <span class="task-panel-children__count" data-testid="task-panel-children-count"
        >{{ progress.done }} of {{ progress.total }} done</span
      >
    </header>
    <ul class="task-panel-children__list">
      <li v-for="child in progress.children" :key="child.id">
        <a
          class="task-panel-children__row"
          :class="{ 'task-panel-children__row--done': child.done }"
          :href="`/task/${encodeURIComponent(child.id)}`"
          @click="open($event, child.id)"
        >
          <span class="task-panel-children__id">{{ child.id }}</span>
          <span class="task-panel-children__status">{{ child.status }}</span>
          <span class="task-panel-children__title">{{ child.title }}</span>
        </a>
      </li>
    </ul>
  </section>
</template>

<script setup lang="ts">
import type { ChildProgress } from '../../api/types'
import { useTaskPanelController } from '../../composables/useTaskPanelController'

/** DEV-1061: a parent's children with their status; a child opens on click. */
defineProps<{ progress: ChildProgress }>()

const { navigateTask } = useTaskPanelController()

function open(event: MouseEvent, id: string) {
  if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return
  event.preventDefault()
  void navigateTask(id)
}
</script>

<style scoped>
.task-panel-children {
  gap: var(--space-2, 0.5rem);
}

.task-panel-children__header {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: var(--space-2, 0.5rem);
}

.task-panel-children__heading {
  margin: 0;
  font-weight: 600;
  font-size: var(--text-sm, 0.875rem);
}

.task-panel-children__count {
  color: var(--color-muted);
  font-size: var(--text-sm, 0.875rem);
  font-variant-numeric: tabular-nums;
}

.task-panel-children__list {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
}

.task-panel-children__row {
  display: grid;
  grid-template-columns: max-content 7.5rem minmax(0, 1fr);
  gap: var(--space-2, 0.5rem);
  align-items: baseline;
  padding: var(--space-1, 0.25rem) var(--space-2, 0.5rem);
  border-radius: var(--radius-md);
  color: var(--color-fg);
  text-decoration: none;
}

.task-panel-children__row:hover,
.task-panel-children__row:focus-visible {
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 82%, transparent);
}

.task-panel-children__id {
  font-variant-numeric: tabular-nums;
  color: var(--color-muted);
}

.task-panel-children__status {
  color: var(--color-muted);
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.task-panel-children__row--done .task-panel-children__status {
  color: var(--color-success-strong);
}

.task-panel-children__title {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
