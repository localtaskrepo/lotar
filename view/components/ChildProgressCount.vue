<template>
  <span
    v-if="progress && progress.total > 0"
    class="child-progress"
    :class="{ 'child-progress--done': progress.done === progress.total }"
    :title="label"
    :aria-label="label"
    data-testid="child-progress"
  >
    <span class="child-progress__bar" aria-hidden="true"><span :style="{ width: percent }"></span></span>
    <span class="child-progress__count">{{ progress.done }}/{{ progress.total }}</span>
  </span>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { ChildProgress } from '../api/types'

/** DEV-1061: how many of a task's children are finished, on list rows and board cards. */
const props = defineProps<{ progress?: ChildProgress | null }>()

const label = computed(() => (props.progress ? `${props.progress.done} of ${props.progress.total} children done` : ''))
const percent = computed(() =>
  props.progress && props.progress.total > 0 ? `${(props.progress.done / props.progress.total) * 100}%` : '0%',
)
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
