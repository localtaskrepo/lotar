<template>
  <div class="task-panel__tags-section">
    <div class="task-panel__tags-header">
      <label class="task-panel__tags-label" for="task-panel-tags-input">Tags</label>
      <UiButton
        class="task-panel__tags-add"
        variant="ghost"
        type="button"
        data-testid="tags-add"
        @click="openTagDialog"
      >
        <IconGlyph name="plus" aria-hidden="true" />
        <span>Add tag</span>
      </UiButton>
    </div>

    <div v-if="tags.length" class="task-panel__tags-list" aria-label="Tags">
      <span v-for="tag in tags" :key="tag" class="tag task-panel__tag" v-bind="tagAttrsForProject(project, tag)">
        <span class="task-panel__tag-label">{{ tag }}</span>
        <button
          type="button"
          class="task-panel__tag-remove"
          :aria-label="`Remove ${tag}`"
          :title="`Remove ${tag}`"
          @click="removeTag(tag)"
        >
          <IconGlyph name="close" aria-hidden="true" />
        </button>
      </span>
    </div>
    <p v-else class="muted task-panel__tags-empty">No tags yet</p>
    <Teleport to="body">
      <div
        v-if="tagDialogOpen"
        ref="tagDialogRef"
        class="task-panel-dialog__overlay task-panel__tag-dialog"
        role="dialog"
        aria-modal="true"
        tabindex="-1"
        aria-label="Manage tags"
        data-testid="tag-dialog"
        @click.self="closeTagDialog"
      >
        <UiCard class="task-panel-dialog__card">
          <form class="task-panel-dialog__form" @submit.prevent="handleTagDialogSubmit">
            <header class="task-panel-dialog__header">
              <h2>Manage tags</h2>
              <UiButton
                variant="ghost"
                icon-only
                type="button"
                data-testid="tag-dialog-close"
                aria-label="Close dialog"
                title="Close dialog"
                @click="closeTagDialog"
              >
                <IconGlyph name="close" />
              </UiButton>
            </header>
            <div class="task-panel__tag-dialog-body">
              <!-- The modal hides the panel's tag list, so show the task's tags here. -->
              <section class="task-panel__tag-dialog-current" aria-labelledby="task-panel-tag-dialog-current-label">
                <span id="task-panel-tag-dialog-current-label" class="muted">Current tags</span>
                <div class="task-panel__tags-list" data-testid="tag-dialog-current" aria-live="polite">
                  <span
                    v-for="tag in tags"
                    :key="tag"
                    :class="['tag', 'task-panel__tag', { 'task-panel__tag--recent': tag === lastAddedTag }]"
                    v-bind="tagAttrsForProject(project, tag)"
                  >
                    <span class="task-panel__tag-label">{{ tag }}</span>
                    <button
                      type="button"
                      class="task-panel__tag-remove"
                      :aria-label="`Remove ${tag}`"
                      :title="`Remove ${tag}`"
                      @click="removeTag(tag)"
                    >
                      <IconGlyph name="close" aria-hidden="true" />
                    </button>
                  </span>
                  <span v-if="!tags.length" class="muted task-panel__tags-empty">No tags yet</span>
                </div>
              </section>
              <label class="task-panel-dialog__field" for="task-panel-tags-input">
                <span class="muted">Tag</span>
                <UiInput
                  id="task-panel-tags-input"
                  ref="tagDialogInputRef"
                  v-model="tagsInput"
                  placeholder="Search or add tag"
                  @keydown="onTagInputKeydown($event, closeTagDialog)"
                />
              </label>
              <p v-if="tagHint" class="task-panel__tag-hint">{{ tagHint }}</p>
              <p v-else-if="tagSuggestionPrompt" class="task-panel__tag-info">{{ tagSuggestionPrompt }}</p>
              <ul
                v-if="tagSuggestionsVisible"
                class="task-panel__tag-suggestions"
                role="listbox"
                aria-label="Tag suggestions"
              >
                <li
                  v-for="(entry, suggestionIndex) in tagSuggestionEntries"
                  :key="entry.value"
                  class="task-panel__tag-suggestions-item"
                >
                  <button
                    type="button"
                    :class="['task-panel__tag-suggestion', { active: tagActiveIndex === suggestionIndex }]"
                    role="option"
                    :aria-selected="tagActiveIndex === suggestionIndex"
                    @mousedown.prevent
                    @click.prevent="selectTag(entry.value)"
                    @mouseenter="tagActiveIndex = suggestionIndex"
                    @focus="tagActiveIndex = suggestionIndex"
                  >
                    <span class="task-panel__tag-suggestion-label">
                      <span
                        v-for="(part, partIndex) in entry.parts"
                        :key="partIndex"
                        :class="[
                          'task-panel__tag-suggestion-part',
                          { 'task-panel__tag-suggestion-part--match': part.match },
                        ]"
                      >
                        {{ part.text }}
                      </span>
                    </span>
                  </button>
                </li>
              </ul>
            </div>
            <footer class="task-panel-dialog__footer">
              <UiButton variant="primary" type="submit">Add tag</UiButton>
              <UiButton variant="ghost" type="button" data-testid="tag-dialog-done" @click="closeTagDialog">
                Done
              </UiButton>
            </footer>
          </form>
        </UiCard>
      </div>
    </Teleport>
  </div>
</template>

<script setup lang="ts">
import { tagAttrsForProject } from '../../composables/useTagColors'
import { computed, nextTick, ref, watch } from 'vue'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import UiCard from '../UiCard.vue'
import UiInput from '../UiInput.vue'
import { useModalStack } from '../../composables/useModalStack'
import { useSuggestList } from '../../composables/useSuggestList'

const props = defineProps<{
  tags: string[]
  configuredTags: string[]
  knownTags: string[]
  allowCustomTags: boolean
  /** Project prefix whose tag colours apply (DEV-20). */
  project?: string
}>()

const emit = defineEmits<{
  (e: 'update:tags', value: string[]): void
  (e: 'discoveredTags', value: string[]): void
}>()

const tagsInput = ref('')
const tagHint = ref('')
const composerActive = ref(false)
const tagDialogOpen = ref(false)
const lastAddedTag = ref('')
const tagDialogInputRef = ref<{ focus: () => void } | null>(null)
const TAG_SUGGESTION_LIMIT = 8

const normalizedConfigured = computed(() => uniqueNormalizedTags(props.configuredTags))
const normalizedKnown = computed(() => uniqueNormalizedTags(props.knownTags))

// With a closed list the server refuses any other tag, also one another task still has (DEV-1713).
const tagCandidates = computed(() =>
  uniqueNormalizedTags(
    props.allowCustomTags ? [...normalizedConfigured.value, ...normalizedKnown.value] : normalizedConfigured.value,
  ).sort((a, b) => a.localeCompare(b)),
)

const availableTags = computed(() => {
  const lowerExisting = new Set(props.tags.map((tag) => tag.toLowerCase()))
  return tagCandidates.value.filter((tag) => !lowerExisting.has(tag.toLowerCase()))
})

const {
  activeIndex: tagActiveIndex,
  list: tagSuggestionList,
  entries: tagSuggestionEntries,
  visible: tagSuggestionsVisible,
  handleKeydown: handleTagSuggestKeydown,
} = useSuggestList({
  candidates: availableTags,
  query: () => tagsInput.value,
  active: () => composerActive.value,
  limit: TAG_SUGGESTION_LIMIT,
})

const tagSuggestionPrompt = computed(() => {
  if (!composerActive.value) {
    return ''
  }
  if (tagsInput.value.trim()) {
    return ''
  }
  if (!availableTags.value.length) {
    return props.allowCustomTags
      ? 'No configured tags available. Type to add your own.'
      : 'No tags are configured for this project yet.'
  }
  return 'Start typing to filter tags'
})

function uniqueNormalizedTags(values: Iterable<string>) {
  const map = new Map<string, string>()
  for (const value of values) {
    const trimmed = value.trim()
    if (!trimmed) continue
    const key = trimmed.toLowerCase()
    if (!map.has(key)) {
      map.set(key, trimmed)
    }
  }
  return Array.from(map.values())
}

function removeTag(tag: string) {
  const index = props.tags.findIndex((value) => value.toLowerCase() === tag.toLowerCase())
  if (index === -1) return
  const next = [...props.tags]
  next.splice(index, 1)
  emit('update:tags', next)
  tagActiveIndex.value = tagSuggestionList.value.length ? 0 : -1
}

const tagDialogRef = ref<HTMLElement | null>(null)
useModalStack({
  open: () => tagDialogOpen.value,
  overlay: tagDialogRef,
  dialog: tagDialogRef,
  onClose: closeTagDialog,
})

function openTagDialog() {
  if (tagDialogOpen.value) return
  tagDialogOpen.value = true
  composerActive.value = true
  nextTick(() => tagDialogInputRef.value?.focus())
}

function closeTagDialog() {
  if (!tagDialogOpen.value) return
  tagDialogOpen.value = false
  composerActive.value = false
  tagsInput.value = ''
  tagHint.value = ''
  tagActiveIndex.value = -1
  lastAddedTag.value = ''
}

function handleTagDialogSubmit() {
  commitTagInput()
}

// Watched, not on the input event: that fires before the model has the new text.
// The allowed tags can change while the dialog is open (DEV-1745).
watch([tagsInput, tagCandidates, () => props.allowCustomTags], ([input]) => {
  const value = input.trim()
  if (!value) {
    tagHint.value = ''
    return
  }
  if (props.allowCustomTags) {
    tagHint.value = ''
    return
  }
  const normalized = value.toLowerCase()
  if (availableTags.value.some((tag) => tag.toLowerCase() === normalized)) {
    tagHint.value = ''
    return
  }
  if (!tagSuggestionList.value.length) {
    tagHint.value = `Tag “${value}” isn’t configured. Update your project tags to allow it.`
  } else {
    tagHint.value = ''
  }
})

function onTagInputKeydown(event: KeyboardEvent, close?: () => void) {
  handleTagSuggestKeydown(event, {
    onCommit: (active) => {
      if (active !== undefined) {
        selectTag(active)
      } else {
        commitTagInput()
      }
    },
    onEscape: () => {
      tagHint.value = ''
      close?.()
    },
  })
}

function addTag(tag: string): boolean {
  const normalized = tag.trim()
  if (!normalized) {
    return false
  }
  const normalizedLower = normalized.toLowerCase()
  if (props.tags.some((existing) => existing.toLowerCase() === normalizedLower)) {
    tagHint.value = ''
    return false
  }
  const candidates = availableTags.value
  const exactMatch = candidates.find((candidate) => candidate.toLowerCase() === normalizedLower)
  if (!props.allowCustomTags && !exactMatch) {
    tagHint.value = `Tag “${normalized}” isn’t configured. Update your project tags to allow it.`
    return false
  }
  const valueToAdd = exactMatch || normalized
  const next = [...props.tags, valueToAdd]
  emit('update:tags', next)
  emit('discoveredTags', [valueToAdd])
  lastAddedTag.value = valueToAdd
  tagHint.value = ''
  tagActiveIndex.value = tagSuggestionList.value.length ? 0 : -1
  return true
}

function commitTagInput() {
  const value = tagsInput.value.trim()
  if (!value) {
    tagHint.value = ''
    return
  }
  if (addTag(value)) {
    tagsInput.value = ''
  }
}

function selectTag(tag: string) {
  if (addTag(tag)) {
    tagsInput.value = ''
    tagActiveIndex.value = tagSuggestionList.value.length ? 0 : -1
  }
}

defineExpose({ openTagDialog })
</script>

<style scoped>
.task-panel__tags-section {
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}

.task-panel__tags-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2, 0.5rem);
}

.task-panel__tags-label {
  font-size: var(--text-xs, 0.75rem);
  font-weight: 500;
  color: var(--color-muted, var(--muted));
}

.task-panel__tags-list {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}

.task-panel__tag {
  display: inline-flex;
  align-items: center;
}

.task-panel__tag-remove {
  border: 0;
  background: transparent;
  color: inherit;
  padding: 0;
  margin-left: 6px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
  opacity: 0.7;
}

.task-panel__tag-remove:hover,
.task-panel__tag-remove:focus-visible {
  opacity: 1;
}

.task-panel__tag-remove .icon-glyph {
  width: 0.75rem;
  height: 0.75rem;
}

.task-panel__tag-dialog .task-panel-dialog__card {
  width: min(520px, 100%);
}

.task-panel__tag-dialog-body {
  display: flex;
  flex-direction: column;
  gap: var(--space-3, 0.75rem);
}

.task-panel__tag-dialog-current {
  display: flex;
  flex-direction: column;
  gap: var(--space-1, 0.25rem);
}

.task-panel__tag--recent {
  border-color: var(--color-accent, var(--accent));
}

.task-panel__tag-suggestions {
  list-style: none;
  margin: 0;
  padding: var(--space-2, 0.5rem);
  background: color-mix(in oklab, var(--color-surface) 96%, transparent);
  border: 1px solid var(--color-border, var(--border));
  border-radius: var(--radius-md, 0.5rem);
  box-shadow: var(--shadow-popover);
  display: flex;
  flex-direction: column;
  gap: var(--space-1, 0.25rem);
  max-height: 300px;
  overflow-y: auto;
}

.task-panel__tag-suggestions-item {
  margin: 0;
}

.task-panel__tag-suggestion {
  width: 100%;
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  padding: var(--space-1, 0.25rem) var(--space-3, 0.75rem);
  border: none;
  border-radius: var(--radius-sm, 0.25rem);
  background: transparent;
  color: inherit;
  font-size: var(--text-sm, 0.875rem);
  text-align: left;
  cursor: pointer;
  transition:
    background var(--duration-med) var(--ease-standard),
    color var(--duration-med) var(--ease-standard);
}

.task-panel__tag-suggestion:hover,
.task-panel__tag-suggestion:focus-visible {
  background: color-mix(in oklab, var(--color-accent) 12%, transparent);
}

.task-panel__tag-suggestion.active,
.task-panel__tag-suggestion.active:hover,
.task-panel__tag-suggestion.active:focus-visible {
  background: color-mix(in oklab, var(--color-accent) 20%, transparent);
  color: var(--color-fg, var(--fg));
}

.task-panel__tag-suggestion-label {
  display: inline-flex;
  flex-wrap: wrap;
  gap: 0;
}

.task-panel__tag-suggestion-part {
  font-weight: 400;
}

.task-panel__tag-suggestion-part--match {
  font-weight: 600;
  color: color-mix(in oklab, var(--color-accent) 70%, var(--color-fg, var(--fg)) 30%);
}

.task-panel__tag-info {
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted, var(--muted));
}

.task-panel__tag-hint {
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-danger-strong);
}
</style>
