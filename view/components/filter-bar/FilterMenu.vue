<template>
  <div class="filter-bar__dropdown">
    <button
      type="button"
      :id="menuId"
      class="input filter-bar__dropdown-trigger"
      :aria-labelledby="`${menuId}-label`"
      :data-testid="testId"
      :title="title ?? triggerLabel"
      :aria-expanded="open ? 'true' : 'false'"
      :aria-controls="open ? `${menuId}-options` : undefined"
      @click="emit('toggle')"
    >
      <span class="filter-bar__dropdown-trigger-label">{{ triggerLabel }}</span>
    </button>
    <div
      v-if="open"
      :id="`${menuId}-options`"
      class="filter-bar__menu-popover"
      :class="popoverClass"
      role="group"
      :aria-label="`${label} choices`"
      @click.stop
    >
      <slot />
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'

/** A filter field's button and the popover it opens. The page labels it with an element `${menuId}-label`. */
const props = defineProps<{
  menuId: string
  label: string
  /** Shown on the button after the label. */
  selected: string[]
  /** Defaults to the button's text. */
  title?: string
  testId: string
  open: boolean
  popoverClass?: string
}>()
const emit = defineEmits<{ (e: 'toggle'): void }>()

const triggerLabel = computed(() => formatMultiSelectTriggerLabel(props.label, props.selected))

function formatMultiSelectTriggerLabel(label: string, selected: string[]): string {
  if (!selected.length) return label
  if (selected.length <= 2) return `${label}: ${selected.join(', ')}`
  return `${label}: ${selected.slice(0, 2).join(', ')} (+${selected.length - 2})`
}
</script>

<style scoped>
.filter-bar__dropdown {
  position: relative;
  display: flex;
  width: 100%;
  min-width: 0;
}

.filter-bar__dropdown-trigger {
  width: 100%;
  min-width: 0;
  box-sizing: border-box;
  min-height: 32px;
  padding: calc(var(--space-2, 0.5rem) - 2px) var(--space-3, 0.75rem);
  display: flex;
  align-items: center;
  text-align: left;
}

.filter-bar__dropdown-trigger-label {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.filter-bar__menu-popover {
  position: absolute;
  top: calc(100% + var(--space-2, 0.5rem));
  left: 0;
  padding: var(--space-2, 0.5rem);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: var(--color-bg);
  box-shadow: var(--shadow-md);
  display: flex;
  flex-direction: column;
  gap: var(--space-1, 0.25rem);
  z-index: var(--z-popover);
  box-sizing: border-box;
  width: 100%;
  min-width: 0;
  max-width: 100%;
  max-height: 280px;
  overflow: auto;
}

/* Custom field picker: the find box and hint stay put while a long field list
   scrolls between them. */
.filter-bar__menu-popover--fields {
  max-height: 320px;
  overflow: hidden;
}

/* The rows a menu puts in its popover. */
:slotted(.filter-bar__menu-item) {
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  padding: var(--space-1, 0.25rem) var(--space-2, 0.5rem);
  border-radius: var(--radius-md);
  cursor: pointer;
  user-select: none;
}

:slotted(.filter-bar__menu-item:hover) {
  background: color-mix(in oklab, var(--color-surface) 75%, transparent);
}

:slotted(.filter-bar__menu-item input[type='checkbox']) {
  cursor: pointer;
  flex-shrink: 0;
}

:slotted(.filter-bar__menu-item span) {
  min-width: 0;
  overflow-wrap: anywhere;
}
</style>
