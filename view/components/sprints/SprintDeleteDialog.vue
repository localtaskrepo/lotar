<template>
  <UiModal :open="deleteDialog.open" :aria-label="deleteDialogTitle" @close="closeDeleteDialog">
    <div class="col sprint-delete__content">
      <header class="row sprint-delete__header">
        <div class="col" style="gap: 4px">
          <h2>{{ deleteDialogTitle }}</h2>
          <p class="muted">This action cannot be undone.</p>
        </div>
        <UiButton
          variant="ghost"
          icon-only
          type="button"
          aria-label="Close dialog"
          title="Close dialog"
          :disabled="deleteDialogSubmitting"
          @click="closeDeleteDialog"
        >
          <IconGlyph name="close" />
        </UiButton>
      </header>
      <div class="col sprint-delete__body">
        <p>Deleting this sprint removes its board card and clears memberships from affected tasks.</p>
        <p v-if="deleteDialog.backlogCount">
          {{ deleteDialog.backlogCount }} task{{ deleteDialog.backlogCount === 1 ? '' : 's' }} will return to the
          backlog.
        </p>
      </div>
      <footer class="row sprint-delete__actions">
        <UiButton variant="danger" type="button" :disabled="deleteDialogSubmitting" @click="confirmDeleteSprint">
          {{ deleteDialogSubmitting ? 'Deleting…' : 'Delete sprint' }}
        </UiButton>
        <UiButton variant="ghost" type="button" :disabled="deleteDialogSubmitting" @click="closeDeleteDialog"
          >Cancel</UiButton
        >
      </footer>
    </div>
  </UiModal>
</template>

<script setup lang="ts">
import type { useSprintDialogs } from '../../composables/sprints/useSprintDialogs'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'

const props = defineProps<{ state: ReturnType<typeof useSprintDialogs> }>()

const { deleteDialog, deleteDialogTitle, deleteDialogSubmitting, closeDeleteDialog, confirmDeleteSprint } = props.state
</script>
