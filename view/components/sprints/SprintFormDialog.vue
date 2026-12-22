<template>
  <UiModal
    :open="modal.open"
    :aria-label="modal.mode === 'create' ? 'Create sprint' : 'Edit sprint'"
    size="lg"
    @close="closeModal"
  >
    <form class="col sprint-modal__form" @submit.prevent="submitModal">
      <header class="row sprint-modal__header">
        <div class="col" style="gap: 4px">
          <h2>{{ modal.mode === 'create' ? 'Create sprint' : 'Edit sprint' }}</h2>
          <p class="muted">
            {{
              modal.mode === 'create'
                ? 'Capture scheduling details and capacity to keep planning accurate.'
                : 'Update plan metadata, timing, or capacity for this sprint.'
            }}
          </p>
        </div>
        <UiButton
          icon-only
          variant="ghost"
          type="button"
          aria-label="Close dialog"
          :disabled="submitting"
          @click="closeModal"
        >
          <IconGlyph name="close" />
        </UiButton>
      </header>
      <div class="sprint-form__grid sprint-form__grid--names">
        <label class="sprint-form__field">
          <span class="muted">Label<span class="muted"> *</span></span>
          <input ref="firstField" class="input" v-model="form.label" placeholder="Sprint name" required />
        </label>
        <label class="sprint-form__field">
          <span class="muted">Goal</span>
          <input class="input" v-model="form.goal" placeholder="Optional goal" />
        </label>
      </div>
      <label v-if="modal.mode === 'create' && projectOptions.length" class="sprint-form__field">
        <span class="muted">Project</span>
        <select class="input" v-model="modal.project">
          <option v-for="option in projectOptions" :key="option.value" :value="option.value">
            {{ option.label }}
          </option>
        </select>
      </label>
      <div class="sprint-form__grid sprint-form__grid--schedule">
        <label class="sprint-form__field">
          <span class="muted">Planned start</span>
          <input class="input" type="datetime-local" step="60" v-model="form.starts_at" />
        </label>
        <label class="sprint-form__field">
          <span class="muted">Planned end</span>
          <input class="input" type="datetime-local" step="60" v-model="form.ends_at" />
        </label>
        <label class="sprint-form__field">
          <span class="muted">Length</span>
          <input class="input" v-model="form.plan_length" placeholder="2w, 10d" />
        </label>
      </div>
      <div class="sprint-form__grid sprint-form__grid--capacity">
        <label class="sprint-form__field">
          <span class="muted">Capacity (points)</span>
          <input class="input" type="number" inputmode="numeric" v-model="form.capacity_points" />
        </label>
        <label class="sprint-form__field">
          <span class="muted">Capacity (hours)</span>
          <input class="input" type="number" inputmode="numeric" v-model="form.capacity_hours" />
        </label>
        <label class="sprint-form__field">
          <span class="muted">Overdue after</span>
          <input class="input" v-model="form.overdue_after" placeholder="12h" />
        </label>
      </div>
      <label class="col" style="gap: 4px">
        <span class="muted">Notes</span>
        <textarea class="input" rows="3" v-model="form.notes" placeholder="Additional context"></textarea>
      </label>
      <label v-if="modal.mode === 'create'" class="row" style="gap: 6px; align-items: center">
        <input type="checkbox" v-model="form.skip_defaults" />
        Skip applying sprint defaults for this sprint
      </label>
      <footer class="row" style="gap: 8px; flex-wrap: wrap">
        <UiButton variant="primary" type="submit" :disabled="submitting">
          {{
            submitting
              ? modal.mode === 'create'
                ? 'Creating…'
                : 'Saving…'
              : modal.mode === 'create'
                ? 'Create sprint'
                : 'Save changes'
          }}
        </UiButton>
        <ReloadButton
          :disabled="submitting || busy"
          :loading="busy"
          label="Refresh sprint list"
          title="Refresh sprint list"
          @click="emit('refresh')"
        />
      </footer>
    </form>
  </UiModal>
</template>

<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import type { useSprintDialogs } from '../../composables/sprints/useSprintDialogs'
import IconGlyph from '../IconGlyph.vue'
import ReloadButton from '../ReloadButton.vue'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'

const props = defineProps<{ state: ReturnType<typeof useSprintDialogs>; busy: boolean }>()
const emit = defineEmits<{ refresh: [] }>()

const { modal, projectOptions, form, submitting, closeModal, submitModal } = props.state
const firstField = ref<HTMLInputElement | null>(null)

watch(
  () => modal.open,
  (open) => {
    if (open) {
      nextTick(() => {
        firstField.value?.focus()
      })
    }
  },
)
</script>

<style scoped>
.sprint-modal__form {
  gap: var(--space-4, 1rem);
}

/* DEV-105: named responsive grids replace hard per-field min-widths so the
   create/edit dialog fits 320/390/tablet widths without horizontal scroll. */
.sprint-form__grid {
  display: grid;
  gap: 12px;
  min-width: 0;
}

.sprint-form__grid--names {
  grid-template-columns: repeat(2, minmax(0, 1fr));
}

.sprint-form__grid--schedule,
.sprint-form__grid--capacity {
  grid-template-columns: repeat(3, minmax(0, 1fr));
}

.sprint-form__field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.sprint-form__field .input {
  box-sizing: border-box;
  width: 100%;
  min-width: 0;
}

.sprint-modal__header {
  justify-content: space-between;
  align-items: flex-start;
  gap: var(--space-3, 0.75rem);
}

@media (max-width: 720px) {
  .sprint-form__grid--schedule,
  .sprint-form__grid--capacity {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}

@media (max-width: 460px) {
  .sprint-form__grid--names,
  .sprint-form__grid--schedule,
  .sprint-form__grid--capacity {
    grid-template-columns: 1fr;
  }
}
</style>
