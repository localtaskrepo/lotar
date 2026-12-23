<template>
  <UiHoverButton
    v-if="breakdown"
    class="muted lane-count"
    :class="{ warn: overLimit }"
    :label="`${title}: ${text}, count per status`"
  >
    {{ text }}
    <template #card>
      <UiBreakdown class="lane-breakdown" data-testid="lane-breakdown" :rows="statusRows" />
      <template v-if="breakdown.swimlanes.length">
        <div class="muted lane-breakdown__heading">Per swimlane</div>
        <UiBreakdown class="lane-breakdown" data-testid="lane-breakdown" :rows="swimlaneRows" />
        <p v-if="breakdown.overlapping" class="muted lane-breakdown__note">Some tickets are in several swimlanes.</p>
      </template>
    </template>
  </UiHoverButton>
  <span v-else class="muted lane-count" :class="{ warn: overLimit }">{{ text }}</span>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { LaneBreakdown, LaneCount } from '../../composables/board/useBoardSwimlanes'
import { totalRow, type BreakdownRow } from '../../utils/breakdown'
import UiBreakdown from '../UiBreakdown.vue'
import UiHoverButton from '../UiHoverButton.vue'

/** A lane's ticket count against its WIP limit; a stacked lane's shows the count per status on hover. */
const props = defineProps<{
  title: string
  count: number
  limit: number
  overLimit: boolean
  breakdown: LaneBreakdown | null
  /** Say what is counted, where no column title stands beside the number. */
  unit?: boolean
}>()

// The card shows the first swimlanes; the board below lists them all.
const MAX_SWIMLANES = 10
const rowsOf = (counts: LaneCount[], part: string): BreakdownRow[] =>
  counts.map(({ key, label, count }) => ({ key, label, value: count, part }))
const statusRows = computed<BreakdownRow[]>(() => [
  ...rowsOf(props.breakdown?.statuses ?? [], 'status'),
  totalRow(props.count),
  ...(props.limit > 0
    ? [
        {
          key: ':limit',
          label: `WIP limit${props.overLimit ? ' (exceeded)' : ''}`,
          value: props.limit,
          part: 'limit',
          warn: props.overLimit,
        },
      ]
    : []),
])
const swimlaneRows = computed<BreakdownRow[]>(() => {
  const { swimlanes = [], unloaded = 0 } = props.breakdown ?? {}
  const list = rowsOf(swimlanes.slice(0, MAX_SWIMLANES), 'swimlane')
  const hidden = swimlanes.length - MAX_SWIMLANES
  if (hidden > 0)
    list.push({
      key: ':more',
      label: `+${hidden} more ${hidden === 1 ? 'swimlane' : 'swimlanes'}`,
      part: 'more',
      muted: true,
    })
  if (unloaded) list.push({ key: ':unloaded', label: 'Not loaded yet', value: unloaded, part: 'unloaded', muted: true })
  return list
})

const text = computed(() => {
  const number = props.limit > 0 ? `${props.count} / ${props.limit}` : `${props.count}`
  if (!props.unit) return number
  return `${number} ${props.count === 1 && props.limit <= 0 ? 'ticket' : 'tickets'}`
})
</script>

<style scoped>
.lane-count {
  white-space: nowrap;
}
.warn {
  color: var(--color-danger-strong);
  font-weight: 600;
}

.lane-breakdown__heading {
  margin: 12px 0 4px;
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
}
.lane-breakdown__note {
  margin: 8px 0 0;
  font-size: var(--text-xs, 0.75rem);
}
</style>
