<template>
  <Teleport to="body">
    <div
      v-if="syncDialogOpen"
      ref="dialog"
      class="task-panel-dialog__overlay task-panel__sync-dialog"
      role="dialog"
      aria-modal="true"
      tabindex="-1"
      aria-label="Sync issue"
      @click.self="closeSyncDialog"
    >
      <UiCard class="task-panel-dialog__card">
        <form class="task-panel-dialog__form" @submit.prevent="submitSyncDialog">
          <header class="task-panel-dialog__header">
            <h2>Sync issue</h2>
            <UiButton
              variant="ghost"
              icon-only
              type="button"
              :disabled="syncDialogSubmitting"
              aria-label="Close dialog"
              title="Close dialog"
              @click="closeSyncDialog"
            >
              <IconGlyph name="close" />
            </UiButton>
          </header>

          <label class="task-panel-dialog__field">
            <span class="muted">Remote</span>
            <select class="input" v-model="syncDialogRemote" :disabled="syncRemoteEntries.length <= 1">
              <option v-for="entry in syncRemoteEntries" :key="entry.name" :value="entry.name">
                {{ entry.name }} · {{ formatRemote(entry.remote) }}
              </option>
            </select>
          </label>

          <label class="task-panel-dialog__field">
            <span class="muted">Direction</span>
            <select class="input" v-model="syncDialogAction">
              <option value="pull">Pull (update this task from remote)</option>
              <option value="push">Push (update remote from this task)</option>
            </select>
          </label>

          <label class="task-panel-dialog__checkbox">
            <input type="checkbox" v-model="syncDialogWriteReport" /> Write report to disk
          </label>

          <footer class="task-panel-dialog__footer">
            <UiButton variant="primary" type="submit" :disabled="syncDialogSubmitting || !syncDialogRemote">
              {{ syncDialogSubmitting ? 'Syncing…' : syncDialogAction === 'pull' ? 'Run pull' : 'Run push' }}
            </UiButton>
            <UiButton variant="ghost" type="button" :disabled="syncDialogSubmitting" @click="closeSyncDialog">
              Cancel
            </UiButton>
          </footer>
        </form>
      </UiCard>
    </div>
  </Teleport>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useModalStack } from '../../composables/useModalStack'
import type { useTaskPanelSync } from '../../composables/task-panel/useTaskPanelSync'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import UiCard from '../UiCard.vue'

const props = defineProps<{ state: ReturnType<typeof useTaskPanelSync> }>()

const {
  syncRemoteEntries,
  syncDialogOpen,
  syncDialogSubmitting,
  syncDialogAction,
  syncDialogRemote,
  syncDialogWriteReport,
  formatRemote,
  closeSyncDialog,
  submitSyncDialog,
} = props.state

const dialog = ref<HTMLElement | null>(null)
useModalStack({ open: () => syncDialogOpen.value, overlay: dialog, dialog, onClose: () => closeSyncDialog() })
</script>

<style scoped>
.task-panel__sync-dialog .task-panel-dialog__card {
  width: min(520px, 100%);
}
</style>
