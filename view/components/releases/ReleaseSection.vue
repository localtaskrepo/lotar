<template>
  <component :is="row ? 'div' : UiCard" class="release-section" :class="{ 'release-section--row': row }">
    <header class="group-header">
      <button
        class="collapse-btn"
        type="button"
        :aria-expanded="expanded"
        :aria-label="`${expanded ? 'Collapse' : 'Expand'} ${name}`"
        @click="emit('toggle')"
      >
        <IconGlyph :name="expanded ? 'chevron-down' : 'chevron-right'" />
      </button>
      <slot name="header" />
    </header>
    <!-- Outside the collapsing part: a collapsed list still shows its failed load. -->
    <slot name="error" />
    <div v-if="expanded" class="group-body"><slot /></div>
  </component>
</template>

<script setup lang="ts">
import IconGlyph from '../IconGlyph.vue'
import UiCard from '../UiCard.vue'

/** A collapsible list of tickets: a card, or a row of the released ones. */
defineProps<{ name: string; expanded: boolean; row?: boolean }>()
const emit = defineEmits<{ toggle: [] }>()
</script>

<style scoped>
.release-section {
  min-width: 0;
  transition: background var(--duration-med) var(--ease-standard);
}

.release-section--row {
  padding: 4px 0;
  border-top: 1px solid var(--color-border);
}

/* Set by the drop zone of `useReleaseAssignment`. */
.release-drop {
  outline: 1px dashed var(--color-accent);
  background: color-mix(in oklab, var(--color-accent) 10%, transparent);
}

.group-header {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
}

.collapse-btn {
  border: none;
  background: transparent;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: var(--control-height);
  height: var(--control-height);
  flex: 0 0 auto;
  cursor: pointer;
  color: inherit;
}

.group-body {
  margin-top: 12px;
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
}

.release-section--row .group-body {
  margin: 4px 0 12px;
}
</style>
