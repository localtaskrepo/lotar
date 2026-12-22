<template>
  <UiModal :open="fieldDialogOpen" :aria-label="fieldDialogTitle" @close="closeFieldDialog">
    <form class="col tasks-modal__form" data-testid="bulk-field-dialog" @submit.prevent="submitFieldDialog">
      <TasksDialogHeader :title="fieldDialogTitle" :disabled="fieldDialogSubmitting" @close="closeFieldDialog">
        <p class="muted tasks-modal__hint">Leave the value empty to clear the field. Other fields stay as they are.</p>
      </TasksDialogHeader>
      <label class="col" style="gap: 4px">
        <span class="muted">Field</span>
        <select v-model="fieldDialogName" class="input" data-testid="bulk-field-name">
          <option v-for="name in bulkFieldNames" :key="name" :value="name">{{ bulkFieldLabels.get(name) }}</option>
        </select>
      </label>
      <label class="col" style="gap: 4px">
        <span class="muted">Value</span>
        <input
          ref="fieldValueInputRef"
          v-model="fieldDialogValue"
          class="input"
          data-testid="bulk-field-value"
          autocomplete="off"
          :placeholder="fieldDialogIsVersion ? 'e.g. 0.15.0' : 'empty clears the field'"
          :aria-invalid="fieldDialogError ? 'true' : undefined"
          :aria-describedby="fieldDialogError ? 'bulk-field-error' : undefined"
        />
        <span v-if="fieldDialogError" id="bulk-field-error" class="tasks-modal__error" role="alert">{{
          fieldDialogError
        }}</span>
      </label>
      <footer class="row tasks-modal__footer">
        <UiButton
          variant="primary"
          type="submit"
          data-testid="bulk-field-submit"
          :disabled="fieldDialogSubmitting || !fieldDialogName || !!fieldDialogError"
        >
          {{ fieldDialogSubmitting ? 'Saving…' : fieldDialogValue.trim() ? 'Set field' : 'Clear field' }}
        </UiButton>
        <UiButton variant="ghost" type="button" :disabled="fieldDialogSubmitting" @click="closeFieldDialog"
          >Cancel</UiButton
        >
      </footer>
    </form>
  </UiModal>
</template>

<script setup lang="ts">
import type { useTaskFieldDialog } from '../../composables/tasks/useTaskFieldDialog'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'
import TasksDialogHeader from './TasksDialogHeader.vue'

const props = defineProps<{ state: ReturnType<typeof useTaskFieldDialog> }>()

const {
  bulkFieldNames,
  bulkFieldLabels,
  fieldDialogOpen,
  fieldDialogSubmitting,
  fieldDialogName,
  fieldDialogValue,
  fieldValueInputRef,
  fieldDialogTitle,
  fieldDialogIsVersion,
  fieldDialogError,
  closeFieldDialog,
  submitFieldDialog,
} = props.state
</script>

<style scoped src="./tasks-dialog.css"></style>
