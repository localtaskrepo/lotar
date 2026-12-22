<template>
  <UiModal :open="deleteDialogOpen" :aria-label="deleteDialogTitle" @close="closeDeleteDialog">
    <div class="col tasks-modal__form">
      <TasksDialogHeader :title="deleteDialogTitle" :disabled="deleteDialogSubmitting" @close="closeDeleteDialog">
        <p v-if="!deleteDialogHard" class="muted tasks-modal__hint">
          Deleted tasks move to the trash. Restore them any time from the Deleted filter.
        </p>
        <p v-else class="muted tasks-modal__hint tasks-modal__hint--danger">
          This permanently removes the task and its history. This cannot be undone.
        </p>
      </TasksDialogHeader>
      <p v-if="!deleteDialogHard">
        Are you sure you want to delete the selected task{{ deleteDialogIds.length === 1 ? '' : 's' }}?
      </p>
      <div v-else class="col" style="gap: 8px">
        <p>
          Permanently delete the selected task{{ deleteDialogIds.length === 1 ? '' : 's' }}? Attached repository files
          are kept; managed attachment blobs that are still referenced elsewhere are retained.
        </p>
        <label class="row tasks-modal__checkbox">
          <input type="checkbox" v-model="deleteDialogConfirmed" />
          I understand this cannot be undone
        </label>
      </div>
      <footer class="row tasks-modal__footer">
        <UiButton
          variant="danger"
          type="button"
          :disabled="deleteDialogSubmitting || (deleteDialogHard && !deleteDialogConfirmed)"
          @click="submitDeleteDialog"
        >
          {{ deleteDialogSubmitting ? 'Deleting…' : deleteDialogHard ? 'Delete permanently' : 'Delete' }}
        </UiButton>
        <UiButton variant="ghost" type="button" :disabled="deleteDialogSubmitting" @click="closeDeleteDialog"
          >Cancel</UiButton
        >
      </footer>
    </div>
  </UiModal>
</template>

<script setup lang="ts">
import type { useTaskDeletion } from '../../composables/tasks/useTaskDeletion'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'
import TasksDialogHeader from './TasksDialogHeader.vue'

const props = defineProps<{ state: ReturnType<typeof useTaskDeletion> }>()

const {
  deleteDialogOpen,
  deleteDialogSubmitting,
  deleteDialogIds,
  deleteDialogHard,
  deleteDialogConfirmed,
  deleteDialogTitle,
  closeDeleteDialog,
  submitDeleteDialog,
} = props.state
</script>

<style scoped src="./tasks-dialog.css"></style>
