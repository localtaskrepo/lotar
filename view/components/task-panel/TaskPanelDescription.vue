<template>
  <div ref="descriptionEditorRoot" class="task-panel__description" @focusout="onDescriptionFocusOut">
    <div
      v-if="!editingDescription"
      class="task-panel__description-display"
      tabindex="0"
      role="button"
      aria-label="Edit description"
      :aria-disabled="readOnly || undefined"
      @click="startEditingDescription"
      @keydown.enter.prevent="startEditingDescription"
      @keydown.space.prevent="startEditingDescription"
    >
      <MarkdownContent
        v-if="(form.description || '').trim()"
        :source="form.description || ''"
        :attachment-task-id="task.id"
      />
      <span v-else class="muted">Click to add a description…</span>
    </div>

    <div v-else class="task-panel__description-editor">
      <div class="task-panel__description-body">
        <textarea
          v-if="!descriptionPreview"
          :key="task.id"
          ref="descriptionTextarea"
          v-model="form.description"
          rows="5"
          placeholder="Description"
          @input="onDescriptionInput"
          @paste="onDescriptionPaste"
        ></textarea>
        <div v-else class="task-panel__description-preview" tabindex="0">
          <MarkdownContent :source="form.description || ''" :attachment-task-id="task.id" />
        </div>
      </div>
      <div class="task-panel__description-controls">
        <UiButton
          variant="ghost"
          type="button"
          class="task-panel__description-preview-toggle"
          data-testid="description-preview-toggle"
          @click="descriptionPreview = !descriptionPreview"
        >
          {{ descriptionPreview ? 'Hide preview' : 'Preview' }}
        </UiButton>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import type { useTaskDescriptionEditor } from '../../composables/task-panel/useTaskDescriptionEditor'
import MarkdownContent from '../MarkdownContent.vue'
import UiButton from '../UiButton.vue'

const props = defineProps<{
  state: ReturnType<typeof useTaskDescriptionEditor>
  /** An archived or deleted task: a click only says how to make it editable. */
  readOnly?: boolean
}>()

const {
  task,
  form,
  editingDescription,
  descriptionPreview,
  descriptionEditorRoot,
  descriptionTextarea,
  onDescriptionPaste,
  onDescriptionInput,
  startEditingDescription,
  onDescriptionFocusOut,
} = props.state
</script>

<style scoped>
.task-panel__description {
  --task-panel-description-min-height: calc(5 * 1.5em + var(--space-4, 1rem));
  display: flex;
  flex-direction: column;
}

.task-panel__description-display {
  min-height: var(--task-panel-description-min-height);
  padding: var(--space-2, 0.5rem);
  border-radius: var(--radius-md, 0.375rem);
  border: 1px solid var(--color-border, var(--border));
  background: var(--color-surface, var(--bg));
  cursor: text;
  box-sizing: border-box;
}

.task-panel__description-display:focus-visible {
  outline: none;
  box-shadow: var(--focus-ring);
}

.task-panel__description-editor {
  position: relative;
}

/* Pinned inside the editor's bottom-right corner. The textarea and preview
   reserve bottom padding for it, so it never covers text or shifts layout. */
.task-panel__description-controls {
  --task-panel-description-controls-inset: var(--space-1, 0.25rem);
  position: absolute;
  right: var(--task-panel-description-controls-inset);
  bottom: var(--task-panel-description-controls-inset);
  z-index: var(--z-control);
}

.task-panel__description-body {
  min-height: var(--task-panel-description-min-height);
  display: flex;
}

.task-panel__description-body textarea {
  min-height: var(--task-panel-description-min-height);
  padding-bottom: calc(1.75rem + var(--space-2, 0.5rem));
  resize: none;
  overflow: hidden;
}

.task-panel__description-preview-toggle {
  font-size: var(--text-xs, 0.75rem);
  min-height: 0;
  height: 1.75rem;
  padding: 0 var(--space-2, 0.5rem);
  white-space: nowrap;
}

.task-panel__description-preview {
  min-height: var(--task-panel-description-min-height);
  width: 100%;
  padding: var(--space-2, 0.5rem);
  padding-bottom: calc(1.75rem + var(--space-2, 0.5rem));
  border-radius: var(--radius-md, 0.375rem);
  border: 1px solid var(--color-border, var(--border));
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 94%, transparent);
  box-sizing: border-box;
}

.task-panel__description-preview:focus-visible {
  outline: none;
  box-shadow: var(--focus-ring);
}
</style>
