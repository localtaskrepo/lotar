<template>
  <section class="col" style="gap: 16px">
    <PageHeader
      reload-label="Refresh automations"
      :reloading="loading"
      :reload-disabled="loading || savingRules"
      @reload="requestReload"
    >
      <template #title>Automations</template>
      <template #subtitle>Configure rules that trigger actions automatically.</template>
      <template #toolbar>
        <UiSelect
          :key="scopeSelectKey"
          :model-value="project"
          aria-label="Project scope"
          class="toolbar-select"
          @update:model-value="requestScope"
        >
          <option value="">Global rules</option>
          <option v-for="p in projects" :key="p.prefix" :value="p.prefix">
            {{ formatProjectLabel(p) }}
          </option>
        </UiSelect>
        <UiButton type="button" :disabled="loading" @click="openConfig">Open config</UiButton>
      </template>
    </PageHeader>

    <HubScopeNote v-if="!project" subject="rules" />

    <p v-if="projectsError" class="muted" style="margin: 0; font-size: 13px">
      Project list unavailable: {{ projectsError }}
    </p>

    <!-- Tabs for Rules vs Simulator -->
    <div class="row" style="gap: 8px; border-bottom: 1px solid var(--border); padding-bottom: 8px">
      <button class="filter-tab" :class="{ active: activeTab === 'rules' }" type="button" @click="activeTab = 'rules'">
        Rules
      </button>
      <button
        class="filter-tab"
        :class="{ active: activeTab === 'simulator' }"
        type="button"
        @click="activeTab = 'simulator'"
      >
        Simulator
      </button>
    </div>

    <div v-if="loading" class="muted">Loading configuration…</div>
    <div v-else-if="error" class="error">{{ error }}</div>

    <!-- Rules Tab -->
    <template v-else-if="activeTab === 'rules'">
      <div class="col" style="gap: 12px">
        <div
          class="row automation-rules__toolbar"
          style="justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap"
        >
          <p class="muted" style="margin: 0; max-width: 48rem">
            Create rules visually here, or fine-tune the generated YAML for advanced cases.
          </p>
          <div class="row" style="gap: 8px; flex-wrap: wrap">
            <UiButton
              variant="ghost"
              type="button"
              :disabled="loading || savingRules || !rulesDirty"
              @click="resetRules"
            >
              Reset
            </UiButton>
            <UiButton
              variant="primary"
              type="button"
              :disabled="loading || savingRules || !rulesDirty"
              @click="saveRules"
            >
              {{ savingRules ? 'Saving…' : 'Save rules' }}
            </UiButton>
          </div>
        </div>

        <div v-if="saveWarnings.length" class="alert-warning" role="status">
          <p class="alert-title">Rules saved with warnings:</p>
          <ul>
            <li v-for="warning in saveWarnings" :key="warning">{{ warning }}</li>
          </ul>
        </div>

        <RulesChangedNotice v-if="rulesConflict" @reload="requestReload" />

        <AutomationRulesEditor
          v-model="scopeYaml"
          :effective-yaml="effectiveYaml"
          :loading="loading || savingRules"
          :error="rulesSaveError"
          :source-label="automationSourceLabel"
          :scope-hint="
            project
              ? `Edit .tasks/${project}/automation.yml. Leave it empty to inherit higher scopes.`
              : 'Edit .tasks/automation.yml. Leave it empty to clear the global scoped rules.'
          "
          :available-statuses="availableStatuses"
          :available-priorities="availablePriorities"
          :available-types="availableTypes"
          :available-tags="availableTags"
          :available-members="availablePeople"
          :available-custom-fields="availableCustomFields"
          :project="project"
          :dirty="rulesDirty"
          @ran="onRulesRan"
        />
      </div>

      <div class="help-text">
        <p class="muted" style="font-size: 13px">
          Rules live in <code>.tasks/automation.yml</code> (global) or
          <code>.tasks/&lt;PROJECT&gt;/automation.yml</code> (project). You can edit them here or from the Configuration
          page, and use the simulator tab to test job lifecycle events.
          <span v-if="automationSourceLabel">Effective source: {{ automationSourceLabel }}.</span>
        </p>
      </div>
    </template>

    <!-- Simulator Tab -->
    <template v-else-if="activeTab === 'simulator'">
      <UiCard class="simulator-card">
        <h3 style="margin: 0 0 12px 0">Test automation rules</h3>
        <p class="muted" style="margin: 0 0 16px 0; font-size: 13px">
          Pick an event and a task to see which saved rule would act on it and what it would do. To try a rule while
          editing it, use “Try it” in the rule dialog.
        </p>

        <div class="col" style="gap: 12px">
          <div class="row sim-fields" style="gap: 12px">
            <div class="col sim-field" style="gap: 4px">
              <label class="muted" style="font-size: 12px">Event type</label>
              <UiSelect v-model="simEvent" aria-label="Event type">
                <option value="">Select event…</option>
                <option value="created">Task created</option>
                <option value="updated">Task updated</option>
                <option value="assigned">Assigned</option>
                <option value="commented">Comment added</option>
                <option value="sprint_changed">Sprint changed</option>
                <option value="release_changed">Releases changed</option>
                <option value="job_start">Job started</option>
                <option value="complete">Job completed</option>
                <option value="error">Job failed</option>
                <option value="cancel">Job cancelled</option>
                <option value="manual">Run manually / cron</option>
                <option value="unblocked">Prerequisites done</option>
                <option value="archived">Task archived</option>
                <option value="unarchived">Task unarchived</option>
                <option value="deleted">Task deleted</option>
                <option value="restored">Task restored</option>
                <option value="moved">Task moved</option>
                <option value="sprint_started">Sprint started</option>
                <option value="sprint_closed">Sprint closed</option>
                <option value="released">Release shipped</option>
                <option value="plan_drift">Budget plan drifts</option>
                <option value="queue_stall">Queue stalled</option>
                <option value="queue_moving">Queue moving again</option>
                <option value="agent_anomaly">Agent work runs away</option>
              </UiSelect>
            </div>
            <div class="col sim-field" style="gap: 4px">
              <label class="muted" style="font-size: 12px">Ticket ID</label>
              <UiInput v-model="simTicket" aria-label="Ticket ID" placeholder="e.g., PROJ-123" />
            </div>
          </div>

          <div class="row" style="gap: 8px; justify-content: flex-end">
            <UiButton
              variant="primary"
              type="button"
              :disabled="!simEvent || !simTicket || simulating"
              @click="runSimulation"
            >
              {{ simulating ? 'Simulating…' : 'Simulate' }}
            </UiButton>
          </div>
        </div>
      </UiCard>

      <div v-if="simError" class="error">{{ simError }}</div>

      <template v-if="simResult">
        <UiCard class="result-card">
          <h4 style="margin: 0 0 8px 0">Simulation result</h4>

          <div v-if="!simResult.actions.length" class="muted">No rules matched for this event.</div>

          <div v-else class="col" style="gap: 12px">
            <template v-for="(rule, ruleIdx) in simResult.rules" :key="ruleIdx">
              <div v-for="(action, idx) in rule.actions" :key="idx" class="simulated-action">
                <div class="row" style="gap: 8px; align-items: center">
                  <span class="rule-ref">{{ rule.name }}</span>
                  <span class="action-chip">{{ action.action }}</span>
                </div>
                <p v-if="action.description" class="action-description">
                  {{ action.description }}
                </p>
              </div>
            </template>
          </div>

          <ul v-if="simResult.warnings?.length" class="simulation-warnings" data-testid="simulation-warnings">
            <li v-for="(warning, idx) in simResult.warnings" :key="idx">{{ warning }}</li>
          </ul>
        </UiCard>

        <UiCard v-if="simResult.task_after" class="result-card">
          <h4 style="margin: 0 0 8px 0">Task state after actions</h4>
          <div class="task-preview">
            <div class="row" style="gap: 8px; flex-wrap: wrap">
              <span class="chip">{{ simResult.task_after.id }}</span>
              <span class="chip">{{ simResult.task_after.status }}</span>
              <span v-if="simResult.task_after.priority" class="chip">{{ simResult.task_after.priority }}</span>
              <span v-if="simResult.task_after.assignee" class="chip">{{ simResult.task_after.assignee }}</span>
              <span v-if="simResult.task_after.due_date" class="chip">Due {{ simResult.task_after.due_date }}</span>
              <span v-if="simResult.task_after.effort" class="chip">{{ simResult.task_after.effort }}</span>
            </div>
            <p v-if="simResult.task_after.title" style="margin: 8px 0 0 0">
              {{ simResult.task_after.title }}
            </p>
            <div
              v-if="simResult.task_after.tags?.length"
              class="row"
              style="gap: 4px; margin-top: 8px; flex-wrap: wrap"
            >
              <span v-for="tag in simResult.task_after.tags" :key="tag" class="tag-chip">{{ tag }}</span>
            </div>
          </div>
        </UiCard>
      </template>
    </template>

    <UiModal
      :open="discardPrompt !== null"
      size="sm"
      aria-label="Discard unsaved rule changes"
      @close="resolveDiscard(false)"
    >
      <div class="dialog-card discard-card" data-testid="automation-discard-dialog">
        <h2>Discard unsaved rule changes?</h2>
        <p class="muted">{{ discardPrompt?.message }}</p>
        <footer class="dialog-actions">
          <UiButton variant="ghost" type="button" @click="resolveDiscard(false)">Keep editing</UiButton>
          <UiButton variant="danger" type="button" @click="resolveDiscard(true)">Discard changes</UiButton>
        </footer>
      </div>
    </UiModal>
  </section>
</template>

<script setup lang="ts">
import { errorText } from '../utils/errors'
import PageHeader from '../components/PageHeader.vue'
import { computed, onBeforeUnmount, onMounted, onUnmounted, ref, watch } from 'vue'
import { onBeforeRouteLeave, useRouter } from 'vue-router'
import { api } from '../api/client'
import type { AutomationRunResponse, AutomationSimulateResponse, ConfigInspectResult, ProjectDTO } from '../api/types'
import { showToast } from '../components/toast'
import { useBeforeUnloadWarning } from '../composables/useBeforeUnloadWarning'
import { loadAssigneeProfiles } from '../features/registry'
import { formatProjectLabel } from '../utils/projectLabels'
import RulesChangedNotice from '../components/automation/RulesChangedNotice.vue'
import AutomationRulesEditor from '../components/AutomationRulesEditor.vue'
import HubScopeNote from '../components/HubScopeNote.vue'
import UiButton from '../components/UiButton.vue'
import UiCard from '../components/UiCard.vue'
import UiInput from '../components/UiInput.vue'
import UiModal from '../components/UiModal.vue'
import UiSelect from '../components/UiSelect.vue'

const activeTab = ref<'rules' | 'simulator'>('rules')
const loading = ref(false)
const error = ref('')
const automationSource = ref('')
const scopeYaml = ref('')
const effectiveYaml = ref('')
const baselineYaml = ref('')
// The version of the file behind baselineYaml; a save names it, and answers 409 when the file changed since.
const rulesVersion = ref<string>()
const rulesConflict = ref(false)
const savingRules = ref(false)
const rulesSaveError = ref('')
const saveWarnings = ref<string[]>([])
const project = ref('')
const projects = ref<ProjectDTO[]>([])
const projectsError = ref('')
const configData = ref<ConfigInspectResult | null>(null)
const router = useRouter()
const loadedScope = ref<string | null>(null)
let generation = 0
const rulesDirty = computed(
  () => loadedScope.value === project.value && !loading.value && !error.value && scopeYaml.value !== baselineYaml.value,
)

const availableStatuses = computed(() => configData.value?.effective.issue_states ?? [])
const availablePriorities = computed(() => configData.value?.effective.issue_priorities ?? [])
const availableTypes = computed(() => configData.value?.effective.issue_types ?? [])
const availableTags = computed(() => configData.value?.effective.tags ?? [])
const availableCustomFields = computed(() =>
  (configData.value?.effective.custom_fields ?? []).filter((field) => field !== '*'),
)
const agentProfiles = ref<string[]>([])
// People for assignee/reporter pickers: members, then agent profiles (DEV-241).
const availablePeople = computed(() => {
  const members = (configData.value?.effective.members ?? []).filter((member) => member && member !== '*')
  return [...new Set([...members, ...agentProfiles.value.map((name) => `@${name}`)])]
})

const automationSourceLabel = computed(() => {
  switch (automationSource.value) {
    case 'project':
      return 'project automation.yml'
    case 'home':
      return 'home automation.yml'
    case 'global':
      return 'global automation.yml'
    case 'instance':
      return "the instance's shared automation.yml"
    case 'built_in':
      return 'built-in defaults'
    default:
      return ''
  }
})

// Simulator state
const simEvent = ref('')
const simTicket = ref('')
const simulating = ref(false)
const simError = ref('')
const simResult = ref<AutomationSimulateResponse | null>(null)

function openConfig() {
  const query = project.value ? { project: project.value } : undefined
  router.push({ path: '/config', query })
}

async function refresh() {
  const scope = project.value
  const request = ++generation
  loadedScope.value = null
  savingRules.value = false
  loading.value = true
  error.value = ''
  rulesSaveError.value = ''
  rulesConflict.value = false
  saveWarnings.value = []
  try {
    const [automationResponse, configResponse, profiles] = await Promise.all([
      api.inspectAutomation(scope || undefined),
      api.inspectConfig(scope || undefined).catch(() => null),
      loadAssigneeProfiles(scope || undefined),
    ])
    if (request !== generation) return
    agentProfiles.value = profiles.map((profile) => profile.name)
    automationSource.value = automationResponse.source || ''
    scopeYaml.value = automationResponse.scope_yaml || ''
    effectiveYaml.value = automationResponse.effective_yaml || ''
    baselineYaml.value = automationResponse.scope_yaml || ''
    rulesVersion.value = automationResponse.version
    configData.value = configResponse
    loadedScope.value = scope
  } catch (err) {
    if (request !== generation) return
    error.value = errorText(err)
  } finally {
    if (request === generation) loading.value = false
  }
}

async function saveRules() {
  if (!rulesDirty.value || savingRules.value) return
  const scope = project.value
  const request = generation
  savingRules.value = true
  rulesSaveError.value = ''
  rulesConflict.value = false
  try {
    const response = await api.setAutomation({
      yaml: scopeYaml.value,
      project: scope || undefined,
      expected_version: rulesVersion.value,
    })
    if (request !== generation) return
    if (response.errors?.length) {
      throw new Error(response.errors.join('\n'))
    }
    await refresh()
    // Not when another scope was loaded meanwhile.
    if (loadedScope.value === scope && generation === request + 1)
      saveWarnings.value = [...new Set(response.warnings ?? [])]
  } catch (err) {
    if (request !== generation) return
    if ((err as { status?: number } | null)?.status === 409) rulesConflict.value = true
    else rulesSaveError.value = errorText(err)
  } finally {
    if (request === generation) savingRules.value = false
  }
}

function onRulesRan(result: AutomationRunResponse) {
  const failed = result.entries.filter((entry) => entry.error).length
  showToast(
    failed
      ? `Ran on ${result.entries.length - failed} task(s); ${failed} failed`
      : `Ran on ${result.entries.length} task(s)`,
  )
}

// ---- Unsaved-change guards (same pattern as ConfigView) ---------------------
// Rule edits live only in scopeYaml until "Save rules"; switching scope,
// reloading or leaving would otherwise replace them without a word.
type DiscardPrompt = { message: string; resolve: (discard: boolean) => void }
const discardPrompt = ref<DiscardPrompt | null>(null)
const scopeSelectKey = ref(0)

function confirmDiscard(message: string): Promise<boolean> {
  if (!rulesDirty.value) return Promise.resolve(true)
  discardPrompt.value?.resolve(false)
  return new Promise((resolve) => {
    discardPrompt.value = { message, resolve }
  })
}

function resolveDiscard(discard: boolean) {
  const prompt = discardPrompt.value
  discardPrompt.value = null
  prompt?.resolve(discard)
}

async function requestScope(next: string) {
  if (next === project.value) return
  const label = next ? projects.value.find((p) => p.prefix === next)?.name || next : 'Global rules'
  if (await confirmDiscard(`Switching to ${label} discards the rule changes you have not saved.`)) {
    project.value = next
  } else {
    // Re-render the select so it shows the scope that is still active.
    scopeSelectKey.value += 1
  }
}

async function requestReload() {
  if (await confirmDiscard('Reloading discards the rule changes you have not saved.')) void refresh()
}

onBeforeRouteLeave(() => confirmDiscard('Leaving this page discards the rule changes you have not saved.'))

useBeforeUnloadWarning(() => rulesDirty.value)
onBeforeUnmount(() => discardPrompt.value?.resolve(false))

function resetRules() {
  scopeYaml.value = baselineYaml.value
  rulesSaveError.value = ''
}

async function loadProjects() {
  projectsError.value = ''
  try {
    const response = await api.listProjects({ limit: 200 })
    projects.value = response.projects || []
  } catch (err) {
    projectsError.value = errorText(err)
    projects.value = []
  }
}

async function runSimulation() {
  if (!simEvent.value || !simTicket.value) return
  simulating.value = true
  simError.value = ''
  simResult.value = null
  try {
    const response = await api.simulateAutomation({
      event: simEvent.value,
      ticket_id: simTicket.value,
    })
    simResult.value = response
  } catch (err) {
    simError.value = errorText(err)
  } finally {
    simulating.value = false
  }
}

onMounted(() => {
  void Promise.allSettled([loadProjects(), refresh()])
})

watch(
  project,
  () => {
    void refresh()
  },
  { flush: 'sync' },
)
onUnmounted(() => {
  generation += 1
})
</script>

<style scoped>
/* Dialog shells are provided by UiModal; these are content layout only. */
.discard-card {
  display: flex;
  flex-direction: column;
  gap: 20px;
}

.discard-card h2 {
  margin: 0 0 8px;
  font-size: 18px;
}

.dialog-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}

.filter-tab {
  background: transparent;
  border: none;
  padding: 8px 12px;
  cursor: pointer;
  color: var(--muted);
  font-size: 14px;
  border-radius: var(--radius-sm);
}

.filter-tab:hover {
  background: color-mix(in oklab, var(--color-fg) 5%, transparent);
}

.filter-tab.active {
  color: var(--text);
  font-weight: 500;
}

.automation-rules__toolbar {
  margin-bottom: 4px;
}

.alert-warning {
  padding: 12px 16px;
  border-radius: var(--radius-base);
  background: color-mix(in oklab, var(--color-warning) 14%, transparent);
  border: 1px solid color-mix(in oklab, var(--color-warning) 45%, transparent);
  overflow-wrap: anywhere;
}

.alert-title {
  margin: 0 0 6px;
  font-weight: 600;
}

.alert-warning ul {
  margin: 0;
  padding-left: 20px;
}

.action-chip {
  display: inline-block;
  padding: 2px 8px;
  border-radius: var(--radius-base);
  font-size: 12px;
  background: color-mix(in oklab, var(--color-success) 15%, transparent);
  color: var(--color-success);
}

.simulator-card,
.result-card {
  padding: 16px;
}

.sim-fields {
  flex-wrap: wrap;
}

.sim-field {
  flex: 1 1 12rem;
  min-width: 0;
}

.simulated-action {
  padding: 12px;
  border-radius: var(--radius-base);
  background: color-mix(in oklab, var(--color-fg) 3%, transparent);
}

.rule-ref {
  font-weight: 500;
}

.rule-ref,
.action-description,
.simulation-warnings {
  overflow-wrap: anywhere;
}

.simulation-warnings {
  margin: 12px 0 0 0;
  padding-left: 18px;
  color: var(--color-warning, var(--color-muted));
  font-size: var(--text-sm, 0.875rem);
}

.action-description {
  margin: 8px 0 0 0;
  font-size: 13px;
  color: var(--muted);
}

.task-preview {
  padding: 12px;
  border-radius: var(--radius-base);
  background: color-mix(in oklab, var(--color-fg) 3%, transparent);
}

.tag-chip {
  display: inline-block;
  padding: 2px 6px;
  border-radius: var(--radius-sm);
  font-size: 11px;
  background: color-mix(in oklab, var(--color-fg) 10%, transparent);
}

.help-text {
  padding: 16px;
  background: color-mix(in oklab, var(--color-fg) 2%, transparent);
  border-radius: var(--radius-base);
}

.help-text code {
  padding: 2px 4px;
  border-radius: var(--radius-sm);
  background: color-mix(in oklab, var(--color-fg) 10%, transparent);
  font-family: var(--font-mono);
  font-size: 12px;
}
</style>
