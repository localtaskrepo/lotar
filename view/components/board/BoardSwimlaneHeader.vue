<template>
  <div class="swimlane-header" :class="{ collapsed }">
    <button type="button" class="swimlane-toggle" :aria-expanded="!collapsed">
      <span class="swimlane-chevron" :class="{ open: !collapsed }" aria-hidden="true">▶</span>
      <span
        v-if="member"
        class="member-badge"
        :style="{ background: memberColor(label === '(none)' ? '' : label) }"
        :title="label"
        >{{ memberInitials(label === '(none)' ? '' : label) }}</span
      >
      <span class="swimlane-label">{{ label }}</span>
    </button>
    <!-- Its own button: a tap shows the card and leaves the lane as it is. -->
    <UiHoverButton
      v-if="rows"
      class="muted swimlane-count"
      :label="`${label}: ${count} tickets, count per status`"
      @click.stop
      >{{ count }}<template #card><UiBreakdown :rows="rows" /></template>
    </UiHoverButton>
    <span v-else class="muted swimlane-count">{{ count }}</span>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { countRows, type PartCount } from '../../utils/breakdown'
import { memberColor, memberInitials } from '../../utils/member'
import UiBreakdown from '../UiBreakdown.vue'
import UiHoverButton from '../UiHoverButton.vue'

/** A swimlane's heading, which folds the lane on a click; its count shows the tickets per status on hover. */
const props = defineProps<{
  label: string
  count: number
  /** The lane's tickets per status, in column order. */
  statuses: PartCount[]
  collapsed: boolean
  /** The group is an assignee, shown with their badge. */
  member: boolean
}>()

const rows = computed(() => countRows(props.statuses, props.count))
</script>

<style scoped>
.swimlane-header {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 4px;
  border-bottom: 1px solid var(--border);
  font-size: var(--text-sm, 0.875rem);
  font-weight: 600;
  line-height: normal;
  user-select: none;
  cursor: pointer;
  box-sizing: border-box;
  width: 100%;
}

.swimlane-toggle {
  display: flex;
  flex: 1 1 auto;
  align-items: center;
  gap: 6px;
  min-width: 0;
  padding: 0;
  border: none;
  background: none;
  color: inherit;
  font: inherit;
  text-align: left;
  cursor: inherit;
}

.swimlane-header:hover {
  background: color-mix(in oklab, var(--fg) 4%, transparent);
}

.swimlane-chevron {
  display: inline-block;
  transition: transform 0.15s ease;
  font-size: 10px;
  flex-shrink: 0;
}

.swimlane-chevron.open {
  transform: rotate(90deg);
}

.swimlane-label {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.swimlane-count {
  font-weight: 400;
  font-size: var(--text-xs, 0.75rem);
}

/* -- Member badges (assignee colour dots) ------------------------------- */
.member-badge {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 22px;
  height: 22px;
  border-radius: 50%;
  /* Two emoji are wider than the badge: one line, cut at the circle. */
  overflow: hidden;
  white-space: nowrap;
  font-size: 10px;
  font-weight: 700;
  /* Member hues are fixed mid-tones (utils/member.ts), so white text stays legible in every theme. */
  color: #fff;
  flex-shrink: 0;
  line-height: 1;
}
</style>
