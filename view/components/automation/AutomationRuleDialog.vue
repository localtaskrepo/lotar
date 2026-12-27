<template>
  <UiModal :open="open" size="xl" :aria-label="title" :aria-labelledby="titleId" @close="emit('close')">
    <form class="rule-dialog" data-testid="automation-rule-dialog" @submit.prevent="save">
      <header class="rule-dialog__header">
        <h2 :id="titleId">{{ title }}</h2>
        <UiButton
          variant="ghost"
          icon-only
          type="button"
          aria-label="Close dialog"
          title="Close"
          @click="emit('close')"
        >
          <IconGlyph name="close" />
        </UiButton>
      </header>

      <div class="rule-dialog__body">
        <section v-if="isNew" class="rule-dialog__recipes" aria-label="Start from an example">
          <span class="rule-dialog__label">Start from</span>
          <div class="rule-dialog__chips">
            <button
              v-for="recipe in recipes"
              :key="recipe.id"
              type="button"
              class="rule-dialog__chip"
              :class="{ 'is-active': recipeId === recipe.id }"
              :title="recipe.description"
              :data-testid="`automation-recipe-${recipe.id}`"
              @click="applyRecipe(recipe)"
            >
              {{ recipe.label }}
            </button>
          </div>
        </section>

        <div class="rule-dialog__name-row">
          <label class="rule-dialog__field rule-dialog__name">
            <span class="rule-dialog__label">Name</span>
            <input
              v-model="draft.name"
              class="input"
              placeholder="e.g. Hand back after review"
              data-testid="automation-rule-name"
            />
          </label>
          <label class="rule-dialog__switch">
            <input v-model="draft.enabled" type="checkbox" data-testid="automation-rule-enabled" />
            <span>{{ draft.enabled ? 'On' : 'Off' }}</span>
          </label>
        </div>

        <!-- WHEN -->
        <section class="rule-dialog__section" aria-labelledby="rule-when">
          <h3 id="rule-when" class="rule-dialog__section-title"><span class="rule-dialog__keyword">When</span></h3>
          <div class="rule-dialog__chips" role="group" aria-label="Triggers">
            <button
              v-for="option in triggerOptions"
              :key="option.event"
              type="button"
              class="rule-dialog__chip"
              :class="{ 'is-active': isTriggerOn(option.event) }"
              :aria-pressed="isTriggerOn(option.event)"
              :title="option.help"
              :data-testid="`automation-trigger-${option.event}`"
              @click="toggleTrigger(option.event)"
            >
              {{ option.label }}
            </button>
          </div>
          <p v-if="isTriggerOn('manual')" class="rule-dialog__hint">
            Manual rules never run by themselves. Start them with <strong>Run now</strong> in the rule list, or from
            cron with <code>lotar automation run "{{ draft.name || 'Rule name' }}"</code>. Conditions are checked
            against every task as it is at that moment.
          </p>
          <p v-if="!activeEvents.length" class="rule-dialog__hint">Pick at least one trigger.</p>
        </section>

        <!-- IF -->
        <AutomationRuleConditions v-model:draft="draft" :people="people" :assignee-profiles="assigneeProfiles" />

        <!-- THEN -->
        <AutomationRuleActions
          v-model:draft="draft"
          :people="people"
          :assignee-profiles="assigneeProfiles"
          :custom-fields="customFields"
          :preview-task="previewTask"
        />

        <!-- TRY -->
        <AutomationRuleTry :state="tryState" :events="tryEvents" />

        <details class="rule-dialog__more">
          <summary>More options and YAML</summary>
          <label class="rule-dialog__field">
            <span class="rule-dialog__label">Cooldown</span>
            <input v-model="draft.cooldown" class="input" placeholder="e.g. 5m" aria-label="Cooldown" />
            <span class="rule-dialog__hint">Skip the same task if this rule ran on it this recently.</span>
          </label>
          <pre class="rule-dialog__yaml" data-testid="automation-rule-yaml">{{ previewYaml }}</pre>
        </details>
      </div>

      <footer class="rule-dialog__footer">
        <p class="rule-dialog__sentence" data-testid="automation-rule-sentence">{{ sentence }}</p>
        <UiButton type="button" @click="emit('close')">Cancel</UiButton>
        <UiButton variant="primary" type="submit" :disabled="!canSave" data-testid="automation-rule-save">
          {{ isNew ? 'Add rule' : 'Update rule' }}
        </UiButton>
      </footer>

      <datalist id="automation-status-values">
        <option v-for="value in statuses" :key="value" :value="value" />
      </datalist>
      <datalist id="automation-priority-values">
        <option v-for="value in priorities" :key="value" :value="value" />
      </datalist>
      <datalist id="automation-type-values">
        <option v-for="value in types" :key="value" :value="value" />
      </datalist>
      <datalist id="automation-tag-values">
        <option v-for="value in tags" :key="value" :value="value" />
      </datalist>
      <datalist id="automation-custom-fields">
        <option v-for="value in customFields" :key="value" :value="value" />
      </datalist>
      <datalist id="automation-agent-efforts">
        <option v-for="value in agentEfforts" :key="value" :value="value" />
      </datalist>
      <datalist id="automation-preview-tasks">
        <option v-for="task in previewSuggestions" :key="task.id" :value="task.id">{{ task.title }}</option>
      </datalist>
    </form>
  </UiModal>
</template>

<script setup lang="ts">
import { computed, ref, useId, watch } from 'vue'
import { stringify as stringifyYaml } from 'yaml'
import {
  automationEventOptions,
  buildAutomationRuleFromDraft,
  createEmptyRuleDraft,
  getEditableRuleState,
  type AutomationEventKey,
  type AutomationRecord,
  type AutomationRuleDraft,
} from '../../utils/automationRules'
import { describeAutomationRule, triggerText } from '../../utils/automationText'
import { actionHasContent } from '../../utils/automationRuleFields'
import { features, loadAssigneeProfiles, type AutomationRecipe } from '../../features/registry'
import type { AssigneeProfile } from '../../utils/assigneeOptions'
import { useAutomationRuleTry } from '../../composables/useAutomationRuleTry'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'
import UiModal from '../UiModal.vue'
import AutomationRuleActions from './AutomationRuleActions.vue'
import AutomationRuleConditions from './AutomationRuleConditions.vue'
import AutomationRuleTry from './AutomationRuleTry.vue'

/**
 * Create or edit one automation rule on a single screen (DEV-241): When
 * (triggers) / If (conditions) / Then (actions per trigger), with value
 * pickers from the project config, placeholder help, starter recipes and a
 * dry run on a real task.
 */
const props = withDefaults(
  defineProps<{
    open: boolean
    /** The rule to edit, as in automation.yml; `null` creates a new one. */
    rule: AutomationRecord | null
    statuses?: string[]
    priorities?: string[]
    types?: string[]
    tags?: string[]
    people?: string[]
    customFields?: string[]
    project?: string
  }>(),
  {
    statuses: () => [],
    priorities: () => [],
    types: () => [],
    tags: () => [],
    people: () => [],
    customFields: () => [],
    project: '',
  },
)

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'save', rule: AutomationRecord): void
}>()

const draft = ref<AutomationRuleDraft>(blankDraft())
const recipeId = ref('')

const titleId = `automation-rule-title-${useId()}`
const isNew = computed(() => props.rule === null)
const title = computed(() => (isNew.value ? 'New automation rule' : 'Edit automation rule'))

// Triggers, in the order people think about them; the legacy catch-all
// `start` only shows when a rule already uses it.
const TRIGGER_HELP: Partial<Record<AutomationEventKey, string>> = {
  manual: 'Only when started: Run now, `lotar automation run`, or cron',
  unblocked: "When the task's last open prerequisite (depends on) is done",
}
const triggerOptions = computed(() =>
  automationEventOptions
    .filter((option) => option.value !== 'start' || isTriggerOn('start'))
    .map((option) => ({
      event: option.value,
      label: option.value === 'manual' ? 'Manually / cron' : option.label,
      help: TRIGGER_HELP[option.value] ?? `When ${triggerText(option.value)}`,
    })),
)

function blankDraft(): AutomationRuleDraft {
  const next = createEmptyRuleDraft()
  next.conditions = []
  return next
}

function eventLabel(event: AutomationEventKey) {
  return triggerOptions.value.find((option) => option.event === event)?.label ?? event
}

const activeActions = computed(() => draft.value.eventActions.filter((entry) => entry.enabled))
const activeEvents = computed(() => activeActions.value.map((entry) => entry.event))
const tryEvents = computed(() => activeEvents.value.map((event) => ({ event, label: eventLabel(event) })))

function isTriggerOn(event: AutomationEventKey) {
  return Boolean(draft.value.eventActions.find((entry) => entry.event === event)?.enabled)
}

function toggleTrigger(event: AutomationEventKey) {
  const action = draft.value.eventActions.find((entry) => entry.event === event)
  if (!action) return
  action.enabled = !action.enabled
  if (action.enabled && !tryEvent.value) tryEvent.value = event
  if (!action.enabled && tryEvent.value === event) tryEvent.value = activeEvents.value[0] ?? ''
}

/** What registered features add to rules. */
const automation = computed(() => features.value.map((feature) => feature.automation))
const agentEfforts = computed(() => automation.value.flatMap((entry) => entry.efforts))

// ── result ──────────────────────────────────────────────────────────────────

const builtRule = computed(() => buildAutomationRuleFromDraft(draft.value))
const previewYaml = computed(() => stringifyYaml({ automation: { rules: [builtRule.value] } }))
const canSave = computed(() => activeActions.value.length > 0 && activeActions.value.every(actionHasContent))

const sentence = computed(() => {
  if (!activeActions.value.length) return 'Pick a trigger and add an action.'
  const described = describeAutomationRule(builtRule.value)
  const conditions = described.conditions.items.length
    ? `, if ${described.conditions.items.join(described.conditions.join === 'any' ? ' or ' : ' and ')}`
    : ''
  const lines = described.triggers.map(
    (trigger) => `When ${trigger.when}${conditions}: ${trigger.steps.join(', ') || 'nothing yet'}.`,
  )
  return `${draft.value.enabled ? '' : '(Off) '}${lines.join(' ')}`
})

function save() {
  if (!canSave.value) return
  emit('save', builtRule.value)
}

const tryState = useAutomationRuleTry({ project: () => props.project, rule: () => builtRule.value })
const { previewSuggestions, previewTask, tryEvent, resetTry } = tryState

// ── recipes ─────────────────────────────────────────────────────────────────

function pickStatus(...needles: string[]): string {
  for (const needle of needles) {
    const found = props.statuses.find((status) =>
      status
        .toLowerCase()
        .replace(/[^a-z]/g, '')
        .includes(needle),
    )
    if (found) return found
  }
  return needles[0] ?? ''
}

const recipes = computed<AutomationRecipe[]>(() => [
  {
    id: 'blank',
    label: 'Blank',
    description: 'Start empty',
    rule: () => ({ on: {} }),
  },
  ...automation.value.flatMap((entry) => entry.recipes(pickStatus)),
  {
    id: 'archive-done',
    label: 'Archive done work after 30 days',
    description: 'A manual rule for cron: archive tasks that have been done for a month',
    rule: () => ({
      name: 'Archive finished work',
      when: { all: [{ status: pickStatus('done') }, { status_changed: { older_than: '30d' } }] },
      on: { manual: { archive: true } },
    }),
  },
  {
    id: 'tag-urgent',
    label: 'Tag urgent new tasks',
    description: 'When a task is created with the highest priority, tag it',
    rule: () => ({
      name: 'Tag urgent work',
      when: { priority: props.priorities[props.priorities.length - 1] ?? 'High' },
      on: { created: { add: { tags: ['urgent'] } } },
    }),
  },
  {
    id: 'review-comment',
    label: 'Ask for review',
    description: 'Comment when a task moves into review',
    rule: () => ({
      name: 'Ask for review',
      when: { changes: { status: { to: pickStatus('review') } } },
      on: { updated: { comment: '@${{ticket.reporter}} ${{ticket.id}} is ready for review.' } },
    }),
  },
])

function applyRecipe(recipe: AutomationRecipe) {
  recipeId.value = recipe.id
  load(recipe.rule())
}

// ── loading ─────────────────────────────────────────────────────────────────

function load(rule: AutomationRecord | null) {
  const next = rule ? getEditableRuleState(rule).draft : blankDraft()
  next.conditions = next.conditions.filter((row) => row.field.trim() || row.customFieldKey.trim() || row.value.trim())
  draft.value = next
  resetTry(next.eventActions.find((entry) => entry.enabled)?.event ?? '')
}

const assigneeProfiles = ref<AssigneeProfile[]>([])

watch(
  () => [props.open, props.rule] as const,
  ([isOpen]) => {
    if (!isOpen) return
    recipeId.value = ''
    void loadAssigneeProfiles(props.project || undefined).then((loaded) => (assigneeProfiles.value = loaded))
    load(props.rule)
  },
  { immediate: true },
)
</script>

<style scoped src="./rule-section.css"></style>

<style scoped>
.rule-dialog {
  display: flex;
  flex-direction: column;
  max-height: min(90vh, 900px);
}

.rule-dialog__header {
  display: flex;
  justify-content: space-between;
  align-items: center;
  padding: var(--space-4, 1rem) var(--space-5, 1.5rem) var(--space-2, 0.5rem);
}

.rule-dialog__header h2 {
  margin: 0;
  font-size: var(--text-lg, 1.25rem);
}

.rule-dialog__body {
  overflow-y: auto;
  padding: 0 var(--space-5, 1.5rem) var(--space-4, 1rem);
  display: flex;
  flex-direction: column;
  gap: var(--space-4, 1rem);
}

.rule-dialog__recipes {
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  flex-wrap: wrap;
}

.rule-dialog__label {
  font-size: var(--text-xs, 0.75rem);
  font-weight: 600;
  color: var(--color-muted);
}

.rule-dialog__name-row {
  display: flex;
  gap: var(--space-3, 0.75rem);
  align-items: flex-end;
}

.rule-dialog__field {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.rule-dialog__name {
  flex: 1;
}

.rule-dialog__switch {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding-bottom: 8px;
  font-weight: 500;
}

.rule-dialog__chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.rule-dialog__chip {
  border: 1px solid var(--color-border);
  border-radius: var(--radius-pill, 999px);
  background: var(--color-surface);
  color: var(--color-fg);
  padding: 4px 12px;
  font-size: var(--text-sm, 0.875rem);
  cursor: pointer;
}

.rule-dialog__chip.is-active {
  border-color: var(--color-accent);
  background: color-mix(in oklab, var(--color-accent) 16%, var(--color-surface));
  font-weight: 600;
}

.rule-dialog__hint code {
  font-size: 11px;
}

.rule-dialog__more summary {
  cursor: pointer;
  color: var(--color-muted);
  font-size: var(--text-sm, 0.875rem);
}

.rule-dialog__more[open] {
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}

.rule-dialog__yaml {
  margin: 0;
  padding: var(--space-2, 0.5rem);
  border-radius: var(--radius-md);
  background: var(--color-surface);
  font-size: 12px;
  overflow-x: auto;
}

.rule-dialog__footer {
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  padding: var(--space-3, 0.75rem) var(--space-5, 1.5rem);
  border-top: 1px solid var(--color-border);
}

.rule-dialog__sentence {
  flex: 1;
  margin: 0;
  font-size: var(--text-sm, 0.875rem);
  color: var(--color-muted);
}

@media (max-width: 640px) {
  .rule-dialog__footer {
    flex-wrap: wrap;
    justify-content: flex-end;
  }

  /* A long summary scrolls; the half line shows there is more. */
  .rule-dialog__sentence {
    flex-basis: 100%;
    max-height: 4.5lh;
    overflow-y: auto;
  }
}
</style>
