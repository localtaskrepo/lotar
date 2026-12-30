<template>
  <section class="rule-dialog__section" aria-labelledby="rule-if">
    <h3 id="rule-if" class="rule-dialog__section-title">
      <span class="rule-dialog__keyword">If</span>
      <template v-if="draft.conditions.length + draft.changeConditions.length > 1">
        <select v-model="draft.matchMode" class="input rule-dialog__inline-select" aria-label="Combine conditions">
          <option value="all">all of these are true</option>
          <option value="any">any of these is true</option>
        </select>
      </template>
      <span v-else-if="!draft.conditions.length && !draft.changeConditions.length" class="muted"
        >any task (no conditions)</span
      >
    </h3>

    <div
      v-for="(row, index) in draft.conditions"
      :key="row.id"
      class="rule-dialog__row"
      data-testid="automation-condition"
    >
      <select
        class="input rule-dialog__field-select"
        :value="conditionFieldValue(row)"
        :aria-label="`Field in condition ${index + 1}`"
        @change="setConditionField(row, ($event.target as HTMLSelectElement).value)"
      >
        <option v-for="option in conditionFields" :key="option.value" :value="option.value">
          {{ option.label }}
        </option>
      </select>
      <input
        v-if="row.scope === 'custom_field' || conditionFieldValue(row) === 'other'"
        v-model="row.customFieldKey"
        class="input rule-dialog__key-input"
        :placeholder="row.scope === 'custom_field' ? 'Field name' : 'YAML field'"
        :list="row.scope === 'custom_field' ? 'automation-custom-fields' : undefined"
        :aria-label="`Field name in condition ${index + 1}`"
        @input="row.scope === 'field' && (row.field = row.customFieldKey)"
      />
      <select
        class="input rule-dialog__op-select"
        :value="operatorValue(row)"
        :aria-label="`Comparison in condition ${index + 1}`"
        @change="setOperator(row, ($event.target as HTMLSelectElement).value)"
      >
        <option v-for="option in operatorsFor(row)" :key="option.value" :value="option.value">
          {{ option.label }}
        </option>
      </select>
      <AssigneePicker
        v-if="row.operator !== 'exists' && usesPersonPicker(row.field, row.operator)"
        v-model="row.value"
        class="rule-dialog__value-input"
        :aria-label="`Value in condition ${index + 1}`"
        placeholder="Choose a person or agent"
        :people="people"
        :profiles="assigneeProfiles"
        :specials="CONDITION_SPECIALS"
        custom-verb="Match"
        data-testid="automation-condition-value"
      />
      <input
        v-else-if="row.operator !== 'exists'"
        v-model="row.value"
        class="input rule-dialog__value-input"
        :list="valueListFor(row.field)"
        :placeholder="valuePlaceholder(row)"
        :aria-label="`Value in condition ${index + 1}`"
        data-testid="automation-condition-value"
      />
      <button
        type="button"
        class="rule-dialog__remove"
        title="Remove condition"
        :aria-label="`Remove condition ${index + 1}: ${conditionText(row)}`"
        @click="removeCondition(row.id)"
      >
        <IconGlyph name="close" />
      </button>
    </div>

    <div
      v-for="(row, index) in draft.changeConditions"
      :key="row.id"
      class="rule-dialog__row"
      data-testid="automation-change"
    >
      <select
        class="input rule-dialog__field-select"
        :value="changeField(row)"
        :aria-label="`Field that changes in condition ${changeNumber(index)}`"
        @change="setChangeField(row, ($event.target as HTMLSelectElement).value)"
      >
        <option v-for="option in changeFields" :key="option.value" :value="option.value">
          {{ option.label }}
        </option>
      </select>
      <input
        v-if="row.scope === 'custom_field'"
        v-model="row.customFieldKey"
        class="input rule-dialog__key-input"
        placeholder="Field name"
        list="automation-custom-fields"
        :aria-label="`Field name in condition ${changeNumber(index)}`"
      />
      <span class="rule-dialog__word">changes from</span>
      <AssigneePicker
        v-if="usesPersonPicker(changeField(row))"
        v-model="row.from"
        class="rule-dialog__value-input"
        :aria-label="`From in condition ${changeNumber(index)}`"
        placeholder="anything"
        empty-label="anything"
        :people="people"
        :profiles="assigneeProfiles"
        :specials="CONDITION_SPECIALS"
        custom-verb="Match"
      />
      <input
        v-else
        v-model="row.from"
        class="input rule-dialog__value-input"
        :list="valueListFor(changeField(row))"
        placeholder="anything"
        :aria-label="`From in condition ${changeNumber(index)}`"
      />
      <span class="rule-dialog__word">to</span>
      <AssigneePicker
        v-if="usesPersonPicker(changeField(row))"
        v-model="row.to"
        class="rule-dialog__value-input"
        :aria-label="`To in condition ${changeNumber(index)}`"
        placeholder="anything"
        empty-label="anything"
        :people="people"
        :profiles="assigneeProfiles"
        :specials="CONDITION_SPECIALS"
        custom-verb="Match"
      />
      <input
        v-else
        v-model="row.to"
        class="input rule-dialog__value-input"
        :list="valueListFor(changeField(row))"
        placeholder="anything"
        :aria-label="`To in condition ${changeNumber(index)}`"
      />
      <button
        type="button"
        class="rule-dialog__remove"
        title="Remove condition"
        :aria-label="`Remove condition ${changeNumber(index)}: ${changeText(row)} changes`"
        @click="removeChange(row.id)"
      >
        <IconGlyph name="close" />
      </button>
    </div>

    <div class="rule-dialog__add-row">
      <button type="button" class="rule-dialog__add" data-testid="automation-add-condition" @click="addCondition">
        <IconGlyph name="plus" /> Condition
      </button>
      <button
        v-if="hasChangeTrigger"
        type="button"
        class="rule-dialog__add"
        data-testid="automation-add-change"
        @click="addChange"
      >
        <IconGlyph name="plus" /> “Changes from … to …”
      </button>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { AssigneeProfile } from '../../utils/assigneeOptions'
import { usesPersonPicker, valueListFor } from '../../utils/automationRuleFields'
import {
  changeFieldName,
  createChangeDraft,
  createConditionDraft,
  type AutomationChangeDraft,
  type AutomationConditionDraft,
  type AutomationEventKey,
  type AutomationRuleDraft,
} from '../../utils/automationRules'
import { fieldText } from '../../utils/automationText'
import AssigneePicker from '../AssigneePicker.vue'
import IconGlyph from '../IconGlyph.vue'

/** The "If" part of the rule dialog: conditions on the task and on what changed. */
defineProps<{
  people: string[]
  assigneeProfiles: AssigneeProfile[]
}>()

const draft = defineModel<AutomationRuleDraft>('draft', { required: true })

/** The change rows are numbered on after the condition rows. */
function changeNumber(index: number) {
  return draft.value.conditions.length + index + 1
}

function conditionText(row: AutomationConditionDraft) {
  const known = row.scope === 'field' && conditionFieldValue(row) !== 'other'
  return known ? fieldText(row.field) : row.customFieldKey || 'other field'
}

const CHANGE_TRIGGERS = new Set<AutomationEventKey>([
  'updated',
  'assigned',
  'sprint_changed',
  'release_changed',
  'start',
])
const hasChangeTrigger = computed(() =>
  draft.value.eventActions.some((entry) => entry.enabled && CHANGE_TRIGGERS.has(entry.event)),
)

type FieldKind = 'enum' | 'person' | 'tags' | 'text' | 'date' | 'moment' | 'release' | 'custom'

const conditionFields: Array<{ value: string; label: string }> = [
  { value: 'status', label: 'Status' },
  { value: 'priority', label: 'Priority' },
  { value: 'type', label: 'Type' },
  { value: 'assignee', label: 'Assignee' },
  { value: 'reporter', label: 'Reporter' },
  { value: 'tags', label: 'Tags' },
  { value: 'title', label: 'Title' },
  { value: 'description', label: 'Description' },
  { value: 'due_date', label: 'Due date' },
  { value: 'effort', label: 'Effort' },
  { value: 'created', label: 'Created' },
  { value: 'modified', label: 'Last changed' },
  { value: 'status_changed', label: 'Time in current status' },
  { value: 'release', label: 'Release' },
  { value: 'custom_field', label: 'Custom field…' },
  { value: 'other', label: 'Other field…' },
]
const KNOWN_FIELDS = new Set(conditionFields.map((option) => option.value))

function kindOf(field: string, scope: 'field' | 'custom_field' = 'field'): FieldKind {
  if (scope === 'custom_field') return 'custom'
  if (field === 'status' || field === 'priority' || field === 'type') return 'enum'
  if (field === 'assignee' || field === 'reporter') return 'person'
  if (field === 'tags' || field === 'labels') return 'tags'
  if (field === 'due_date') return 'date'
  if (field === 'created' || field === 'modified' || field === 'status_changed') return 'moment'
  if (field === 'release' || field === 'releases') return 'release'
  return 'text'
}

function conditionFieldValue(row: AutomationConditionDraft) {
  if (row.scope === 'custom_field') return 'custom_field'
  return KNOWN_FIELDS.has(row.field) ? row.field : 'other'
}

function setConditionField(row: AutomationConditionDraft, value: string) {
  if (value === 'custom_field') {
    row.scope = 'custom_field'
    row.field = 'custom_field'
  } else if (value === 'other') {
    row.scope = 'field'
    row.field = row.customFieldKey || ''
  } else {
    row.scope = 'field'
    row.field = value
    row.customFieldKey = ''
  }
  const allowed = operatorsFor(row).map((option) => option.value)
  if (!allowed.includes(operatorValue(row))) setOperator(row, allowed[0] ?? 'equals')
}

const OPERATORS: Record<FieldKind, Array<{ value: string; label: string }>> = {
  enum: [
    { value: 'equals', label: 'is' },
    { value: 'in', label: 'is one of' },
    { value: 'exists:false', label: 'is empty' },
  ],
  person: [
    { value: 'equals', label: 'is' },
    { value: 'in', label: 'is one of' },
    { value: 'exists:true', label: 'is set' },
    { value: 'exists:false', label: 'is empty' },
  ],
  tags: [
    { value: 'any', label: 'include any of' },
    { value: 'all', label: 'include all of' },
    { value: 'none', label: 'include none of' },
    { value: 'exists:false', label: 'are empty' },
  ],
  text: [
    { value: 'contains', label: 'contains' },
    { value: 'equals', label: 'is' },
    { value: 'starts_with', label: 'starts with' },
    { value: 'matches', label: 'matches pattern' },
    { value: 'exists:true', label: 'is set' },
    { value: 'exists:false', label: 'is empty' },
  ],
  date: [
    { value: 'within', label: 'is within the next' },
    { value: 'before', label: 'is before' },
    { value: 'older_than', label: 'passed more than' },
    { value: 'exists:false', label: 'is not set' },
  ],
  moment: [
    { value: 'older_than', label: 'more than … ago' },
    { value: 'within', label: 'in the last' },
  ],
  release: [
    { value: 'equals', label: 'is in' },
    { value: 'in', label: 'is in one of' },
    { value: 'version', label: 'is in a version range' },
    { value: 'exists:true', label: 'is in a release' },
    { value: 'exists:false', label: 'is in no release' },
  ],
  custom: [
    { value: 'equals', label: 'is' },
    { value: 'contains', label: 'contains' },
    { value: 'in', label: 'is one of' },
    { value: 'version', label: 'has a version in' },
    { value: 'exists:true', label: 'is set' },
    { value: 'exists:false', label: 'is empty' },
  ],
}

function operatorsFor(row: AutomationConditionDraft) {
  const options = OPERATORS[kindOf(row.field, row.scope)]
  const current = operatorValue(row)
  // Keep an operator written by hand visible even if the menu would not offer it.
  return options.some((option) => option.value === current) ? options : [...options, { value: current, label: current }]
}

function operatorValue(row: AutomationConditionDraft) {
  return row.operator === 'exists' ? `exists:${row.value === 'false' ? 'false' : 'true'}` : row.operator
}

function setOperator(row: AutomationConditionDraft, value: string) {
  if (value.startsWith('exists:')) {
    row.operator = 'exists'
    row.value = value.slice('exists:'.length)
    return
  }
  if (row.operator === 'exists') row.value = ''
  row.operator = value as AutomationConditionDraft['operator']
}

function valuePlaceholder(row: AutomationConditionDraft) {
  const kind = kindOf(row.field, row.scope)
  if (kind === 'moment') return 'e.g. 30d, 12h, 2w'
  if (kind === 'date') return row.operator === 'before' ? 'today, or 2026-12-01' : 'e.g. 7d'
  if (row.operator === 'in' || kind === 'tags') return 'comma separated'
  if (row.operator === 'matches') return 'regular expression'
  if (row.operator === 'version') return 'e.g. >=0.13 <0.14, or ^1.2'
  if (kind === 'release') return '@next, @planned, @released, 0.15, #2 or >=0.15'
  return 'value'
}

const CONDITION_SPECIALS = [
  { value: '@agent', description: 'any agent profile' },
  { value: '@user', description: 'any person (not an agent)' },
  { value: '@any', description: 'anyone' },
]

function addCondition() {
  const row = createConditionDraft()
  row.field = 'status'
  row.operator = 'equals'
  draft.value.conditions.push(row)
}

function removeCondition(id: string) {
  draft.value.conditions = draft.value.conditions.filter((row) => row.id !== id)
}

const changeFields = [
  { value: 'status', label: 'Status' },
  { value: 'priority', label: 'Priority' },
  { value: 'type', label: 'Type' },
  { value: 'assignee', label: 'Assignee' },
  { value: 'reporter', label: 'Reporter' },
  { value: 'tags', label: 'Tags' },
  { value: 'title', label: 'Title' },
  { value: 'description', label: 'Description' },
  { value: 'due_date', label: 'Due date' },
  { value: 'effort', label: 'Effort' },
  { value: 'custom_field', label: 'Custom field…' },
]

/** The menu entry of a change row; the row itself keeps the name the rule uses, such as `labels`. */
function changeField(row: AutomationChangeDraft) {
  return row.scope === 'custom_field' ? 'custom_field' : (changeFieldName(row.field) ?? row.field)
}

function changeText(row: AutomationChangeDraft) {
  return row.scope === 'custom_field' ? row.customFieldKey || 'custom field' : fieldText(changeField(row))
}

function setChangeField(row: AutomationChangeDraft, value: string) {
  row.scope = value === 'custom_field' ? 'custom_field' : 'field'
  row.field = value
  row.customFieldKey = ''
}

function addChange() {
  const row = createChangeDraft()
  row.field = 'status'
  draft.value.changeConditions.push(row)
}

function removeChange(id: string) {
  draft.value.changeConditions = draft.value.changeConditions.filter((row) => row.id !== id)
}
</script>

<style scoped src="./rule-section.css"></style>
<style scoped src="./rule-row.css"></style>

<style scoped>
.rule-dialog__add {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  border: 1px dashed var(--color-border);
  border-radius: var(--radius-md);
  background: transparent;
  color: var(--color-muted);
  padding: 4px 10px;
  cursor: pointer;
  font-size: var(--text-sm, 0.875rem);
}

.rule-dialog__add:hover {
  color: var(--color-fg);
  border-color: var(--color-accent);
}

/* A named custom field takes room: narrower values keep the remove button on the row. */
@media (min-width: 641px) {
  .rule-dialog__key-input ~ .rule-dialog__value-input {
    min-width: 7rem;
  }
}
</style>
