<template>
  <UiModal :open="open" :dismissible="!submitting" :aria-label="title" @close="emit('close')">
    <form class="col sprint-assign" data-testid="sprint-assign-dialog" @submit.prevent="emit('submit')">
      <header class="row sprint-assign__header">
        <div class="col sprint-assign__title">
          <h2>{{ title }}</h2>
          <p v-if="hint" class="muted sprint-assign__hint">{{ hint }}</p>
        </div>
        <UiButton
          variant="ghost"
          icon-only
          type="button"
          aria-label="Close dialog"
          title="Close dialog"
          :disabled="submitting"
          @click="emit('close')"
        >
          <IconGlyph name="close" />
        </UiButton>
      </header>
      <label class="col" style="gap: 4px">
        <span class="muted">Sprint</span>
        <select v-model="selection" class="input" :disabled="blocked">
          <option v-for="option in options" :key="option.value" :value="option.value">{{ option.label }}</option>
        </select>
      </label>
      <p v-if="blocked" class="muted sprint-assign__hint">No sprints available yet. Create one first.</p>
      <label v-if="mode === 'add' && offerKeepExisting" class="row sprint-assign__checkbox">
        <input v-model="keepExisting" type="checkbox" />
        Keep existing sprint memberships
      </label>
      <label v-if="mode === 'add'" class="row sprint-assign__checkbox">
        <input v-model="allowClosed" type="checkbox" />
        Allow assigning to closed sprints
      </label>
      <footer class="row sprint-assign__footer">
        <UiButton variant="primary" type="submit" :disabled="submitting || blocked">
          {{
            submitting
              ? mode === 'add'
                ? 'Assigning…'
                : 'Removing…'
              : mode === 'add'
                ? 'Assign to sprint'
                : 'Remove from sprint'
          }}
        </UiButton>
        <UiButton variant="ghost" type="button" :disabled="submitting" @click="emit('close')">Cancel</UiButton>
      </footer>
    </form>
  </UiModal>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { SprintAssignMode } from '../composables/sprints/sprintAssignment'
import IconGlyph from './IconGlyph.vue'
import UiButton from './UiButton.vue'
import UiModal from './UiModal.vue'

const props = defineProps<{
  open: boolean
  title: string
  hint?: string
  mode: SprintAssignMode
  options: Array<{ value: string; label: string }>
  submitting: boolean
  /** Ask whether the tasks stay in their other sprints. */
  offerKeepExisting?: boolean
}>()
const emit = defineEmits<{ close: []; submit: [] }>()

const selection = defineModel<string>('selection', { required: true })
const allowClosed = defineModel<boolean>('allowClosed', { required: true })
const keepExisting = defineModel<boolean>('keepExisting', { default: false })

const blocked = computed(() => props.mode === 'add' && !props.options.length)
</script>

<style scoped>
.sprint-assign {
  gap: 16px;
}

.sprint-assign__header {
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
  flex-wrap: wrap;
}

.sprint-assign__title {
  flex: 1 1 0;
  min-width: 0;
  gap: 4px;
}

.sprint-assign__hint {
  font-size: var(--text-sm, 0.875rem);
}

.sprint-assign__checkbox {
  gap: 8px;
  align-items: center;
}

.sprint-assign__footer {
  gap: 8px;
  flex-wrap: wrap;
}
</style>
