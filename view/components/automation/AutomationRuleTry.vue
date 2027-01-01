<template>
  <section class="rule-dialog__section rule-dialog__try" aria-labelledby="rule-try">
    <h3 id="rule-try" class="rule-dialog__section-title"><span class="rule-dialog__keyword">Try it</span></h3>
    <div class="rule-dialog__inline">
      <input
        v-model="previewQuery"
        class="input rule-dialog__value-input"
        list="automation-preview-tasks"
        placeholder="Task ID, e.g. DEV-12"
        aria-label="Task to try the rule on"
        data-testid="automation-try-task"
        @input="searchPreviewTasks"
        @change="loadPreviewTask"
      />
      <select
        v-model="tryEvent"
        class="input rule-dialog__inline-select"
        aria-label="Event to try"
        :disabled="!events.length"
      >
        <option v-for="option in events" :key="option.event" :value="option.event">{{ option.label }}</option>
      </select>
      <UiButton
        type="button"
        :disabled="!previewQuery.trim() || !tryEvent || trying"
        data-testid="automation-try"
        @click="tryRule"
      >
        {{ trying ? 'Trying…' : 'Try on this task' }}
      </UiButton>
    </div>
    <p class="rule-dialog__hint">
      Shows what the rule would do to the task as it is now, without changing anything. Placeholder previews use this
      task too.
    </p>
    <div v-if="tryError" class="rule-dialog__error" role="alert">{{ tryError }}</div>
    <div v-else-if="tryResult" class="rule-dialog__try-result" data-testid="automation-try-result">
      <template v-if="!tryResult.matched">
        <p><strong>No match:</strong> the conditions are not true for this task.</p>
        <ul v-if="tryResult.warnings?.length" class="rule-dialog__warnings">
          <li v-for="(warning, index) in tryResult.warnings" :key="index">{{ warning }}</li>
        </ul>
      </template>
      <template v-else>
        <p><strong>It would:</strong></p>
        <ul>
          <li v-for="(item, index) in tryResult.actions" :key="index">{{ item.description }}</li>
        </ul>
        <p v-if="tryResult.task_after" class="muted">
          Afterwards: {{ tryResult.task_after.status }}
          <template v-if="tryResult.task_after.assignee"> · {{ tryResult.task_after.assignee }}</template>
          <template v-if="tryResult.task_after.tags?.length"> · {{ tryResult.task_after.tags.join(', ') }}</template>
        </p>
        <ul v-if="tryResult.warnings?.length" class="rule-dialog__warnings">
          <li v-for="(warning, index) in tryResult.warnings" :key="index">{{ warning }}</li>
        </ul>
      </template>
    </div>
  </section>
</template>

<script setup lang="ts">
import type { AutomationRuleTryState } from '../../composables/useAutomationRuleTry'
import type { AutomationEventKey } from '../../utils/automationRules'
import UiButton from '../UiButton.vue'

/** The "Try it" part of the rule dialog: a dry run of the rule on a real task. */
const props = defineProps<{
  state: AutomationRuleTryState
  /** The rule's triggers. */
  events: Array<{ event: AutomationEventKey; label: string }>
}>()

const { previewQuery, tryEvent, trying, tryError, tryResult, searchPreviewTasks, loadPreviewTask, tryRule } =
  props.state
</script>

<style scoped src="./rule-section.css"></style>
<style scoped src="./rule-row.css"></style>

<style scoped>
.rule-dialog__try-result {
  padding: var(--space-2, 0.5rem) var(--space-3, 0.75rem);
  border-radius: var(--radius-md);
  background: var(--color-surface);
  font-size: var(--text-sm, 0.875rem);
  overflow-wrap: anywhere;
}

.rule-dialog__try-result p,
.rule-dialog__try-result ul {
  margin: 4px 0;
}

.rule-dialog__warnings {
  color: var(--color-warning, var(--color-muted));
}

.rule-dialog__error {
  color: var(--color-danger-strong);
  font-size: var(--text-sm, 0.875rem);
  overflow-wrap: anywhere;
}
</style>
