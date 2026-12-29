<template>
  <section class="alias-section" :aria-label="title">
    <div class="alias-header">
      <div class="alias-title">
        <h4>{{ title }}</h4>
        <span v-if="sourceLabel" class="provenance" :class="sourceClass">{{ sourceLabel }}</span>
      </div>
      <div class="alias-actions">
        <UiButton
          v-if="showClear"
          variant="ghost"
          type="button"
          class="alias-action"
          :aria-label="`${clearLabel}: ${title.toLowerCase()}`"
          @click="$emit('clear')"
          >{{ clearLabel }}</UiButton
        >
        <UiButton
          v-if="!entries.length && inherited?.length"
          variant="ghost"
          type="button"
          class="alias-action"
          :aria-label="`Copy inherited ${title.toLowerCase()}`"
          @click="copyInherited"
          >Copy inherited</UiButton
        >
        <UiButton
          variant="ghost"
          type="button"
          class="alias-action"
          :aria-label="`${addLabel}: ${title.toLowerCase()}`"
          @click="$emit('add')"
        >
          <IconGlyph name="plus" aria-hidden="true" />
          <span>{{ addLabel }}</span>
        </UiButton>
      </div>
    </div>
    <p v-if="!entries.length" class="alias-empty">{{ emptyLabel }}</p>
    <div v-else class="alias-rows">
      <div class="alias-row alias-row--head" aria-hidden="true">
        <span>Branch token</span>
        <span>Maps to</span>
        <span />
      </div>
      <div v-for="(entry, index) in entries" :key="`alias-${index}`" class="alias-row">
        <UiInput
          v-model="entry.key"
          :placeholder="keyPlaceholder"
          :aria-label="`${title}: branch token ${index + 1}`"
          @blur="onFieldBlur"
        />
        <UiSelect
          v-if="valueOptions.length"
          v-model="entry.value"
          :aria-label="`${title}: maps to ${index + 1}`"
          @change="onFieldBlur"
        >
          <option value="" disabled>Choose…</option>
          <option v-for="option in optionsFor(entry.value)" :key="option" :value="option">{{ option }}</option>
        </UiSelect>
        <UiInput
          v-else
          v-model="entry.value"
          :placeholder="valuePlaceholder"
          :aria-label="`${title}: maps to ${index + 1}`"
          @blur="onFieldBlur"
        />
        <UiButton
          icon-only
          variant="ghost"
          type="button"
          :aria-label="removeLabel(entry, index)"
          :title="removeLabel(entry, index)"
          @click="$emit('remove', index)"
        >
          <IconGlyph name="close" />
        </UiButton>
      </div>
    </div>
    <p v-if="error" class="field-error">{{ error }}</p>
  </section>
</template>

<script setup lang="ts">
import { computed, toRefs } from 'vue'
import IconGlyph from './IconGlyph.vue'
import UiButton from './UiButton.vue'
import UiInput from './UiInput.vue'
import UiSelect from './UiSelect.vue'

export interface AliasEntry {
  key: string
  value: string
}

const entries = defineModel<AliasEntry[]>('entries', { required: true })

const props = withDefaults(
  defineProps<{
    title: string
    error?: string | null
    addLabel?: string
    clearLabel?: string
    keyPlaceholder: string
    valuePlaceholder: string
    /** Configured targets (types/statuses/priorities); empty falls back to free text. */
    valueOptions?: string[]
    showClear: boolean
    sourceLabel?: string
    sourceClass?: string
    /** The aliases an empty list inherits; absent when empty means none. */
    inherited?: AliasEntry[]
  }>(),
  {
    addLabel: 'Add alias',
    clearLabel: 'Clear overrides',
    valueOptions: () => [],
  },
)

const {
  title,
  error,
  addLabel,
  clearLabel,
  keyPlaceholder,
  valuePlaceholder,
  valueOptions,
  showClear,
  sourceLabel,
  sourceClass,
  inherited,
} = toRefs(props)

const emit = defineEmits<{
  (e: 'add'): void
  (e: 'clear'): void
  (e: 'remove', index: number): void
  (e: 'field-blur'): void
}>()

const emptyLabel = computed(() => {
  if (!inherited.value) return 'No aliases'
  const list = inherited.value.map((entry) => `${entry.key} → ${entry.value}`).join(', ')
  return `Inherit global (${list || 'none'})`
})

/** The project keeps these when the shared ones change. */
function copyInherited() {
  entries.value = (inherited.value ?? []).map((entry) => ({ ...entry }))
  emit('field-blur')
}

/** Keep a saved value selectable even if it is no longer configured. */
function optionsFor(current: string) {
  const options = valueOptions.value
  return current && !options.some((option) => option.toLowerCase() === current.toLowerCase())
    ? [current, ...options]
    : options
}

function removeLabel(entry: AliasEntry, index: number) {
  return `Remove alias ${entry.key.trim() || `in row ${index + 1}`} from ${title.value}`
}

function onFieldBlur() {
  emit('field-blur')
}
</script>

<style scoped>
.alias-section {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 14px 0;
  border-top: 1px solid var(--color-border);
}

.alias-section:first-of-type {
  border-top: none;
  padding-top: 0;
}

.alias-section:last-of-type {
  padding-bottom: 0;
}

.alias-header {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  justify-content: space-between;
  gap: 8px;
  min-height: 32px;
}

.alias-title {
  display: flex;
  align-items: center;
  gap: 8px;
}

.alias-title h4 {
  margin: 0;
  font-size: var(--text-sm);
  font-weight: 600;
}

.alias-empty {
  margin: 0;
  font-size: 12px;
  color: var(--color-muted);
  overflow-wrap: anywhere;
}

.alias-rows {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.alias-row {
  display: grid;
  grid-template-columns: 1fr 1fr auto;
  gap: 8px;
  align-items: center;
}

.alias-row--head {
  font-size: 12px;
  font-weight: 600;
  color: var(--color-muted);
}

.alias-row--head span:last-child {
  width: var(--control-height);
}

.alias-row :deep(.input) {
  width: 100%;
  height: var(--control-height);
  box-sizing: border-box;
}

.alias-actions {
  display: flex;
  margin-left: auto;
  gap: 8px;
  align-items: center;
  flex-wrap: wrap;
}

.alias-action {
  min-height: 32px;
  padding: 0 10px;
  font-size: var(--text-sm);
}
</style>
