<template>
  <button
    type="button"
    class="section-toggle muted"
    :aria-expanded="!collapsed"
    :aria-label="swimlane ? `${label} in ${swimlane}` : `${label} section`"
    :title="title"
  >
    <span class="section-toggle__chevron" :class="{ open: !collapsed }" aria-hidden="true">▶</span>
    <span class="column-section__label">{{ label }}</span>
  </button>
</template>

<script setup lang="ts">
import { computed } from 'vue'

/** The label of a status section in a stacked lane, which folds the section on a click. */
const props = defineProps<{
  label: string
  collapsed: boolean
  /** The swimlane this section is in; the status folds in all of them. */
  swimlane?: string
}>()

const title = computed(
  () => `${props.collapsed ? 'Expand' : 'Collapse'} ${props.label}${props.swimlane ? ' in every swimlane' : ''}`,
)
</script>

<style scoped>
.section-toggle {
  display: flex;
  flex: 1 1 auto;
  align-items: center;
  gap: 6px;
  min-width: 0;
  min-height: 28px;
  padding: 0;
  border: none;
  border-radius: var(--radius-sm, 6px);
  background: none;
  font: inherit;
  text-align: left;
  cursor: pointer;
}
.section-toggle:hover {
  color: var(--fg);
}
.section-toggle:focus-visible {
  outline: 2px solid var(--color-accent);
}
@media (hover: none) {
  .section-toggle {
    min-height: var(--control-height);
  }
}

.section-toggle__chevron {
  flex-shrink: 0;
  font-size: 10px;
  transition: transform var(--duration-fast) var(--ease-standard);
}
.section-toggle__chevron.open {
  transform: rotate(90deg);
}

.column-section__label {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.04em;
}
</style>
