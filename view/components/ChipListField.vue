<template>
  <div class="chip-field" :class="{ 'chip-field--disabled': disabled }">
    <div
      class="chip-field__control"
      :class="{
        'chip-field__control--empty': !values.length,
        'chip-field__control--open': composerOpen,
      }"
    >
      <span v-for="(value, index) in values" :key="`${value}-${index}`" :class="chipWrapperClass">
        <slot name="chip" :value="value" :index="index">
          <span class="chip-field__chip-label">{{ value }}</span>
        </slot>
        <button
          type="button"
          class="chip-field__chip-remove"
          :aria-label="`Remove ${value}`"
          :title="`Remove ${value}`"
          :disabled="disabled"
          v-if="props.removable"
          @click="removeValue(index)"
        >
          <IconGlyph name="close" aria-hidden="true" />
        </button>
      </span>

      <span v-if="!values.length" class="chip-field__empty">{{ emptyLabel }}</span>

      <span class="chip-field__actions">
        <button
          v-if="inheritLabel && !values.length"
          type="button"
          class="chip-field__add"
          :aria-label="inheritLabel"
          :title="inheritLabel"
          :disabled="disabled"
          @click="emit('inherit')"
        >
          <span class="chip-field__add-label">Inherit global</span>
        </button>
        <button
          type="button"
          class="chip-field__add"
          :aria-expanded="composerOpen"
          :aria-label="addAriaLabel"
          :title="addTooltip"
          :disabled="disabled"
          @click.stop="handleAddClick"
        >
          <IconGlyph name="plus" aria-hidden="true" />
          <span class="chip-field__add-label">{{ addLabel }}</span>
        </button>
      </span>
    </div>

    <slot
      v-if="useCustomComposer"
      name="composer"
      :is-open="composerOpen"
      :close="closeComposer"
      :open="openComposer"
      :add="commit"
      :values="values"
    />

    <Transition name="chip-field-composer">
      <div v-if="!useCustomComposer && composerOpen" class="chip-field__composer" @keydown.esc="onComposerEscape">
        <label class="chip-field__composer-label">
          <span class="muted">{{ composerLabel }}</span>
          <UiInput
            ref="inputRef"
            v-model="draft"
            :maxlength="100"
            :placeholder="placeholder"
            @keydown.enter="onDraftEnter"
          />
        </label>
        <div class="chip-field__composer-actions">
          <UiButton variant="primary" type="button" :disabled="!canCommit" @click="commitDraft"> Add value </UiButton>
          <UiButton variant="ghost" type="button" @click="closeComposer"> Cancel </UiButton>
        </div>
        <div v-if="suggestionsAvailable" class="chip-field__suggestions">
          <p class="chip-field__suggestions-label">Suggestions</p>
          <div class="chip-field__suggestion-list">
            <button
              v-for="suggestion in filteredSuggestions"
              :key="suggestion"
              type="button"
              class="chip-field__suggestion"
              @click="applySuggestion(suggestion)"
            >
              {{ suggestion }}
            </button>
            <span v-if="!filteredSuggestions.length" class="chip-field__suggestion-empty">No matches</span>
          </div>
        </div>
      </div>
    </Transition>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, ref, useSlots } from 'vue'
import IconGlyph from './IconGlyph.vue'
import UiButton from './UiButton.vue'
import UiInput from './UiInput.vue'
import { isComposingKey } from '../utils/inputComposition'

type ChipClassValue = string | Record<string, boolean> | Array<string | Record<string, boolean>>

const props = withDefaults(
  defineProps<{
    modelValue?: string[]
    placeholder?: string
    emptyLabel?: string
    /** Names the button that sets a stored empty list back to inherit; without it there is none. */
    inheritLabel?: string
    addLabel?: string
    composerLabel?: string
    suggestions?: string[]
    disabled?: boolean
    addBehavior?: 'composer' | 'external'
    removable?: boolean
    chipClass?: ChipClassValue | null
  }>(),
  {
    modelValue: () => [],
    placeholder: 'Add value',
    emptyLabel: 'No values yet.',
    addLabel: 'Add',
    composerLabel: 'Value',
    suggestions: () => [],
    disabled: false,
    addBehavior: 'composer',
    removable: true,
  },
)

const emit = defineEmits<{
  (e: 'update:modelValue', value: string[]): void
  (e: 'add-click'): void
  (e: 'inherit'): void
}>()

const slots = useSlots()
const composerOpen = ref(false)
const draft = ref('')
const inputRef = ref<{ focus: () => void } | null>(null)

const values = computed(() => props.modelValue ?? [])
const addAriaLabel = computed(() => props.addLabel || 'Add value')
const addTooltip = computed(() => props.addLabel || 'Add value')
const useCustomComposer = computed(() => !!slots.composer)
const canCommit = computed(() => !!draft.value.trim())
const chipWrapperClass = computed(() => (props.chipClass === undefined ? 'chip-field__chip' : props.chipClass))

function openComposer() {
  if (props.disabled) return
  composerOpen.value = true
  if (!useCustomComposer.value) {
    nextTick(() => inputRef.value?.focus())
  }
}

function closeComposer() {
  composerOpen.value = false
  draft.value = ''
}

function handleAddClick() {
  if (props.addBehavior === 'external') {
    emit('add-click')
    return
  }
  if (useCustomComposer.value) {
    if (composerOpen.value) {
      closeComposer()
    } else {
      openComposer()
    }
    return
  }
  if (composerOpen.value) {
    closeComposer()
  } else {
    openComposer()
  }
}

function commit(value: string) {
  const trimmed = value.trim()
  if (!trimmed) return
  if (values.value.includes(trimmed)) {
    draft.value = ''
    return
  }
  emit('update:modelValue', [...values.value, trimmed])
  draft.value = ''
}

function onDraftEnter(event: KeyboardEvent) {
  if (isComposingKey(event)) return
  event.preventDefault()
  commitDraft()
}

function onComposerEscape(event: KeyboardEvent) {
  if (isComposingKey(event)) return
  event.preventDefault()
  event.stopPropagation()
  closeComposer()
}

function commitDraft() {
  if (!draft.value.trim()) return
  commit(draft.value)
  if (!useCustomComposer.value) {
    nextTick(() => inputRef.value?.focus())
  }
}

function removeValue(index: number) {
  if (props.disabled) return
  const next = [...values.value]
  next.splice(index, 1)
  emit('update:modelValue', next)
}

function applySuggestion(suggestion: string) {
  commit(suggestion)
  if (!useCustomComposer.value) {
    nextTick(() => inputRef.value?.focus())
  }
}

const suggestionsAvailable = computed(() => !!props.suggestions?.length)
const filteredSuggestions = computed(() => {
  if (!props.suggestions?.length) return []
  const needle = draft.value.trim().toLowerCase()
  return props.suggestions.filter((suggestion) => {
    if (values.value.includes(suggestion)) return false
    return !needle || suggestion.toLowerCase().includes(needle)
  })
})
</script>

<style scoped>
.chip-field {
  display: flex;
  flex-direction: column;
  gap: 8px;
  width: 100%;
}

.chip-field__control {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  min-height: var(--config-control-height, var(--field-height, 40px));
  padding: calc(var(--space-2, 8px) - 4px) var(--space-3, 12px);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md, 8px);
  background: color-mix(in oklab, var(--color-surface) 96%, transparent);
  transition:
    border-color var(--duration-fast) var(--ease-standard),
    box-shadow var(--duration-fast) var(--ease-standard);
}

.chip-field__control--open {
  border-color: var(--color-accent);
  box-shadow: var(--focus-ring);
}

.chip-field__control:focus-within {
  border-color: var(--color-accent);
  box-shadow: var(--focus-ring);
}

.chip-field__chip {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: calc(var(--space-1, 4px) - 1px) var(--space-2, 8px);
  border-radius: var(--radius-md, 8px);
  border: 1px solid var(--color-border);
  background: transparent;
  color: inherit;
  font-size: var(--text-xs, 12px);
  line-height: 1.2;
  white-space: nowrap;
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
}

.chip-field__chip-label {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}

.chip-field__chip-remove {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  border-radius: 50%;
  border: none;
  background: none;
  color: inherit;
  cursor: pointer;
}

.chip-field__chip-remove:focus-visible {
  outline: 1px solid currentColor;
  outline-offset: 1px;
}

.chip-field__empty {
  min-width: 0;
  overflow-wrap: anywhere;
  font-size: 13px;
  color: var(--color-muted);
}

.chip-field__actions {
  margin-left: auto;
  display: inline-flex;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 6px;
}

.chip-field__add {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  border: 1px dashed var(--color-border);
  border-radius: var(--radius-pill);
  padding: 4px 10px;
  background: transparent;
  color: var(--color-muted);
  cursor: pointer;
  transition:
    border-color var(--duration-fast) var(--ease-standard),
    color var(--duration-fast) var(--ease-standard),
    background var(--duration-fast) var(--ease-standard);
}

.chip-field__add:hover:not(:disabled) {
  border-color: var(--color-accent);
  color: var(--color-accent-strong);
}

.chip-field__add:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.chip-field__add-label {
  font-size: 12px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.04em;
}

.chip-field__composer {
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md, 8px);
  background: color-mix(in oklab, var(--color-surface) 94%, transparent);
  padding: 12px;
  display: flex;
  flex-direction: column;
  gap: 12px;
  box-shadow: var(--shadow-popover);
}

.chip-field__composer-label {
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 12px;
}

.chip-field__composer-actions {
  display: flex;
  gap: 8px;
}

.chip-field__suggestions {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.chip-field__suggestions-label {
  font-size: 12px;
  color: var(--color-muted);
}

.chip-field__suggestion-list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.chip-field__suggestion {
  overflow-wrap: anywhere;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md, 8px);
  background: transparent;
  color: inherit;
  padding: 4px 10px;
  font-size: 12px;
  cursor: pointer;
}

.chip-field__suggestion:hover {
  border-color: var(--color-border-strong);
}

.chip-field__suggestion-empty {
  font-size: 12px;
  color: var(--color-muted);
}

.chip-field--disabled .chip-field__control {
  opacity: 0.6;
  pointer-events: none;
}

.chip-field-composer-enter-active,
.chip-field-composer-leave-active {
  transition: opacity var(--duration-fast) var(--ease-standard);
}

.chip-field-composer-enter-from,
.chip-field-composer-leave-to {
  opacity: 0;
}
</style>
