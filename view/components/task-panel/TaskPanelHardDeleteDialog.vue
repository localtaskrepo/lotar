<template>
  <Teleport to="body">
    <div
      v-if="hardDeleteDialogOpen"
      class="task-panel-dialog__overlay"
      role="dialog"
      aria-modal="true"
      aria-label="Delete permanently"
      @click.self="hardDeleteDialogOpen = false"
    >
      <UiCard class="task-panel-dialog__card">
        <form class="task-panel-dialog__form" @submit.prevent="submitHardDelete">
          <header class="task-panel-dialog__header">
            <h2>Delete permanently</h2>
            <UiButton
              variant="ghost"
              icon-only
              type="button"
              :disabled="hardDeleteSubmitting"
              aria-label="Close dialog"
              title="Close dialog"
              @click="hardDeleteDialogOpen = false"
            >
              <IconGlyph name="close" />
            </UiButton>
          </header>
          <p>
            Permanently delete {{ task.id || 'this task' }}? The task file and its history are removed. This cannot be
            undone.
          </p>
          <p class="muted">
            Attached repository files are kept; managed attachment blobs that are still referenced by other tasks are
            retained and reported after deletion.
          </p>
          <label class="task-panel-dialog__checkbox">
            <input type="checkbox" v-model="hardDeleteConfirmed" /> I understand this cannot be undone
          </label>
          <footer class="task-panel-dialog__footer">
            <UiButton variant="danger" type="submit" :disabled="hardDeleteSubmitting || !hardDeleteConfirmed">
              {{ hardDeleteSubmitting ? 'Deleting…' : 'Delete permanently' }}
            </UiButton>
            <UiButton
              variant="ghost"
              type="button"
              :disabled="hardDeleteSubmitting"
              @click="hardDeleteDialogOpen = false"
            >
              Cancel
            </UiButton>
          </footer>
        </form>
      </UiCard>
    </div>
  </Teleport>
</template>

<script setup lang="ts">
import type { useTaskPanelLifecycle } from '../../composables/task-panel/useTaskPanelLifecycle'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import UiCard from '../UiCard.vue'

const props = defineProps<{ state: ReturnType<typeof useTaskPanelLifecycle> }>()

const { task, hardDeleteDialogOpen, hardDeleteSubmitting, hardDeleteConfirmed, submitHardDelete } = props.state
</script>
