<template>
  <FilterMenu
    :menu-id="menuId"
    label="Custom field"
    :selected="entries.filter((field) => field.applied).map((field) => field.name)"
    test-id="filter-custom-field"
    :open="open"
    popover-class="filter-bar__menu-popover--fields"
    @toggle="toggle"
  >
    <input
      v-if="fieldNames.length > CUSTOM_FIELD_FIND_THRESHOLD"
      ref="find"
      v-model="query"
      type="search"
      class="input filter-bar__menu-find"
      placeholder="Find a field"
      aria-label="Find a custom field"
      autocomplete="off"
      @keydown.enter="pickFirst"
    />
    <div class="filter-bar__menu-list">
      <button
        v-for="field in visibleFields"
        :key="field.name"
        type="button"
        class="filter-bar__menu-item filter-bar__menu-option"
        :class="{ 'filter-bar__menu-option--active': !!field.applied }"
        :title="field.applied ? `${field.name}: ${field.applied}` : `Filter by ${field.name}`"
        @click="emit('pick', field.name)"
      >
        <span class="filter-bar__menu-option-name">{{ field.name }}</span>
        <span v-if="field.applied" class="filter-bar__menu-option-value">{{ field.applied }}</span>
      </button>
      <p v-if="!visibleFields.length" class="filter-bar__menu-empty">No matching fields</p>
    </div>
    <p class="filter-bar__menu-hint">Pick a field, then type or choose its value in search.</p>
  </FilterMenu>
</template>

<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import FilterMenu from './FilterMenu.vue'
import { isComposingKey } from '../../utils/inputComposition'

const props = defineProps<{
  menuId: string
  fieldNames: string[]
  /** Applied custom filters by key: `name`, `field:name` or `-field:name`. */
  applied: Record<string, string>
  open: boolean
}>()
const emit = defineEmits<{ (e: 'toggle'): void; (e: 'pick', name: string): void }>()

// Projects can define many custom fields, so the picker lists all of them and
// adds a find box past this many. Values are entered in the main search, which
// already suggests known values (DEV-98, DEV-251).
const CUSTOM_FIELD_FIND_THRESHOLD = 8
const find = ref<HTMLInputElement | null>(null)
const query = ref('')
const appliedValues = computed(() => {
  const applied = new Map<string, string>()
  for (const [key, value] of Object.entries(props.applied)) {
    const excluded = key.startsWith('-')
    const bare = excluded ? key.slice(1) : key
    const name = (bare.toLowerCase().startsWith('field:') ? bare.slice(6) : bare).toLowerCase()
    const shown = excluded ? `not ${value}` : value
    applied.set(name, applied.has(name) ? `${applied.get(name)}, ${shown}` : shown)
  }
  return applied
})
const entries = computed(() =>
  props.fieldNames.map((name) => ({ name, applied: appliedValues.value.get(name.toLowerCase()) || '' })),
)
const visibleFields = computed(() => {
  const needle = query.value.trim().toLowerCase()
  if (!needle) return entries.value
  return entries.value.filter((field) => field.name.toLowerCase().includes(needle))
})

function toggle() {
  const next = !props.open
  query.value = ''
  emit('toggle')
  if (next) nextTick(() => find.value?.focus())
}

function pickFirst(event: KeyboardEvent) {
  if (isComposingKey(event)) return
  event.preventDefault()
  const first = visibleFields.value[0]
  if (first) emit('pick', first.name)
}
</script>

<style scoped>
.filter-bar__menu-find {
  flex-shrink: 0;
  width: 100%;
  min-width: 0;
  min-height: 30px;
  box-sizing: border-box;
  font-size: var(--text-sm, 0.875rem);
}

.filter-bar__menu-list {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-height: 0;
  overflow-y: auto;
}

.filter-bar__menu-option {
  width: 100%;
  justify-content: space-between;
  border: 0;
  background: transparent;
  color: inherit;
  font: inherit;
  text-align: left;
}

.filter-bar__menu-option:focus-visible {
  outline: none;
  box-shadow: var(--focus-ring);
}

.filter-bar__menu-item .filter-bar__menu-option-name,
.filter-bar__menu-item .filter-bar__menu-option-value {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  overflow-wrap: normal;
}

.filter-bar__menu-option-name {
  flex: 1 1 auto;
}

.filter-bar__menu-option-value {
  flex: 0 1 auto;
  max-width: 55%;
  padding: 0 var(--space-2, 0.5rem);
  border-radius: 999px;
  background: color-mix(in oklab, var(--color-accent) 16%, transparent);
  font-size: var(--text-xs, 0.75rem);
  line-height: 1.6;
}

.filter-bar__menu-option--active .filter-bar__menu-option-name {
  font-weight: 600;
}

.filter-bar__menu-empty,
.filter-bar__menu-hint {
  margin: 0;
  padding: var(--space-1, 0.25rem) var(--space-2, 0.5rem);
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted);
}

.filter-bar__menu-hint {
  flex-shrink: 0;
  border-top: 1px solid var(--color-border);
  padding-top: var(--space-2, 0.5rem);
}
</style>
