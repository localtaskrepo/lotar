<template>
  <UiModal
    :open="remoteDialogOpen"
    :aria-label="remoteDialogTitle"
    :aria-labelledby="remoteDialogHeadingId"
    :aria-describedby="remoteDialogTargetId"
    size="lg"
    :dismissible="!remoteDialogSubmitting && !remoteDialogDeleting"
    @close="closeRemoteDialog"
  >
    <form class="sync-remote-dialog__form" @submit.prevent="submitRemoteDialog">
      <header class="sync-remote-dialog__header">
        <h2 :id="remoteDialogHeadingId">{{ remoteDialogTitle }}</h2>
        <UiButton
          variant="ghost"
          icon-only
          type="button"
          :disabled="remoteDialogSubmitting || remoteDialogDeleting"
          aria-label="Close dialog"
          title="Close dialog"
          @click="closeRemoteDialog"
        >
          <IconGlyph name="close" />
        </UiButton>
      </header>

      <p :id="remoteDialogTargetId" class="sync-remote-dialog__target" data-testid="remote-dialog-target">
        {{ dialogTargetBanner }}
      </p>

      <div v-if="dialogNeedsTargetChoice" class="sync-remote-dialog__choice" data-testid="remote-dialog-choice">
        <p class="muted">This remote is inherited from the Global config. Choose where your changes apply:</p>
        <div class="sync-remote-dialog__choice-buttons">
          <UiButton type="button" variant="primary" @click="chooseDialogTarget('override-project')">
            Override in project {{ projectName(project) }}
          </UiButton>
          <UiButton type="button" @click="chooseDialogTarget('inherit-global')">Edit in Global scope</UiButton>
        </div>
      </div>

      <fieldset
        class="sync-remote-dialog__fieldset"
        :disabled="remoteDialogSubmitting || remoteDialogValidating || remoteDialogDeleting || dialogNeedsTargetChoice"
      >
        <div class="form-grid">
          <label class="sync-remote-dialog__field">
            <span class="muted">Name</span>
            <UiInput v-model="remoteForm.name" placeholder="jira-home" />
          </label>
          <label class="sync-remote-dialog__field">
            <span class="muted">Provider</span>
            <UiSelect v-model="remoteForm.provider">
              <option value="jira">Jira</option>
              <option value="github">GitHub</option>
            </UiSelect>
          </label>
          <label v-if="remoteForm.provider === 'jira'" class="sync-remote-dialog__field">
            <span class="muted">Project key</span>
            <UiInput v-model="remoteForm.project" placeholder="DEMO" />
          </label>
          <label v-else class="sync-remote-dialog__field">
            <span class="muted">Repository</span>
            <UiInput v-model="remoteForm.repo" placeholder="owner/repo" />
          </label>
          <label class="sync-remote-dialog__field">
            <span class="muted">Auth profile</span>
            <UiInput
              v-model="remoteForm.auth_profile"
              :placeholder="authProfilePlaceholder"
              list="sync-auth-profile-options"
            />
          </label>
          <label class="sync-remote-dialog__field">
            <span class="sync-remote-dialog__label">
              <span class="muted">Filter</span>
              <button
                type="button"
                class="sync-remote-dialog__help"
                :aria-expanded="filterHelpOpen"
                aria-label="Filter format help"
                @click="filterHelpOpen = !filterHelpOpen"
              >
                <IconGlyph name="help" />
              </button>
            </span>
            <UiInput v-model="remoteForm.filter" placeholder="Optional filter" />
            <p v-if="filterHelpOpen" class="muted sync-remote-dialog__hint">
              {{ filterHelpText }}
            </p>
          </label>
        </div>

        <label class="sync-remote-dialog__field">
          <span class="muted">Mapping (YAML)</span>
          <textarea
            v-model="remoteForm.mapping"
            class="input sync-textarea"
            :rows="mappingRows"
            :placeholder="MAPPING_EXAMPLE"
          ></textarea>
        </label>
      </fieldset>
      <p class="muted sync-remote-dialog__hint">
        Saved to {{ dialogTargetLabel }} as YAML. Mapping is required to sync fields.
      </p>
      <p v-if="mappingErrorPreview.length" class="error">{{ mappingErrorPreview.join(' ') }}</p>
      <p v-if="remoteFormError" class="error" data-testid="remote-dialog-error">{{ remoteFormError }}</p>

      <footer class="form-actions">
        <div class="form-actions__group">
          <UiButton
            variant="primary"
            type="submit"
            :disabled="
              remoteDialogSubmitting ||
              remoteDialogValidating ||
              remoteDialogDeleting ||
              dialogNeedsTargetChoice ||
              editorBlocked ||
              dialogTargetInvalid
            "
          >
            {{ remoteDialogSubmitting ? 'Saving…' : remoteDialogMode === 'add' ? 'Add remote' : 'Save remote' }}
          </UiButton>
          <UiButton
            variant="ghost"
            type="button"
            :disabled="
              remoteDialogSubmitting ||
              remoteDialogValidating ||
              remoteDialogDeleting ||
              dialogNeedsTargetChoice ||
              editorBlocked ||
              dialogTargetInvalid
            "
            @click="validateRemoteDialog"
          >
            {{ remoteDialogValidating ? 'Validating…' : 'Validate' }}
          </UiButton>
          <span v-if="remoteDialogValidationMessage" :class="['validation-status', remoteDialogValidationClass]">
            <IconGlyph name="check" />
            {{ remoteDialogValidationMessage }}
          </span>
        </div>
        <div class="form-actions__group">
          <UiButton
            v-if="remoteDialogMode === 'edit' && dialogTargetScope === dialogDefOriginScope"
            variant="ghost"
            type="button"
            class="sync-remote-dialog__delete"
            :disabled="
              remoteDialogSubmitting ||
              remoteDialogValidating ||
              remoteDialogDeleting ||
              dialogNeedsTargetChoice ||
              editorBlocked ||
              dialogTargetInvalid
            "
            @click="deleteRemoteDialog"
          >
            {{ remoteDialogDeleting ? 'Removing…' : `Remove from ${dialogTargetLabel}` }}
          </UiButton>
          <UiButton
            variant="ghost"
            type="button"
            :disabled="remoteDialogSubmitting || remoteDialogDeleting"
            @click="closeRemoteDialog"
          >
            Cancel
          </UiButton>
        </div>
      </footer>
    </form>
    <datalist id="sync-auth-profile-options">
      <option v-for="profile in authProfileOptions" :key="profile" :value="profile" />
    </datalist>
  </UiModal>
</template>

<script setup lang="ts">
import type { SyncRemoteDialogState } from '../../composables/sync/useSyncRemoteDialog'
import { useProjectNames } from '../../composables/useProjectNames'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import UiInput from '../UiInput.vue'
import UiModal from '../UiModal.vue'
import UiSelect from '../UiSelect.vue'

/** Add, edit, validate or remove one sync remote. */
const props = defineProps<{
  project: string
  dialog: SyncRemoteDialogState
}>()

const { projectName } = useProjectNames()
const {
  remoteDialogOpen,
  remoteDialogMode,
  remoteDialogSubmitting,
  remoteDialogValidating,
  remoteDialogDeleting,
  remoteDialogValidationMessage,
  remoteFormError,
  remoteForm,
  dialogTargetScope,
  dialogNeedsTargetChoice,
  dialogDefOriginScope,
  filterHelpOpen,
  authProfileOptions,
  authProfilePlaceholder,
  filterHelpText,
  remoteDialogValidationClass,
  remoteDialogTitle,
  remoteDialogHeadingId,
  remoteDialogTargetId,
  editorBlocked,
  dialogTargetInvalid,
  dialogTargetLabel,
  dialogTargetBanner,
  chooseDialogTarget,
  closeRemoteDialog,
  mappingRows,
  mappingErrorPreview,
  submitRemoteDialog,
  deleteRemoteDialog,
  validateRemoteDialog,
} = props.dialog

const MAPPING_EXAMPLE = `title: summary
status:
  field: status
  values:
    Todo: 'To Do'
    InProgress: 'In Progress'`
</script>

<style scoped>
.sync-remote-dialog__form {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.sync-remote-dialog__header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.sync-remote-dialog__target {
  margin: 0;
  padding: 8px 10px;
  border-radius: var(--radius-base);
  border: 1px solid var(--color-border);
  background: color-mix(in oklab, var(--color-surface-contrast) 70%, transparent);
  font-size: 0.85rem;
}

.sync-remote-dialog__choice {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 12px;
  border: 1px dashed var(--color-border);
  border-radius: var(--radius-popover);
}

.sync-remote-dialog__choice p {
  margin: 0;
}

.sync-remote-dialog__choice-buttons {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
}

.sync-remote-dialog__fieldset {
  border: none;
  padding: 0;
  margin: 0;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.sync-remote-dialog__fieldset:disabled {
  opacity: 0.7;
}

.sync-remote-dialog__delete {
  color: var(--color-danger-strong);
}

.sync-remote-dialog__field {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.sync-remote-dialog__label {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.sync-remote-dialog__help {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 22px;
  height: 22px;
  border-radius: var(--radius-pill);
  border: 1px solid var(--color-border);
  background: transparent;
  color: var(--color-muted);
  padding: 0;
  cursor: pointer;
}

.sync-remote-dialog__help:hover {
  border-color: var(--color-accent);
  color: var(--color-accent-strong);
}

.sync-remote-dialog__hint {
  margin: 0;
}

.form-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
  gap: 10px;
}

.form-actions {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
}

.form-actions__group {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.validation-status {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 0.85rem;
  font-weight: 600;
}

.validation-status--ok {
  color: var(--color-success-strong);
}

.validation-status--warn {
  color: var(--color-accent-strong);
}

.validation-status--muted {
  color: var(--color-muted);
}

.sync-textarea {
  box-sizing: border-box;
  width: 100%;
  min-height: 220px;
  resize: vertical;
}

.error {
  color: var(--color-danger-strong);
}
</style>
