<template>
  <UiHoverCard
    v-if="progress && progress.total > 0"
    :disabled="!rows"
    class="child-progress"
    :class="{ 'child-progress--done': progress.done === progress.total }"
    :title="rows ? undefined : label"
    data-testid="child-progress"
    @click="keepFromRow"
    @dblclick="keepFromRow"
  >
    <template #default="{ describedBy }">
      <component
        :is="rows ? 'button' : 'span'"
        :type="rows ? 'button' : undefined"
        class="child-progress__trigger"
        :aria-label="taskId ? `${taskId}: ${label}` : label"
        :aria-describedby="describedBy"
      >
        <span class="child-progress__bar" aria-hidden="true"><span :style="{ width: percent }"></span></span>
        <span class="child-progress__count">{{ progress.done }}/{{ progress.total }}</span>
      </component>
    </template>
    <template v-if="rows" #card>
      <UiBreakdown :rows="rows" />
      <UiHoverList v-if="openChildren.length" class="child-progress__open" :items="openChildren" />
    </template>
  </UiHoverCard>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { ChildProgress, ChildStatus } from '../api/types'
import { statusCounts, totalRow, type BreakdownRow, type HoverListItem } from '../utils/breakdown'
import UiBreakdown from './UiBreakdown.vue'
import UiHoverCard from './UiHoverCard.vue'
import UiHoverList from './UiHoverList.vue'

/** DEV-1061: how many of a task's children are finished, on list rows and board cards; a hover card lists them. */
const props = defineProps<{
  progress?: ChildProgress | null
  /** Tells the counts of a list apart for a screen reader. */
  taskId?: string
  /** Inside a link, which holds no control: only the browser's own hover text. */
  plain?: boolean
}>()

const label = computed(() => (props.progress ? `${props.progress.done} of ${props.progress.total} children done` : ''))
const percent = computed(() =>
  props.progress && props.progress.total > 0 ? `${(props.progress.done / props.progress.total) * 100}%` : '0%',
)

/** Children per status; null when they are not all known here. */
const rows = computed<BreakdownRow[] | null>(() => {
  const { progress } = props
  if (!progress || props.plain || progress.children.length !== progress.total) return null
  const parts = statusCounts(progress.children.map((child) => ({ status: statusOf(child), done: child.done })))
  return [
    ...parts.map(({ key, label: status, count }) => ({ key, label: status, value: count, part: 'status' })),
    totalRow(progress.total),
  ]
})
const openChildren = computed<HoverListItem[]>(() =>
  (props.progress?.children ?? [])
    .filter((child) => !child.done)
    .map((child) => ({ key: child.id, id: child.id, text: child.title, note: statusOf(child) })),
)
function statusOf(child: ChildStatus): string {
  return child.unresolved ? 'unresolved' : child.status
}
/** In a clickable row or card: a tap on the count shows its card only. */
function keepFromRow(event: Event) {
  if (rows.value) event.stopPropagation()
}
</script>

<style scoped>
.child-progress {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  color: var(--color-muted);
  font-size: var(--text-xs, 0.75rem);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

.child-progress__trigger {
  display: inherit;
  align-items: inherit;
  gap: inherit;
  padding: 0;
  border: none;
  border-radius: var(--radius-sm, 6px);
  background: none;
  color: inherit;
  font: inherit;
  font-variant-numeric: inherit;
  white-space: inherit;
}

button.child-progress__trigger {
  cursor: help;
}

button.child-progress__trigger:focus-visible {
  outline: 2px solid var(--color-accent);
}

.child-progress__open {
  margin-top: 12px;
}

.child-progress__bar {
  display: inline-block;
  width: 28px;
  height: 4px;
  border-radius: var(--radius-pill);
  background: color-mix(in oklab, var(--color-muted) 25%, transparent);
  overflow: hidden;
}

.child-progress__bar > span {
  display: block;
  height: 100%;
  background: var(--color-accent);
}

.child-progress--done .child-progress__bar > span {
  background: var(--color-success-strong);
}
</style>
