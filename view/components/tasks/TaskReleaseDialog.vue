<template>
  <UiModal :open="releaseDialog.open" :aria-label="releaseDialogTitle" @close="closeReleaseDialog">
    <form class="col tasks-modal__form" @submit.prevent="submitReleaseDialog">
      <TasksDialogHeader :title="releaseDialogTitle" :disabled="releaseDialog.submitting" @close="closeReleaseDialog">
        <p class="muted tasks-modal__hint">
          {{
            releaseDialog.mode === 'add'
              ? 'The tasks keep the releases they are already in.'
              : 'The tasks stay in their other releases.'
          }}
        </p>
      </TasksDialogHeader>
      <label class="col" style="gap: 4px">
        <span class="muted">Release</span>
        <select class="input" v-model="releaseDialog.selection" :disabled="!releaseList.length">
          <option v-for="release in releaseList" :key="release.id" :value="String(release.id)">
            {{ releaseLookup[release.id]?.label }}
          </option>
        </select>
      </label>
      <footer class="row tasks-modal__footer">
        <UiButton variant="primary" type="submit" :disabled="releaseDialog.submitting || !releaseDialog.selection">
          {{
            releaseDialog.submitting
              ? 'Saving…'
              : releaseDialog.mode === 'add'
                ? 'Add to release'
                : 'Remove from release'
          }}
        </UiButton>
        <UiButton variant="ghost" type="button" :disabled="releaseDialog.submitting" @click="closeReleaseDialog"
          >Cancel</UiButton
        >
      </footer>
    </form>
  </UiModal>
</template>

<script setup lang="ts">
import type { useTaskReleaseDialog } from '../../composables/tasks/useTaskReleaseDialog'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'
import TasksDialogHeader from './TasksDialogHeader.vue'

const props = defineProps<{ state: ReturnType<typeof useTaskReleaseDialog> }>()

const { releaseList, releaseLookup, releaseDialog, releaseDialogTitle, closeReleaseDialog, submitReleaseDialog } =
  props.state
</script>

<style scoped src="./tasks-dialog.css"></style>
