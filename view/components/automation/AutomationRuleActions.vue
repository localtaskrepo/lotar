<template>
  <section class="rule-dialog__section" aria-labelledby="rule-then">
    <h3 id="rule-then" class="rule-dialog__section-title"><span class="rule-dialog__keyword">Then</span></h3>
    <p v-if="!activeEvents.length" class="rule-dialog__hint">Pick a trigger first.</p>

    <div
      v-for="action in activeActions"
      :key="action.event"
      class="rule-dialog__event-block"
      :data-testid="`automation-actions-${action.event}`"
    >
      <p v-if="activeActions.length > 1" class="rule-dialog__event-title">When {{ triggerText(action.event) }}:</p>

      <!-- set fields -->
      <div v-for="row in action.setFields" :key="row.id" class="rule-dialog__row" data-testid="automation-action">
        <span class="rule-dialog__word">Set</span>
        <select
          class="input rule-dialog__field-select"
          :value="row.scope === 'custom_field' ? 'custom_field' : row.field"
          :aria-label="`Field to set in ${rowName(row.id)}`"
          @change="setSetField(row, ($event.target as HTMLSelectElement).value)"
        >
          <option v-for="option in setFields" :key="option.value" :value="option.value">
            {{ option.label }}
          </option>
        </select>
        <input
          v-if="row.scope === 'custom_field'"
          v-model="row.customFieldKey"
          class="input rule-dialog__key-input"
          placeholder="Field name"
          list="automation-custom-fields"
          :aria-label="`Custom field name in ${rowName(row.id)}`"
        />
        <span class="rule-dialog__word">to</span>
        <AutomationTemplateField
          v-if="isTextField(row)"
          v-model="row.value"
          :label="`Value for ${setFieldText(row)} in ${rowName(row.id)}`"
          :placeholder="row.clears ? CLEARS_PLACEHOLDER : undefined"
          :variables="variables"
          :multiline="row.field === 'description'"
          :preview-task="previewTask"
          :testid="`automation-set-${row.field}`"
        />
        <AssigneePicker
          v-else-if="usesPersonPicker(row.field)"
          v-model="row.value"
          class="rule-dialog__value-input"
          :placeholder="row.clears ? CLEARS_PLACEHOLDER : 'Choose a person or agent'"
          :aria-label="`Value for ${setFieldText(row)} in ${rowName(row.id)}`"
          :people="people"
          :profiles="assigneeProfiles"
          :specials="SET_SPECIALS"
          :custom-verb="row.field === 'reporter' ? 'Set reporter to' : 'Assign to'"
          :data-testid="`automation-set-${row.field}`"
        />
        <input
          v-else
          v-model="row.value"
          class="input rule-dialog__value-input"
          :list="valueListFor(row.field)"
          :placeholder="row.clears ? CLEARS_PLACEHOLDER : setPlaceholder(row.field)"
          :aria-label="`Value for ${setFieldText(row)} in ${rowName(row.id)}`"
          :data-testid="`automation-set-${row.field}`"
        />
        <button
          type="button"
          class="rule-dialog__remove"
          title="Remove action"
          :aria-label="`Remove ${rowName(row.id)}: set ${setFieldText(row)}`"
          @click="removeSet(action, row.id)"
        >
          <IconGlyph name="close" />
        </button>
      </div>

      <!-- add / remove lists -->
      <template v-for="kind in ['add', 'remove'] as const" :key="kind">
        <div
          v-for="row in kind === 'add' ? action.addFields : action.removeFields"
          :key="row.id"
          class="rule-dialog__row"
          data-testid="automation-action"
        >
          <span class="rule-dialog__word">{{ kind === 'add' ? 'Add' : 'Remove' }}</span>
          <select
            v-model="row.field"
            class="input rule-dialog__field-select"
            :aria-label="`What to ${kind} in ${rowName(row.id)}`"
          >
            <option v-for="option in listFields" :key="option.value" :value="option.value">
              {{ option.label }}
            </option>
          </select>
          <input
            v-model="row.value"
            class="input rule-dialog__value-input"
            :list="row.field === 'tags' || row.field === 'labels' ? 'automation-tag-values' : undefined"
            :placeholder="listPlaceholder(row.field)"
            :aria-label="`Values to ${kind} in ${rowName(row.id)}`"
            :data-testid="`automation-${kind}-${row.field}`"
          />
          <button
            type="button"
            class="rule-dialog__remove"
            title="Remove action"
            :aria-label="`Remove ${rowName(row.id)}: ${kind} ${fieldText(row.field)}`"
            @click="removeList(action, kind, row.id)"
          >
            <IconGlyph name="close" />
          </button>
        </div>
      </template>

      <!-- comment -->
      <div
        v-if="shows(action, 'comment')"
        class="rule-dialog__row rule-dialog__row--top"
        data-testid="automation-action"
      >
        <span class="rule-dialog__word">Comment</span>
        <AutomationTemplateField
          v-model="action.comment"
          :label="`Comment in ${extraName(action, 'comment')}`"
          :variables="variables"
          multiline
          placeholder="e.g. Ready for review: ${{ticket.title}}"
          :preview-task="previewTask"
          testid="automation-comment"
        />
        <button
          type="button"
          class="rule-dialog__remove"
          title="Remove action"
          :aria-label="`Remove ${extraName(action, 'comment')}: comment`"
          @click="clearExtra(action, 'comment')"
        >
          <IconGlyph name="close" />
        </button>
      </div>

      <!-- run -->
      <div v-if="shows(action, 'run')" class="rule-dialog__row rule-dialog__row--top" data-testid="automation-action">
        <span class="rule-dialog__word">Run</span>
        <div class="rule-dialog__stack">
          <AutomationTemplateField
            v-if="action.runMode !== 'command'"
            v-model="action.runShell"
            :label="`Shell command in ${extraName(action, 'run')}`"
            :variables="variables"
            placeholder="e.g. ./scripts/notify.sh ${{ticket.id}}"
            :preview-task="previewTask"
            testid="automation-run-shell"
          />
          <template v-else>
            <input
              v-model="action.runCommand"
              class="input"
              placeholder="Program, e.g. lotar"
              :aria-label="`Program in ${extraName(action, 'run')}`"
            />
            <input
              v-model="action.runArgs"
              class="input"
              placeholder="Arguments, comma separated"
              :aria-label="`Arguments in ${extraName(action, 'run')}`"
            />
            <input
              v-model="action.runCwd"
              class="input"
              placeholder="Working folder (optional)"
              :aria-label="`Working folder in ${extraName(action, 'run')}`"
            />
          </template>
          <div class="rule-dialog__inline">
            <label class="rule-dialog__check">
              <input
                type="checkbox"
                :checked="action.runMode === 'command'"
                :aria-label="`Program and arguments instead of a shell line in ${extraName(action, 'run')}`"
                @change="action.runMode = ($event.target as HTMLInputElement).checked ? 'command' : 'shell'"
              />
              Program and arguments instead of a shell line
            </label>
            <label class="rule-dialog__check">
              <input
                v-model="action.runWait"
                type="checkbox"
                :aria-label="`Wait for it in ${extraName(action, 'run')}`"
              />
              Wait for it
            </label>
            <label class="rule-dialog__check">
              <input
                v-model="action.runIgnoreFailure"
                type="checkbox"
                :aria-label="`Ignore failures in ${extraName(action, 'run')}`"
              />
              Ignore failures
            </label>
          </div>
          <p class="rule-dialog__hint">
            Runs on the machine where LoTaR handles the event. Placeholders are shell-escaped.
          </p>
        </div>
        <button
          type="button"
          class="rule-dialog__remove"
          title="Remove action"
          :aria-label="`Remove ${extraName(action, 'run')}: run`"
          @click="clearExtra(action, 'run')"
        >
          <IconGlyph name="close" />
        </button>
      </div>

      <!-- agent -->
      <div v-if="shows(action, 'agent')" class="rule-dialog__row rule-dialog__row--top" data-testid="automation-action">
        <span class="rule-dialog__word">Agent</span>
        <div class="rule-dialog__stack">
          <div class="rule-dialog__inline">
            <input
              v-model="action.agentModel"
              class="input"
              placeholder="Model (profile default)"
              :aria-label="`Agent model in ${extraName(action, 'agent')}`"
            />
            <input
              v-model="action.agentEffort"
              class="input"
              list="automation-agent-efforts"
              placeholder="Effort (profile default)"
              :aria-label="`Agent effort in ${extraName(action, 'agent')}`"
            />
          </div>
          <AutomationTemplateField
            v-model="action.agentPrompt"
            :label="`Agent prompt in ${extraName(action, 'agent')}`"
            :variables="variables"
            multiline
            placeholder="Prompt (default: work on the ticket)"
            :preview-task="previewTask"
            testid="automation-agent-prompt"
          />
          <p class="rule-dialog__hint">
            Applies when this action assigns the task to an agent profile (set Assignee to an agent above).
          </p>
        </div>
        <button
          type="button"
          class="rule-dialog__remove"
          title="Remove action"
          :aria-label="`Remove ${extraName(action, 'agent')}: agent`"
          @click="clearExtra(action, 'agent')"
        >
          <IconGlyph name="close" />
        </button>
      </div>

      <!-- archive -->
      <div v-if="shows(action, 'archive')" class="rule-dialog__row" data-testid="automation-action">
        <select
          v-model="action.archive"
          class="input rule-dialog__field-select"
          :aria-label="`Archive in ${extraName(action, 'archive')}`"
        >
          <option value="archive">Archive the task</option>
          <option value="unarchive">Bring it back from the archive</option>
        </select>
        <span class="muted rule-dialog__hint">Runs after the other actions; archived tasks are read-only.</span>
        <button
          type="button"
          class="rule-dialog__remove"
          title="Remove action"
          :aria-label="`Remove ${extraName(action, 'archive')}: archive`"
          @click="clearExtra(action, 'archive')"
        >
          <IconGlyph name="close" />
        </button>
      </div>

      <div class="rule-dialog__add-row">
        <select
          class="input rule-dialog__add-select"
          :aria-label="`Add an action when ${triggerText(action.event)}`"
          :data-testid="`automation-add-action-${action.event}`"
          value=""
          @change="onAddActionSelect(action, $event)"
        >
          <option value="" disabled>+ Add an action…</option>
          <option
            v-for="option in actionMenu(action)"
            :key="option.value"
            :value="option.value"
            :disabled="option.disabled"
          >
            {{ option.label }}
          </option>
        </select>
        <span v-if="!actionHasContent(action)" class="rule-dialog__hint">Add at least one action.</span>
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { TaskDTO } from '../../api/types'
import { features } from '../../features/registry'
import type { AssigneeProfile } from '../../utils/assigneeOptions'
import { actionHasContent, usesPersonPicker, valueListFor } from '../../utils/automationRuleFields'
import {
  createListFieldDraft,
  createSetFieldDraft,
  type AutomationEventActionDraft,
  type AutomationRuleDraft,
  type AutomationSetFieldDraft,
} from '../../utils/automationRules'
import { fieldText, templateVariables, triggerText } from '../../utils/automationText'
import { required } from '../../utils/lookup'
import AssigneePicker from '../AssigneePicker.vue'
import IconGlyph from '../IconGlyph.vue'
import AutomationTemplateField from './AutomationTemplateField.vue'

/** The "Then" part of the rule dialog: the actions of each picked trigger. */
const props = defineProps<{
  people: string[]
  assigneeProfiles: AssigneeProfile[]
  customFields: string[]
  /** The task placeholder previews are filled from. */
  previewTask: TaskDTO | null
}>()

const draft = defineModel<AutomationRuleDraft>('draft', { required: true })

const activeActions = computed(() => draft.value.eventActions.filter((entry) => entry.enabled))
const activeEvents = computed(() => activeActions.value.map((entry) => entry.event))
const variables = computed(() => templateVariables(activeEvents.value, props.customFields))

const setFields = [
  { value: 'status', label: 'Status' },
  { value: 'priority', label: 'Priority' },
  { value: 'type', label: 'Type' },
  { value: 'assignee', label: 'Assignee' },
  { value: 'reporter', label: 'Reporter' },
  { value: 'due_date', label: 'Due date' },
  { value: 'effort', label: 'Effort' },
  { value: 'title', label: 'Title' },
  { value: 'description', label: 'Description' },
  { value: 'tags', label: 'All tags (replace)' },
  { value: 'custom_field', label: 'Custom field…' },
]

const listFields = [
  { value: 'tags', label: 'tags' },
  { value: 'sprint', label: 'sprint' },
  { value: 'release', label: 'release' },
  { value: 'depends_on', label: '“depends on” link' },
  { value: 'blocks', label: '“blocks” link' },
  { value: 'related', label: '“related” link' },
] as const

const SET_SPECIALS = [
  { value: '@assignee', description: 'the current assignee' },
  { value: '@reporter', description: 'the reporter' },
  { value: '@assignee_or_reporter', description: 'assignee, else reporter' },
  { value: '@me', description: 'whoever triggered it' },
  { value: '@least_busy', description: 'the member with the least open work' },
  { value: '@round_robin', description: 'members in turn' },
  { value: '@random', description: 'a random member' },
]

/** Shown in the empty value of an action that clears its field. */
const CLEARS_PLACEHOLDER = 'Empty: clears the field'

function isTextField(row: AutomationSetFieldDraft) {
  return row.scope === 'custom_field' || row.field === 'title' || row.field === 'description'
}

function setPlaceholder(field: string) {
  if (field === 'due_date') return 'e.g. 2026-12-01, +3d, next friday'
  if (field === 'effort') return 'e.g. 3d, 5h, 2pt'
  if (field === 'tags') return 'comma separated'
  return 'value'
}

function listPlaceholder(field: string) {
  if (field === 'sprint') return '@active, or a sprint number'
  if (field === 'release') return '@next, a version, #id or label'
  if (field === 'tags' || field === 'labels') return 'comma separated'
  return 'task IDs, comma separated'
}

function setSetField(row: AutomationSetFieldDraft, value: string) {
  row.clears = false
  if (value === 'custom_field') {
    row.scope = 'custom_field'
    row.field = 'custom_field'
  } else {
    row.scope = 'field'
    row.field = value
    row.customFieldKey = ''
  }
}

const EXTRAS = ['comment', 'run', 'agent', 'archive'] as const
type Extra = (typeof EXTRAS)[number]

/** Which optional blocks show per trigger, from what a newly loaded rule already uses. */
const extras = ref<Record<string, Set<Extra>>>({})
watch(
  draft,
  (next) => {
    const nextExtras: Record<string, Set<Extra>> = {}
    for (const action of next.eventActions) {
      const set = new Set<Extra>()
      if (action.comment.trim()) set.add('comment')
      if (action.runMode !== 'none') set.add('run')
      if (action.agentModel || action.agentEffort || action.agentPrompt) set.add('agent')
      if (action.archive) set.add('archive')
      nextExtras[action.event] = set
    }
    extras.value = nextExtras
  },
  { immediate: true },
)

function extrasOf(action: AutomationEventActionDraft): Set<Extra> {
  const key = action.event
  if (!extras.value[key]) extras.value[key] = new Set()
  // Read it back from the ref: the stored set is the reactive one.
  return required(extras.value[key], `extras for ${key}`)
}

function shows(action: AutomationEventActionDraft, extra: Extra) {
  return extrasOf(action).has(extra)
}

/** The rows in the order they show, over all triggers: their controls are named by this position. */
const rowKeys = computed(() =>
  activeActions.value.flatMap((action) => [
    ...[...action.setFields, ...action.addFields, ...action.removeFields].map((row) => row.id),
    ...EXTRAS.filter((extra) => shows(action, extra)).map((extra) => extraKey(action, extra)),
  ]),
)

function extraKey(action: AutomationEventActionDraft, extra: Extra) {
  return `${action.event}:${extra}`
}

function rowName(key: string) {
  return `action ${rowKeys.value.indexOf(key) + 1}`
}

function extraName(action: AutomationEventActionDraft, extra: Extra) {
  return rowName(extraKey(action, extra))
}

function setFieldText(row: AutomationSetFieldDraft) {
  return row.scope === 'custom_field' ? row.customFieldKey || 'custom field' : fieldText(row.field)
}

function clearExtra(action: AutomationEventActionDraft, extra: Extra) {
  extrasOf(action).delete(extra)
  if (extra === 'comment') action.comment = ''
  if (extra === 'run') {
    action.runMode = 'none'
    action.runShell = ''
    action.runCommand = ''
    action.runArgs = ''
    action.runCwd = ''
  }
  if (extra === 'agent') {
    action.agentModel = ''
    action.agentEffort = ''
    action.agentPrompt = ''
  }
  if (extra === 'archive') action.archive = ''
}

/** What registered features add to rules. */
const automation = computed(() => features.value.map((feature) => feature.automation))

function actionMenu(action: AutomationEventActionDraft) {
  const has = (extra: Extra) => shows(action, extra)
  return [
    { value: 'set:status', label: 'Set the status', disabled: false },
    {
      value: 'set:assignee',
      label: ['Assign to someone', ...automation.value.map((entry) => entry.assignee)].join(' or '),
      disabled: false,
    },
    { value: 'set:priority', label: 'Set the priority', disabled: false },
    { value: 'set:other', label: 'Set another field', disabled: false },
    { value: 'add:tags', label: 'Add tags', disabled: false },
    { value: 'remove:tags', label: 'Remove tags', disabled: false },
    { value: 'add:sprint', label: 'Add to a sprint', disabled: false },
    { value: 'remove:sprint', label: 'Remove from a sprint', disabled: false },
    { value: 'add:release', label: 'Add to a release', disabled: false },
    { value: 'remove:release', label: 'Remove from a release', disabled: false },
    { value: 'add:depends_on', label: 'Link another task', disabled: false },
    { value: 'comment', label: 'Add a comment', disabled: has('comment') },
    { value: 'run', label: 'Run a command', disabled: has('run') },
    ...automation.value.map((entry) => ({
      value: 'agent',
      label: entry.agentSettingsLabel,
      disabled: has('agent'),
    })),
    { value: 'archive', label: 'Archive the task', disabled: has('archive') },
  ]
}

function addAction(action: AutomationEventActionDraft, choice: string) {
  if (!choice) return
  if (choice.startsWith('set:')) {
    const row = createSetFieldDraft()
    const field = choice.slice(4)
    row.field = field === 'other' ? 'due_date' : field
    action.setFields.push(row)
    return
  }
  if (choice.startsWith('add:') || choice.startsWith('remove:')) {
    const [kind, field] = choice.split(':') as ['add' | 'remove', string]
    const row = createListFieldDraft(field as Parameters<typeof createListFieldDraft>[0])
    ;(kind === 'add' ? action.addFields : action.removeFields).push(row)
    return
  }
  const extra = choice as Extra
  extrasOf(action).add(extra)
  if (extra === 'run' && action.runMode === 'none') action.runMode = 'shell'
  if (extra === 'archive' && !action.archive) action.archive = 'archive'
}

function onAddActionSelect(action: AutomationEventActionDraft, event: Event) {
  const select = event.target as HTMLSelectElement
  addAction(action, select.value)
  select.value = ''
}

function removeSet(action: AutomationEventActionDraft, id: string) {
  action.setFields = action.setFields.filter((row) => row.id !== id)
}

function removeList(action: AutomationEventActionDraft, kind: 'add' | 'remove', id: string) {
  if (kind === 'add') action.addFields = action.addFields.filter((row) => row.id !== id)
  else action.removeFields = action.removeFields.filter((row) => row.id !== id)
}
</script>

<style scoped src="./rule-section.css"></style>
<style scoped src="./rule-row.css"></style>

<style scoped>
.rule-dialog__row--top {
  align-items: flex-start;
}

.rule-dialog__add-select {
  width: auto;
  border-style: dashed;
  color: var(--color-muted);
}

.rule-dialog__event-block {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: var(--space-2, 0.5rem) 0;
}

.rule-dialog__event-title {
  margin: 0;
  font-weight: 600;
  font-size: var(--text-sm, 0.875rem);
}

.rule-dialog__stack {
  display: flex;
  flex-direction: column;
  gap: 6px;
  flex: 1;
  min-width: 0;
}

.rule-dialog__check {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: var(--text-sm, 0.875rem);
}
</style>
