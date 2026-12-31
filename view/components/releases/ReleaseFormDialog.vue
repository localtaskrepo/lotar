<template>
  <UiModal
    :open="dialog.open"
    :aria-label="dialog.mode === 'create' ? 'Create release' : 'Edit release'"
    initial-focus="[data-autofocus]"
    @close="closeDialog"
  >
    <form class="col release-form" data-testid="release-form" @submit.prevent="submitDialog">
      <header class="row release-form__header">
        <h2>{{ dialog.mode === 'create' ? 'Create release' : 'Edit release' }}</h2>
        <UiButton
          icon-only
          variant="ghost"
          type="button"
          aria-label="Close dialog"
          :disabled="dialog.submitting"
          @click="closeDialog"
        >
          <IconGlyph name="close" />
        </UiButton>
      </header>
      <label v-if="dialog.mode === 'create' && projectOptions.length" class="release-form__field">
        <span class="muted">Project</span>
        <select v-model="form.project" class="input" data-testid="release-form-project">
          <option v-for="option in projectOptions" :key="option.value" :value="option.value">
            {{ option.label }}
          </option>
        </select>
      </label>
      <div class="release-form__grid">
        <label class="release-form__field">
          <span class="muted">Version *</span>
          <input
            v-model="form.version"
            class="input"
            placeholder="0.15.0"
            required
            data-autofocus
            data-testid="release-form-version"
          />
        </label>
        <label class="release-form__field">
          <span class="muted">Label</span>
          <input v-model="form.label" class="input" placeholder="Optional name" />
        </label>
        <label class="release-form__field">
          <span class="muted">Planned date</span>
          <input v-model="form.planned_date" class="input" type="date" data-testid="release-form-planned" />
        </label>
        <label class="release-form__field">
          <span class="muted">Released on</span>
          <input v-model="form.released_at" class="input" type="date" />
        </label>
      </div>
      <label class="release-form__field">
        <span class="muted">Notes</span>
        <textarea v-model="form.notes" class="input" rows="3" placeholder="Release notes"></textarea>
      </label>
      <p v-if="dialog.error" class="release-form__error" role="alert">{{ dialog.error }}</p>
      <footer class="row release-form__footer">
        <UiButton variant="primary" type="submit" :disabled="dialog.submitting" data-testid="release-form-submit">
          {{
            dialog.submitting
              ? dialog.mode === 'create'
                ? 'Creating…'
                : 'Saving…'
              : dialog.mode === 'create'
                ? 'Create release'
                : 'Save changes'
          }}
        </UiButton>
        <UiButton variant="ghost" type="button" :disabled="dialog.submitting" @click="closeDialog">Cancel</UiButton>
      </footer>
    </form>
  </UiModal>
</template>

<script setup lang="ts">
import type { useReleaseDialogs } from '../../composables/releases/useReleaseDialogs'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'

const props = defineProps<{ state: ReturnType<typeof useReleaseDialogs> }>()

const { projectOptions, dialog, form, closeDialog, submitDialog } = props.state
</script>

<style scoped>
.release-form {
  gap: var(--space-4, 1rem);
}

.release-form__header {
  justify-content: space-between;
  align-items: flex-start;
  gap: var(--space-3, 0.75rem);
}

.release-form__header h2 {
  margin: 0;
}

.release-form__grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
}

.release-form__field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.release-form__field .input {
  box-sizing: border-box;
  width: 100%;
  min-width: 0;
}

.release-form__error {
  margin: 0;
  color: var(--color-danger-strong);
}

.release-form__footer {
  gap: 8px;
  flex-wrap: wrap;
}

@media (max-width: 460px) {
  .release-form__grid {
    grid-template-columns: 1fr;
  }
}
</style>
