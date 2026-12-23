<template>
  <dl class="breakdown" data-testid="breakdown">
    <div
      v-for="row in rows"
      :key="row.key"
      class="breakdown__row"
      :class="{ 'breakdown__row--total': row.part === 'total', warn: row.warn, muted: row.muted }"
      :data-part="row.part"
    >
      <dt>{{ row.label }}</dt>
      <dd v-if="row.value !== undefined">{{ row.value }}</dd>
    </div>
  </dl>
</template>

<script setup lang="ts">
import type { BreakdownRow } from '../utils/breakdown'

/** What a number is made of, for a hover card: one line per part. */
defineProps<{ rows: readonly BreakdownRow[] }>()
</script>

<style scoped>
.breakdown {
  margin: 0;
  display: grid;
  gap: 4px;
}
.breakdown__row {
  display: flex;
  justify-content: space-between;
  gap: 24px;
}
.breakdown__row dt {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.breakdown__row dd {
  margin: 0;
  font-variant-numeric: tabular-nums;
}
.breakdown__row--total {
  padding-top: 4px;
  border-top: 1px solid var(--color-border);
  font-weight: 600;
}
.warn {
  color: var(--color-danger-strong);
  font-weight: 600;
}
</style>
