<template>
  <div class="planner" data-testid="queue-planner">
    <fieldset v-for="(row, index) in rows" :key="index" class="planner__entry" data-testid="queue-planner-entry">
      <legend class="planner__legend">{{ entryName(row, index) }}</legend>
      <div class="planner__grid">
        <div v-for="input in FIELDS" :key="input.field" class="field">
          <label class="field-label" :for="fieldId(index, input.field)">{{ input.label }}</label>
          <UiSelect
            v-if="input.field === 'provider'"
            v-model="row.provider"
            v-bind="attrs(index, input.field)"
            @blur="onBlur(index, input.field)"
          >
            <option value="" disabled>Choose a provider</option>
            <option v-for="name in providerOptions(row.provider)" :key="name" :value="name">{{ name }}</option>
          </UiSelect>
          <UiInput
            v-else
            v-model="row[input.field]"
            v-bind="attrs(index, input.field)"
            autocomplete="off"
            :placeholder="input.placeholder"
            :inputmode="input.field === 'reserve' ? 'decimal' : undefined"
            @blur="onBlur(index, input.field)"
          />
          <p
            v-if="problem?.index === index && problem.field === input.field"
            :id="`${fieldId(index, input.field)}-error`"
            class="field-error"
          >
            {{ problem.message }}
          </p>
        </div>
      </div>
      <div class="planner__foot">
        <p class="planner__now" data-testid="queue-planner-now">{{ plannerStatus(row, readings) }}</p>
        <UiButton type="button" :aria-label="`Remove ${entryName(row, index)}`" @click="remove(index)">Remove</UiButton>
      </div>
    </fieldset>
    <UiButton ref="addButton" type="button" class="planner__add" @click="add">Add a provider</UiButton>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, ref, useId } from 'vue'
import UiButton from '../../components/UiButton.vue'
import UiInput from '../../components/UiInput.vue'
import UiSelect from '../../components/UiSelect.vue'
import { PROVIDER_ORDER } from './providerUsage'
import {
  newPlannerRow,
  PLANNER_DEFAULTS,
  plannerProblem,
  plannerStatus,
  readProviders,
  type PlannerRow,
  type QueueReadings,
} from './queueLimits'

type Field = Exclude<keyof PlannerRow, 'kept'>

const FIELDS: { field: Field; label: string; placeholder?: string }[] = [
  { field: 'provider', label: 'Provider' },
  { field: 'eligible', label: 'Tickets it may start', placeholder: 'status:Todo tag:ready' },
  { field: 'tag', label: 'Start by adding tag', placeholder: 'No tag' },
  { field: 'assign', label: 'or assigning', placeholder: 'Nobody' },
  {
    field: 'reserve',
    label: `Reserve, % (default ${PLANNER_DEFAULTS.reserve})`,
    placeholder: String(PLANNER_DEFAULTS.reserve),
  },
  { field: 'window', label: 'Usage window', placeholder: PLANNER_DEFAULTS.window },
]

const props = defineProps<{
  readings: QueueReadings
  /** Providers the config adds to the built-in ones. */
  configured: string[]
  /** The planner's error is shown. */
  invalid: boolean
}>()
const rows = defineModel<PlannerRow[]>({ required: true })
const emit = defineEmits<{ validate: [] }>()

const uid = useId()
const addButton = ref<InstanceType<typeof UiButton> | null>(null)
const problem = computed(() => (props.invalid ? plannerProblem(rows.value) : null))

const entryName = (row: PlannerRow, index: number) =>
  row.provider ? `Planner for ${row.provider}` : `New planner ${index + 1}`
const fieldId = (index: number, field: Field) => `${uid}-${index}-${field}`

function attrs(index: number, field: Field) {
  const id = fieldId(index, field)
  const wrong = problem.value?.index === index && problem.value.field === field
  return { id, 'aria-invalid': wrong || undefined, 'aria-describedby': wrong ? `${id}-error` : undefined }
}

function providerOptions(current: string) {
  const known = [...PROVIDER_ORDER, ...props.configured, ...readProviders(props.readings)]
  return [...new Set(current ? [...known, current] : known)]
}

/** Leaving a field flags that field, not the ones still to fill in. */
function onBlur(index: number, field: Field) {
  const next = plannerProblem(rows.value)
  if (!next || props.invalid || (next.index === index && next.field === field)) emit('validate')
}

async function add() {
  rows.value.push(newPlannerRow())
  await nextTick()
  document.getElementById(fieldId(rows.value.length - 1, 'provider'))?.focus()
}

async function remove(index: number) {
  rows.value.splice(index, 1)
  emit('validate')
  await nextTick()
  ;(addButton.value?.$el as HTMLElement | undefined)?.focus()
}
</script>

<style scoped>
.planner {
  display: grid;
  gap: 16px;
  padding-top: 14px;
  border-top: 1px solid var(--color-border);
}

.planner__entry {
  display: grid;
  gap: 12px;
  min-width: 0;
  margin: 0;
  padding: 0;
  border: 0;
}

.planner__entry + .planner__entry {
  padding-top: 16px;
  border-top: 1px solid var(--color-border);
}

.planner__legend {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
}

.planner__grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 14px 12px;
  align-items: start;
}

.planner__foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.planner__now {
  margin: 0;
  font-size: 13px;
  color: var(--color-muted);
}

.planner__add {
  width: 100%;
}

@container (max-width: 600px) {
  .planner__grid {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
