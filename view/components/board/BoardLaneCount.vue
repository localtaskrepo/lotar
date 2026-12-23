<template>
  <UiHoverCard v-if="breakdown">
    <template #default="{ describedBy }">
      <button
        type="button"
        class="muted lane-count lane-count--button"
        :class="{ warn: overLimit }"
        :aria-label="`${title}: ${text}, count per status`"
        :aria-describedby="describedBy"
      >
        {{ text }}
      </button>
    </template>
    <template #card>
      <dl class="lane-breakdown" data-testid="lane-breakdown">
        <div v-for="status in breakdown.statuses" :key="status.key" class="lane-breakdown__row" data-part="status">
          <dt>{{ status.label }}</dt>
          <dd>{{ status.count }}</dd>
        </div>
        <div class="lane-breakdown__row lane-breakdown__total" data-part="total">
          <dt>Total</dt>
          <dd>{{ count }}</dd>
        </div>
        <div v-if="limit > 0" class="lane-breakdown__row" :class="{ warn: overLimit }" data-part="limit">
          <dt>WIP limit{{ overLimit ? ' (exceeded)' : '' }}</dt>
          <dd>{{ limit }}</dd>
        </div>
      </dl>
      <template v-if="breakdown.swimlanes.length">
        <div class="muted lane-breakdown__heading">Per swimlane</div>
        <dl class="lane-breakdown">
          <div
            v-for="group in breakdown.swimlanes.slice(0, MAX_SWIMLANES)"
            :key="group.key"
            class="lane-breakdown__row"
            data-part="swimlane"
          >
            <dt>{{ group.label }}</dt>
            <dd>{{ group.count }}</dd>
          </div>
          <div v-if="hiddenSwimlanes" class="lane-breakdown__row muted" data-part="more">
            <dt>+{{ hiddenSwimlanes }} more {{ hiddenSwimlanes === 1 ? 'swimlane' : 'swimlanes' }}</dt>
          </div>
          <div v-if="breakdown.unloaded" class="lane-breakdown__row muted" data-part="unloaded">
            <dt>Not loaded yet</dt>
            <dd>{{ breakdown.unloaded }}</dd>
          </div>
        </dl>
        <p v-if="breakdown.overlapping" class="muted lane-breakdown__note">Some tickets are in several swimlanes.</p>
      </template>
    </template>
  </UiHoverCard>
  <span v-else class="muted lane-count" :class="{ warn: overLimit }">{{ text }}</span>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { LaneBreakdown } from '../../composables/board/useBoardSwimlanes'
import UiHoverCard from '../UiHoverCard.vue'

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
const hiddenSwimlanes = computed(() => Math.max(0, (props.breakdown?.swimlanes.length ?? 0) - MAX_SWIMLANES))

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

.lane-count--button {
  padding: 2px 4px;
  margin: -2px -4px;
  border: none;
  border-radius: var(--radius-sm, 6px);
  background: none;
  font: inherit;
  text-decoration: underline dotted;
  text-underline-offset: 3px;
  cursor: help;
}
.lane-count--button.warn {
  font-weight: 600;
}
.lane-count--button:focus-visible {
  outline: 2px solid var(--color-accent);
}

.lane-breakdown {
  margin: 0;
  display: grid;
  gap: 4px;
}
.lane-breakdown__row {
  display: flex;
  justify-content: space-between;
  gap: 24px;
}
.lane-breakdown__row dt {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.lane-breakdown__row dd {
  margin: 0;
  font-variant-numeric: tabular-nums;
}
.lane-breakdown__total {
  padding-top: 4px;
  border-top: 1px solid var(--color-border);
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
