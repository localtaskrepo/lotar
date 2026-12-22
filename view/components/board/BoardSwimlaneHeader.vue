<template>
  <button type="button" class="swimlane-header" :class="{ collapsed }">
    <span class="swimlane-chevron" :class="{ open: !collapsed }">▶</span>
    <span
      v-if="member"
      class="member-badge"
      :style="{ background: memberColor(group === '(none)' ? '' : group) }"
      :title="group"
      >{{ memberInitials(group === '(none)' ? '' : group) }}</span
    >
    <span class="swimlane-label">{{ label }}</span>
    <span class="muted swimlane-count">{{ count }}</span>
  </button>
</template>

<script setup lang="ts">
import { memberColor, memberInitials } from '../../utils/member'

/** A swimlane's heading, which folds the lane on a click. */
defineProps<{
  group: string
  label: string
  count: number
  collapsed: boolean
  /** The group is an assignee, shown with their badge. */
  member: boolean
}>()
</script>

<style scoped>
.swimlane-header {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 4px;
  border: none;
  border-bottom: 1px solid var(--border);
  background: none;
  font-size: var(--text-sm, 0.875rem);
  font-weight: 600;
  user-select: none;
  cursor: pointer;
  width: 100%;
  text-align: left;
  color: inherit;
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
  font-size: 10px;
  font-weight: 700;
  /* Member hues are fixed mid-tones (utils/member.ts), so white text stays legible in every theme. */
  color: #fff;
  flex-shrink: 0;
  line-height: 1;
}
</style>
