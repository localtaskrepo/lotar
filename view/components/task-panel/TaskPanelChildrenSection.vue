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
        <!-- DEV-1063: a child in another repo (repo:ID) opens its own LoTaR, when it has a link. -->
        <component
          :is="external(child) && !child.url ? 'span' : 'a'"
          class="task-panel-children__row"
          :class="{
            'task-panel-children__row--done': child.done,
            'task-panel-children__row--unresolved': child.unresolved,
          }"
          :href="external(child) ? child.url : `/task/${encodeURIComponent(child.id)}`"
          :target="external(child) && child.url ? '_blank' : undefined"
          :rel="external(child) && child.url ? 'noopener noreferrer' : undefined"
          :title="child.unresolved"
          @click="external(child) || open($event, child.id)"
        >
          <span class="task-panel-children__id">{{ child.id }}</span>
          <span class="task-panel-children__status">{{ child.unresolved ? 'unresolved' : child.status }}</span>
          <span class="task-panel-children__title">{{ child.unresolved || child.title }}</span>
        </component>
      </li>
    </ul>
  </section>
</template>

<script setup lang="ts">
import type { ChildProgress, ChildStatus } from '../../api/types'
import { crossRepoReference } from '../../utils/relationships'
import { useTaskPanelController } from '../../composables/useTaskPanelController'

/** DEV-1061: a parent's children with their status; a child opens on click. */
defineProps<{ progress: ChildProgress }>()

const { navigateTask } = useTaskPanelController()

function external(child: ChildStatus) {
  return crossRepoReference(child.id)
}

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

/* One grid for all rows, so IDs of different lengths (repo:ID, DEV-1063) keep the columns aligned. */
.task-panel-children__list {
  list-style: none;
  margin: 0;
  padding: 0;
  display: grid;
  grid-template-columns: max-content minmax(0, 7.5rem) minmax(0, 1fr);
}

.task-panel-children__list > li {
  display: grid;
  grid-column: 1 / -1;
  grid-template-columns: subgrid;
}

.task-panel-children__row {
  display: grid;
  grid-column: 1 / -1;
  grid-template-columns: subgrid;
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

.task-panel-children__row--unresolved .task-panel-children__status {
  color: var(--color-warning-strong);
}

.task-panel-children__title {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
