<template>
  <FilterMenu
    :menu-id="menuId"
    :label="label"
    :selected="selectedLabels"
    :title="selected.length ? `Selected: ${selectedLabels.join(', ')}` : ''"
    :test-id="testId"
    :open="open"
    @toggle="emit('toggle')"
  >
    <div v-if="selected.length" class="filter-bar__menu-actions">
      <button type="button" class="filter-bar__menu-action" @click="model = ''">Clear</button>
      <button type="button" class="filter-bar__menu-action" @click="model = invertCsv(model, options)">Invert</button>
    </div>
    <label v-for="value in options" :key="value" class="filter-bar__menu-item">
      <input type="checkbox" :checked="selectionSet.has(value)" @change="model = toggleInCsv(model, value)" />
      <span>{{ optionLabel(value) }}</span>
    </label>
  </FilterMenu>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { listFromCsv } from '../../composables/useFilterBuilder'
import FilterMenu from './FilterMenu.vue'

const props = withDefaults(
  defineProps<{
    menuId: string
    label: string
    testId: string
    options?: string[]
    optionLabel?: (value: string) => string
    open: boolean
  }>(),
  { options: () => [], optionLabel: (value: string) => value },
)
/** The selected values, comma-separated. */
const model = defineModel<string>({ required: true })
const emit = defineEmits<{ (e: 'toggle'): void }>()

const selected = computed(() => listFromCsv(model.value))
const selectionSet = computed(() => new Set(selected.value))
const selectedLabels = computed(() => selected.value.map((value) => props.optionLabel(value)))

function toggleInCsv(csv: string, value: string): string {
  const trimmed = value.trim()
  if (!trimmed) return csv
  const next = new Set(listFromCsv(csv))
  if (next.has(trimmed)) {
    next.delete(trimmed)
  } else {
    next.add(trimmed)
  }
  return Array.from(next).join(',')
}

function invertCsv(csv: string, universe: readonly string[]): string {
  if (!universe.length) return ''
  const selected = new Set(listFromCsv(csv))
  return universe
    .map((v) => v.trim())
    .filter(Boolean)
    .filter((v) => !selected.has(v))
    .join(',')
}
</script>

<style scoped>
.filter-bar__menu-actions {
  display: flex;
  gap: var(--space-2, 0.5rem);
  flex-wrap: wrap;
  align-items: center;
}

.filter-bar__menu-action {
  background: transparent;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  padding: var(--space-1, 0.25rem) var(--space-2, 0.5rem);
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted);
  cursor: pointer;
  white-space: nowrap;
  transition:
    background var(--duration-fast) var(--ease-standard),
    border var(--duration-fast) var(--ease-standard);
}

.filter-bar__menu-action:hover {
  background: color-mix(in oklab, var(--color-surface) 70%, transparent);
  border-color: var(--color-border-strong);
}
</style>
