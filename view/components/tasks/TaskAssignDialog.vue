<template>
  <UiModal :open="assignDialogOpen" :aria-label="assignDialogTitle" @close="closeAssignDialog">
    <form class="col tasks-modal__form" @submit.prevent="submitAssignDialog">
      <TasksDialogHeader :title="assignDialogTitle" :disabled="assignDialogSubmitting" @close="closeAssignDialog">
        <p class="muted tasks-modal__hint">Pick a person or agent, or type a name.</p>
      </TasksDialogHeader>
      <div class="col" style="gap: 4px">
        <label class="muted" for="tasks-assign-picker">Assignee</label>
        <AssigneePicker
          id="tasks-assign-picker"
          ref="assignPickerRef"
          v-model="assignInputValue"
          aria-label="Assignee"
          placeholder="Choose a person or agent"
          :people="assignPeople"
          :profiles="assignProfiles"
          :whoami="assignWhoami"
        />
      </div>
      <footer class="row tasks-modal__footer">
        <UiButton variant="primary" type="submit" :disabled="assignDialogSubmitting || !assignInputValue.trim()">
          {{ assignDialogSubmitting ? 'Assigning…' : assignDialogTitle }}
        </UiButton>
        <UiButton variant="ghost" type="button" :disabled="assignDialogSubmitting" @click="closeAssignDialog"
          >Cancel</UiButton
        >
      </footer>
    </form>
  </UiModal>
</template>

<script setup lang="ts">
import type { useTaskAssignment } from '../../composables/tasks/useTaskAssignment'
import AssigneePicker from '../AssigneePicker.vue'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'
import TasksDialogHeader from './TasksDialogHeader.vue'

const props = defineProps<{ state: ReturnType<typeof useTaskAssignment> }>()

const {
  assignDialogOpen,
  assignDialogSubmitting,
  assignInputValue,
  assignPickerRef,
  assignProfiles,
  assignWhoami,
  assignPeople,
  assignDialogTitle,
  closeAssignDialog,
  submitAssignDialog,
} = props.state
</script>

<style scoped src="./tasks-dialog.css"></style>
