<template>
  <div :id="`${idPrefix}suggestions`" class="filter-bar__suggestions" role="listbox" aria-label="Filter suggestions">
    <button
      v-for="(item, index) in suggestions"
      :key="item.insert"
      :id="`${idPrefix}suggestion-${index}`"
      type="button"
      class="filter-bar__suggestion"
      :class="{ 'is-active': index === activeIndex }"
      role="option"
      :aria-selected="index === activeIndex ? 'true' : 'false'"
      @mousedown.prevent="emit('pick', item)"
      @mousemove="activeIndex = index"
    >
      <span class="filter-bar__suggestion-label">{{ item.label }}</span>
      <span v-if="item.hint" class="filter-bar__suggestion-hint">{{ item.hint }}</span>
    </button>
  </div>
</template>

<script setup lang="ts">
import type { SearchSuggestion } from '../../composables/filter-bar/useFilterSearch'

defineProps<{ suggestions: SearchSuggestion[]; idPrefix: string }>()
const activeIndex = defineModel<number>('activeIndex', { required: true })
const emit = defineEmits<{ (e: 'pick', item: SearchSuggestion): void }>()
</script>

<style scoped>
.filter-bar__suggestions {
  position: absolute;
  top: calc(100% + 4px);
  left: 0;
  right: 0;
  z-index: var(--z-popover);
  display: flex;
  flex-direction: column;
  padding: 4px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: var(--color-bg);
  box-shadow: var(--shadow-md);
  max-height: 260px;
  overflow: auto;
}

.filter-bar__suggestion {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 6px 8px;
  border: none;
  border-radius: var(--radius-sm);
  background: transparent;
  cursor: pointer;
  text-align: left;
}

.filter-bar__suggestion.is-active {
  background: color-mix(in oklab, var(--color-surface) 75%, transparent);
}

.filter-bar__suggestion-label {
  font-size: var(--text-sm, 0.875rem);
}

.filter-bar__suggestion-hint {
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted);
}
</style>
