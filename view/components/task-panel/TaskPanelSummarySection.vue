<template>
  <!-- DEV-239: the large two-column view shows the title on its own (part
       "title") and the properties, labelled, in the right column ("fields"). -->
  <div v-if="part === 'title'" class="task-panel__title-field">
    <UiInput
      v-model="form.title"
      class="task-panel__title-input"
      placeholder="Title"
      aria-label="Title"
      required
      aria-required="true"
      @blur="emitFieldBlur('title')"
    />
  </div>
  <fieldset v-else class="task-panel__group" :class="{ 'task-panel__properties': labelled }">
    <legend>{{ labelled ? 'Properties' : 'Summary' }}</legend>
    <UiInput
      v-if="part === 'all'"
      v-model="form.title"
      placeholder="Title"
      required
      aria-required="true"
      @blur="emitFieldBlur('title')"
    />
    <div class="task-panel__row">
      <label class="task-panel__field">
        <span v-if="labelled" class="task-panel__field-label">Project</span>
        <UiSelect
          v-model="form.project"
          aria-label="Project"
          :title="mode === 'edit' ? 'Choose another project to move the task there' : undefined"
          required
          aria-required="true"
          @change="emitProjectChange"
        >
          <option value="" disabled>Select project…</option>
          <option v-for="p in projectOptions" :key="p.prefix" :value="p.prefix">
            {{ projectLabel(p) }}
          </option>
        </UiSelect>
      </label>
      <label class="task-panel__field">
        <span v-if="labelled" class="task-panel__field-label">Type</span>
        <UiSelect
          :model-value="listedSpelling(form.task_type, typeOptions)"
          aria-label="Type"
          required
          aria-required="true"
          @update:model-value="form.task_type = $event"
          @change="emitFieldBlur('task_type')"
        >
          <option value="" disabled>Type</option>
          <option v-for="t in typeOptions" :key="t" :value="t">{{ t }}</option>
        </UiSelect>
      </label>
    </div>
    <div class="task-panel__row">
      <label class="task-panel__field">
        <span v-if="labelled" class="task-panel__field-label">Status</span>
        <UiSelect
          :model-value="listedSpelling(form.status, statusOptions)"
          aria-label="Status"
          required
          aria-required="true"
          @update:model-value="form.status = $event"
          @change="emitStatusChange"
        >
          <option value="" disabled>Status</option>
          <option v-for="s in statusOptions" :key="s" :value="s">{{ s }}</option>
        </UiSelect>
      </label>
      <label class="task-panel__field">
        <span v-if="labelled" class="task-panel__field-label">Priority</span>
        <UiSelect
          :model-value="listedSpelling(form.priority, priorityOptions)"
          aria-label="Priority"
          required
          aria-required="true"
          @update:model-value="form.priority = $event"
          @change="emitFieldBlur('priority')"
        >
          <option value="" disabled>Priority</option>
          <option v-for="p in priorityOptions" :key="p" :value="p">{{ p }}</option>
        </UiSelect>
      </label>
    </div>
  </fieldset>
</template>

<script setup lang="ts">
import type { TaskPanelFormState } from '../../composables/task-panel/useTaskPanelPersistence'
import { computed, isRef, type PropType, type Ref } from 'vue'
import UiInput from '../UiInput.vue'
import UiSelect from '../UiSelect.vue'

interface ProjectOption {
  prefix: string
  name?: string | null
}

const props = defineProps({
  form: { type: Object as PropType<TaskPanelFormState>, required: true },
  mode: { type: String as PropType<'create' | 'edit'>, required: true },
  projects: {
    type: [Array, Object] as PropType<ProjectOption[] | Ref<ProjectOption[]>>,
    default: () => [],
  },
  projectLabel: { type: Function as PropType<(project: ProjectOption) => string>, required: true },
  types: {
    type: [Array, Object] as PropType<string[] | Ref<string[]>>,
    default: () => [],
  },
  statuses: {
    type: [Array, Object] as PropType<string[] | Ref<string[]>>,
    default: () => [],
  },
  priorities: {
    type: [Array, Object] as PropType<string[] | Ref<string[]>>,
    default: () => [],
  },
  /** `all` (side panel), or the large view's separate `title` and `fields` parts. */
  part: { type: String as PropType<'all' | 'title' | 'fields'>, default: 'all' },
})

const labelled = computed(() => props.part === 'fields')

const projectOptions = computed(() => toArray<ProjectOption>(props.projects))
const typeOptions = computed(() => toArray<string>(props.types))
const statusOptions = computed(() => toArray<string>(props.statuses))
const priorityOptions = computed(() => toArray<string>(props.priorities))

const emit = defineEmits<{
  (e: 'fieldBlur', field: string): void
  (e: 'projectChange'): void
  (e: 'updateStatus', status: string): void
}>()

/** The option to show for a stored value in other letter case. The form keeps the stored one, so it is no edit. */
function listedSpelling(value: string, options: string[]): string {
  if (options.includes(value)) return value
  return options.find((option) => option.toLowerCase() === value.toLowerCase()) ?? value
}

function emitFieldBlur(field: string) {
  emit('fieldBlur', field)
}

function emitProjectChange() {
  emit('projectChange')
}

function emitStatusChange() {
  emit('updateStatus', props.form.status)
}

function toArray<T>(value: T[] | Ref<T[]> | undefined | null): T[] {
  if (isRef(value)) {
    const inner = value.value
    return Array.isArray(inner) ? inner : []
  }
  return Array.isArray(value) ? value : []
}
</script>

<style scoped>
.task-panel__title-input {
  width: 100%;
  font-size: var(--text-xl, 1.4rem);
  font-weight: 600;
  line-height: 1.3;
  padding-block: var(--space-2, 0.5rem);
}
</style>
